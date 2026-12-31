//! One thread that turns the configuration into running sources and outputs.
use crate::compose::{Op, Painter};
use crate::effects::Face;
use crate::gpu::{Gpu, Want};
use crate::gpufx::{self, Effects as GpuFx};
use crate::audio::{Mixer, VirtualMic, BLOCK, RATE};
use crate::config::{load_json, save_json, Config};
use crate::effects::{self, Analyzer, Background};
use crate::frame::{Frame, Shared, View};
use crate::media::{self, Latest, Pipe};
use crate::output::Output;
use crate::vcam::{self, VirtualCam};
use crate::scene::{Layer, Scenes};
use crate::server::Server;
use crate::services::{self, TwitchChat, WebOverlay};
use crate::text::Text;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const DESTINATIONS: &[(&str, &str)] = &[
    ("Twitch", "rtmp://live.twitch.tv/app"),
    ("YouTube", "rtmp://a.rtmp.youtube.com/live2"),
    // These give each account its own server URL.
    ("Kick", ""),
    ("Instagram", "rtmps://live-upload.instagram.com:443/rtmp"),
    ("Facebook", "rtmps://live-api-s.facebook.com:443/rtmp"),
    ("Custom RTMP", ""),
];

/// What the UI reads.
#[derive(Default)]
pub struct Snapshot {
    pub preview: Option<Shared>,
    pub status: String,
    pub notice: String,
    pub level: f32,
    pub live: bool,
}

pub struct App {
    /// Room the window has for the preview, in screen pixels (width << 32 | height).
    /// Zero while nobody can see it.
    watching: AtomicU64,
    pub cfg: Arc<Config>,
    pub server: Server,
    pub scenes: Mutex<Scenes>,
    pub view: Mutex<Snapshot>,
    pub quit: AtomicBool,
}

impl App {
    pub fn watch(&self, w: u32, h: u32) {
        self.watching.store(u64::from(w) << 32 | u64::from(h), Ordering::Relaxed);
    }
    fn watching(&self) -> (u32, u32) {
        let v = self.watching.load(Ordering::Relaxed);
        ((v >> 32) as u32, v as u32)
    }
    pub fn notice(&self, s: impl Into<String>) {
        let s = s.into();
        eprintln!("{s}");
        self.view.lock().unwrap().notice = s;
    }
}

pub fn start(cfg: Arc<Config>, port: u16) -> anyhow::Result<(Arc<App>, std::thread::JoinHandle<()>)> {
    let mixer = Mixer::new();
    let server = Server::start(cfg.clone(), mixer.phone.clone(), port)?;
    let app = Arc::new(App { cfg, server, scenes: Mutex::new(Scenes::load()), view: Default::default(), quit: false.into(), watching: Default::default() });
    let a = app.clone();
    let t = std::thread::spawn(move || Engine::new(a, mixer).run());
    Ok((app, t))
}

struct Source {
    _pipe: Pipe,
    _handle: media::ScreenHandle,
    latest: Latest,
}

struct Engine {
    app: Arc<App>,
    mixer: Mixer,
    vmic: Option<VirtualMic>,
    sources: HashMap<&'static str, Source>,
    failed: HashMap<&'static str, Instant>,
    vcam: Option<VirtualCam>,
    records: Vec<(String, Output)>,
    streams: Vec<(String, Output)>,
    analyzer: Analyzer,
    text: Text,
    images: HashMap<String, Vec<(Shared, u32)>>,
    web: HashMap<u32, WebOverlay>,
    chat: Option<TwitchChat>,
    deck: Option<Arc<AtomicBool>>,
    framing: (f32, f32, f32),
    last_scene: String,
    transition: Option<(Shared, Instant)>,
    /// The last canvas read back at full size; only kept up to date while something needs it.
    canvas: Shared,
    /// What the window shows: usually a smaller copy.
    shown: Shared,
    /// What the last canvas was painted from, to paint it again for a transition.
    last_ops: Vec<Op>,
    /// The picture composed while nothing moves, kept to be sent again.
    still: Option<Still>,
    painter: Painter,
    gpu_fx: Option<GpuFx>,
    /// Rendered text, by content and size.
    texts: HashMap<(String, i32, i32, u32), Shared>,
    sent_phone: Value,
    autostart: Option<bool>,
    tick: u64,
    meter: crate::stats::Meter,
    /// Identity of the camera frame in the last picture.
    camera: usize,
}

/// The camera picture after the effects, wherever it was made.
enum Picture {
    Cpu(Shared),
    Gpu(Arc<wgpu::Texture>),
}

/// A source's newest picture, and the turn that makes it upright. The painter turns it.
struct Camera {
    name: String,
    frame: Shared,
    turn: u16,
}

impl Camera {
    fn view(&self) -> View {
        View { rotate: self.turn, ..View::default() }
    }

    /// Width and height once upright.
    fn size(&self) -> (usize, usize) {
        let (w, h) = (self.frame.w, self.frame.h);
        if self.turn % 180 != 0 { (h, w) } else { (w, h) }
    }
}

/// What the Image and Effects tabs ask for.
struct Settings {
    bg: String,
    depth: f32,
    grade: effects::Grade,
    retouch: f32,
    fill: f32,
    spot: bool,
    ar: String,
    want_mask: bool,
    want_face: bool,
    replacement: Option<Shared>,
}

enum Behind<'a> {
    Keep,
    Blur(usize),
    Picture(&'a Shared),
    Green,
}

