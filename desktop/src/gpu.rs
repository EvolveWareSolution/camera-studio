//! wgpu (Vulkan, Direct3D 12 or OpenGL) version of the compositor.
use crate::compose::{placement, Op};
use crate::frame::{Frame, Pixels, Shared, View};
use crate::yuv::Yuv;
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use wgpu::util::DeviceExt;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// One quad. The fragment shader repeats the mapping of `Frame::draw`.
const DRAW: &str = r#"
struct P {
    rect: vec4f,    // x, y, width, height on the canvas
    place: vec4f,   // cx, cy, k, opacity
    size: vec4f,    // rotated source width and height, canvas width and height
    color: vec4f,
    flags: vec4u,   // mirror, rotation, solid
}
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var linear: sampler;

@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let corner = vec2f(f32(i & 1u), f32((i >> 1u) & 1u));
    let at = (p.rect.xy + corner * p.rect.zw) / p.size.zw;
    return vec4f(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.0, 1.0);
}

@fragment fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    if p.flags.z == 1u { return p.color; }
    var d = pos.xy - p.rect.xy;
    if p.flags.x == 1u { d.x = p.rect.z - d.x; }
    let u = p.place.x + (d.x - p.rect.z / 2.0) / p.place.z;
    let v = p.place.y + (d.y - p.rect.w / 2.0) / p.place.z;
    let sw = p.size.x;
    let sh = p.size.y;
    if u < 0.0 || u >= sw || v < 0.0 || v >= sh { discard; }
    var at = vec2f(u / sw, v / sh);
    if p.flags.y == 90u { at = vec2f(v / sh, (sw - u) / sw); }
    if p.flags.y == 180u { at = vec2f((sw - u) / sw, (sh - v) / sh); }
    if p.flags.y == 270u { at = vec2f((sh - v) / sh, u / sw); }
    let c = textureSampleLevel(tex, linear, at, 0.0);
    return vec4f(c.rgb, c.a * p.place.w);
}
"#;

/// Two pixels of the canvas become one texel holding Y0 U Y1 V, as `Frame::yuy2` does.
const YUY2: &str = r#"
@group(0) @binding(0) var tex: texture_2d<f32>;

@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let c = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(c * 2.0 - 1.0, 0.0, 1.0);
}

@fragment fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let at = vec2i(i32(pos.x) * 2, i32(pos.y));
    let p = textureLoad(tex, at, 0).rgb;
    let q = textureLoad(tex, at + vec2i(1, 0), 0).rgb;
    let k = vec3f(0.2126, 0.7152, 0.0722);
    let a = dot(p, k);
    let b = dot(q, k);
    let y = (a + b) / 2.0;
    let m = (p + q) / 2.0;
    return vec4f(16.0 + 219.0 * a, 128.0 + 224.0 * (m.b - y) / 1.8556, 16.0 + 219.0 * b, 128.0 + 224.0 * (m.r - y) / 1.5748) / 255.0;
}
"#;

/// A decoder's NV12 or I420 picture to RGBA, pixel for pixel.
const CONVERT: &str = r#"
struct C {
    range: vec4f,   // luma offset, luma scale, chroma scale, 1 for NV12
    matrix: vec4f,  // V to red, U and V from green, U to blue
}
@group(0) @binding(0) var<uniform> c: C;
@group(0) @binding(1) var luma: texture_2d<f32>;
@group(0) @binding(2) var first: texture_2d<f32>;
@group(0) @binding(3) var second: texture_2d<f32>;
@group(0) @binding(4) var linear: sampler;

@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let k = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(k * 2.0 - 1.0, 0.0, 1.0);
}

@fragment fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let y = (textureLoad(luma, vec2i(pos.xy), 0).r - c.range.x) * c.range.y;
    // A colour sample sits level with the left pixel of its pair and between the two rows.
    let at = (pos.xy / 2.0 + vec2f(0.25, 0.0)) / vec2f(textureDimensions(first));
    let a = textureSampleLevel(first, linear, at, 0.0);
    let b = textureSampleLevel(second, linear, at, 0.0);
    var uv = vec2f(a.r, b.r);
    if c.range.w == 1.0 { uv = a.rg; }
    uv = (uv - 128.0 / 255.0) * c.range.z;
    return vec4f(y + c.matrix.x * uv.y, y - c.matrix.y * uv.x - c.matrix.z * uv.y, y + c.matrix.w * uv.x, 1.0);
}
"#;

