//! A decoder's own compact picture (NV12 or I420). The GPU turns it into RGBA while
//! drawing; the CPU does so only if something really reads the pixels.
use gstreamer as gst;
use rayon::prelude::*;
use std::sync::OnceLock;

pub struct Yuv {
    pub w: usize,
    pub h: usize,
    /// NV12 (one plane of U,V pairs) instead of I420 (a U plane and a V plane).
    pub nv12: bool,
    /// Full range (0..255) instead of video range.
    full: bool,
    /// Weights of red and blue in the brightness, which name the colour matrix.
    weights: (f32, f32),
    raw: gst::MappedBuffer<gst::buffer::Readable>,
    rgba: OnceLock<Vec<u8>>,
}

/// One plane: where it starts and how many bytes a row takes.
#[derive(Clone, Copy)]
pub struct Plane {
    pub at: usize,
    pub stride: usize,
}

fn round(v: usize, to: usize) -> usize {
    v.div_ceil(to) * to
}

/// The planes of GStreamer's default layout (what an appsink without video meta is given)
/// and the size they need. NV12 has two planes, so the last two are the same.
fn layout(w: usize, h: usize, nv12: bool) -> ([Plane; 3], usize) {
    let (stride, rows) = (round(w, 4), round(h, 2));
    let luma = Plane { at: 0, stride };
    if nv12 {
        let uv = Plane { at: stride * rows, stride };
        ([luma, uv, uv], stride * rows + stride * rows / 2)
    } else {
        let half = round(round(w, 2) / 2, 4);
        let u = Plane { at: stride * rows, stride: half };
        let v = Plane { at: u.at + half * rows / 2, stride: half };
        ([luma, u, v], v.at + half * rows / 2)
    }
}

/// Range and matrix from the caps' "colorimetry", either a name or range:matrix:transfer:primaries.
fn colorimetry(text: Option<&str>, h: usize) -> (bool, (f32, f32)) {
    const BT601: (f32, f32) = (0.299, 0.114);
    const BT709: (f32, f32) = (0.2126, 0.0722);
    const BT2020: (f32, f32) = (0.2627, 0.0593);
    const SMPTE240: (f32, f32) = (0.212, 0.087);
    // GStreamer's own guess for a picture that says nothing.
    let usual = if h > 576 { BT709 } else { BT601 };
    let Some(text) = text else { return (false, usual) };
    match text {
        "bt601" => (false, BT601),
        "bt709" => (false, BT709),
        "bt2020" | "bt2020-10" | "bt2100-pq" | "bt2100-hlg" => (false, BT2020),
        "smpte240m" => (false, SMPTE240),
        t => {
            let mut parts = t.split(':');
            let full = parts.next() == Some("1");
            let weights = match parts.next() {
                Some("3") => BT709,
                Some("4") => BT601,
                Some("5") => SMPTE240,
                Some("6") => BT2020,
                _ => usual,
            };
            (full, weights)
        }
    }
}

impl Yuv {
    /// `format` is "NV12" or "I420". None: another format, or a buffer too short for it.
    pub fn new(format: &str, w: usize, h: usize, colour: Option<&str>, raw: gst::MappedBuffer<gst::buffer::Readable>) -> Option<Yuv> {
        let nv12 = match format {
            "NV12" => true,
            "I420" => false,
            _ => return None,
        };
        if w == 0 || h == 0 || raw.len() < layout(w, h, nv12).1 {
            return None;
        }
        let (full, weights) = colorimetry(colour, h);
        Some(Yuv { w, h, nv12, full, weights, raw, rgba: OnceLock::new() })
    }

    pub fn raw(&self) -> &[u8] {
        &self.raw
    }

    pub fn planes(&self) -> [Plane; 3] {
        layout(self.w, self.h, self.nv12).0
    }

    /// Luma offset and scale, chroma scale (all for values in 0..1), then what V adds
    /// to red, what U and V take from green and what U adds to blue.
    pub fn matrix(&self) -> ([f32; 3], [f32; 4]) {
        let range = if self.full { [0.0, 1.0, 1.0] } else { [16.0 / 255.0, 255.0 / 219.0, 255.0 / 224.0] };
        let (kr, kb) = self.weights;
        let kg = 1.0 - kr - kb;
        let (rv, bu) = (2.0 * (1.0 - kr), 2.0 * (1.0 - kb));
        (range, [rv, bu * kb / kg, rv * kr / kg, bu])
    }