impl Settings {
    fn background(&self) -> Behind<'_> {
        match self.bg.as_str() {
            "Blur" => Behind::Blur(3 + self.depth as usize),
            "Replace" => self.replacement.as_ref().map_or(Behind::Keep, Behind::Picture),
            "Remove" => Behind::Green,
            _ => Behind::Blur(self.depth as usize),
        }
    }
}

/// The size of everything that goes out: the chosen resolution, on its side for portrait.
fn size_of(cfg: &Config) -> (usize, usize) {
    let (long, short) = match cfg.text("video.resolution").split(' ').next() {
        Some("1080p") => (1920, 1080),
        Some("4K") => (3840, 2160),
        _ => (1280, 720),
    };
    if cfg.text("video.orientation") == "Portrait" {
        (short, long)
    } else {
        (long, short)
    }
}
/// The size of the window's copy of a `w` x `h` canvas, given the space it has on screen.
/// None: no window is looking.
fn preview_size((w, h): (usize, usize), (sw, sh): (u32, u32)) -> Option<(usize, usize)> {
    if sw == 0 || sh == 0 {
        return None;
    }
    let k = (sw as f32 / w as f32).min(sh as f32 / h as f32).min(1.0);
    let even = |v: usize| ((v as f32 * k).round() as usize).max(2) & !1;
    Some((even(w), even(h)))
}

/// What was painted last, as far as it was read back.
/// Holding the operations keeps their pictures alive, so none can be mistaken for another.
struct Still {
    ops: Vec<Op>,
    size: (usize, usize),
    painter: (bool, Want),
    full: bool,
    yuv: Option<Vec<u8>>,
}

impl Still {
    fn matches(&self, ops: &[Op], size: (usize, usize), painter: (bool, Want)) -> bool {
        self.size == size && self.painter == painter && self.ops.len() == ops.len() && self.ops.iter().zip(ops).all(|(a, b)| a.same(b))
    }
}

/// Move the next composing time a little towards "shortly after a phone picture
/// arrives". Composing on an unrelated clock lands next to the arrival time now
/// and then, which shows one picture twice and skips the next: a visible stutter.
fn paced_tick(next: Instant, arrival: Instant, period: Duration) -> Instant {
    let p = period.as_secs_f64();
    let goal = arrival + period.mul_f64(0.4);
    let ahead = match next.checked_duration_since(goal) {
        Some(d) => d.as_secs_f64(),
        None => -goal.duration_since(next).as_secs_f64(),
    };
    // Distance to the nearest matching point, between -p/2 and p/2.
    let mut error = ahead.rem_euclid(p);
    if error > p / 2.0 {
        error -= p;
    }
    let step = Duration::from_secs_f64(error.abs() * 0.1);
    if error > 0.0 {
        next - step
    } else {
        next + step
    }
}

fn fps_of(cfg: &Config) -> u32 {
    cfg.text("video.fps").split(' ').next().and_then(|s| s.parse().ok()).unwrap_or(30)
}

fn stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string()
}

impl Engine {
    fn new(app: Arc<App>, mixer: Mixer) -> Engine {
        Engine {
            app,
            mixer,
            vmic: None,
            sources: HashMap::new(),
            failed: HashMap::new(),
            vcam: None,
            records: Vec::new(),
            streams: Vec::new(),
            analyzer: Analyzer::start(),
            text: Text::new(),
            images: HashMap::new(),
            web: HashMap::new(),
            chat: None,
            deck: None,
            framing: (1.0, 0.5, 0.5),
            last_scene: String::new(),
            transition: None,
            canvas: Arc::new(Frame::new(1280, 720, [0, 0, 0, 255])),
            shown: Arc::new(Frame::new(2, 2, [0, 0, 0, 255])),
            last_ops: Vec::new(),
            still: None,
            painter: Painter::new(),
            gpu_fx: None,
            texts: HashMap::new(),
            sent_phone: Value::Null,
            autostart: None,
            tick: 0,
            meter: crate::stats::Meter::new(),
            camera: 0,
        }
    }