/// The canvas made smaller for the window: four samples for every pixel shown, so that
/// thin lines survive up to a quarter of the size.
const SHRINK: &str = r#"
@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var linear: sampler;

struct V {
    @builtin(position) pos: vec4f,
    @location(0) at: vec2f,
}

@vertex fn vs(@builtin(vertex_index) i: u32) -> V {
    let c = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return V(vec4f(c.x * 2.0 - 1.0, 1.0 - c.y * 2.0, 0.0, 1.0), c);
}

@fragment fn fs(v: V) -> @location(0) vec4f {
    let d = fwidth(v.at) / 4.0;
    return (textureSampleLevel(tex, linear, v.at - d, 0.0) + textureSampleLevel(tex, linear, v.at + d, 0.0)
        + textureSampleLevel(tex, linear, v.at + vec2f(d.x, -d.y), 0.0) + textureSampleLevel(tex, linear, v.at + vec2f(-d.x, d.y), 0.0)) / 4.0;
}
"#;

/// What to bring back from a painted canvas. Reading it all is the costly part.
#[derive(Clone, Copy, PartialEq)]
pub struct Want {
    /// The canvas at its own size.
    pub full: bool,
    /// A smaller copy of this size.
    pub small: Option<(usize, usize)>,
    /// The canvas as YUY2 (even widths only).
    pub yuy2: bool,
}

#[derive(Default)]
pub struct Painted {
    pub full: Option<Frame>,
    pub small: Option<Frame>,
    pub yuy2: Option<Vec<u8>>,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Params {
    rect: [f32; 4],
    place: [f32; 4],
    size: [f32; 4],
    color: [f32; 4],
    flags: [u32; 4],
}

/// Plain numbers only, so the bytes can be handed to the GPU as they are.
pub fn bytes<T: Copy>(v: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast(), std::mem::size_of_val(v)) }
}

struct Target {
    tex: wgpu::Texture,
    buffer: wgpu::Buffer,
    /// The same picture as YUY2, and its readback buffer.
    yuv: wgpu::Texture,
    yuv_buffer: wgpu::Buffer,
    w: usize,
    h: usize,
}

#[derive(Default)]
struct Cache {
    /// The planes of the last unconverted picture of each size and format, filled again each time.
    planes: HashMap<(usize, usize, bool), [wgpu::Texture; 3]>,
    /// Textures of frames that are still alive, by the frame's address.
    frames: HashMap<usize, (Weak<Frame>, Arc<wgpu::Texture>)>,
    /// Textures of dead frames, ready to be filled again.
    spare: Vec<Arc<wgpu::Texture>>,
    targets: Vec<Target>,
    /// Where the canvas is shrunk to, and its readback buffer.
    small: Option<(wgpu::Texture, wgpu::Buffer)>,
}

pub struct Gpu {
    /// Adapter and driver, for `--doctor`.
    pub name: String,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    yuy2: wgpu::RenderPipeline,
    convert: wgpu::RenderPipeline,
    shrink: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    blank: wgpu::Texture,
    cache: Mutex<Cache>,
    /// Set by the error handler or on device loss.
    failed: Arc<AtomicBool>,
}

impl Gpu {
    /// One device for the whole program.
    pub fn shared() -> Result<Arc<Gpu>> {
        static GPU: OnceLock<std::result::Result<Arc<Gpu>, String>> = OnceLock::new();
        GPU.get_or_init(|| Gpu::open().map(Arc::new).map_err(|e| format!("{e:#}"))).clone().map_err(|e| anyhow!(e))
    }

