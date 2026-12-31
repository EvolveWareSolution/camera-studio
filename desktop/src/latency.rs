//! How long a phone picture takes to reach the composed video.
//!
//! The phone stamps each picture with its capture time on the phone's own clock.
//! The difference between the two clocks is found with ping / pong messages, taking
//! the exchange with the shortest round trip as the most exact one.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::LazyLock;
use std::time::Instant;

static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Time the video decoder took for the latest picture, in microseconds.
pub static DECODE_US: AtomicU32 = AtomicU32::new(0);

pub fn now_us() -> i64 {
    EPOCH.elapsed().as_micros() as i64
}

#[derive(Default)]
pub struct Latency {
    /// Shortest recent round trip, the matching clock difference (phone minus
    /// computer) and when it was measured.
    clock: Option<(i64, i64, i64)>,
    /// Smoothed delays in milliseconds: on the phone, on the way, in this computer.
    phone: Option<f64>,
    link: f64,
    computer: f64,
    /// What the phone says about itself: camera, encoder and send queue, in milliseconds.
    stages: Option<[f64; 3]>,
    /// When the newest phone microphone sample was taken (computer clock).
    pub audio_end: Option<i64>,
}

fn smooth(old: f64, new: f64) -> f64 {
    old + (new - old) * 0.05
}

impl Latency {
    /// The phone answered the ping sent at `sent`; its clock read `phone` then.
    pub fn pong(&mut self, sent: i64, phone: i64, now: i64) {
        let rtt = now - sent;
        // Old measurements expire, because the two clocks drift apart.
        if rtt >= 0 && self.clock.is_none_or(|(best, _, at)| rtt <= best || now - at > 30_000_000) {
            self.clock = Some((rtt, phone - (sent + rtt / 2), now));
        }
    }

    /// A picture captured at `captured` (phone clock), sent `waited` µs later, has arrived.
    pub fn arrived(&mut self, captured: i64, waited: u32, now: i64) {
        let Some((_, offset, _)) = self.clock else { return };
        let phone = waited as f64 / 1000.0;
        let link = ((now - (captured + waited as i64 - offset)) as f64 / 1000.0).max(0.0);
        match &mut self.phone {
            Some(p) => (*p, self.link) = (smooth(*p, phone), smooth(self.link, link)),
            None => (self.phone, self.link) = (Some(phone), link),
        }
    }

    /// A picture has been composed `since_decode` µs after it was decoded.
    pub fn composed(&mut self, since_decode: u32) {
        let ms = (DECODE_US.load(Ordering::Relaxed) + since_decode) as f64 / 1000.0;
        self.computer = if self.computer == 0.0 { ms } else { smooth(self.computer, ms) };
    }

    /// The phone's averages, in µs: age when the camera delivered the picture, age when
    /// the encoder finished it, and the wait to be sent.
    pub fn stages(&mut self, camera: i64, encoded: i64, queue: i64) {
        self.stages = Some([camera, (encoded - camera).max(0), queue].map(|us| us as f64 / 1000.0));
    }

    /// Audio of `len_us` that the phone started recording at `captured` has arrived.
    pub fn heard(&mut self, captured: i64, len_us: i64) {
        if let Some((_, offset, _)) = self.clock {
            self.audio_end = Some(captured + len_us - offset);
        }
    }

    /// Capture to composed picture, in milliseconds.
    pub fn video_ms(&self) -> Option<f64> {
        self.phone.map(|p| p + self.link + self.computer)
    }

    /// Text for the status line. Display delay is not part of it.
    pub fn summary(&self) -> Option<String> {
        let phone = self.phone?;
        let total = phone + self.link + self.computer;
        let inside = self.stages.map_or(String::new(), |[camera, encoder, queue]| format!(" [camera {camera:.0}, encoder {encoder:.0}, queue {queue:.0}]"));
        let decode = DECODE_US.load(Ordering::Relaxed) / 1000;
        let decode = if decode > 0 { format!(" [decode {decode}]") } else { String::new() };
        Some(format!("delay {total:.0} ms (phone {phone:.0}{inside} · link {:.0} · computer {:.0}{decode})", self.link, self.computer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_time_is_brought_to_this_clock() {
        let mut l = Latency::default();
        l.heard(5_000_000, 20_000);
        assert!(l.audio_end.is_none(), "unknown clocks");
        l.pong(1_000, 5_003_000, 5_000);
        l.heard(5_100_000, 20_000);
        assert_eq!(l.audio_end, Some(120_000));
    }

    #[test]
    fn delay_is_split_despite_different_clocks() {
        let mut l = Latency::default();
        assert!(l.summary().is_none());
        // The phone's clock is 5 s ahead; the round trip takes 4 ms.
        l.pong(1_000, 5_003_000, 5_000);
        // Captured at 100 ms (computer time), sent 30 ms later, arriving 12 ms after that.
        l.arrived(5_100_000, 30_000, 142_000);
        assert_eq!(l.summary().unwrap(), "delay 42 ms (phone 30 · link 12 · computer 0)");
        l.stages(18_000, 27_000, 2_000);
        assert!(l.summary().unwrap().contains("phone 30 [camera 18, encoder 9, queue 2]"));
    }
}
