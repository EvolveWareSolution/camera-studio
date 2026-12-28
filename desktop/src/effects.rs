//! Person segmentation (u2netp), face detection (BlazeFace) and image filters.
use crate::frame::{Frame, Shared, View};
use crate::gpu::Gpu;
use crate::nn::Net;
use rayon::prelude::*;
use std::sync::{Arc, Mutex};
use std::sync::mpsc::{sync_channel, SyncSender};
use tract_onnx::prelude::*;

const SEG: usize = crate::gpufx::MASK;

#[derive(Clone, Copy, Debug)]
pub struct Face {
    pub cx: f32,
    pub cy: f32,
    pub w: f32,
    pub eyes: [(f32, f32); 2],
}

#[derive(Default, Clone)]
pub struct Analysis {
    pub mask: Option<Arc<Vec<f32>>>,
    pub face: Option<Face>,
}

/// Inference runs on its own thread so slow models never stall the video.
pub struct Analyzer {
    tx: SyncSender<(Shared, bool, bool, bool)>,
    pub result: Arc<Mutex<Analysis>>,
}

impl Analyzer {
    pub fn start() -> Self {
        let (tx, rx) = sync_channel::<(Shared, bool, bool, bool)>(1);
        let result = Arc::new(Mutex::new(Analysis::default()));
        let out = result.clone();
        std::thread::spawn(move || {
            let mut seg = None;
            let mut face = None;
            let mut gpu_seg = GpuSeg::Untried;
            while let Ok((frame, want_mask, want_face, cpu_only)) = rx.recv() {
                if want_face {
                    if face.is_none() {
                        face = load_face().map_err(|e| eprintln!("face model: {e:#}")).ok();
                    }
                    if let Some(m) = &face {
                        let f = detect(m, &frame).unwrap_or(None);
                        out.lock().unwrap().face = f;
                    }
                }
                if want_mask {
                    let mut mask = None;
                    if !cpu_only {
                        if let GpuSeg::Untried = gpu_seg {
                            gpu_seg = match Gpu::shared().and_then(|g| Net::load(g, &model_path("u2netp.onnx"), 3, SEG)) {
                                Ok(n) => GpuSeg::Ready(Box::new(n)),
                                Err(e) => {
                                    eprintln!("segmentation on the CPU: {e:#}");
                                    GpuSeg::Broken
                                }
                            };
                        }
                        if let GpuSeg::Ready(net) = &gpu_seg {
                            match net.run(&seg_input(&frame)) {
                                Ok(out) => mask = Some(normalize(&out)),
                                Err(e) => {
                                    eprintln!("GPU segmentation failed, using the CPU: {e:#}");
                                    gpu_seg = GpuSeg::Broken;
                                }
                            }
                        }
                    }
                    if mask.is_none() {
                        if seg.is_none() {
                            seg = load_seg().map_err(|e| eprintln!("segmentation model: {e:#}")).ok();
                        }
                        mask = seg.as_ref().and_then(|m| segment(m, &frame).ok());
                    }
                    if let Some(mut mask) = mask {
                        let mut a = out.lock().unwrap();
                        if let Some(prev) = &a.mask {
                            for (n, p) in mask.iter_mut().zip(prev.iter()) {
                                *n = *n * 0.7 + p * 0.3;
                            }
                        }
                        a.mask = Some(Arc::new(mask));
                    }
                }
            }
        });
        Analyzer { tx, result }
    }
    pub fn submit(&self, f: Shared, mask: bool, face: bool, cpu_only: bool) {
        if mask || face {
            let _ = self.tx.try_send((f, mask, face, cpu_only));
        }
    }
}

type Onnx = Arc<TypedRunnableModel>;

enum GpuSeg {
    Untried,
    Ready(Box<Net>),
    Broken,
}

pub fn model_path(name: &str) -> std::path::PathBuf {
    let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_default();
    [exe.join("models"), exe.join("../share/camera-studio/models"), concat!(env!("CARGO_MANIFEST_DIR"), "/models").into()]
        .into_iter()
        .map(|d| d.join(name))
        .find(|p| p.exists())
        .unwrap_or_else(|| name.into())
}
fn load_seg() -> TractResult<Onnx> {
    tract_onnx::onnx()
        .model_for_path(model_path("u2netp.onnx"))?
        .with_input_fact(0, f32::fact([1, 3, SEG, SEG]).into())?
        .into_optimized()?
        .into_runnable()
}
fn load_face() -> TractResult<Onnx> {
    tract_tflite::tflite().model_for_path(model_path("face_detection_short_range.tflite"))?.into_optimized()?.into_runnable()
}

