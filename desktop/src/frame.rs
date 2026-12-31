//! RGBA frames and the few drawing primitives the compositor needs.
use crate::compose::{placement, Placement};
use rayon::prelude::*;
use gstreamer as gst;
use std::sync::Arc;

#[derive(Clone)]
pub struct Frame {
    pub w: usize,
    pub h: usize,
    pub data: Pixels,
}
pub type Shared = Arc<Frame>;

/// The RGBA bytes of a picture: our own, or a capture buffer used where it is.
/// Writing to a borrowed one copies it first.
#[derive(Clone)]
pub enum Pixels {
    Own(Vec<u8>),
    Buffer(Arc<gst::MappedBuffer<gst::buffer::Readable>>),
    /// Still in the decoder's compact format; reading the bytes converts it.
    Yuv(Arc<crate::yuv::Yuv>),
}

impl std::ops::Deref for Pixels {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Pixels::Own(v) => v,
            Pixels::Buffer(b) => b.as_slice(),
            Pixels::Yuv(y) => y.rgba(),
        }
    }
}

impl std::ops::DerefMut for Pixels {
    fn deref_mut(&mut self) -> &mut [u8] {
        if !matches!(self, Pixels::Own(_)) {
            *self = Pixels::Own(self.to_vec());
        }
        match self {
            Pixels::Own(v) => v,
            _ => unreachable!(),
        }
    }
}