    fn run(mut self) {
        let app = self.app.clone();
        let cfg = app.cfg.clone();
        let mut next_video = Instant::now();
        let mut next_audio = Instant::now();
        let mut paced: Option<Instant> = None;
        let mut measured: Option<Instant> = None;
        let audio_step = Duration::from_micros((BLOCK * 1_000_000 / RATE) as u64);
        while !app.quit.load(Ordering::Relaxed) {
            let now = Instant::now();
            // Audio catches up if a heavy video frame delayed us.
            while next_audio <= now {
                let sync = {
                    let p = app.server.phone.lock().unwrap();
                    let on = p.connected.is_some() && std::env::var_os("CAMERA_STUDIO_AUDIO_SYNC").is_none_or(|v| v != "0");
                    (p.latency.video_ms().filter(|_| on), p.latency.audio_end)
                };
                let pcm = self.mixer.block(&cfg, sync);
                self.records.iter().chain(&self.streams).for_each(|(_, o)| o.audio(&pcm));
                next_audio += audio_step;
                if now.saturating_duration_since(next_audio) > Duration::from_millis(300) {
                    next_audio = now;
                }
            }
            if next_video <= now {
                let fps = fps_of(&cfg);
                if self.tick % 15 == 0 {
                    self.reconcile();
                }
                self.outputs();
                let started = Instant::now();
                self.render();
                {
                    let mut p = app.server.phone.lock().unwrap();
                    let decoded = p.video[0].lock().unwrap().as_ref().map(|(_, t)| *t);
                    if let Some(t) = decoded.filter(|t| measured != Some(*t)) {
                        measured = Some(t);
                        p.latency.composed(t.elapsed().as_micros().min(10_000_000) as u32);
                    }
                    if self.tick % u64::from(fps) == 0 && std::env::var_os("CAMERA_STUDIO_LOG_DELAY").is_some() {
                        if let Some(d) = p.latency.summary() {
                            eprintln!("{d}, audio held {} ms", self.mixer.held_ms());
                        }
                    }
                }
                let (w, h) = size_of(&cfg);
                let what = format!("{}p, compose {}", w.min(h), self.painter.label());
                self.meter.frame(self.camera, started.elapsed(), fps, &what);
                self.tick += 1;
                let period = Duration::from_secs_f64(1.0 / fps as f64);
                next_video += period;
                // Stay just behind the phone, so each of its pictures is shown once.
                let arrived = app.server.phone.lock().unwrap().video[0].lock().unwrap().as_ref().map(|(_, t)| *t);
                if let Some(at) = arrived.filter(|a| paced != Some(*a) && a.elapsed() < period * 3) {
                    next_video = paced_tick(next_video, at, period);
                    paced = Some(at);
                }
                next_video = next_video.max(now);
            }
            std::thread::sleep(next_video.min(next_audio).saturating_duration_since(Instant::now()));
        }
        // Dropping the outputs finalises recordings.
        self.records.clear();
        self.streams.clear();
    }

    fn source(&mut self, key: &'static str, want: bool, open: fn(Latest) -> anyhow::Result<(Pipe, media::ScreenHandle)>) {
        if let Some(err) = self.sources.get(key).and_then(|s| s._pipe.error()) {
            self.app.notice(format!("{key}: {err}"));
            self.sources.remove(key);
            self.failed.insert(key, Instant::now());
        }
        if !want {
            self.sources.remove(key);
            self.failed.remove(key);
            return;
        }
        if self.sources.contains_key(key) || self.failed.get(key).is_some_and(|t| t.elapsed() < Duration::from_secs(10)) {
            return;
        }
        let latest = Latest::default();
        match open(latest.clone()) {
            Ok((pipe, handle)) => {
                self.sources.insert(key, Source { _pipe: pipe, _handle: handle, latest });
            }
            Err(e) => {
                self.app.notice(format!("{key}: {e:#}"));
                self.failed.insert(key, Instant::now());
                if key == "screen" {
                    self.app.cfg.set("source.screen", json!(false));
                }
            }
        }
    }

    fn reconcile(&mut self) {
        let app = self.app.clone();
        let cfg = &app.cfg;
        self.source("webcam", cfg.flag("source.webcam"), |l| Ok((media::webcam(l)?, Default::default())));
        self.source("dslr", cfg.flag("source.dslr"), |l| Ok((media::dslr(l)?, Default::default())));
        self.source("screen", cfg.flag("source.screen"), media::screen);

        // Keep the USB tunnel alive while waiting for a phone.
        if cfg.flag("source.usb") && self.tick % 150 == 0 && app.server.phone.lock().unwrap().connected.is_none() {
            app.server.adb(false);
        }

        let virtual_on = cfg.flag("virtualCamera");
        if virtual_on != self.vmic.is_some() && self.tick % 300 == 0 {
            self.vmic = virtual_on.then(VirtualMic::create).flatten();
        }
        self.mixer.reconcile(cfg, self.vmic.as_ref());

        let channel = cfg.text("chat.channel").to_lowercase();
        if self.chat.as_ref().map_or("", |c| c.channel.as_str()) != channel {
            self.chat = (!channel.is_empty()).then(|| TwitchChat::start(&channel));
        }

        match (cfg.flag("devices.streamdeck"), &self.deck) {
            (true, None) => {
                let stop = Arc::new(AtomicBool::new(false));
                let names = app.scenes.lock().unwrap().0.iter().map(|s| s.name.clone()).collect();
                services::streamdeck(cfg.clone(), names, stop.clone());
                self.deck = Some(stop);
            }
            (false, Some(stop)) => {
                stop.store(true, Ordering::Relaxed);
                self.deck = None;
            }
            _ => {}
        }

        let auto = cfg.flag("general.autostart");
        if self.autostart != Some(auto) {
            self.autostart = Some(auto);
            if let Err(e) = crate::platform::set_autostart(auto) {
                app.notice(format!("autostart: {e:#}"));
            }
        }

        // Tell the phone about anything it shows or applies in hardware.
        let state: serde_json::Map<String, Value> = cfg
            .snapshot()
            .into_iter()
            .filter(|(k, _)| k.starts_with("phone.") || k.starts_with("image.") || ["muted", "live", "video.resolution", "video.fps", "video.codec", "audio.mic", "general.language", "general.theme"].contains(&k.as_str()))
            .collect();
        let state = json!({ "state": state });
        let connected = app.server.phone.lock().unwrap().connected.is_some();
        if !connected {
            self.sent_phone = Value::Null;
        } else if self.sent_phone != state {
            app.server.send(state.clone());
            self.sent_phone = state;
        }
    }

    fn folder(&self) -> std::path::PathBuf {
        self.app.cfg.text("rec.folder").into()
    }