    fn open() -> Result<Gpu> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        // A software renderer is slower than our own CPU code; the variable is for tests.
        let software_ok = std::env::var_os("CAMERA_STUDIO_SOFTWARE_GPU").is_some();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .context("no GPU found")?;
        let info = adapter.get_info();
        // Some OpenGL drivers do not admit to being software, so the name is checked too.
        let name = info.name.to_lowercase();
        let software = info.device_type == wgpu::DeviceType::Cpu || ["llvmpipe", "softpipe", "swiftshader"].iter().any(|s| name.contains(s));
        ensure!(software_ok || !software, "only a software renderer ({})", info.name);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_limits: adapter.limits(), ..Default::default() }))?;
        eprintln!("GPU: {} ({:?})", info.name, info.backend);

        let failed = Arc::new(AtomicBool::new(false));
        let f = failed.clone();
        device.on_uncaptured_error(Arc::new(move |e| {
            eprintln!("GPU error: {e}");
            f.store(true, Ordering::Relaxed);
        }));
        let f = failed.clone();
        device.set_device_lost_callback(move |_, message| {
            eprintln!("GPU lost: {message}");
            f.store(true, Ordering::Relaxed);
        });

        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(DRAW.into()) });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: FORMAT,
                    // The same rule as `frame::blend` on an opaque canvas.
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::SrcAlpha,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent::OVER,
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            multiview_mask: None,
            cache: None,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(YUY2.into()) });
        let yuy2 = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs"), targets: &[Some(FORMAT.into())], compilation_options: Default::default() }),
            multiview_mask: None,
            cache: None,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(CONVERT.into()) });
        let convert = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs"), targets: &[Some(FORMAT.into())], compilation_options: Default::default() }),
            multiview_mask: None,
            cache: None,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(SHRINK.into()) });
        let shrink = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs"), targets: &[Some(FORMAT.into())], compilation_options: Default::default() }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });
        let blank = texture(&device, 1, 1, wgpu::TextureUsages::TEXTURE_BINDING);
        Ok(Gpu { name: format!("{} ({:?}) {}", info.name, info.backend, info.driver_info), device, queue, pipeline, yuy2, convert, shrink, sampler, blank, cache: Default::default(), failed })
    }

    pub fn usable(&self) -> Result<()> {
        ensure!(!self.failed.load(Ordering::Relaxed), "the GPU reported an error");
        Ok(())
    }

    /// The texture holding this frame, uploaded the first time it is seen.
    fn upload(&self, cache: &mut Cache, f: &Shared) -> Result<Arc<wgpu::Texture>> {
        let limit = self.device.limits().max_texture_dimension_2d as usize;
        ensure!(f.w <= limit && f.h <= limit, "a {}x{} picture is too large for this GPU", f.w, f.h);
        let key = Arc::as_ptr(f) as usize;
        if let Some((alive, t)) = cache.frames.get(&key) {
            if alive.upgrade().is_some() {
                return Ok(t.clone());
            }
        }
        let fits = |t: &Arc<wgpu::Texture>| t.width() as usize == f.w && t.height() as usize == f.h;
        let t = match cache.spare.iter().position(fits) {
            Some(i) => cache.spare.swap_remove(i),
            None => {
                let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::RENDER_ATTACHMENT;
                Arc::new(texture(&self.device, f.w, f.h, usage))
            }
        };
        match &f.data {
            Pixels::Yuv(yuv) => self.convert_into(cache, yuv, &t),
            data => self.queue.write_texture(
                t.as_image_copy(),
                data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(f.w as u32 * 4), rows_per_image: None },
                t.size(),
            ),
        }
        if let Some((_, old)) = cache.frames.insert(key, (Arc::downgrade(f), t.clone())) {
            cache.spare.push(old);
        }
        Ok(t)
    }

    /// Upload the planes as they are and let a shader make RGBA of them.
    fn convert_into(&self, cache: &mut Cache, yuv: &Yuv, to: &wgpu::Texture) {
        let (w, h, nv12) = (yuv.w, yuv.h, yuv.nv12);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let chroma = if nv12 { wgpu::TextureFormat::Rg8Unorm } else { wgpu::TextureFormat::R8Unorm };
        if cache.planes.len() >= 4 && !cache.planes.contains_key(&(w, h, nv12)) {
            cache.planes.clear();
        }
        let planes = cache.planes.entry((w, h, nv12)).or_insert_with(|| {
            let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
            let plane = |w, h, format| texture_of(&self.device, w, h, format, usage);
            [plane(w, h, wgpu::TextureFormat::R8Unorm), plane(cw, ch, chroma), plane(cw, ch, chroma)]
        });
        let data = yuv.raw();
        // NV12 has two planes; its third entry repeats the second and is not uploaded.
        for (tex, plane) in planes.iter().zip(yuv.planes()).take(if nv12 { 2 } else { 3 }) {
            let layout = wgpu::TexelCopyBufferLayout { offset: plane.at as u64, bytes_per_row: Some(plane.stride as u32), rows_per_image: None };
            self.queue.write_texture(tex.as_image_copy(), data, layout, tex.size());
        }
        let ([off, ys, cs], matrix) = yuv.matrix();
        let values = [off, ys, cs, if nv12 { 1.0 } else { 0.0 }, matrix[0], matrix[1], matrix[2], matrix[3]];
        let uniform = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytes(&values), usage: wgpu::BufferUsages::UNIFORM });
        let views: Vec<_> = planes.iter().enumerate().map(|(i, t)| if nv12 && i == 2 { &planes[1] } else { t }.create_view(&Default::default())).collect();
        let texture = |binding: u32, i: usize| wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(&views[i]) };
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.convert.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                texture(1, 0),
                texture(2, 1),
                texture(3, 2),
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        let view = to.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.convert);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
        }
        // Submitted now, so that the planes may be filled again for the next picture.
        self.queue.submit([encoder.finish()]);
    }

    /// The bind group for one draw or fill on a `w` x `h` target. None: nothing to draw.
    fn bind(&self, cache: &mut Cache, w: usize, h: usize, op: &Op) -> Result<Option<wgpu::BindGroup>> {
        let size = |sw: f32, sh: f32| [sw, sh, w as f32, h as f32];
        let textured = |src: (usize, usize), rect: [i32; 4], view: View, opacity: f32| {
            let p = placement(src, rect, view);
            Params {
                rect: rect.map(|v| v as f32),
                place: [p.cx, p.cy, p.k, opacity.clamp(0.0, 1.0)],
                size: size(p.sw, p.sh),
                color: [0.0; 4],
                flags: [view.mirror as u32, (view.rotate % 360) as u32, 0, 0],
            }
        };
        let shown = |rect: &[i32; 4]| rect[2] > 0 && rect[3] > 0;
        let (params, tex) = match op {
            Op::Draw { src, rect, view, opacity } if shown(rect) && src.w > 0 && src.h > 0 => {
                (textured((src.w, src.h), *rect, *view, *opacity), Some(self.upload(cache, src)?))
            }
            Op::Texture { tex, rect, view } if shown(rect) => {
                (textured((tex.width() as usize, tex.height() as usize), *rect, *view, 1.0), Some(tex.clone()))
            }
            Op::Fill { rect, rgba } if shown(rect) => {
                let params = Params { rect: rect.map(|v| v as f32), place: [0.0; 4], size: size(1.0, 1.0), color: rgba.map(|c| c as f32 / 255.0), flags: [0, 0, 1, 0] };
                (params, None)
            }
            _ => return Ok(None),
        };
        let view = tex.as_deref().unwrap_or(&self.blank).create_view(&Default::default());
        let uniform = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytes(&[params]), usage: wgpu::BufferUsages::UNIFORM });
        Ok(Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        })))
    }

    fn render(&self, encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView, binds: &[wgpu::BindGroup], clear: bool) {
        let load = if clear { wgpu::LoadOp::Clear(wgpu::Color::BLACK) } else { wgpu::LoadOp::Load };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load, store: wgpu::StoreOp::Store } })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        for bind in binds {
            pass.set_bind_group(0, bind, &[]);
            pass.draw(0..4, 0..1);
        }
    }

    /// Paint `ops` onto a texture that stays on the GPU.
    pub fn draw_to(&self, target: &wgpu::Texture, ops: &[Op], clear: bool) -> Result<()> {
        self.usable()?;
        let mut cache = self.cache.lock().unwrap();
        let (w, h) = (target.width() as usize, target.height() as usize);
        let mut binds = Vec::new();
        for op in ops {
            binds.extend(self.bind(&mut cache, w, h, op)?);
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.render(&mut encoder, &target.create_view(&Default::default()), &binds, clear);
        self.queue.submit([encoder.finish()]);
        Ok(())
    }

    pub fn wait(&self, submitted: wgpu::SubmissionIndex) -> Result<()> {
        self.device.poll(wgpu::PollType::Wait { submission_index: Some(submitted), timeout: Some(std::time::Duration::from_secs(5)) })?;
        Ok(())
    }

    /// Paint `ops` over black and read the result back.
    pub fn paint(&self, w: usize, h: usize, ops: &[Op]) -> Result<Frame> {
        Ok(self.paint_with(w, h, ops, false)?.0)
    }

    /// `paint`, optionally with the same picture as YUY2 (even widths only).
    pub fn paint_with(&self, w: usize, h: usize, ops: &[Op], yuy2: bool) -> Result<(Frame, Option<Vec<u8>>)> {
        let done = self.paint_out(w, h, ops, Want { full: true, small: None, yuy2 })?;
        Ok((done.full.context("no picture")?, done.yuy2))
    }

    /// Paint `ops` over black and read back only what is wanted.
    pub fn paint_out(&self, w: usize, h: usize, ops: &[Op], want: Want) -> Result<Painted> {
        self.usable()?;
        if w == 0 || h == 0 {
            bail!("empty canvas");
        }
        let mut cache = self.cache.lock().unwrap();
        // Frames that nobody holds any more free their textures for reuse.
        let dead: Vec<usize> = cache.frames.iter().filter(|(_, v)| v.0.strong_count() == 0).map(|(k, _)| *k).collect();
        for k in dead {
            if let Some((_, t)) = cache.frames.remove(&k) {
                cache.spare.push(t);
            }
        }
        let excess = cache.spare.len().saturating_sub(6);
        cache.spare.drain(..excess);

        let mut binds = Vec::new();
        for op in ops {
            binds.extend(self.bind(&mut cache, w, h, op)?);
        }

        if !cache.targets.iter().any(|t| t.w == w && t.h == h) {
            let limit = self.device.limits().max_texture_dimension_2d as usize;
            ensure!(w <= limit && h <= limit, "canvas too large for this GPU");
            cache.targets.truncate(3);
            let readback = |size: usize| {
                self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: size as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false })
            };
            let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;
            cache.targets.push(Target {
                tex: texture(&self.device, w, h, usage | wgpu::TextureUsages::TEXTURE_BINDING),
                buffer: readback(row_bytes(w) * h),
                yuv: texture(&self.device, (w / 2).max(1), h, usage),
                yuv_buffer: readback(row_bytes((w / 2).max(1)) * h),
                w,
                h,
            });
        }
        if let Some((sw, sh)) = want.small {
            if !cache.small.as_ref().is_some_and(|(t, _)| (t.width() as usize, t.height() as usize) == (sw, sh)) {
                let tex = texture(&self.device, sw, sh, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
                let buffer = self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (row_bytes(sw) * sh) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
                cache.small = Some((tex, buffer));
            }
        }
        let target = cache.targets.iter().find(|t| t.w == w && t.h == h).unwrap();
        let view = target.tex.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.render(&mut encoder, &view, &binds, true);
        let copy = |encoder: &mut wgpu::CommandEncoder, tex: &wgpu::Texture, buffer: &wgpu::Buffer| {
            let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row_bytes(tex.width() as usize) as u32), rows_per_image: None };
            encoder.copy_texture_to_buffer(tex.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer, layout }, tex.size());
        };
        if want.full {
            copy(&mut encoder, &target.tex, &target.buffer);
        }
        let small = cache.small.as_ref().filter(|_| want.small.is_some());
        if let Some((tex, buffer)) = small {
            let entries = [
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ];
            self.pass(&mut encoder, &self.shrink, &entries, &tex.create_view(&Default::default()));
            copy(&mut encoder, tex, buffer);
        }
        let yuy2 = want.yuy2 && w % 2 == 0;
        if yuy2 {
            self.pack_yuy2(&mut encoder, &view, &target.yuv);
            copy(&mut encoder, &target.yuv, &target.yuv_buffer);
        }
        let submitted = self.queue.submit([encoder.finish()]).context("nothing was submitted")?;
        let frame = |buffer: &wgpu::Buffer, w: usize, h: usize| -> Result<Frame> {
            Ok(Frame { w, h, data: self.unpack(buffer, submitted.clone(), w * 4, h)?.into() })
        };
        let mut done = Painted::default();
        if want.full {
            done.full = Some(frame(&target.buffer, w, h)?);
        }
        if let Some((tex, buffer)) = small {
            done.small = Some(frame(buffer, tex.width() as usize, tex.height() as usize)?);
        }
        if yuy2 {
            done.yuy2 = Some(self.unpack(&target.yuv_buffer, submitted.clone(), w * 2, h)?);
        }
        self.usable()?;
        Ok(done)
    }

    /// One full-picture pass of `pipeline` onto `to`.
    fn pass(&self, encoder: &mut wgpu::CommandEncoder, pipeline: &wgpu::RenderPipeline, entries: &[wgpu::BindGroupEntry], to: &wgpu::TextureView) {
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &pipeline.get_bind_group_layout(0), entries });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: to,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..3, 0..1);
    }

    fn pack_yuy2(&self, encoder: &mut wgpu::CommandEncoder, from: &wgpu::TextureView, to: &wgpu::Texture) {
        let entries = [wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(from) }];
        self.pass(encoder, &self.yuy2, &entries, &to.create_view(&Default::default()));
    }

    /// Read `rows` rows of `len` bytes, dropping the padding of the buffer.
    fn unpack(&self, buffer: &wgpu::Buffer, submitted: wgpu::SubmissionIndex, len: usize, rows: usize) -> Result<Vec<u8>> {
        let data = self.read(buffer, submitted)?;
        let mut out = Vec::with_capacity(len * rows);
        for row in data.chunks(row_bytes(len / 4)) {
            out.extend_from_slice(&row[..len]);
        }
        drop(data);
        buffer.unmap();
        Ok(out)
    }

    /// Wait for `submitted` and map the buffer. The caller unmaps it.
    pub fn read(&self, buffer: &wgpu::Buffer, submitted: wgpu::SubmissionIndex) -> Result<wgpu::BufferView> {
        let (tx, rx) = std::sync::mpsc::channel();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.wait(submitted)?;
        rx.recv_timeout(std::time::Duration::from_secs(5)).context("the GPU did not answer")??;
        Ok(buffer.slice(..).get_mapped_range()?)
    }
}