impl From<Vec<u8>> for Pixels {
    fn from(v: Vec<u8>) -> Pixels {
        Pixels::Own(v)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct View {
    /// Zoom factor (>= 1) and the point of the source to keep centred (0..1).
    pub zoom: f32,
    pub cx: f32,
    pub cy: f32,
    pub mirror: bool,
    pub rotate: u16,
    /// Cover (crop) instead of letterboxing.
    pub cover: bool,
}
impl Default for View {
    fn default() -> Self {
        View { zoom: 1.0, cx: 0.5, cy: 0.5, mirror: false, rotate: 0, cover: true }
    }
}

/// Two neighbouring source positions along one axis (byte offsets) and the weight of the second.
#[derive(Clone, Copy)]
struct Tap {
    near: usize,
    far: usize,
    weight: u32,
}
impl Tap {
    fn new(at: f32, len: usize, stride: usize) -> Tap {
        let at = at.clamp(0.0, (len - 1) as f32);
        let i = at as usize;
        Tap { near: i * stride, far: (i + 1).min(len - 1) * stride, weight: ((at - i as f32) * 256.0) as u32 }
    }
}

impl Frame {
    pub fn new(w: usize, h: usize, rgba: [u8; 4]) -> Self {
        Frame { w, h, data: rgba.repeat(w * h).into() }
    }
    #[inline]
    pub fn px(&self, x: usize, y: usize) -> [u8; 4] {
        let i = (y * self.w + x) * 4;
        self.data[i..i + 4].try_into().unwrap()
    }
    /// Draw `src` into the rectangle (pixels) with alpha blending.
    pub fn draw(&mut self, src: &Frame, rect: [i32; 4], view: View, opacity: f32) {
        let [rx, ry, rw, rh] = rect;
        if rw <= 0 || rh <= 0 || src.w == 0 || src.h == 0 {
            return;
        }
        let Placement { k, cx, cy, sw, sh } = placement((src.w, src.h), rect, view);
        let w = self.w;
        // Read once, outside the parallel loops: the first read may have to convert.
        let pixels: &[u8] = &src.data;
        let op = (opacity.clamp(0.0, 1.0) * 255.0) as u32;
        // Unscaled, pixel-aligned drawing (the usual case for camera frames) needs no resampling.
        let (ox, oy) = (cx - rw as f32 / 2.0, cy - rh as f32 / 2.0);
        if k == 1.0 && ox.fract() == 0.0 && oy.fract() == 0.0 && view.rotate == 0 && !view.mirror && op == 255 {
            let (ox, oy) = (ox as i32, oy as i32);
            let x0 = rx.max(0).max(rx - ox);
            let x1 = (rx + rw).min(w as i32).min(rx - ox + src.w as i32);
            if x0 >= x1 {
                return;
            }
            let len = (x1 - x0) as usize * 4;
            self.data.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
                let dy = y as i32 - ry;
                let sy = dy + oy;
                if dy < 0 || dy >= rh || sy < 0 || sy >= src.h as i32 {
                    return;
                }
                let from = (sy as usize * src.w + (x0 - rx + ox) as usize) * 4;
                let from = &pixels[from..from + len];
                let to = &mut row[x0 as usize * 4..x0 as usize * 4 + len];
                if from.chunks_exact(4).fold(255, |a, p| a & p[3]) == 255 {
                    to.copy_from_slice(from);
                } else {
                    for (d, s) in to.chunks_exact_mut(4).zip(from.chunks_exact(4)) {
                        blend(d, [s[0], s[1], s[2], s[3]], 255);
                    }
                }
            });
            return;
        }
        // Each screen column and each screen row maps to one source axis, so the
        // positions and weights are worked out once instead of for every pixel.
        let angle = view.rotate % 360;
        let across = |x: i32| {
            let mut dx = (x - rx) as f32 + 0.5;
            if view.mirror {
                dx = rw as f32 - dx;
            }
            let u = cx + (dx - rw as f32 / 2.0) / k;
            (u >= 0.0 && u < sw).then(|| match angle {
                90 => Tap::new(sw - u - 0.5, src.h, src.w * 4),
                180 => Tap::new(sw - u - 0.5, src.w, 4),
                270 => Tap::new(u - 0.5, src.h, src.w * 4),
                _ => Tap::new(u - 0.5, src.w, 4),
            })
        };
        let down = |dy: i32| {
            let v = cy + (dy as f32 + 0.5 - rh as f32 / 2.0) / k;
            (v >= 0.0 && v < sh).then(|| match angle {
                90 => Tap::new(v - 0.5, src.w, 4),
                180 => Tap::new(sh - v - 0.5, src.h, src.w * 4),
                270 => Tap::new(sh - v - 0.5, src.w, 4),
                _ => Tap::new(v - 0.5, src.h, src.w * 4),
            })
        };
        let first = rx.max(0);
        let columns: Vec<Option<Tap>> = (first..(rx + rw).min(w as i32)).map(across).collect();
        if columns.is_empty() {
            return;
        }
        let data = &pixels[..];
        self.data.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
            let dy = y as i32 - ry;
            if dy < 0 || dy >= rh {
                return;
            }
            let Some(r) = down(dy) else { return };
            let out = &mut row[first as usize * 4..(first as usize + columns.len()) * 4];
            for (d, c) in out.chunks_exact_mut(4).zip(&columns) {
                let Some(c) = c else { continue };
                let at = |i: usize| -> [u8; 4] { data[i..i + 4].try_into().unwrap() };
                let pixel = if r.weight | c.weight == 0 {
                    at(r.near + c.near)
                } else {
                    let (p, q) = (at(r.near + c.near), at(r.near + c.far));
                    let (s, t) = (at(r.far + c.near), at(r.far + c.far));
                    std::array::from_fn(|i| {
                        let near = p[i] as u32 * (256 - c.weight) + q[i] as u32 * c.weight;
                        let far = s[i] as u32 * (256 - c.weight) + t[i] as u32 * c.weight;
                        ((near * (256 - r.weight) + far * r.weight) >> 16) as u8
                    })
                };
                if op == 255 && pixel[3] == 255 {
                    d.copy_from_slice(&pixel);
                } else {
                    blend(d, pixel, op);
                }
            }
        });
    }

    pub fn fill(&mut self, rect: [i32; 4], rgba: [u8; 4]) {
        let [rx, ry, rw, rh] = rect;
        for y in ry.max(0)..(ry + rh).min(self.h as i32) {
            for x in rx.max(0)..(rx + rw).min(self.w as i32) {
                let i = (y as usize * self.w + x as usize) * 4;
                blend(&mut self.data[i..i + 4], rgba, 255);
            }
        }
    }

    /// Fast box-filter blur of a downscaled copy, scaled back up.
    pub fn blurred(&self, radius: usize) -> Frame {
        let (w, h) = ((self.w / 4).max(1), (self.h / 4).max(1));
        let mut small = Frame::new(w, h, [0, 0, 0, 255]);
        small.draw(self, [0, 0, w as i32, h as i32], View::default(), 1.0);
        let r = radius.max(1) as i32;
        for pass in 0..2 {
            let src = small.data.clone();
            small.data.par_chunks_mut(4).enumerate().for_each(|(i, px)| {
                let (x, y) = ((i % w) as i32, (i / w) as i32);
                let mut sum = [0u32; 3];
                for d in -r..=r {
                    let (sx, sy) = if pass == 0 { ((x + d).clamp(0, w as i32 - 1), y) } else { (x, (y + d).clamp(0, h as i32 - 1)) };
                    let j = (sy as usize * w + sx as usize) * 4;
                    for c in 0..3 {
                        sum[c] += src[j + c] as u32;
                    }
                }
                for c in 0..3 {
                    px[c] = (sum[c] / (2 * r as u32 + 1)) as u8;
                }
            });
        }
        let mut out = Frame::new(self.w, self.h, [0, 0, 0, 255]);
        out.draw(&small, [0, 0, self.w as i32, self.h as i32], View::default(), 1.0);
        out
    }
}