    fn outputs(&mut self) {
        let app = self.app.clone();
        let cfg = &app.cfg;
        let (w, h) = size_of(cfg);
        let fps = fps_of(cfg);

        // Virtual camera
        match (cfg.flag("virtualCamera"), &self.vcam) {
            (true, None) if self.tick % 90 == 0 => {
                if vcam::ready() {
                    self.vcam = VirtualCam::open(w, h, fps).map_err(|e| app.notice(format!("virtual camera: {e:#}"))).ok();
                } else if self.tick == 0 {
                    // Say so once, at startup.
                    app.notice(vcam::SETUP_HINT);
                }
            }
            (false, Some(_)) => self.vcam = None,
            (true, Some(v)) if v.broken((w, h)) => self.vcam = None,
            _ => {}
        }

        // Recording
        let ext = cfg.text("rec.format").to_lowercase();
        if cfg.flag("record") && self.records.is_empty() {
            let base = stamp();
            let mut plan = vec![("program".to_string(), (w, h))];
            // A portrait programme needs no second, portrait copy.
            if cfg.flag("out.both") && w > h {
                plan.push(("portrait".into(), portrait_size(w, h)));
            }
            if cfg.flag("out.separate") {
                for c in self.live_sources() {
                    let (cw, ch) = c.size();
                    plan.push((c.name, (cw & !1, ch & !1)));
                }
            }
            for (name, (ow, oh)) in plan {
                let path = self.folder().join(format!("{base}_{name}.{ext}"));
                match Output::record(cfg, path, ow, oh, fps) {
                    Ok(o) => self.records.push((name, o)),
                    Err(e) => {
                        app.notice(format!("recording: {e:#}"));
                        cfg.set("record", json!(false));
                    }
                }
            }
        } else if !cfg.flag("record") && !self.records.is_empty() {
            self.records.clear();
            app.notice(format!("Saved to {}", self.folder().display()));
        }

        // Streaming
        if cfg.flag("live") && self.streams.is_empty() {
            let keys = load_json("stream.json");
            let get = |k: String| keys.get(&k).and_then(Value::as_str).unwrap_or("").trim().to_string();
            for (name, default) in DESTINATIONS.iter().filter(|(n, _)| cfg.flag(&format!("dest.{n}"))) {
                let server = Some(get(format!("{name}.url"))).filter(|s| !s.is_empty()).unwrap_or_else(|| default.to_string());
                let key = get(format!("{name}.key"));
                if !server.starts_with("rtmp") {
                    app.notice(format!("{name}: set the server URL in Settings, Stream"));
                    continue;
                }
                if key.is_empty() && !name.starts_with("Custom") {
                    app.notice(format!("{name}: set the stream key in Settings, Stream"));
                    continue;
                }
                let url = if key.is_empty() { server } else { format!("{}/{key}", server.trim_end_matches('/')) };
                // Vertical platforms get the portrait cut when both orientations are on.
                let portrait = cfg.flag("out.both") && *name == "Instagram";
                let (ow, oh) = if portrait { portrait_size(w, h) } else { (w, h) };
                match Output::stream(cfg, &url, ow, oh, fps) {
                    Ok(o) => self.streams.push((if portrait { "portrait".into() } else { name.to_string() }, o)),
                    Err(e) => app.notice(format!("{name}: {e:#}")),
                }
            }
            if self.streams.is_empty() {
                if app.view.lock().unwrap().notice.is_empty() {
                    app.notice("Choose a destination in the Live tab");
                }
                cfg.set("live", json!(false));
            }
        } else if !cfg.flag("live") && !self.streams.is_empty() {
            self.streams.clear();
        }
        self.streams.retain(|(name, o)| match o.error() {
            Some(e) => {
                app.notice(format!("{name}: {e}"));
                false
            }
            None => true,
        });
        if cfg.flag("live") && self.streams.is_empty() {
            cfg.set("live", json!(false));
        }
    }

    /// Every source currently delivering pictures, in priority order.
    fn live_sources(&self) -> Vec<Camera> {
        let cfg = &self.app.cfg;
        let fresh = |l: &Latest| l.lock().unwrap().as_ref().filter(|(_, t)| t.elapsed() < Duration::from_secs(2)).map(|(f, _)| f.clone());
        let mut out = Vec::new();
        {
            let p = self.app.server.phone.lock().unwrap();
            if cfg.flag(if p.usb { "source.usb" } else { "source.wifi" }) {
                for ((name, v), turn) in ["phone", "phone2"].iter().zip(&p.video).zip(p.rotation) {
                    if let Some(f) = fresh(v) {
                        out.push(Camera { name: name.to_string(), frame: f, turn });
                    }
                }
            }
        }
        for key in ["dslr", "webcam"] {
            if let Some(f) = self.sources.get(key).and_then(|s| fresh(&s.latest)) {
                out.push(Camera { name: key.into(), frame: f, turn: 0 });
            }
        }
        out
    }

    fn image(&mut self, path: &str) -> Option<Shared> {
        let frames = self.images.entry(path.to_string()).or_insert_with(|| load_image(path));
        let total: u32 = frames.iter().map(|f| f.1).sum();
        if total == 0 {
            return frames.first().map(|f| f.0.clone());
        }
        let mut at = (self.tick * 33 % total as u64) as u32;
        frames.iter().find(|f| {
            let hit = at < f.1;
            at = at.saturating_sub(f.1);
            hit
        })
        .map(|f| f.0.clone())
    }