/// The model input: 3 x SEG x SEG, normalised.
fn seg_input(f: &Frame) -> Vec<f32> {
    let mean = [0.485, 0.456, 0.406];
    let std = [0.229, 0.224, 0.225];
    let mut v = Vec::with_capacity(3 * SEG * SEG);
    for c in 0..3 {
        for y in 0..SEG {
            for x in 0..SEG {
                let p = f.px(x * f.w / SEG, y * f.h / SEG);
                v.push((p[c] as f32 / 255.0 - mean[c]) / std[c]);
            }
        }
    }
    v
}

/// Stretch the model output to 0..1.
fn normalize(v: &[f32]) -> Vec<f32> {
    let (lo, hi) = v.iter().fold((f32::MAX, f32::MIN), |(a, b), &x| (a.min(x), b.max(x)));
    v.iter().map(|x| (x - lo) / (hi - lo).max(1e-6)).collect()
}

fn segment(m: &Onnx, f: &Frame) -> TractResult<Vec<f32>> {
    let t: Tensor = tract_ndarray::Array4::from_shape_vec((1, 3, SEG, SEG), seg_input(f))?.into();
    let out = m.run(tvec!(t.into()))?;
    let v: Vec<f32> = out[0].to_plain_array_view::<f32>()?.iter().copied().collect();
    Ok(normalize(&v))
}

/// SSD anchors of BlazeFace short range: 16x16 grid x2 and 8x8 grid x6.
fn anchors() -> Vec<(f32, f32)> {
    let mut a = Vec::with_capacity(896);
    for (grid, per) in [(16, 2), (8, 6)] {
        for y in 0..grid {
            for x in 0..grid {
                for _ in 0..per {
                    a.push(((x as f32 + 0.5) / grid as f32, (y as f32 + 0.5) / grid as f32));
                }
            }
        }
    }
    a
}

fn detect(m: &Onnx, f: &Frame) -> TractResult<Option<Face>> {
    // Letterbox into the square model input.
    let mut sq = Frame::new(128, 128, [0, 0, 0, 255]);
    sq.draw(f, [0, 0, 128, 128], View { cover: false, ..View::default() }, 1.0);
    let t: Tensor = tract_ndarray::Array4::from_shape_fn((1, 128, 128, 3), |(_, y, x, c)| sq.px(x, y)[c] as f32 / 127.5 - 1.0).into();
    let out = m.run(tvec!(t.into()))?;
    let boxes = out[0].to_plain_array_view::<f32>()?.to_owned();
    let scores = out[1].to_plain_array_view::<f32>()?.to_owned();
    let (best, score) = scores.iter().enumerate().fold((0, f32::MIN), |b, (i, &s)| if s > b.1 { (i, s) } else { b });
    if score < 0.5 {
        return Ok(None); // logit 0.5 is about 62 % confidence
    }
    let v = |i: usize| boxes[[0, best, i]] / 128.0;
    let (ax, ay) = anchors()[best];
    let side = f.w.max(f.h) as f32;
    let (ox, oy) = ((1.0 - f.w as f32 / side) / 2.0, (1.0 - f.h as f32 / side) / 2.0);
    let un = |x: f32, y: f32| ((x - ox) * side / f.w as f32, (y - oy) * side / f.h as f32);
    let (cx, cy) = un(ax + v(0), ay + v(1));
    Ok(Some(Face { cx, cy, w: v(2) * side / f.w as f32, eyes: [un(ax + v(4), ay + v(5)), un(ax + v(6), ay + v(7))] }))
}

pub struct Grade {
    pub exposure: f32,
    pub white_balance: f32,
    pub saturation: f32,
    pub contrast: f32,
    pub low_light: bool,
}

impl Grade {
    pub fn is_neutral(&self) -> bool {
        self.exposure == 0.0 && self.white_balance == 0.0 && self.saturation == 0.0 && self.contrast == 0.0 && !self.low_light
    }
}