    /// The picture as RGBA, converted on first use.
    pub fn rgba(&self) -> &[u8] {
        self.rgba.get_or_init(|| self.convert())
    }

    fn convert(&self) -> Vec<u8> {
        let ([off, ys, cs], [rv, gu, gv, bu]) = self.matrix();
        let fixed = |v: f32| (v * 65536.0).round() as i32;
        let (off, ys, rv, gu, gv, bu) = ((off * 255.0).round() as i32, fixed(ys), fixed(rv * cs), fixed(gu * cs), fixed(gv * cs), fixed(bu * cs));
        let [py, pu, pv] = self.planes();
        let raw = self.raw();
        let (step, v_at) = if self.nv12 { (2, 1) } else { (1, 0) };
        let mut out = vec![255; self.w * self.h * 4];
        out.par_chunks_mut(self.w * 4).enumerate().for_each(|(row, line)| {
            let luma = &raw[py.at + row * py.stride..][..self.w];
            let u = &raw[pu.at + row / 2 * pu.stride..];
            let v = &raw[pv.at + row / 2 * pv.stride + v_at..];
            for (x, (px, &y)) in line.chunks_exact_mut(4).zip(luma).enumerate() {
                let y = (i32::from(y) - off) * ys + 32768;
                let (u, v) = (i32::from(u[x / 2 * step]) - 128, i32::from(v[x / 2 * step]) - 128);
                px[0] = ((y + rv * v) >> 16).clamp(0, 255) as u8;
                px[1] = ((y - gu * u - gv * v) >> 16).clamp(0, 255) as u8;
                px[2] = ((y + bu * u) >> 16).clamp(0, 255) as u8;
            }
        });
        out
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::media::Pipe;

    /// The same picture as `format` and as GStreamer's own RGBA of it.
    pub fn sample(format: &str, w: usize, h: usize, colour: &str) -> Option<(Yuv, Vec<u8>)> {
        gst::init().unwrap();
        let pipe = Pipe::launch(&format!(
            "videotestsrc num-buffers=1 pattern=ball background-color=0xff305080 foreground-color=0xffe0a020 ! video/x-raw,format={format},width={w},height={h},colorimetry={colour} ! tee name=t ! queue ! appsink name=raw sync=false t. ! queue ! videoconvert ! video/x-raw,format=RGBA ! appsink name=out sync=false"
        ))
        .ok()?;
        let (raw, out) = (pipe.sink("raw").ok()?, pipe.sink("out").ok()?);
        pipe.play().ok()?;
        let buffer = |s: gst::Sample| s.buffer_owned().unwrap().into_mapped_buffer_readable().unwrap();
        let want = buffer(out.pull_sample().ok()?).to_vec();
        let yuv = Yuv::new(format, w, h, Some(colour), buffer(raw.pull_sample().ok()?))?;
        Some((yuv, want))
    }

    #[test]
    fn matches_gstreamer() {
        for format in ["NV12", "I420"] {
            for (w, h) in [(320, 240), (322, 182), (1280, 720)] {
                for colour in ["bt601", "bt709", "1:4:0:0"] {
                    let Some((yuv, want)) = sample(format, w, h, colour) else { return };
                    let got = yuv.rgba();
                    assert_eq!(got.len(), want.len());
                    // Flat areas: the background corner and the ball in the middle. In video range
                    // the painted colours must come back; videoconvert itself is a few steps off.
                    for (at, painted) in [(0, [48, 80, 128]), ((h / 2 * w + w / 2) * 4, [224, 160, 32])] {
                        let right: &[u8] = if colour.starts_with("bt") { &painted } else { &want[at..at + 3] };
                        let worst = got[at..at + 3].iter().zip(right).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
                        assert!(worst <= 2, "{format} {w}x{h} {colour} at {at}: {:?}, not {right:?}", &got[at..at + 3]);
                    }
                }
            }
        }
    }

    #[test]
    fn reads_the_colour_description() {
        assert_eq!(colorimetry(Some("1:4:0:0"), 1080), (true, (0.299, 0.114)));
        assert_eq!(colorimetry(Some("2:3:5:1"), 480), (false, (0.2126, 0.0722)));
        assert_eq!(colorimetry(None, 480), (false, (0.299, 0.114)));
    }
}