    /// Add a block of text, `width` wide. It is drawn once into a picture of its own.
    #[allow(clippy::too_many_arguments)]
    fn text_op(&mut self, ops: &mut Vec<Op>, used: &mut HashMap<(String, i32, i32, u32), Shared>, text: &str, (x, y, width): (i32, i32, i32), size: f32, canvas_h: usize) {
        let width = width.max(1);
        // Tall enough for the lines the text has, wrapping included, but never more than the canvas.
        let longest = text.lines().map(|l| l.chars().count()).max().unwrap_or(1) as f32;
        let wraps = (longest * size * 0.6 / width as f32).ceil().max(1.0) * 2.0;
        let height = ((text.lines().count().max(1) as f32 * wraps * size * 1.3) as i32).clamp(1, canvas_h as i32);
        let key = (text.to_string(), width, height, size.to_bits());
        let pic = self.texts.get(&key).cloned().unwrap_or_else(|| {
            let mut f = Frame::new(width as usize, height as usize, [0; 4]);
            self.text.draw(&mut f, text, 0, 0, width, size);
            Arc::new(f)
        });
        used.insert(key, pic.clone());
        ops.push(draw(&pic, [x, y, width, height], View::default()));
    }

    /// Camera picture with the Image and Effects tabs applied.
    fn process(&mut self, camera: &Camera, w: usize, h: usize) -> (Picture, View) {
        let (src, phone) = (&camera.frame, camera.name.starts_with("phone"));
        let cfg = self.app.cfg.clone();
        let mut view = View {
            // The phone may have mirrored its picture before sending it.
            mirror: cfg.flag("image.mirror") && !(phone && self.app.server.phone.lock().unwrap().mirrored[0]),
            rotate: (cfg.num("image.rotate") as u16 + camera.turn) % 360,
            // The phone zooms optically/in-sensor itself.
            zoom: if phone { 1.0 } else { cfg.num("image.zoom") },
            ..View::default()
        };
        let bg = cfg.text("fx.background");
        let depth = cfg.num("fx.depth");
        let framing = cfg.flag("image.autoFraming");
        let (fill, spot, ar) = (cfg.num("fx.fill"), cfg.flag("fx.spotlight"), cfg.text("fx.ar"));
        let want_mask = bg != "Original" || depth > 0.0;
        let want_face = framing || fill > 0.0 || spot || ar == "Glasses";
        let grade = effects::Grade {
            exposure: if phone { 0.0 } else { cfg.num("image.exposure") },
            white_balance: cfg.num("image.whiteBalance"),
            saturation: cfg.num("image.saturation"),
            contrast: cfg.num("image.contrast"),
            low_light: cfg.flag("fx.lowLight"),
        };
        // Without effects the camera frame goes to the painter as it is.
        let plain = !want_mask && !want_face && grade.is_neutral() && cfg.num("fx.retouch") <= 0.0 && !["Warm film", "Sparkle"].contains(&ar.as_str());
        if plain {
            self.framing = (1.0, 0.5, 0.5);
            return (Picture::Cpu(src.clone()), view);
        }

        // Work at output resolution, without zoom or mirroring yet.
        let turned = view.rotate % 180 != 0;
        let (sw, sh) = if turned { (src.h, src.w) } else { (src.w, src.h) };
        let k = (w as f32 / sw as f32).max(h as f32 / sh as f32).min(1.0);
        let (pw, ph) = (((sw as f32 * k) as usize).max(2), ((sh as f32 * k) as usize).max(2));
        let cpu_only = cfg.text("video.compositor") == "CPU";
        let rotate = view.rotate;
        view.rotate = 0;
        let replacement = (want_mask && bg == "Replace").then(|| self.image(&cfg.text("fx.backgroundImage"))).flatten();
        let effects = Settings { bg, depth, grade, retouch: cfg.num("fx.retouch"), fill, spot, ar, want_mask, want_face, replacement };

        let gpu = self.painter.gpu(cpu_only);
        let on_gpu = gpu.and_then(|gpu| match self.effects_on_gpu(gpu, src, rotate, (pw, ph), &effects, cpu_only) {
            Ok(done) => Some(done),
            Err(e) => {
                self.painter.give_up(&e);
                self.gpu_fx = None;
                None
            }
        });
        let (pic, face) = on_gpu.unwrap_or_else(|| self.effects_on_cpu(src, rotate, (pw, ph), &effects, cpu_only));

        // Smoothly follow the face when auto framing.
        let target = match face.filter(|_| framing) {
            Some(f) => ((0.28 / f.w.max(0.05)).clamp(1.0, 2.2), f.cx, f.cy + 0.08),
            None => (1.0, 0.5, 0.5),
        };
        let e = |a: f32, b: f32| a + (b - a) * 0.08;
        self.framing = (e(self.framing.0, target.0), e(self.framing.1, target.1), e(self.framing.2, target.2));
        if framing {
            view.zoom *= self.framing.0;
            view.cx = self.framing.1;
            view.cy = self.framing.2;
        }
        (pic, view)
    }

    /// The person mask and face found so far, asking for new ones every other frame.
    fn analysis(&self, effects: &Settings, picture: impl FnOnce() -> Option<Shared>, cpu_only: bool) -> (Option<Arc<Vec<f32>>>, Option<Face>) {
        // The picture is large, so make it only when an effect will look at it.
        if self.tick % 2 == 0 && (effects.want_mask || effects.want_face) {
            if let Some(p) = picture() {
                self.analyzer.submit(p, effects.want_mask, effects.want_face, cpu_only);
            }
        }
        let a = self.analyzer.result.lock().unwrap().clone();
        (a.mask.filter(|_| effects.want_mask), a.face.filter(|_| effects.want_face))
    }