/// Colour controls. Sliders: exposure -2..2 stops, others -5..5.
pub fn grade(f: &mut Frame, g: &Grade) {
    if g.is_neutral() {
        return;
    }
    let gain = 2f32.powf(g.exposure);
    let wb = [1.0 + g.white_balance * 0.05, 1.0, 1.0 - g.white_balance * 0.05];
    let con = 1.0 + g.contrast * 0.1;
    let lut: [[u8; 256]; 3] = std::array::from_fn(|c| {
        std::array::from_fn(|i| {
            let mut x = i as f32 / 255.0;
            if g.low_light {
                x = x.powf(0.7);
            }
            x = (x * gain * wb[c] - 0.5) * con + 0.5;
            (x.clamp(0.0, 1.0) * 255.0) as u8
        })
    });
    let sat = ((1.0 + g.saturation * 0.2) * 256.0) as i32;
    f.data.par_chunks_mut(4).for_each(|p| {
        for c in 0..3 {
            p[c] = lut[c][p[c] as usize];
        }
        if sat != 256 {
            let y = (p[0] as i32 * 54 + p[1] as i32 * 183 + p[2] as i32 * 19) >> 8;
            for c in 0..3 {
                p[c] = (y + (((p[c] as i32 - y) * sat) >> 8)).clamp(0, 255) as u8;
            }
        }
    });
}

pub enum Background<'a> {
    Keep,
    Blur(usize),
    Replace(&'a Frame),
    Remove,
}

/// Replace whatever the mask says is not the person.
pub fn background(f: &mut Frame, mask: &[f32], bg: Background) {
    let under = match bg {
        Background::Keep => return,
        Background::Blur(r) => f.blurred(r),
        Background::Replace(img) => {
            let mut b = Frame::new(f.w, f.h, [0, 0, 0, 255]);
            b.draw(img, [0, 0, f.w as i32, f.h as i32], View::default(), 1.0);
            b
        }
        // Chroma green, so the result can be keyed out downstream.
        Background::Remove => Frame::new(f.w, f.h, [0, 255, 0, 255]),
    };
    let (w, h) = (f.w, f.h);
    f.data.par_chunks_mut(4).enumerate().for_each(|(i, p)| {
        let m = mask_at(mask, i % w, i / w, w, h);
        let u = &under.data[i * 4..i * 4 + 4];
        for c in 0..3 {
            p[c] = (p[c] as f32 * m + u[c] as f32 * (1.0 - m)) as u8;
        }
    });
}

fn mask_at(mask: &[f32], x: usize, y: usize, w: usize, h: usize) -> f32 {
    let fx = (x as f32 * (SEG - 1) as f32 / w as f32).min((SEG - 2) as f32);
    let fy = (y as f32 * (SEG - 1) as f32 / h as f32).min((SEG - 2) as f32);
    let (x0, y0) = (fx as usize, fy as usize);
    let (ax, ay) = (fx - x0 as f32, fy - y0 as f32);
    let at = |x: usize, y: usize| mask[y * SEG + x];
    let v = at(x0, y0) * (1.0 - ax) * (1.0 - ay) + at(x0 + 1, y0) * ax * (1.0 - ay) + at(x0, y0 + 1) * (1.0 - ax) * ay + at(x0 + 1, y0 + 1) * ax * ay;
    ((v - 0.3) / 0.4).clamp(0.0, 1.0)
}

/// Skin smoothing: blend towards a blur only where the colour looks like skin.
pub fn retouch(f: &mut Frame, amount: f32) {
    if amount <= 0.0 {
        return;
    }
    let soft = f.blurred(1);
    let k = amount / 12.0;
    f.data.par_chunks_mut(4).zip(soft.data.par_chunks(4)).for_each(|(p, s)| {
        let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
        if r > 70 && g > 40 && b > 20 && r > g && g >= b - 10 && r - b > 15 {
            for c in 0..3 {
                p[c] = (p[c] as f32 * (1.0 - k) + s[c] as f32 * k) as u8;
            }
        }
    });
}

/// Fill light and spotlight around the face (or the centre).
pub fn light(f: &mut Frame, face: Option<Face>, fill: f32, spot: bool) {
    if fill <= 0.0 && !spot {
        return;
    }
    let (cx, cy) = face.map_or((0.5, 0.45), |f| (f.cx, f.cy));
    let (w, h) = (f.w, f.h);
    f.data.par_chunks_mut(4).enumerate().for_each(|(i, p)| {
        let dx = (i % w) as f32 / w as f32 - cx;
        let dy = ((i / w) as f32 / h as f32 - cy) * h as f32 / w as f32;
        let d = (dx * dx + dy * dy).sqrt();
        let lift = fill / 10.0 * 0.6 * (1.0 - d / 0.6).max(0.0);
        let dim = if spot { 1.0 - ((d - 0.18) / 0.25).clamp(0.0, 1.0) * 0.7 } else { 1.0 };
        for c in 0..3 {
            let v = p[c] as f32;
            p[c] = ((v + (255.0 - v) * lift) * dim) as u8;
        }
    });
}

