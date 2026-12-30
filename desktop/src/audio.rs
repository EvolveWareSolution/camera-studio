//! 48 kHz mono mixer: microphone (phone or PulseAudio/PipeWire device) + desktop audio.
use crate::config::Config;
use crate::media::Pipe;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use nnnoiseless::DenoiseState;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub const RATE: usize = 48_000;
/// 10 ms, which is also the RNNoise frame size.
pub const BLOCK: usize = 480;
type Queue = Arc<Mutex<VecDeque<f32>>>;

fn push(q: &Queue, pcm: impl Iterator<Item = f32>) {
    let mut q = q.lock().unwrap();
    q.extend(pcm);
    // Never let latency grow past half a second.
    let extra = q.len().saturating_sub(RATE / 2);
    q.drain(..extra);
}
fn pop(q: &Queue) -> [f32; BLOCK] {
    let mut q = q.lock().unwrap();
    let mut out = [0.0; BLOCK];
    let n = BLOCK.min(q.len());
    for (o, s) in out.iter_mut().zip(q.drain(..n)) {
        *o = s;
    }
    out
}
/// Passes `block` through a delay of `want` samples.
fn delayed(line: &mut VecDeque<f32>, block: &[f32], want: usize) -> [f32; BLOCK] {
    line.extend(block);
    while line.len() > want + BLOCK {
        line.pop_front();
    }
    let mut out = [0.0; BLOCK];
    if line.len() >= want + BLOCK {
        out.iter_mut().zip(line.drain(..BLOCK)).for_each(|(o, s)| *o = s);
    }
    out
}
fn le_pcm(b: &[u8]) -> impl Iterator<Item = f32> + '_ {
    b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32)
}

/// What to record from.
enum Input<'a> {
    /// "" means the system default microphone.
    Mic(&'a str),
    Desktop,
}

fn capture(input: Input, q: Queue) -> Option<Pipe> {
    let (element, device) = input_element(input)?;
    let pipe = Pipe::launch(&format!(
        "{element} name=dev ! audioconvert ! audioresample ! audio/x-raw,format=S16LE,rate={RATE},channels=1 ! appsink name=out sync=false"
    ))
    .ok()?;
    set_device(&pipe, device);
    pipe.sink("out").ok()?.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |s| {
                let sample = s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let buf = sample.buffer().ok_or(gst::FlowError::Error)?;
                let map = buf.map_readable().map_err(|_| gst::FlowError::Error)?;
                push(&q, le_pcm(&map));
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    pipe.play().ok()?;
    Some(pipe)
}

/// Set as a property, so device names never need escaping.
fn set_device(pipe: &Pipe, device: Option<String>) {
    if let (Some(d), Some(e)) = (device, pipe.p.by_name("dev")) {
        e.set_property("device", d);
    }
}

#[cfg(not(windows))]
mod system {
    use super::*;

    fn pactl(args: &[&str]) -> Option<String> {
        let o = std::process::Command::new("pactl").args(args).output().ok()?;
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
    }

    pub(super) fn input_element(input: Input) -> Option<(&'static str, Option<String>)> {
        let kind = match input {
            Input::Desktop => return Some(("pulsesrc", Some("@DEFAULT_MONITOR@".into()))),
            Input::Mic(k) => k,
        };
        let needle = match kind {
            "USB microphone" => ".usb",
            "Bluetooth" => "bluez",
            "Built-in" => ".pci",
            _ => return Some(("pulsesrc", None)),
        };
        let name = pactl(&["list", "short", "sources"])
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_whitespace().nth(1))
            .find(|n| n.contains(needle) && !n.ends_with(".monitor"))
            .map(str::to_string);
        Some(("pulsesrc", name))
    }
    pub(super) const OUTPUT: &str = "pulsesink";

    /// A null sink whose monitor other apps can select as their microphone.
    pub struct VirtualMic(Vec<String>);
    impl VirtualMic {
        pub fn create() -> Option<VirtualMic> {
            let a = pactl(&["load-module", "module-null-sink", "sink_name=camera_studio", "sink_properties=device.description=CameraStudioOutput"])?;
            let b = pactl(&["load-module", "module-remap-source", "master=camera_studio.monitor", "source_name=camera_studio_mic", "source_properties=device.description=CameraStudioMic"]);
            Some(VirtualMic([b, Some(a)].into_iter().flatten().map(|s| s.trim().to_string()).collect()))
        }
        /// The device the mix is played into.
        pub fn sink(&self) -> String {
            "camera_studio".into()
        }
    }
    impl Drop for VirtualMic {
        fn drop(&mut self) {
            for id in &self.0 {
                pactl(&["unload-module", id]);
            }
        }
    }
}

