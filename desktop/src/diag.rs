//! `--doctor` checks the computer, `--bench` times every stage a picture goes through.
use crate::compose::{paint_cpu, Op};
use crate::config::Config;
use crate::effects::{self, Background};
use crate::frame::{Frame, Shared, View};
use crate::gpu::Gpu;
use crate::gpufx::{self, Effects};
use crate::media;
use gstreamer as gst;
use gstreamer::prelude::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

const SIZES: [(&str, usize, usize); 3] = [("720p", 1280, 720), ("1080p", 1920, 1080), ("4K", 3840, 2160)];

#[derive(Default)]
pub struct Report(pub String);

impl Report {
    fn line(&mut self, s: impl AsRef<str>) {
        println!("{}", s.as_ref());
        self.0 += s.as_ref();
        self.0.push('\n');
    }
    fn title(&mut self, s: &str) {
        self.line(format!("\n== {s}"));
    }
    fn check(&mut self, ok: bool, what: impl AsRef<str>) {
        self.line(format!("{} {}", if ok { "[ok]  " } else { "[FAIL]" }, what.as_ref()));
    }
}

fn run(program: &str, args: &[&str]) -> Option<String> {
    let out = crate::platform::command(program).args(args).output().ok()?;
    Some(format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)).trim().to_string())
}

pub fn doctor(r: &mut Report, cfg: &Config) {
    r.title("System");
    r.line(format!("Camera Studio {}", env!("CARGO_PKG_VERSION")));
    let os = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let os = os.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).unwrap_or(std::env::consts::OS).trim_matches('"').to_string();
    r.line(format!("{os}, {} processor threads", std::thread::available_parallelism().map_or(0, |n| n.get())));
    r.line(gst::version_string());
    match Gpu::shared() {
        Ok(g) => r.check(true, format!("GPU: {}", g.name)),
        Err(e) => r.check(false, format!("GPU: {e:#} (everything runs on the processor)")),
    }
    let settings = ["video.resolution", "video.fps", "video.codec", "video.decoder", "video.compositor"].map(|k| format!("{k}={}", cfg.text(k)));
    r.line(format!("settings: {}", settings.join(", ")));

    r.title("Video decoders and encoders");
    for name in ["vah264dec", "vah265dec", "nvh264dec", "nvh265dec", "avdec_h264", "avdec_h265", "vah264enc", "nvh264enc", "x264enc", "x265enc"] {
        r.line(format!("{} {name}", if gst::ElementFactory::find(name).is_some() { "found  " } else { "missing" }));
    }

    r.title("Models");
    for name in ["u2netp.onnx", "face_detection_short_range.tflite"] {
        r.check(effects::model_path(name).exists(), name);
    }

    r.title("Phone connection");
    match run(&crate::platform::adb_program().to_string_lossy(), &["devices"]) {
        Some(out) => r.line(format!("adb:\n{out}")),
        None => r.check(false, "adb not found (needed for the cable)"),
    }
    let free = std::net::TcpListener::bind(("0.0.0.0", crate::server::PORT)).is_ok();
    r.line(format!("port {}: {}", crate::server::PORT, if free { "free" } else { "in use (is the app running?)" }));

    virtual_camera(r);
}

#[cfg(windows)]
fn virtual_camera(r: &mut Report) {
    r.title("Virtual camera");
    r.check(crate::vcam::ready(), "DirectShow filter registered");
}

/// Sends a few pictures through the same pipeline the app uses.
#[cfg(not(windows))]
fn virtual_camera(r: &mut Report) {
    r.title("Virtual camera");
    r.check(std::path::Path::new("/sys/module/v4l2loopback").exists(), "v4l2loopback module loaded");
    let mut found = None;
    for e in std::fs::read_dir("/sys/class/video4linux").into_iter().flatten().flatten() {
        let name = std::fs::read_to_string(e.path().join("name")).unwrap_or_default();
        let dev = format!("/dev/{}", e.file_name().to_string_lossy());
        r.line(format!("{dev}: {}", name.trim()));
        if name.contains("Camera Studio") {
            found = Some(dev);
        }
    }
    if let Some(state) = run("mokutil", &["--sb-state"]) {
        r.line(state);
    }
    let Some(dev) = found else {
        return r.check(false, "no \"Camera Studio\" device");
    };
    let sent = crate::output::Output::virtual_camera(&dev, 1280, 720, 30, false).and_then(|out| {
        let frame = Arc::new(Frame::new(1280, 720, [40, 90, 160, 255]));
        for _ in 0..30 {
            out.video(&frame);
            std::thread::sleep(Duration::from_millis(33));
        }
        match out.error() {
            Some(e) => Err(anyhow::anyhow!(e)),
            None => Ok(()),
        }
    });
    match sent {
        Ok(()) => r.check(true, format!("sent 30 pictures to {dev}")),
        Err(e) => r.check(false, format!("sending to {dev}: {e:#} (close the app and try again)")),
    }
}