/// The small shapes of the AR effects, as rectangles on a `w` x `h` picture.
pub fn shapes(kind: &str, face: Option<Face>, tick: u64, w: usize, h: usize) -> Vec<([i32; 4], [u8; 4])> {
    let mut out = Vec::new();
    match kind {
        "Sparkle" => {
            for i in 0..40u64 {
                let seed = (i + 1).wrapping_mul(0x9E3779B97F4A7C15);
                let x = (seed % w as u64) as i32;
                let y = (((seed >> 20) + tick * (1 + i % 4)) % h as u64) as i32;
                let s = 2 + ((tick / 4 + i) % 4) as i32;
                out.push(([x - s, y, 2 * s + 1, 1], [255, 250, 200, 230]));
                out.push(([x, y - s, 1, 2 * s + 1], [255, 250, 200, 230]));
            }
        }
        "Glasses" => {
            let Some(face) = face else { return out };
            let [a, b] = face.eyes.map(|(x, y)| (x * w as f32, y * h as f32));
            let dist = ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt();
            let r = dist * 0.36;
            let mut dot = |x: f32, y: f32| out.push(([x as i32 - 2, y as i32 - 2, 4, 4], [20, 20, 24, 255]));
            for (ex, ey) in [a, b] {
                for i in 0..120 {
                    let t = i as f32 / 120.0 * std::f32::consts::TAU;
                    dot(ex + r * t.cos(), ey + r * 0.8 * t.sin());
                }
            }
            let (l, rr) = if a.0 < b.0 { (a, b) } else { (b, a) };
            for i in 0..40 {
                let t = i as f32 / 40.0;
                let (x0, x1) = (l.0 + r, rr.0 - r);
                dot(x0 + (x1 - x0) * t, l.1 + (rr.1 - l.1) * t);
            }
        }
        _ => {}
    }
    out
}

pub fn ar(f: &mut Frame, kind: &str, face: Option<Face>, tick: u64) {
    if kind == "Warm film" {
        f.data.par_chunks_mut(4).enumerate().for_each(|(i, p)| {
            let grain = ((i as u64).wrapping_mul(2654435761).wrapping_add(tick * 97) >> 7 & 15) as i32 - 7;
            for (c, k) in [(0, 14), (1, 4), (2, -12)] {
                p[c] = (p[c] as i32 + k + grain).clamp(0, 255) as u8;
            }
        });
    }
    for (rect, rgba) in shapes(kind, face, tick, f.w, f.h) {
        f.fill(rect, rgba);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_segmentation_matches_tract() {
        let Some(gpu) = crate::gpu::tests::gpu() else { return };
        let net = Net::load(gpu, &model_path("u2netp.onnx"), 3, SEG).unwrap();
        let tract = load_seg().unwrap();
        for f in [crate::gpu::tests::picture(SEG, SEG, 255), crate::gpu::tests::picture(640, 360, 255)] {
            let start = std::time::Instant::now();
            let got = normalize(&net.run(&seg_input(&f)).unwrap());
            let gpu_time = start.elapsed();
            let start = std::time::Instant::now();
            let want = segment(&tract, &f).unwrap();
            println!("GPU {gpu_time:?}, CPU {:?}", start.elapsed());
            let worst = got.iter().zip(&want).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert_eq!(got.len(), want.len());
            assert!(worst < 0.02, "worst difference {worst}");
        }
    }
    /// Run with CAMERA_STUDIO_TEST_PHOTO=portrait.png cargo test -- --ignored --nocapture
    #[test]
    #[ignore]
    fn models_find_the_person() {
        let img = image::open(std::env::var("CAMERA_STUDIO_TEST_PHOTO").unwrap()).unwrap().to_rgba8();
        let f = Frame { w: img.width() as usize, h: img.height() as usize, data: img.into_raw() };
        let face = detect(&load_face().unwrap(), &f).unwrap().expect("no face");
        println!("{face:?}");
        assert!(face.eyes.iter().all(|e| (e.0 - face.cx).abs() < face.w && (e.1 - face.cy).abs() < face.w));
        let mask = segment(&load_seg().unwrap(), &f).unwrap();
        let mut out = f.clone();
        background(&mut out, &mask, Background::Remove);
        ar(&mut out, "Glasses", Some(face), 0);
        image::save_buffer("/tmp/effects.png", &out.data, f.w as u32, f.h as u32, image::ExtendedColorType::Rgba8).unwrap();
    }
}