/// Bytes per row in a readback buffer, which must be a multiple of 256.
pub fn row_bytes(w: usize) -> usize {
    (w * 4).div_ceil(256) * 256
}

pub fn texture(device: &wgpu::Device, w: usize, h: usize, usage: wgpu::TextureUsages) -> wgpu::Texture {
    texture_of(device, w, h, FORMAT, usage)
}

fn texture_of(device: &wgpu::Device, w: usize, h: usize, format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: w as u32, height: h as u32, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::compose::paint_cpu;

    /// GPU tests are opt-in (CAMERA_STUDIO_GPU_TESTS=1), as build servers have no real GPU.
    /// They also run on software Vulkan.
    pub fn gpu() -> Option<Arc<Gpu>> {
        std::env::var_os("CAMERA_STUDIO_GPU_TESTS")?;
        std::env::set_var("CAMERA_STUDIO_SOFTWARE_GPU", "1");
        Gpu::shared().map_err(|e| eprintln!("skipped: {e:#}")).ok()
    }

    pub fn picture(w: usize, h: usize, alpha: u8) -> Shared {
        let data: Vec<u8> = (0..w * h).flat_map(|i| [((i % w) * 255 / w) as u8, ((i / w) * 255 / h) as u8, ((i % w / 16 + i / w / 16) % 2 * 200) as u8, alpha]).collect();
        Arc::new(Frame { w, h, data: data.into() })
    }

    /// Mean absolute difference per channel, and the share of channels off by more than 8.
    pub fn difference(a: &Frame, b: &Frame) -> (f32, f32) {
        assert_eq!((a.w, a.h), (b.w, b.h));
        let d: Vec<u8> = a.data.iter().zip(b.data.iter()).map(|(x, y)| x.abs_diff(*y)).collect();
        (d.iter().map(|&v| v as f32).sum::<f32>() / d.len() as f32, d.iter().filter(|&&v| v > 8).count() as f32 / d.len() as f32)
    }

    #[test]
    fn converts_decoder_pictures_like_the_cpu() {
        let Some(gpu) = gpu() else { return };
        for format in ["NV12", "I420"] {
            for (w, h) in [(640, 360), (322, 182)] {
                let Some((yuv, _)) = crate::yuv::tests::sample(format, w, h, "bt709") else { return };
                let frame = Arc::new(Frame { w, h, data: Pixels::Yuv(Arc::new(yuv)) });
                let full = [0, 0, w as i32, h as i32];
                // Twice, the second time into textures that are used again.
                for _ in 0..2 {
                    let again = Arc::new((*frame).clone());
                    let got = gpu.paint(w, h, &[Op::Draw { src: again, rect: full, view: View::default(), opacity: 1.0 }]).unwrap();
                    let want = Frame { w, h, data: frame.data.to_vec().into() };
                    let (mean, off) = difference(&want, &got);
                    assert!(mean < 1.5 && off < 0.02, "{format} {w}x{h}: {mean} {off}");
                }
            }
        }
    }

    #[test]
    fn brings_back_only_what_is_wanted() {
        let Some(gpu) = gpu() else { return };
        let full = [0, 0, 1280, 720];
        let ops = [Op::Draw { src: picture(1280, 720, 255), rect: full, view: View::default(), opacity: 1.0 }];
        let done = gpu.paint_out(1280, 720, &ops, Want { full: false, small: Some((320, 180)), yuy2: true }).unwrap();
        assert!(done.full.is_none());
        assert_eq!(done.yuy2.unwrap().len(), 1280 * 720 * 2);
        // The right way up and the right colours: compare with the CPU drawing it at that size.
        let want = paint_cpu(320, 180, &[Op::Draw { src: picture(1280, 720, 255), rect: [0, 0, 320, 180], view: View::default(), opacity: 1.0 }]);
        let (mean, _) = difference(&want, &done.small.unwrap());
        assert!(mean < 6.0, "{mean}");
        let none = gpu.paint_out(1280, 720, &ops, Want { full: false, small: None, yuy2: false }).unwrap();
        assert!(none.full.is_none() && none.small.is_none() && none.yuy2.is_none());
    }

    #[test]
    fn yuy2_matches_the_cpu() {
        let Some(gpu) = gpu() else { return };
        for (w, h) in [(640, 360), (406, 720)] {
            let ops = [Op::Draw { src: picture(320, 180, 255), rect: [0, 0, w as i32, h as i32], view: View::default(), opacity: 1.0 }];
            let (rgba, yuy2) = gpu.paint_with(w, h, &ops, true).unwrap();
            let (want, got) = (rgba.yuy2(), yuy2.unwrap());
            assert_eq!(want.len(), got.len());
            let worst = want.iter().zip(&got).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert!(worst <= 1, "{w}x{h}: {worst}");
        }
    }
    #[test]
    fn matches_the_cpu() {
        let Some(gpu) = gpu() else { return };
        let (cam, glass) = (picture(320, 180, 255), picture(64, 64, 128));
        let full = [0, 0, 640, 360];
        let draw = |src: &Shared, rect, view, opacity| Op::Draw { src: src.clone(), rect, view, opacity };
        let mut cases = vec![vec![
            draw(&cam, full, View::default(), 1.0),
            draw(&glass, [40, 30, 200, 120], View { cover: false, ..View::default() }, 1.0),
            draw(&cam, [-100, 200, 300, 200], View::default(), 0.5),
            Op::Fill { rect: [300, 10, 400, 50], rgba: [20, 22, 24, 215] },
        ]];
        for rotate in [0, 90, 180, 270] {
            for mirror in [false, true] {
                cases.push(vec![draw(&cam, [10, 5, 601, 340], View { rotate, mirror, zoom: 1.3, cx: 0.3, cy: 0.8, cover: true }, 1.0)]);
                cases.push(vec![draw(&cam, full, View { rotate, mirror, cover: false, ..View::default() }, 1.0)]);
            }
        }
        for (i, ops) in cases.iter().enumerate() {
            let (mean, far) = difference(&gpu.paint(640, 360, ops).unwrap(), &paint_cpu(640, 360, ops));
            assert!(mean < 1.0 && far < 0.01, "case {i}: mean {mean}, far {far}");
        }
        // A second canvas size, odd widths included.
        let ops = [draw(&cam, [0, 0, 405, 720], View::default(), 1.0)];
        let (mean, _) = difference(&gpu.paint(405, 720, &ops).unwrap(), &paint_cpu(405, 720, &ops));
        assert!(mean < 1.0, "portrait: {mean}");
    }
}
