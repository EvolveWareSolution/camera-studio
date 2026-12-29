//! Counters along the path of a picture, for `--stats`.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub static ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Events in the current second and the longest pause between two of them.
pub struct Flow {
    count: AtomicU64,
    bytes: AtomicU64,
    last: Mutex<Option<Instant>>,
    gap: AtomicU64,
}

impl Flow {
    const fn new() -> Flow {
        Flow { count: AtomicU64::new(0), bytes: AtomicU64::new(0), last: Mutex::new(None), gap: AtomicU64::new(0) }
    }
    pub fn add(&self, bytes: usize) {
        self.count.fetch_add(1, Relaxed);
        self.bytes.fetch_add(bytes as u64, Relaxed);
        if let Some(previous) = self.last.lock().unwrap().replace(Instant::now()) {
            self.gap.fetch_max(previous.elapsed().as_micros() as u64, Relaxed);
        }
    }
    /// Count, bytes and longest pause in ms since the last call.
    fn take(&self) -> (f32, f32, f32) {
        (self.count.swap(0, Relaxed) as f32, self.bytes.swap(0, Relaxed) as f32, self.gap.swap(0, Relaxed) as f32 / 1000.0)
    }
}

/// Video packets of the main camera from the phone.
pub static RECEIVED: Flow = Flow::new();
/// Pictures out of the phone video decoder.
pub static DECODED: Flow = Flow::new();
/// Packets withheld from a decoder that fell behind.
pub static SKIPPED: Flow = Flow::new();

/// Kept by the engine; prints one line per second.
pub struct Meter {
    since: Instant,
    cpu: Duration,
    last: usize,
    new: u32,
    composed: u32,
    busy: Duration,
    worst: Duration,
}

impl Meter {
    pub fn new() -> Meter {
        Meter { since: Instant::now(), cpu: cpu_time(), last: 0, new: 0, composed: 0, busy: Duration::ZERO, worst: Duration::ZERO }
    }

    /// Call once per composed picture with the identity of the camera frame in it.
    pub fn frame(&mut self, camera: usize, took: Duration, target: u32, what: &str) {
        self.composed += 1;
        self.new += u32::from(camera != 0 && camera != self.last);
        self.last = camera;
        self.busy += took;
        self.worst = self.worst.max(took);
        let seconds = self.since.elapsed().as_secs_f32();
        if seconds < 1.0 {
            return;
        }
        let (received, bytes, received_gap) = RECEIVED.take();
        let (decoded, _, decoded_gap) = DECODED.take();
        let (skipped, ..) = SKIPPED.take();
        if ON.load(Relaxed) {
            let per = |n: f32| n / seconds;
            let cpu = (cpu_time().saturating_sub(self.cpu)).as_secs_f32() / seconds * 100.0;
            println!(
                "phone {:3.0} fps {:5.1} Mbit/s gap {:3.0} ms | decoded {:3.0} gap {:3.0} ms skipped {:.0} | shown {:3.0} new, {:3.0}/{target} composed, {:4.1} ms avg {:4.1} max | CPU {cpu:.0}% | {what}",
                per(received),
                per(bytes) * 8.0 / 1e6,
                received_gap,
                per(decoded),
                decoded_gap,
                skipped,
                per(self.new as f32),
                per(self.composed as f32),
                self.busy.as_secs_f32() * 1000.0 / self.composed as f32,
                self.worst.as_secs_f32() * 1000.0,
            );
        }
        *self = Meter { last: self.last, ..Meter::new() };
    }
}

/// Processor time used by this program (Linux only; zero elsewhere).
fn cpu_time() -> Duration {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    // The program name may hold spaces, so count from the closing bracket.
    let fields: Vec<u64> = stat.rsplit(')').next().unwrap_or("").split_whitespace().skip(11).take(2).filter_map(|v| v.parse().ok()).collect();
    // Clock ticks are 100 per second on Linux.
    Duration::from_millis(fields.iter().sum::<u64>() * 10)
}
