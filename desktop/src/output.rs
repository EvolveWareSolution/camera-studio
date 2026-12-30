//! Virtual camera, file recording and RTMP streaming.
use crate::audio::RATE;
use crate::config::Config;
use crate::frame::Shared;

struct Held(Shared);
impl AsRef<[u8]> for Held {
    fn as_ref(&self) -> &[u8] {
        &self.0.data
    }
}
use crate::media::Pipe;
use anyhow::{Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use std::path::PathBuf;

pub struct Output {
    pipe: Pipe,
    video: gst_app::AppSrc,
    audio: Option<gst_app::AppSrc>,
    pub size: (usize, usize),
    /// Files need EOS before the pipeline is torn down.
    finalize: bool,
}

fn video_src(w: usize, h: usize, fps: u32) -> String {
    format!("appsrc name=v is-live=true format=time do-timestamp=true caps=video/x-raw,format=RGBA,width={w},height={h},framerate={fps}/1 ! queue max-size-buffers=8 leaky=downstream ! videoconvert")
}
fn audio_src() -> String {
    format!("appsrc name=a is-live=true format=time do-timestamp=true caps=audio/x-raw,format=S16LE,rate={RATE},channels=1,layout=interleaved ! queue ! audioconvert ! avenc_aac bitrate=128000 ! aacparse")
}

fn has(element: &str) -> bool {
    gst::ElementFactory::find(element).is_some()
}

/// Pick a GPU encoder if asked for and present, otherwise x264 / x265.
fn encoder(hevc: bool, hardware: bool, kbps: u32) -> String {
    let hw: &[&str] = if hevc {
        &["vah265enc", "nvh265enc", "amfh265enc", "mfh265enc"]
    } else {
        &["vah264enc", "nvh264enc", "amfh264enc", "mfh264enc"]
    };
    let parse = if hevc { "h265parse" } else { "h264parse" };
    if let Some(e) = hardware.then(|| hw.iter().find(|e| has(e))).flatten() {
        return format!("{e} bitrate={kbps} ! {parse}");
    }
    if hevc && has("x265enc") {
        format!("video/x-raw,format=I420 ! x265enc bitrate={kbps} speed-preset=superfast tune=zerolatency ! h265parse")
    } else {
        format!("video/x-raw,format=I420 ! x264enc bitrate={kbps} speed-preset=veryfast tune=zerolatency key-int-max=60 ! h264parse")
    }
}

impl Output {
    fn start(desc: String, size: (usize, usize), audio: bool, finalize: bool) -> Result<Output> {
        let pipe = Pipe::launch(&desc)?;
        let video = pipe.src("v")?;
        let audio = if audio { Some(pipe.src("a")?) } else { None };
        pipe.play()?;
        Ok(Output { pipe, video, audio, size, finalize })
    }

    /// Takes YUY2 as it is, so nothing converts colours here.
    #[cfg(not(windows))]
    pub fn virtual_camera(dev: &str, w: usize, h: usize, fps: u32, yuy2: bool) -> Result<Output> {
        // `videoconvert` stays in both cases: it passes YUY2 through untouched, and
        // without it some players never saw the camera. No colorimetry is forced.
        let mut d = format!("{} ! video/x-raw,format=YUY2 ! v4l2sink device={dev} sync=false", video_src(w, h, fps).replace("max-size-buffers=8", "max-size-buffers=1").replace("! videoconvert", "! videoconvert n-threads=4"));
        if yuy2 {
            d = d.replace("format=RGBA", "format=YUY2");
        }
        Output::start(d, (w, h), false, false)
    }

    #[cfg(not(windows))]
    pub fn yuy2(&self, data: Vec<u8>) {
        if data.len() == self.size.0 * self.size.1 * 2 {
            let _ = self.video.push_buffer(gst::Buffer::from_slice(data));
        }
    }

    pub fn record(cfg: &Config, path: PathBuf, w: usize, h: usize, fps: u32) -> Result<Output> {
        let mux = match cfg.text("rec.format").as_str() {
            "MOV" => "qtmux",
            "MKV" => "matroskamux",
            _ => "mp4mux",
        };
        let pixels = (w * h) as f32 / (1280.0 * 720.0);
        let base = match cfg.text("rec.quality").as_str() {
            "Small file" => 2000.0,
            "Medium" => 4500.0,
            _ => 9000.0,
        };
        let enc = encoder(cfg.text("video.codec") == "HEVC", cfg.flag("video.hardware"), (base * pixels) as u32);
        std::fs::create_dir_all(path.parent().context("bad folder")?)?;
        let d = format!(
            "{mux} name=m ! filesink name=f {} ! {enc} ! queue ! m. {} ! queue ! m.",
            video_src(w, h, fps),
            audio_src()
        );
        let pipe = Pipe::launch(&d)?;
        // Set as a property so any folder name is safe.
        pipe.p.by_name("f").context("filesink")?.set_property("location", path.to_str().context("non UTF-8 path")?);
        let video = pipe.src("v")?;
        let audio = Some(pipe.src("a")?);
        pipe.play()?;
        Ok(Output { pipe, video, audio, size: (w, h), finalize: true })
    }

    pub fn stream(cfg: &Config, url: &str, w: usize, h: usize, fps: u32) -> Result<Output> {
        let kbps = cfg.text("stream.bitrate").split(' ').next().and_then(|s| s.parse().ok()).unwrap_or(4500);
        let d = format!(
            "flvmux name=m streamable=true ! rtmp2sink name=r {} ! {} ! queue ! m. {} ! queue ! m.",
            video_src(w, h, fps),
            encoder(false, cfg.flag("video.hardware"), kbps),
            audio_src()
        );
        let pipe = Pipe::launch(&d)?;
        pipe.p.by_name("r").context("rtmp2sink")?.set_property("location", url);
        let video = pipe.src("v")?;
        let audio = Some(pipe.src("a")?);
        pipe.play()?;
        Ok(Output { pipe, video, audio, size: (w, h), finalize: false })
    }

    /// The pipeline reads the picture where it is; it is shared, not copied.
    pub fn video(&self, f: &Shared) {
        if (f.w, f.h) == self.size {
            let _ = self.video.push_buffer(gst::Buffer::from_slice(Held(f.clone())));
        }
    }
    pub fn audio(&self, pcm: &[u8]) {
        if let Some(a) = &self.audio {
            let _ = a.push_buffer(gst::Buffer::from_slice(pcm.to_vec()));
        }
    }
    pub fn error(&self) -> Option<String> {
        self.pipe.error()
    }
}
impl Drop for Output {
    fn drop(&mut self) {
        if self.finalize {
            self.pipe.finish();
        }
    }
}