impl Frame {
    /// YUY2 for the Linux virtual camera: BT.709, limited range. The width must be even.
    pub fn yuy2(&self) -> Vec<u8> {
        let mut out = vec![0; self.w * self.h * 2];
        out.par_chunks_mut(self.w * 2).zip(self.data.par_chunks(self.w * 4)).for_each(|(to, from)| {
            for (d, s) in to.chunks_exact_mut(4).zip(from.chunks_exact(8)) {
                let luma = |p: &[u8]| (0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32) / 255.0;
                let (a, b) = (luma(&s[..4]), luma(&s[4..]));
                let y = (a + b) / 2.0;
                let (red, blue) = ((s[0] as f32 + s[4] as f32) / 510.0, (s[2] as f32 + s[6] as f32) / 510.0);
                let byte = |v: f32| (v + 0.5) as u8;
                d.copy_from_slice(&[byte(16.0 + 219.0 * a), byte(128.0 + 224.0 * (blue - y) / 1.8556), byte(16.0 + 219.0 * b), byte(128.0 + 224.0 * (red - y) / 1.5748)]);
            }
        });
        out
    }
}

#[inline]
pub fn blend(dst: &mut [u8], src: [u8; 4], opacity: u32) {
    let a = src[3] as u32 * opacity / 255;
    if a == 255 {
        dst.copy_from_slice(&[src[0], src[1], src[2], 255]);
    } else if a > 0 {
        for c in 0..3 {
            dst[c] = ((src[c] as u32 * a + dst[c] as u32 * (255 - a)) / 255) as u8;
        }
        dst[3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn two_tone() -> Frame {
        let mut f = Frame::new(4, 2, [255, 0, 0, 255]);
        f.fill([2, 0, 2, 2], [0, 0, 255, 255]);
        f
    }
    #[test]
    fn mirror_and_rotate() {
        let mut d = Frame::new(4, 2, [0; 4]);
        d.draw(&two_tone(), [0, 0, 4, 2], View { mirror: true, ..View::default() }, 1.0);
        assert_eq!(d.px(0, 0), [0, 0, 255, 255]);
        let mut r = Frame::new(2, 4, [0; 4]);
        r.draw(&two_tone(), [0, 0, 2, 4], View { rotate: 90, ..View::default() }, 1.0);
        assert_eq!(r.px(0, 0), [255, 0, 0, 255]);
        assert_eq!(r.px(0, 3), [0, 0, 255, 255]);
    }
    #[test]
    fn unscaled_copy() {
        let mut d = Frame::new(6, 4, [0, 0, 0, 255]);
        d.draw(&two_tone(), [1, 1, 4, 2], View::default(), 1.0);
        assert_eq!(d.px(0, 1), [0, 0, 0, 255]);
        assert_eq!(d.px(1, 1), [255, 0, 0, 255]);
        assert_eq!(d.px(4, 2), [0, 0, 255, 255]);
        assert_eq!(d.px(5, 2), [0, 0, 0, 255]);
        // Partly outside the canvas, with transparency.
        let mut c = Frame::new(4, 2, [10, 10, 10, 255]);
        c.draw(&Frame::new(4, 2, [0, 0, 0, 0]), [-2, 0, 4, 2], View::default(), 1.0);
        assert_eq!(c.px(0, 0), [10, 10, 10, 255]);
    }
}
