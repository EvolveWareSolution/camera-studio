//! One picture is described as a list of operations, then painted on the GPU or,
//! when that is not possible, on the CPU. Both paths share the same geometry.
use crate::frame::{Frame, Shared, View};
use crate::gpu::{Gpu, Painted, Want};
use std::sync::Arc;

#[derive(Clone)]
pub enum Op {
    Draw { src: Shared, rect: [i32; 4], view: View, opacity: f32 },
    Fill { rect: [i32; 4], rgba: [u8; 4] },
    /// A picture that only exists on the GPU.
    Texture { tex: Arc<wgpu::Texture>, rect: [i32; 4], view: View },
}

impl Op {
    /// Whether this draws the very same thing: the same picture in the same place.
    /// A picture that only exists on the GPU is never taken to be unchanged.
    pub fn same(&self, other: &Op) -> bool {
        match (self, other) {
            (Op::Fill { rect: a, rgba: c }, Op::Fill { rect: b, rgba: d }) => a == b && c == d,
            (Op::Draw { src: a, rect: r, view: v, opacity: o }, Op::Draw { src: b, rect: s, view: w, opacity: q }) => {
                Arc::ptr_eq(a, b) && r == s && v == w && o == q
            }
            _ => false,
        }
    }

    /// Draw a whole GPU picture into `rect`.
    pub fn texture(tex: &wgpu::Texture, rect: [i32; 4]) -> Op {
        Op::Texture { tex: Arc::new(tex.clone()), rect, view: View::default() }
    }
}

/// Where a view puts the source: scale, centre in rotated-source pixels and that source's size.
#[derive(Clone, Copy)]
pub struct Placement {
    pub k: f32,
    pub cx: f32,
    pub cy: f32,
    pub sw: f32,
    pub sh: f32,
}

pub fn placement(src: (usize, usize), rect: [i32; 4], view: View) -> Placement {
    let (rw, rh) = (rect[2] as f32, rect[3] as f32);
    let turned = view.rotate % 180 != 0;
    let (sw, sh) = if turned { (src.1 as f32, src.0 as f32) } else { (src.0 as f32, src.1 as f32) };
    let (kx, ky) = (rw / sw, rh / sh);
    let k = if view.cover { kx.max(ky) } else { kx.min(ky) } * view.zoom.max(1.0);
    // Visible size in rotated-source pixels, and its centre clamped inside the source.
    let (vw, vh) = (rw / k, rh / k);
    let clamp = |c: f32, v: f32, s: f32| if v >= s { s / 2.0 } else { (c * s).clamp(v / 2.0, s - v / 2.0) };
    Placement { k, cx: clamp(view.cx, vw, sw), cy: clamp(view.cy, vh, sh), sw, sh }
}

pub fn paint_cpu(w: usize, h: usize, ops: &[Op]) -> Frame {
    let mut canvas = Frame::new(w, h, [0, 0, 0, 255]);
    for op in ops {
        match op {
            Op::Draw { src, rect, view, opacity } => canvas.draw(src, *rect, *view, *opacity),
            Op::Fill { rect, rgba } => canvas.fill(*rect, *rgba),
            // Only reached in the frame in which the GPU stopped working.
            Op::Texture { .. } => {}
        }
    }
    canvas
}

/// Paints on the GPU if there is one and the user allows it.
pub struct Painter {
    gpu: Option<Arc<Gpu>>,
    /// The GPU was tried and cannot be used.
    broken: bool,
    used_gpu: bool,
}

impl Painter {
    pub fn new() -> Painter {
        Painter { gpu: None, broken: false, used_gpu: false }
    }

    /// The GPU to use now, or None for the CPU.
    pub fn gpu(&mut self, cpu_only: bool) -> Option<Arc<Gpu>> {
        if cpu_only || self.broken {
            return None;
        }
        if self.gpu.is_none() {
            match Gpu::shared() {
                Ok(g) => self.gpu = Some(g),
                Err(e) => {
                    eprintln!("compositing on the CPU: {e:#}");
                    self.broken = true;
                }
            }
        }
        self.gpu.clone()
    }

    pub fn paint(&mut self, w: usize, h: usize, ops: &[Op], cpu_only: bool) -> Frame {
        let done = self.paint_out(w, h, ops, cpu_only, Want { full: true, small: None, yuy2: false });
        done.full.expect("a full picture was asked for")
    }

    /// `paint`, bringing back what is wanted. The CPU has the whole picture anyway and
    /// always gives it, without a smaller copy.
    pub fn paint_out(&mut self, w: usize, h: usize, ops: &[Op], cpu_only: bool, want: Want) -> Painted {
        self.used_gpu = false;
        if let Some(gpu) = self.gpu(cpu_only) {
            match gpu.paint_out(w, h, ops, want) {
                Ok(done) => {
                    self.used_gpu = true;
                    return done;
                }
                Err(e) => {
                    eprintln!("GPU compositing failed, using the CPU: {e:#}");
                    self.broken = true;
                }
            }
        }
        let frame = paint_cpu(w, h, ops);
        let yuy2 = (want.yuy2 && w % 2 == 0).then(|| frame.yuy2());
        Painted { full: Some(frame), small: None, yuy2 }
    }

    /// Stop using the GPU after it failed outside `paint`.
    pub fn give_up(&mut self, why: &anyhow::Error) {
        eprintln!("GPU effects failed, using the CPU: {why:#}");
        self.broken = true;
    }

    pub fn label(&self) -> &'static str {
        if self.used_gpu {
            "GPU"
        } else {
            "CPU"
        }
    }
}