#[cfg(windows)]
mod system {
    use super::*;

    /// (display name, WASAPI id) of the devices of one class.
    fn devices(class: &str) -> Vec<(String, String)> {
        let monitor = gst::DeviceMonitor::new();
        monitor.add_filter(Some(class), None);
        if monitor.start().is_err() {
            return Vec::new();
        }
        let list = monitor
            .devices()
            .iter()
            .filter_map(|d| {
                let id = d.properties()?.get::<String>("device.id").ok()?;
                Some((d.display_name().to_string(), id))
            })
            .collect();
        monitor.stop();
        list
    }

    pub(super) fn input_element(input: Input) -> Option<(&'static str, Option<String>)> {
        let kind = match input {
            Input::Desktop => return Some(("wasapi2src loopback=true", None)),
            Input::Mic(k) => k,
        };
        let needles: &[&str] = match kind {
            "USB microphone" => &["usb"],
            "Bluetooth" => &["bluetooth", "hands-free"],
            "Built-in" => &["realtek", "array", "high definition"],
            _ => &[],
        };
        let id = devices("Audio/Source").into_iter().find(|(n, _)| needles.iter().any(|x| n.to_lowercase().contains(x))).map(|d| d.1);
        Some(("wasapi2src", id))
    }
    pub(super) const OUTPUT: &str = "wasapi2sink";

    /// Windows has no built-in virtual microphone: VB-Audio Cable is used when installed.
    pub struct VirtualMic(String);
    impl VirtualMic {
        pub fn create() -> Option<VirtualMic> {
            devices("Audio/Sink").into_iter().find(|(n, _)| n.contains("CABLE Input")).map(|d| VirtualMic(d.1))
        }
        pub fn sink(&self) -> String {
            self.0.clone()
        }
    }
}

use system::input_element;
pub use system::VirtualMic;

pub struct Mixer {
    pub phone: Queue,
    mic: Queue,
    desktop: Queue,
    delay: VecDeque<f32>,
    /// The microphone is held back by `hold` samples to match the phone's picture.
    held: VecDeque<f32>,
    hold: usize,
    denoise: Box<DenoiseState<'static>>,
    mic_name: String,
    mic_pipe: Option<Pipe>,
    desktop_pipe: Option<Pipe>,
    monitor: Option<(Pipe, gst_app::AppSrc)>,
    virtual_out: Option<(Pipe, gst_app::AppSrc)>,
    pub level: f32,
}

fn sink(device: Option<String>) -> Option<(Pipe, gst_app::AppSrc)> {
    let pipe = Pipe::launch(&format!(
        "appsrc name=in is-live=true format=time do-timestamp=true caps=audio/x-raw,format=S16LE,rate={RATE},channels=1,layout=interleaved ! queue ! audioconvert ! audioresample ! {} name=dev sync=false",
        system::OUTPUT
    ))
    .ok()?;
    set_device(&pipe, device);
    let src = pipe.src("in").ok()?;
    pipe.play().ok()?;
    Some((pipe, src))
}

impl Mixer {
    pub fn new() -> Self {
        Mixer {
            phone: Default::default(),
            mic: Default::default(),
            desktop: Default::default(),
            delay: VecDeque::new(),
            held: VecDeque::new(),
            hold: 0,
            denoise: DenoiseState::new(),
            mic_name: String::new(),
            mic_pipe: None,
            desktop_pipe: None,
            monitor: None,
            virtual_out: None,
            level: 0.0,
        }
    }
    pub fn push_phone(q: &Queue, pcm: &[u8]) {
        push(q, le_pcm(pcm));
    }