fn picture(w: usize, h: usize) -> Shared {
    let data: Vec<u8> = (0..w * h).flat_map(|i| [(i % 251) as u8, (i / w % 241) as u8, (i % 97) as u8, 255]).collect();
    Arc::new(Frame { w, h, data: data.into() })
}

/// Average milliseconds of `f`, after one warm-up run.
fn time(mut f: impl FnMut()) -> f32 {
    f();
    let start = Instant::now();
    let mut n = 0;
    while n < 5 || (start.elapsed() < Duration::from_millis(700) && n < 200) {
        f();
        n += 1;
    }
    start.elapsed().as_secs_f32() * 1000.0 / n as f32
}

fn verdict(ms: f32) -> String {
    let fits = if ms < 14.0 { "enough for 60 fps" } else if ms < 30.0 { "enough for 30 fps only" } else { "TOO SLOW" };
    format!("{ms:6.1} ms  {fits}")
}

pub fn bench(r: &mut Report) {
    let gpu = Gpu::shared().ok();
    r.title("Composing one picture (time per frame, including read back)");
    for (name, w, h) in SIZES {
        let ops = [Op::Draw { src: picture(w, h), rect: [0, 0, w as i32, h as i32], view: View::default(), opacity: 1.0 }];
        r.line(format!("{name:6} CPU {}", verdict(time(|| drop(paint_cpu(w, h, &ops))))));
        if let Some(g) = &gpu {
            r.line(format!("{name:6} GPU {}", verdict(time(|| drop(g.paint(w, h, &ops))))));
        }
    }

    r.title("Background blur");
    let mask: Vec<f32> = (0..gpufx::MASK * gpufx::MASK).map(|i| if i % gpufx::MASK > 60 { 1.0 } else { 0.0 }).collect();
    let neutral = effects::Grade { exposure: 0.0, white_balance: 0.0, saturation: 0.0, contrast: 0.0, low_light: false };
    for (name, w, h) in SIZES {
        let src = picture(w, h);
        r.line(format!("{name:6} CPU {}", verdict(time(|| effects::background(&mut (*src).clone(), &mask, Background::Blur(5))))));
        let Some(g) = &gpu else { continue };
        let Ok(mut fx) = Effects::new(g.clone()) else { continue };
        let ms = time(|| {
            let job = gpufx::Job {
                src: &src,
                rotate: 0,
                size: (w, h),
                background: Some((&mask[..], gpufx::Behind::Blur(5))),
                grade: &neutral,
                retouch: 0.0,
                face: (0.5, 0.5),
                fill: 0.0,
                spot: false,
                warm: false,
                tick: 0,
                shapes: Vec::new(),
            };
            if let Ok(t) = fx.apply(job) {
                drop(g.paint(w, h, &[Op::texture(&t, [0, 0, w as i32, h as i32])]));
            }
        });
        r.line(format!("{name:6} GPU {}", verdict(ms)));
    }

    r.title("Models (run beside the video, they do not limit the frame rate)");
    for line in effects::bench_models(&picture(640, 360)) {
        r.line(line);
    }

    r.title("Colour conversion for the virtual camera (processor)");
    for (name, w, h) in SIZES {
        let run = |convert: &str| {
            let d = format!("videotestsrc num-buffers=120 pattern=black ! video/x-raw,format=RGBA,width={w},height={h} {convert} ! fakesink");
            let start = Instant::now();
            to_end(&d).map(|()| start.elapsed().as_secs_f32() * 1000.0 / 120.0)
        };
        match (run(""), run("! videoconvert n-threads=4 ! video/x-raw,format=YUY2")) {
            (Some(base), Some(all)) => r.line(format!("{name:6} {}", verdict((all - base).max(0.0)))),
            _ => r.line(format!("{name:6} could not run")),
        }
    }

    for (name, w, h) in &SIZES[1..] {
        for hevc in [false, true] {
            let codec = if hevc { "HEVC" } else { "H.264" };
            r.title(&format!("Decoding {name} {codec} (delay is measured at 60 fps)"));
            let Some(stream) = sample(hevc, *w, *h) else {
                r.line(format!("no encoder here to make a test stream ({})", if hevc { "x265enc" } else { "x264enc" }));
                continue;
            };
            for (label, chain) in media::decoder_chains(hevc) {
                match (decode(hevc, &chain, &stream, None), decode(hevc, &chain, &stream, Some(Duration::from_micros(16_667)))) {
                    (Some(fast), Some(paced)) => r.line(format!(
                        "{label:24} {:4.0} fps max | delay {:5.1} ms avg {:5.1} max | {}/{} pictures",
                        fast.fps,
                        paced.delay,
                        paced.worst,
                        paced.pictures,
                        stream.len()
                    )),
                    _ => r.line(format!("{label:24} does not work")),
                }
            }
        }
    }
}

