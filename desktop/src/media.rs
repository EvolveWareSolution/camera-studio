//! Every capture path ends in an appsink that keeps only the latest RGBA frame.
use crate::frame::{Frame, Pixels, Shared};
use crate::yuv::Yuv;
use anyhow::{anyhow, Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use std::process::Child;
#[cfg(not(windows))]
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub type Latest = Arc<Mutex<Option<(Shared, Instant)>>>;

/// A pipeline that is stopped when dropped.
pub struct Pipe {
    pub p: gst::Pipeline,
    child: Option<Child>,
}
impl Pipe {
    pub fn launch(desc: &str) -> Result<Pipe> {
        let p = gst::parse::launch(desc).with_context(|| format!("pipeline: {desc}"))?;
        let p = p.downcast::<gst::Pipeline>().map_err(|_| anyhow!("not a pipeline"))?;
        Ok(Pipe { p, child: None })
    }
    pub fn play(&self) -> Result<()> {
        self.p.set_state(gst::State::Playing)?;
        Ok(())
    }
    pub fn src(&self, name: &str) -> Result<gst_app::AppSrc> {
        self.p.by_name(name).and_then(|e| e.downcast().ok()).ok_or_else(|| anyhow!("no appsrc {name}"))
    }
    pub fn sink(&self, name: &str) -> Result<gst_app::AppSink> {
        self.p.by_name(name).and_then(|e| e.downcast().ok()).ok_or_else(|| anyhow!("no appsink {name}"))
    }
    /// The first error posted on the bus, if any.
    pub fn error(&self) -> Option<String> {
        let msg = self.p.bus()?.pop_filtered(&[gst::MessageType::Error])?;
        match msg.view() {
            gst::MessageView::Error(e) => Some(e.error().to_string()),
            _ => None,
        }
    }
    /// Send EOS and wait, so that container files are finalised.
    pub fn finish(&self) {
        self.p.send_event(gst::event::Eos::new());
        if let Some(bus) = self.p.bus() {
            bus.timed_pop_filtered(gst::ClockTime::from_seconds(5), &[gst::MessageType::Eos, gst::MessageType::Error]);
        }
    }
}
impl Drop for Pipe {
    fn drop(&mut self) {
        let _ = self.p.set_state(gst::State::Null);
        if let Some(c) = &mut self.child {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

const RGBA_APPSINK: &str = "video/x-raw,format=RGBA ! appsink name=out sync=false max-buffers=1 drop=true";
/// The decoder's own format, for a compositor that converts it on the GPU.
const YUV_APPSINK: &str = "video/x-raw,format=(string){NV12,I420} ! appsink name=out sync=false max-buffers=1 drop=true";
/// Set by the engine while it composes on the GPU.
pub static GPU_COLOUR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const RGBA_SINK: &str = "videoconvert n-threads=4 ! video/x-raw,format=RGBA ! appsink name=out sync=false max-buffers=1 drop=true";

/// `meter`: the phone video decoder counts its pictures.
fn collect(pipe: &Pipe, latest: Latest, meter: bool) -> Result<()> {
    // Only the phone's decoder is fed through an appsrc and timed.
    let timed = pipe.src("in").is_ok();
    pipe.sink("out")?.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |s| {
                let sample = s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let st = sample.caps().and_then(|c| c.structure(0)).ok_or(gst::FlowError::Error)?;
                let (w, h) = (st.get::<i32>("width").unwrap_or(0) as usize, st.get::<i32>("height").unwrap_or(0) as usize);
                let buf = sample.buffer().ok_or(gst::FlowError::Error)?;
                let format = st.get::<&str>("format").unwrap_or("RGBA");
                if w > 0 && h > 0 && (format != "RGBA" || buf.size() >= w * h * 4) {
                    // The input was stamped with the running time when it was pushed.
                    if let (true, Some(clock), Some(base), Some(pts)) = (timed, s.clock(), s.base_time(), buf.pts()) {
                        if let Some(took) = clock.time().checked_sub(base).and_then(|t| t.checked_sub(pts)) {
                            crate::latency::DECODE_US.store(took.useconds().min(10_000_000) as u32, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                    // Exactly one tightly packed picture: keep GStreamer's buffer, no copy.
                    let map = sample.buffer_owned().ok_or(gst::FlowError::Error)?.into_mapped_buffer_readable().map_err(|_| gst::FlowError::Error)?;
                    let data = if format != "RGBA" {
                        let colour = st.get::<&str>("colorimetry").ok();
                        Pixels::Yuv(Arc::new(Yuv::new(format, w, h, colour, map).ok_or(gst::FlowError::Error)?))
                    } else if map.size() == w * h * 4 {
                        Pixels::Buffer(Arc::new(map))
                    } else {
                        map[..w * h * 4].to_vec().into()
                    };
                    let f = Frame { w, h, data };
                    *latest.lock().unwrap() = Some((Arc::new(f), Instant::now()));
                    if meter {
                        crate::stats::DECODED.add(0);
                    }
                }
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    Ok(())
}

/// One way of turning the phone's stream into RGBA frames.
struct Candidate {
    label: &'static str,
    chain: String,
}

fn has(element: &str) -> bool {
    gst::ElementFactory::find(element).is_some()
}

/// What this computer can try, best first. The CPU decoder is always last.
///
/// Each GPU decoder is tried twice: with colour conversion on the GPU as well, then
/// with conversion on the CPU for drivers that cannot produce RGBA.
///
/// With `yuv` nothing is converted here: each decoder hands over its own format.
fn candidates(hevc: bool, cpu_only: bool, yuv: bool) -> Vec<Candidate> {
    let c = if hevc { "h265" } else { "h264" };
    let cpu_colour = "video/x-raw ! videoconvert n-threads=4";
    let mut list = Vec::new();
    let mut add = |label, needs: &[&str], chain: String| {
        if !cpu_only && needs.iter().all(|e| has(e)) {
            list.push(Candidate { label, chain });
        }
    };
    // videoconvert passes NV12 and I420 through untouched; it only steps in for other formats.
    if yuv {
        let system = "video/x-raw ! videoconvert n-threads=4";
        #[cfg(not(windows))]
        let (first, download, name) = (format!("va{c}dec"), "", "VA-API");
        #[cfg(windows)]
        let (first, download, name) = (format!("d3d11{c}dec"), " ! d3d11download", "Direct3D 11");
        add(name, &[&first], format!("{first}{download} ! {system}"));
        let nv = format!("nv{c}dec");
        add("NVDEC", &[&nv], format!("{nv} ! {system}"));
        list.push(Candidate { label: "CPU", chain: format!("avdec_{c} max-threads=2 ! videoconvert n-threads=4") });
        return list;
    }
    #[cfg(not(windows))]
    {
        let va = format!("va{c}dec");
        add("VA-API", &[&va, "vapostproc"], format!("{va} ! vapostproc"));
        add("VA-API, CPU colour", &[&va], format!("{va} ! {cpu_colour}"));
    }
    #[cfg(windows)]
    {
        let dx = format!("d3d11{c}dec");
        add(
            "Direct3D 11",
            &[&dx, "d3d11convert", "d3d11download"],
            format!("{dx} ! d3d11convert ! video/x-raw(memory:D3D11Memory),format=RGBA ! d3d11download"),
        );
        add("Direct3D 11, CPU colour", &[&dx, "d3d11download"], format!("{dx} ! d3d11download ! {cpu_colour}"));
    }
    let nv = format!("nv{c}dec");
    add(
        "NVDEC",
        &[&nv, "cudaconvert", "cudadownload"],
        format!("{nv} ! cudaconvert ! video/x-raw(memory:CUDAMemory),format=RGBA ! cudadownload"),
    );
    add("NVDEC, CPU colour", &[&nv], format!("{nv} ! {cpu_colour}"));
    list.push(Candidate { label: "CPU", chain: format!("avdec_{c} max-threads=2 ! videoconvert n-threads=4") });
    list
}

/// Every decoder this computer can try, for `--bench`.
pub fn decoder_chains(hevc: bool) -> Vec<(&'static str, String)> {
    candidates(hevc, false, false).into_iter().map(|c| (c.label, c.chain)).collect()
}

/// True for an access unit a fresh decoder can start from (it carries the parameter sets).
fn starts_stream(hevc: bool, data: &[u8]) -> bool {
    data[..data.len().min(512)].windows(4).any(|w| {
        w[..3] == [0, 0, 1] && if hevc { matches!(w[3] >> 1 & 0x3f, 32 | 33) } else { w[3] & 0x1f == 7 }
    })
}

/// How long a decoder may take input without giving a picture before it counts as broken.
const STALL: Duration = Duration::from_secs(3);
const STALL_PACKETS: u32 = 30;
/// Falling behind this often within `SLOW_WINDOW` means the decoder is too slow.
const SLOW_TIMES: u32 = 3;
const SLOW_WINDOW: Duration = Duration::from_secs(15);
/// A new decoder is not judged while it starts up.
const WARM_UP: Duration = Duration::from_secs(3);

/// The decoder to use after `at` proved too slow: the next one not measured yet,
/// otherwise the fastest one measured.
fn faster(rates: &[Option<f32>], at: usize) -> usize {
    (at + 1..rates.len()).find(|&i| rates[i].is_none()).unwrap_or_else(|| {
        (0..rates.len()).filter(|&i| rates[i].is_some()).max_by(|&a, &b| rates[a].unwrap_or(0.0).total_cmp(&rates[b].unwrap_or(0.0))).unwrap_or(at)
    })
}

/// Decoder for the H.264 / HEVC Annex-B stream from the phone. A GPU decoder that
/// fails to start, reports an error or stays silent is replaced by the next one.
pub struct Decoder {
    pub hevc: bool,
    pub cpu_only: bool,
    /// Pictures are handed over unconverted.
    pub yuv: bool,
    list: Vec<Candidate>,
    at: usize,
    pipe: Pipe,
    src: gst_app::AppSrc,
    latest: Latest,
    seen: Option<Instant>,
    unanswered: u32,
    since: Instant,
    wait_start: bool,
    /// The decoder fell behind; input is skipped up to the next key frame.
    behind: bool,
    /// Pictures per second each decoder managed while it could not keep up.
    rates: Vec<Option<f32>>,
    started: Instant,
    /// Start of the current window, times fallen behind and pictures decoded in it.
    window: (Instant, u32, u32),
}

impl Decoder {
    pub fn new(hevc: bool, cpu_only: bool, yuv: bool, latest: Latest) -> Result<Decoder> {
        Decoder::with(hevc, cpu_only, yuv, candidates(hevc, cpu_only, yuv), latest)
    }

    fn with(hevc: bool, cpu_only: bool, yuv: bool, list: Vec<Candidate>, latest: Latest) -> Result<Decoder> {
        let (at, pipe, src) = open(hevc, yuv, &list, 0, &latest)?;
        let seen = latest.lock().unwrap().as_ref().map(|f| f.1);
        let rates = vec![None; list.len()];
        Ok(Decoder { hevc, cpu_only, yuv, list, at, pipe, src, latest, seen, unanswered: 0, since: Instant::now(), wait_start: true, behind: false, rates, started: Instant::now(), window: (Instant::now(), 0, 0) })
    }

    /// Name of the decoder in use, for the status line.
    pub fn label(&self) -> &'static str {
        self.list[self.at].label
    }

    pub fn push(&mut self, data: &[u8]) -> Result<()> {
        let newest = self.latest.lock().unwrap().as_ref().map(|f| f.1);
        if newest != self.seen {
            (self.seen, self.unanswered, self.since) = (newest, 0, Instant::now());
            self.window.2 += 1;
        }
        let error = self.pipe.error();
        let stalled = self.unanswered >= STALL_PACKETS && self.since.elapsed() >= STALL;
        let last = self.at + 1 == self.list.len();
        // The last decoder has no replacement; it is only restarted after an error.
        if error.is_some() || (stalled && !last) {
            let reason = error.unwrap_or_else(|| "no picture".into());
            eprintln!("video decoder {} failed: {reason}", self.label());
            let next = if last { self.at } else { self.at + 1 };
            // A broken decoder must never be picked again for its speed.
            self.rates[self.at] = if last { None } else { Some(-1.0) };
            self.switch(next)?;
        }
        if self.wait_start {
            if !starts_stream(self.hevc, data) {
                return Ok(());
            }
            (self.wait_start, self.since) = (false, Instant::now());
        }
        // A full queue would drop single pictures, and those after them would look broken.
        let full = self.src.property::<u64>("current-level-buffers") >= 12;
        if full && !self.behind && self.started.elapsed() >= WARM_UP {
            self.fell_behind()?;
            if self.wait_start {
                return Ok(());
            }
        }
        self.behind |= full;
        if self.behind && starts_stream(self.hevc, data) {
            self.behind = false;
        }
        if self.behind {
            crate::stats::SKIPPED.add(0);
        } else {
            let _ = self.src.push_buffer(gst::Buffer::from_slice(data.to_vec()));
        }
        // Skipped input counts too, so that a stuck decoder is still replaced.
        self.unanswered += 1;
        Ok(())
    }

    fn switch(&mut self, to: usize) -> Result<()> {
        (self.at, self.pipe, self.src) = open(self.hevc, self.yuv, &self.list, to, &self.latest)?;
        (self.unanswered, self.since, self.wait_start, self.behind) = (0, Instant::now(), true, false);
        (self.started, self.window) = (Instant::now(), (Instant::now(), 0, 0));
        Ok(())
    }

    fn fell_behind(&mut self) -> Result<()> {
        if self.window.1 == 0 || self.window.0.elapsed() > SLOW_WINDOW {
            self.window = (Instant::now(), 0, 0);
        }
        self.window.1 += 1;
        if self.window.1 < SLOW_TIMES {
            return Ok(());
        }
        let rate = self.window.2 as f32 / self.window.0.elapsed().as_secs_f32().max(0.001);
        self.rates[self.at] = Some(rate);
        let next = faster(&self.rates, self.at);
        if next != self.at {
            eprintln!("video decoder {} is too slow ({rate:.0} pictures a second)", self.label());
            self.switch(next)?;
        } else {
            self.window = (Instant::now(), 0, 0);
        }
        Ok(())
    }
}

/// Start the first candidate from `from` on that can be launched.
fn open(hevc: bool, yuv: bool, list: &[Candidate], from: usize, latest: &Latest) -> Result<(usize, Pipe, gst_app::AppSrc)> {
    let (caps, parse) = if hevc { ("video/x-h265", "h265parse") } else { ("video/x-h264", "h264parse") };
    let mut failure = anyhow!("no video decoder");
    for (i, c) in list.iter().enumerate().skip(from) {
        let start = || -> Result<(Pipe, gst_app::AppSrc)> {
            let pipe = Pipe::launch(&format!(
                "appsrc name=in is-live=true format=time do-timestamp=true max-buffers=15 max-bytes=0 leaky-type=downstream caps={caps},stream-format=byte-stream,alignment=au ! {parse} ! {} ! {}",
                c.chain,
                if yuv { YUV_APPSINK } else { RGBA_APPSINK }
            ))?;
            collect(&pipe, latest.clone(), true)?;
            let src = pipe.src("in")?;
            pipe.play()?;
            Ok((pipe, src))
        };
        match start() {
            Ok((pipe, src)) => {
                eprintln!("video decoder: {}{}", c.label, if yuv { ", colour on the GPU" } else { "" });
                return Ok((i, pipe, src));
            }
            Err(e) => {
                eprintln!("video decoder {} did not start: {e:#}", c.label);
                failure = e;
            }
        }
    }
    Err(failure)
}

/// Keeps the Wayland portal session's file descriptor open.
#[cfg(not(windows))]
pub type ScreenHandle = Option<std::os::fd::OwnedFd>;
#[cfg(windows)]
pub type ScreenHandle = ();

/// First real webcam: a capture node that is not our own loopback device.
#[cfg(not(windows))]
fn find_webcam() -> Option<String> {
    let mut nodes: Vec<_> = std::fs::read_dir("/sys/class/video4linux").ok()?.flatten().map(|e| e.file_name()).collect();
    nodes.sort();
    nodes.into_iter().find_map(|n| {
        let dir = std::path::Path::new("/sys/class/video4linux").join(&n);
        let name = std::fs::read_to_string(dir.join("name")).unwrap_or_default();
        // index 0 is the capture node; later ones carry metadata.
        let index = std::fs::read_to_string(dir.join("index")).unwrap_or_default();
        (!name.contains("Camera Studio") && index.trim() == "0").then(|| format!("/dev/{}", n.to_string_lossy()))
    })
}

pub fn webcam(latest: Latest) -> Result<Pipe> {
    #[cfg(not(windows))]
    let source = format!("v4l2src device={}", find_webcam().context("no webcam found")?);
    // Media Foundation does not list DirectShow filters, so our own virtual camera is never picked.
    #[cfg(windows)]
    let source = "mfvideosrc".to_string();
    let pipe = Pipe::launch(&format!("{source} ! decodebin ! {RGBA_SINK}"))?;
    collect(&pipe, latest, false)?;
    pipe.play()?;
    Ok(pipe)
}

#[cfg(windows)]
pub fn dslr(_latest: Latest) -> Result<Pipe> {
    anyhow::bail!("on Windows use an HDMI capture card or the camera maker's webcam tool, then turn on Webcam")
}

/// Mirrorless / DSLR over PTP (USB) using libgphoto2's live view.
#[cfg(not(windows))]
pub fn dslr(latest: Latest) -> Result<Pipe> {
    let mut child = Command::new("gphoto2")
        .args(["--stdout", "--capture-movie"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("gphoto2 is not installed")?;
    let fd = std::os::fd::AsRawFd::as_raw_fd(child.stdout.as_ref().unwrap());
    let mut pipe = match Pipe::launch(&format!("fdsrc fd={fd} ! jpegparse ! jpegdec ! {RGBA_SINK}")) {
        Ok(p) => p,
        Err(e) => {
            let _ = child.kill();
            return Err(e);
        }
    };
    pipe.child = Some(child);
    collect(&pipe, latest, false)?;
    pipe.play()?;
    Ok(pipe)
}

#[cfg(windows)]
pub fn screen(latest: Latest) -> Result<(Pipe, ScreenHandle)> {
    let pipe = Pipe::launch(&format!("d3d11screencapturesrc show-cursor=true ! video/x-raw(memory:D3D11Memory),framerate=30/1 ! d3d11download ! {RGBA_SINK}"))?;
    collect(&pipe, latest, false)?;
    pipe.play()?;
    Ok((pipe, ()))
}

/// Screen capture: the desktop portal on Wayland, ximagesrc on X11.
#[cfg(not(windows))]
pub fn screen(latest: Latest) -> Result<(Pipe, ScreenHandle)> {
    let wayland = std::env::var("XDG_SESSION_TYPE").is_ok_and(|v| v == "wayland");
    let (desc, fd) = if wayland {
        let (node, fd) = async_std::task::block_on(portal())?;
        let raw = std::os::fd::AsRawFd::as_raw_fd(&fd);
        (format!("pipewiresrc fd={raw} path={node} do-timestamp=true ! {RGBA_SINK}"), Some(fd))
    } else {
        (format!("ximagesrc use-damage=false ! video/x-raw,framerate=30/1 ! {RGBA_SINK}"), None)
    };
    let pipe = Pipe::launch(&desc)?;
    collect(&pipe, latest, false)?;
    pipe.play()?;
    Ok((pipe, fd))
}

#[cfg(not(windows))]
async fn portal() -> Result<(u32, std::os::fd::OwnedFd)> {
    use ashpd::desktop::screencast::{CursorMode, Screencast, SourceType};
    use ashpd::desktop::PersistMode;
    let cast = Screencast::new().await?;
    let session = cast.create_session().await?;
    cast.select_sources(&session, CursorMode::Embedded, SourceType::Monitor | SourceType::Window, false, None, PersistMode::DoNot).await?;
    let streams = cast.start(&session, &ashpd::WindowIdentifier::default()).await?.response()?;
    let node = streams.streams().first().context("no screen selected")?.pipe_wire_node_id();
    let fd = cast.open_pipe_wire_remote(&session).await?;
    Ok((node, fd))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two seconds of real H.264 with a key frame every second.
    fn sample() -> Vec<Vec<u8>> {
        let pipe = Pipe::launch(
            "videotestsrc num-buffers=60 ! video/x-raw,format=I420,width=320,height=240,framerate=30/1 ! x264enc tune=zerolatency key-int-max=30 ! video/x-h264,stream-format=byte-stream,alignment=au ! appsink name=out sync=false",
        )
        .unwrap();
        let sink = pipe.sink("out").unwrap();
        pipe.play().unwrap();
        std::iter::from_fn(|| sink.pull_sample().ok())
            .map(|s| s.buffer().unwrap().map_readable().unwrap().to_vec())
            .collect()
    }

    fn missing() -> bool {
        gst::init().unwrap();
        ["x264enc", "h264parse", "avdec_h264", "videotestsrc", "identity"].iter().any(|e| !has(e))
    }

    /// A decoder behind `broken` must be replaced by the working one.
    fn falls_back(broken: &str) {
        if missing() {
            return;
        }
        let units = sample();
        let list = vec![
            Candidate { label: "broken", chain: format!("{broken} ! avdec_h264 ! videoconvert") },
            candidates(false, true, false).remove(0),
        ];
        let latest = Latest::default();
        let mut d = Decoder::with(false, false, false, list, latest.clone()).unwrap();
        let mut switched = false;
        for unit in units.iter().cycle().take(240) {
            d.push(unit).unwrap();
            std::thread::sleep(Duration::from_millis(25));
            if !switched && d.label() == "CPU" {
                // Only count pictures from the replacement.
                (switched, *latest.lock().unwrap()) = (true, None);
            } else if switched && latest.lock().unwrap().is_some() {
                break;
            }
        }
        assert_eq!(d.label(), "CPU");
        let got = latest.lock().unwrap().clone().expect("no picture after the fallback");
        assert_eq!((got.0.w, got.0.h), (320, 240));
    }

    #[test]
    fn a_slow_decoder_gives_way_to_an_untried_then_to_the_fastest() {
        assert_eq!(faster(&[Some(40.0), None, None], 0), 1);
        assert_eq!(faster(&[Some(40.0), Some(20.0), None], 1), 2);
        assert_eq!(faster(&[Some(40.0), Some(20.0), Some(30.0)], 2), 0);
        assert_eq!(faster(&[Some(10.0), Some(20.0)], 1), 1);
    }

    #[test]
    fn replaces_a_decoder_that_reports_an_error() {
        falls_back("identity error-after=5");
    }

    #[test]
    fn replaces_a_silent_decoder() {
        falls_back("identity drop-probability=1.0");
    }

    #[test]
    fn hands_over_the_decoders_own_format_when_asked() {
        if missing() {
            return;
        }
        let latest = Latest::default();
        let mut d = Decoder::new(false, true, true, latest.clone()).unwrap();
        for unit in sample().iter().cycle().take(120) {
            d.push(unit).unwrap();
            std::thread::sleep(Duration::from_millis(25));
            if latest.lock().unwrap().is_some() {
                break;
            }
        }
        let got = latest.lock().unwrap().clone().expect("no picture");
        assert!(matches!(got.0.data, Pixels::Yuv(_)));
        assert_eq!(got.0.data.len(), 320 * 240 * 4);
    }

    #[test]
    fn finds_parameter_sets() {
        assert!(starts_stream(false, &[0, 0, 0, 1, 9, 16, 0, 0, 0, 1, 0x67, 1]));
        assert!(!starts_stream(false, &[0, 0, 0, 1, 0x41, 1, 2, 3]));
        assert!(starts_stream(true, &[0, 0, 0, 1, 0x40, 1]));
        assert!(!starts_stream(true, &[0, 0, 0, 1, 0x02, 1]));
    }
}