    fn effects_on_gpu(&mut self, gpu: Arc<Gpu>, src: &Shared, rotate: u16, (w, h): (usize, usize), e: &Settings, cpu_only: bool) -> anyhow::Result<(Picture, Option<Face>)> {
        if self.gpu_fx.is_none() {
            self.gpu_fx = Some(GpuFx::new(gpu.clone())?);
        }
        // The models look at 160 pixels or fewer, so a small copy is enough for them.
        let k = (480.0 / w.max(h) as f32).min(1.0);
        let small = (((w as f32 * k) as usize).max(2), ((h as f32 * k) as usize).max(2));
        let full = [0, 0, small.0 as i32, small.1 as i32];
        let view = View { rotate, ..View::default() };
        let (mask, face) = self.analysis(e, || gpu.paint(small.0, small.1, &[draw(src, full, view)]).ok().map(Arc::new), cpu_only);
        let background = mask.as_ref().and_then(|m| {
            let behind = match e.background() {
                Behind::Keep => return None,
                Behind::Blur(r) => gpufx::Behind::Blur(r),
                Behind::Picture(p) => gpufx::Behind::Picture(p),
                Behind::Green => gpufx::Behind::Green,
            };
            Some((&m[..], behind))
        });
        let job = gpufx::Job {
            src,
            rotate,
            size: (w, h),
            background,
            grade: &e.grade,
            retouch: e.retouch,
            face: face.map_or((0.5, 0.45), |f| (f.cx, f.cy)),
            fill: e.fill,
            spot: e.spot,
            warm: e.ar == "Warm film",
            tick: self.tick,
            shapes: effects::shapes(&e.ar, face, self.tick, w, h),
        };
        let tex = self.gpu_fx.as_mut().unwrap().apply(job)?;
        Ok((Picture::Gpu(tex), face))
    }

    fn effects_on_cpu(&mut self, src: &Shared, rotate: u16, (w, h): (usize, usize), e: &Settings, cpu_only: bool) -> (Picture, Option<Face>) {
        let mut pic = Frame::new(w, h, [0, 0, 0, 255]);
        pic.draw(src, [0, 0, w as i32, h as i32], View { rotate, ..View::default() }, 1.0);
        let (mask, face) = self.analysis(e, || Some(Arc::new(pic.clone())), cpu_only);
        if let Some(mask) = mask {
            let choice = match e.background() {
                Behind::Keep => Background::Keep,
                Behind::Blur(r) => Background::Blur(r),
                Behind::Picture(p) => Background::Replace(p),
                Behind::Green => Background::Remove,
            };
            effects::background(&mut pic, &mask, choice);
        }
        effects::grade(&mut pic, &e.grade);
        effects::retouch(&mut pic, e.retouch);
        effects::light(&mut pic, face, e.fill, e.spot);
        effects::ar(&mut pic, &e.ar, face, self.tick);
        (Picture::Cpu(Arc::new(pic)), face)
    }

