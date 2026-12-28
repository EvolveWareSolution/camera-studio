//! Every capture path ends in an appsink that keeps only the latest RGBA frame.
use crate::frame::{Frame, Shared};
use anyhow::{anyhow, Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use std::process::Child;
#[cfg(not(windows))]
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

pub type Latest = Arc<Mutex<Option<(Shared, std::time::Instant)>>>;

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

const RGBA_SINK: &str = "videoconvert n-threads=4 ! video/x-raw,format=RGBA ! appsink name=out sync=false max-buffers=1 drop=true";

fn collect(pipe: &Pipe, latest: Latest) -> Result<()> {
    pipe.sink("out")?.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |s| {
                let sample = s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let st = sample.caps().and_then(|c| c.structure(0)).ok_or(gst::FlowError::Error)?;
                let (w, h) = (st.get::<i32>("width").unwrap_or(0) as usize, st.get::<i32>("height").unwrap_or(0) as usize);
                let buf = sample.buffer().ok_or(gst::FlowError::Error)?;
                let map = buf.map_readable().map_err(|_| gst::FlowError::Error)?;
                if w > 0 && h > 0 && map.len() >= w * h * 4 {
                    let f = Frame { w, h, data: map[..w * h * 4].to_vec() };
                    *latest.lock().unwrap() = Some((Arc::new(f), std::time::Instant::now()));
                }
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    Ok(())
}

/// H.264 / HEVC Annex-B coming from the phone.
pub fn decoder(hevc: bool, latest: Latest) -> Result<(Pipe, gst_app::AppSrc)> {
    let (caps, parse, dec) = if hevc { ("video/x-h265", "h265parse", "avdec_h265") } else { ("video/x-h264", "h264parse", "avdec_h264") };
    let pipe = Pipe::launch(&format!(
        "appsrc name=in is-live=true format=time do-timestamp=true max-buffers=15 max-bytes=0 leaky-type=downstream caps={caps},stream-format=byte-stream,alignment=au ! {parse} ! {dec} max-threads=2 ! {RGBA_SINK}"
    ))?;
    collect(&pipe, latest)?;
    let src = pipe.src("in")?;
    pipe.play()?;
    Ok((pipe, src))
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
    collect(&pipe, latest)?;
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
    collect(&pipe, latest)?;
    pipe.play()?;
    Ok(pipe)
}

#[cfg(windows)]
pub fn screen(latest: Latest) -> Result<(Pipe, ScreenHandle)> {
    let pipe = Pipe::launch(&format!("d3d11screencapturesrc show-cursor=true ! video/x-raw(memory:D3D11Memory),framerate=30/1 ! d3d11download ! {RGBA_SINK}"))?;
    collect(&pipe, latest)?;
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
    collect(&pipe, latest)?;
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