/// Run a finite pipeline until it ends.
fn to_end(desc: &str) -> Option<()> {
    let p = media::Pipe::launch(desc).ok()?;
    p.play().ok()?;
    let msg = p.p.bus()?.timed_pop_filtered(gst::ClockTime::from_seconds(30), &[gst::MessageType::Eos, gst::MessageType::Error])?;
    matches!(msg.view(), gst::MessageView::Eos(_)).then_some(())
}

/// Two seconds of moving test video, one access unit per entry.
fn sample(hevc: bool, w: usize, h: usize) -> Option<Vec<Vec<u8>>> {
    let kbps = if h > 1080 { 60_000 } else { 30_000 };
    let (enc, caps) = if hevc {
        (format!("x265enc bitrate={kbps} speed-preset=ultrafast tune=zerolatency key-int-max=60"), "video/x-h265")
    } else {
        (format!("x264enc bitrate={kbps} speed-preset=ultrafast tune=zerolatency key-int-max=60"), "video/x-h264")
    };
    let pipe = media::Pipe::launch(&format!(
        "videotestsrc num-buffers=120 horizontal-speed=8 ! video/x-raw,format=I420,width={w},height={h},framerate=60/1 ! {enc} ! {caps},stream-format=byte-stream,alignment=au ! appsink name=out sync=false"
    ))
    .ok()?;
    let sink = pipe.sink("out").ok()?;
    pipe.play().ok()?;
    let mut units = Vec::new();
    while let Some(s) = sink.try_pull_sample(gst::ClockTime::from_seconds(20)) {
        units.push(s.buffer()?.map_readable().ok()?.to_vec());
    }
    (units.len() > 60).then_some(units)
}

struct Decoded {
    fps: f32,
    delay: f32,
    worst: f32,
    pictures: usize,
}

/// Feed the stream through one decoder, either as fast as it takes it or one unit per `pace`.
fn decode(hevc: bool, chain: &str, stream: &[Vec<u8>], pace: Option<Duration>) -> Option<Decoded> {
    let (caps, parse) = if hevc { ("video/x-h265", "h265parse") } else { ("video/x-h264", "h264parse") };
    let pipe = media::Pipe::launch(&format!(
        "appsrc name=in is-live=true format=time do-timestamp=true max-bytes=0 caps={caps},stream-format=byte-stream,alignment=au ! {parse} ! {chain} ! video/x-raw,format=RGBA ! appsink name=out sync=false"
    ))
    .ok()?;
    let (src, sink) = (pipe.src("in").ok()?, pipe.sink("out").ok()?);
    let arrivals = Arc::new(std::sync::Mutex::new(Vec::new()));
    let a = arrivals.clone();
    sink.set_callbacks(
        gstreamer_app::AppSinkCallbacks::builder()
            .new_sample(move |s| {
                s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                a.lock().unwrap().push(Instant::now());
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    pipe.play().ok()?;
    let start = Instant::now();
    let mut sent = Vec::new();
    for (i, unit) in stream.iter().enumerate() {
        if let Some(pace) = pace {
            std::thread::sleep((start + pace * i as u32).saturating_duration_since(Instant::now()));
        }
        sent.push(Instant::now());
        src.push_buffer(gst::Buffer::from_slice(unit.clone())).ok()?;
    }
    src.end_of_stream().ok()?;
    let msg = pipe.p.bus()?.timed_pop_filtered(gst::ClockTime::from_seconds(30), &[gst::MessageType::Eos, gst::MessageType::Error])?;
    if !matches!(msg.view(), gst::MessageView::Eos(_)) {
        return None;
    }
    let arrivals = arrivals.lock().unwrap();
    let last = *arrivals.last()?;
    // No frame reordering in the stream, so the n-th picture belongs to the n-th unit.
    // The first ones are left out, as they include start-up.
    let delays: Vec<f32> = sent.iter().zip(arrivals.iter()).skip(10).map(|(s, a)| a.duration_since(*s).as_secs_f32() * 1000.0).collect();
    Some(Decoded {
        fps: arrivals.len() as f32 / last.duration_since(start).as_secs_f32(),
        delay: delays.iter().sum::<f32>() / delays.len().max(1) as f32,
        worst: delays.iter().fold(0.0, |a, &b| a.max(b)),
        pictures: arrivals.len(),
    })
}