    fn render(&mut self) {
        let app = self.app.clone();
        let cfg = app.cfg.clone();
        let (w, h) = size_of(&cfg);
        let scene_name = cfg.text("scene");
        if scene_name != self.last_scene {
            let kind = cfg.text("layout.transition");
            self.transition = (!self.last_scene.is_empty() && kind != "Cut" && !self.last_ops.is_empty()).then(|| {
                let cpu_only = cfg.text("video.compositor") == "CPU";
                (Arc::new(self.painter.paint(w, h, &self.last_ops, cpu_only)), Instant::now())
            });
            self.last_scene = scene_name.clone();
        }
        let mut layers: Vec<Layer> = {
            let s = app.scenes.lock().unwrap();
            s.0.iter().find(|s| s.name == scene_name).or(s.0.first()).map(|s| s.layers.clone()).unwrap_or_default()
        };
        let cameras = self.live_sources();
        // The layout switches apply to the current scene's cameras.
        let cam = |id, idx: &str, rect| Layer { id, kind: "camera".into(), value: idx.into(), rect, visible: true, grouped: false };
        if cfg.flag("layout.split") {
            layers.retain(|l| l.kind != "camera");
            // Side by side, or one above the other on a portrait picture.
            let (first, second) = if h > w { ([0.0, 0.0, 1.0, 0.5], [0.0, 0.5, 1.0, 0.5]) } else { ([0.0, 0.0, 0.5, 1.0], [0.5, 0.0, 0.5, 1.0]) };
            layers.insert(0, cam(0, "0", first));
            layers.insert(1, cam(0, "1", second));
        } else if cfg.flag("layout.pip") && cameras.len() > 1 {
            layers.push(cam(0, "1", [0.72, 0.04, 0.25, 0.25]));
        }

        let cpu_only = cfg.text("video.compositor") == "CPU";
        // With the GPU composing, it converts the decoder's pictures too. The variable
        // goes back to converting on the CPU, should a driver get the colours wrong.
        let gpu_colour = self.painter.gpu(cpu_only).is_some() && std::env::var_os("CAMERA_STUDIO_CPU_COLOR").is_none();
        crate::media::GPU_COLOUR.store(gpu_colour, std::sync::atomic::Ordering::Relaxed);
        let mut ops = Vec::new();
        let mut texts = HashMap::new();
        let mut processed: Option<(Picture, View)> = None;
        self.web.retain(|id, _| layers.iter().any(|l| l.id == *id));
        for l in layers.iter().filter(|l| l.visible) {
            let r = [
                (l.rect[0] * w as f32) as i32,
                (l.rect[1] * h as f32) as i32,
                (l.rect[2] * w as f32) as i32,
                (l.rect[3] * h as f32) as i32,
            ];
            let unit = w.min(h) as f32 / 720.0;
            match l.kind.as_str() {
                "camera" => {
                    let idx: usize = l.value.parse().unwrap_or(0);
                    let Some(camera) = cameras.get(idx) else { continue };
                    if idx == 0 {
                        if processed.is_none() {
                            processed = Some(self.process(camera, w, h));
                        }
                        let (pic, view) = processed.as_ref().unwrap();
                        ops.push(match pic {
                            Picture::Cpu(f) => draw(f, r, *view),
                            Picture::Gpu(t) => Op::Texture { tex: t.clone(), rect: r, view: *view },
                        });
                    } else {
                        ops.push(draw(&camera.frame, r, camera.view()));
                    }
                }
                "screen" => {
                    if let Some(f) = self.sources.get("screen").and_then(|s| s.latest.lock().unwrap().as_ref().map(|x| x.0.clone())) {
                        ops.push(draw(&f, r, View { cover: false, ..View::default() }));
                    }
                }
                "image" | "background" => {
                    if let Some(img) = self.image(&l.value) {
                        ops.push(draw(&img, r, View { cover: l.kind == "background", ..View::default() }));
                    }
                }
                "text" => self.text_op(&mut ops, &mut texts, &l.value, (r[0], r[1], r[2]), 56.0 * unit, h),
                "lowerthird" => {
                    ops.push(Op::Fill { rect: r, rgba: [20, 22, 24, 215] });
                    ops.push(Op::Fill { rect: [r[0], r[1], (8.0 * unit) as i32, r[3]], rgba: accent(&cfg.text("general.theme")) });
                    self.text_op(&mut ops, &mut texts, &l.value, (r[0] + (24.0 * unit) as i32, r[1] + (12.0 * unit) as i32, r[2]), 32.0 * unit, h);
                }
                "chat" => {
                    ops.push(Op::Fill { rect: r, rgba: [0, 0, 0, 140] });
                    let lines = self.chat.as_ref().map(|c| c.lines.lock().unwrap().iter().cloned().collect::<Vec<_>>().join("\n")).unwrap_or_default();
                    let text = if lines.is_empty() { "Chat" } else { &lines };
                    self.text_op(&mut ops, &mut texts, text, (r[0] + 8, r[1] + 8, r[2] - 16), 20.0 * unit, h);
                }
                "web" => {
                    let o = self.web.entry(l.id).or_insert_with(|| WebOverlay::start(&l.value, r[2].max(64) as usize, r[3].max(64) as usize));
                    let f = o.frame.lock().unwrap().clone();
                    if let Some(f) = f {
                        ops.push(draw(&f, r, View::default()));
                    }
                }
                _ => {}
            }
        }
        // Only the text that is still on screen stays cached.
        self.texts = texts;

        if let Some((old, at)) = &self.transition {
            let t = at.elapsed().as_secs_f32() / 0.35;
            let full = [0, 0, w as i32, h as i32];
            if t >= 1.0 || (old.w, old.h) != (w, h) {
                self.transition = None;
            } else if cfg.text("layout.transition") == "Slide" {
                ops.push(draw(old, [-(t * w as f32) as i32, 0, w as i32, h as i32], View::default()));
            } else {
                ops.push(Op::Draw { src: old.clone(), rect: full, view: View::default(), opacity: 1.0 - t });
            }
        }
        // The painter converts for the virtual camera while the picture is still on the GPU.
        let yuy2 = self.vcam.as_ref().is_some_and(VirtualCam::wants_yuy2);
        // Bringing the whole canvas back from the GPU is costly, so only when somebody reads it.
        let want = Want {
            full: !self.records.is_empty() || !self.streams.is_empty() || self.vcam.as_ref().is_some_and(|v| !v.wants_yuy2()),
            small: preview_size((w, h), app.watching()),
            yuy2,
        };
        // A window as large as the canvas, or larger, is shown the canvas itself.
        let want = match want.small {
            Some(s) if s == (w, h) => Want { full: true, small: None, ..want },
            _ => want,
        };
        // With nothing moving, the picture is painted once and then only sent again, a few
        // times a second, so that other programs keep seeing the virtual camera.
        let idle = cameras.is_empty()
            && !self.sources.contains_key("screen")
            && self.records.is_empty()
            && self.streams.is_empty()
            && self.transition.is_none();
        let changed = !idle || !self.still.as_ref().is_some_and(|s| s.matches(&ops, (w, h), (cpu_only, want)));
        self.last_ops = ops.clone();
        if changed {
            let done = self.painter.paint_out(w, h, &ops, cpu_only, want);
            let full = done.full.map(Arc::new);
            if let Some(f) = &full {
                self.canvas = f.clone();
            }
            if let Some(f) = done.small.map(Arc::new).or_else(|| full.clone()) {
                self.shown = f;
            }
            self.still = idle.then(|| Still { ops, size: (w, h), painter: (cpu_only, want), full: full.is_some(), yuv: done.yuy2.clone() });
            if let Some(v) = &mut self.vcam {
                v.send(full.as_ref(), done.yuy2);
            }
        } else if self.tick % u64::from(fps_of(&cfg) / 5).max(1) == 0 {
            if let (Some(v), Some(s)) = (&mut self.vcam, &self.still) {
                v.send(s.full.then_some(&self.canvas), s.yuv.clone());
            }
        }
        let portrait = self.records.iter().chain(&self.streams).any(|(n, _)| n == "portrait").then(|| {
            let (pw, ph) = portrait_size(w, h);
            Arc::new(self.painter.paint(pw, ph, &[draw(&self.canvas, [0, 0, pw as i32, ph as i32], View::default())], cpu_only))
        });
        for (name, o) in self.records.iter().chain(&self.streams) {
            match name.as_str() {
                "portrait" => portrait.iter().for_each(|p| o.video(p)),
                n => match cameras.iter().find(|c| c.name == n) {
                    Some(c) => {
                        let (ow, oh) = o.size;
                        o.video(&Arc::new(self.painter.paint(ow, oh, &[draw(&c.frame, [0, 0, ow as i32, oh as i32], c.view())], cpu_only)));
                    }
                    None => o.video(&self.canvas),
                },
            }
        }

        self.camera = cameras.first().map_or(0, |c| Arc::as_ptr(&c.frame) as usize);
        let composed = self.painter.label();
        let (connected, decoder, delay) = {
            let p = app.server.phone.lock().unwrap();
            (p.connected.clone(), p.decoder[0], p.latency.summary().filter(|_| p.connected.is_some()))
        };
        let live = !self.streams.is_empty();
        let mut state = if live { "Live" } else if self.records.is_empty() { "Ready" } else { "Recording" }.to_string();
        state = format!("{state}, {}p {} fps", w.min(h), fps_of(&cfg));
        if let Some(n) = connected {
            state = format!("{state} · {n}");
        }
        if let Some(d) = decoder {
            state = format!("{state} · decode: {d}");
        }
        state = format!("{state} · compose: {composed}");
        if let Some(d) = delay {
            state = format!("{state} · {d}");
            if self.mixer.held_ms() > 0 {
                state = format!("{state} · audio held {} ms", self.mixer.held_ms());
            }
        }
        let anything = !cameras.is_empty() || layers.iter().any(|l| l.visible && l.kind != "camera" && l.kind != "screen") || self.sources.contains_key("screen");
        let mut v = app.view.lock().unwrap();
        v.preview = anything.then(|| self.shown.clone());
        v.status = state;
        v.level = self.mixer.level;
        v.live = live;
    }
}