    pub fn reconcile(&mut self, cfg: &Config, virtual_mic: Option<&VirtualMic>) {
        let name = cfg.text("audio.mic");
        if name != self.mic_name {
            self.mic_name = name.clone();
            self.mic.lock().unwrap().clear();
            self.mic_pipe = (name != "Phone").then(|| capture(Input::Mic(&name), self.mic.clone())).flatten();
        }
        let want_desktop = cfg.num("audio.desktopVolume") > 0.0;
        if want_desktop != self.desktop_pipe.is_some() {
            self.desktop_pipe = want_desktop.then(|| capture(Input::Desktop, self.desktop.clone())).flatten();
        }
        let want_monitor = cfg.flag("audio.monitor");
        if want_monitor != self.monitor.is_some() {
            self.monitor = want_monitor.then(|| sink(None)).flatten();
        }
        if virtual_mic.is_some() != self.virtual_out.is_some() {
            self.virtual_out = virtual_mic.and_then(|v| sink(Some(v.sink())));
        }
    }

    /// How long the microphone is being held back, in milliseconds.
    pub fn held_ms(&self) -> usize {
        self.hold * 1000 / RATE
    }

    /// `video`: how old the phone's picture is when composed, in ms. `heard`: when the
    /// newest queued phone sample was taken. Sets how long to hold the microphone.
    fn align(&mut self, video: Option<f64>, heard: Option<i64>) {
        let age = if self.mic_name != "Phone" {
            Some(20.0) // about what a local capture buffer holds
        } else {
            let queued = self.phone.lock().unwrap().len() as f64 * 1000.0 / RATE as f64;
            heard.map(|t| (crate::latency::now_us() - t) as f64 / 1000.0 + queued)
        };
        let want = match (video, age) {
            (Some(v), Some(a)) => ((v - a).clamp(0.0, 1000.0) * RATE as f64 / 1000.0) as usize,
            _ => 0,
        };
        // Follow only real changes: every change drops or adds a bit of sound.
        if want.abs_diff(self.hold) > RATE * 30 / 1000 || video.is_none() {
            self.hold = want;
        }
    }

    /// Produce one 10 ms block of the mix as S16LE. `sync` is (`video`, `heard`) of `align`.
    pub fn block(&mut self, cfg: &Config, sync: (Option<f64>, Option<i64>)) -> Vec<u8> {
        self.align(sync.0, sync.1);
        let fresh = pop(if self.mic_name == "Phone" { &self.phone } else { &self.mic });
        let mut mic = delayed(&mut self.held, &fresh, self.hold);
        if cfg.flag("audio.noise") {
            let mut clean = [0.0; BLOCK];
            self.denoise.process_frame(&mut clean, &mic);
            mic = clean;
        }
        let mg = if cfg.flag("muted") { 0.0 } else { cfg.num("audio.micVolume") / 7.0 };
        let dg = cfg.num("audio.desktopVolume") / 10.0;
        let desk = pop(&self.desktop);
        let mixed: Vec<f32> = mic.iter().zip(desk).map(|(m, d)| (m * mg + d * dg).clamp(-32768.0, 32767.0)).collect();
        let rms = (mic.iter().map(|m| (m * mg) * (m * mg)).sum::<f32>() / BLOCK as f32).sqrt();
        // Map -60..0 dBFS onto the 0..1 meter.
        let db = 20.0 * (rms / 32768.0).max(1e-6).log10();
        self.level = ((db + 60.0) / 60.0).clamp(0.0, 1.0).max(self.level - 0.03);

        let want = cfg.num("audio.delay") as usize * RATE / 1000;
        let ready = delayed(&mut self.delay, &mixed, want);
        let bytes: Vec<u8> = ready.iter().flat_map(|s| (*s as i16).to_le_bytes()).collect();
        for (_, src) in [&self.monitor, &self.virtual_out].into_iter().flatten() {
            let _ = src.push_buffer(gst::Buffer::from_slice(bytes.clone()));
        }
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_delayed_sound_comes_out_that_much_later() {
        let mut line = VecDeque::new();
        let out: Vec<f32> = (1..=4).flat_map(|n| delayed(&mut line, &[n as f32; BLOCK], 2 * BLOCK)).collect();
        assert_eq!((out[0], out[BLOCK], out[2 * BLOCK], out[3 * BLOCK]), (0.0, 0.0, 1.0, 2.0));
    }
}