fn draw(src: &Shared, rect: [i32; 4], view: View) -> Op {
    Op::Draw { src: src.clone(), rect, view, opacity: 1.0 }
}

fn accent(theme: &str) -> [u8; 4] {
    match theme {
        "Midnight" => [110, 168, 254, 255],
        "Forest" => [123, 198, 126, 255],
        "Violet" => [179, 157, 255, 255],
        "Rose" => [244, 143, 177, 255],
        "Amber" => [242, 184, 75, 255],
        "Light" => [0, 105, 95, 255],
        "Neon" => [200, 245, 60, 255],
        _ => [77, 182, 172, 255],
    }
}

fn portrait_size(w: usize, h: usize) -> (usize, usize) {
    if h > w {
        return (w, h);
    }
    ((h * 9 / 16) & !1, h)
}
/// Still images and animated GIFs, with per-frame delays in milliseconds.
fn load_image(path: &str) -> Vec<(Shared, u32)> {
    use image::AnimationDecoder;
    let to = |i: image::RgbaImage| Arc::new(Frame { w: i.width() as usize, h: i.height() as usize, data: i.into_raw().into() });
    if path.to_lowercase().ends_with(".gif") {
        if let Ok(file) = std::fs::File::open(path) {
            if let Ok(dec) = image::codecs::gif::GifDecoder::new(std::io::BufReader::new(file)) {
                return dec
                    .into_frames()
                    .take(300)
                    .flatten()
                    .map(|f| {
                        let (n, d) = f.delay().numer_denom_ms();
                        (to(f.into_buffer()), (n / d.max(1)).max(20))
                    })
                    .collect();
            }
        }
    }
    image::open(path).map(|i| vec![(to(i.to_rgba8()), 0)]).unwrap_or_default()
}

pub fn save_stream_field(k: &str, v: &str) {
    let mut m = load_json("stream.json");
    m.insert(k.into(), v.into());
    save_json("stream.json", &m);
}


#[cfg(test)]
mod pacing_tests {
    use super::*;

    #[test]
    fn composing_settles_behind_the_arriving_pictures() {
        let period = Duration::from_secs_f64(1.0 / 60.0);
        let phone = period.mul_f64(1.0005); // the two clocks never agree exactly
        let start = Instant::now();
        // Start in the worst place: right on top of the arrivals.
        let mut next = start;
        for i in 0..600u32 {
            let jitter = Duration::from_micros(u64::from(i * 7919 % 2000));
            let arrival = start + phone * i + jitter;
            next = paced_tick(next + period, arrival, period);
            if i > 300 {
                let after = next.duration_since(arrival).as_secs_f64() / period.as_secs_f64();
                assert!((after.rem_euclid(1.0) - 0.4).abs() < 0.2, "{i}: {after}");
            }
        }
    }
}
