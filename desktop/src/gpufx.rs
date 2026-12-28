//! The Image and Effects tabs as shaders. Each pass repeats a function of `effects`.
use crate::compose::Op;
use crate::effects::Grade;
use crate::frame::{Shared, View};
use crate::gpu::{bytes, texture, Gpu};
use anyhow::{Context, Result};
use std::sync::Arc;
use wgpu::util::DeviceExt;

const SHADER: &str = r#"
struct P {
    gain: vec4f,        // exposure gain for red, green, blue; contrast
    grade: vec4f,       // saturation in 1/256, low light, retouch, radius
    light: vec4f,       // face x, face y, fill, spotlight
    flags: vec4u,       // direction, warm film, tick, unused
}
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var a: texture_2d<f32>;
@group(0) @binding(2) var b: texture_2d<f32>;
@group(0) @binding(3) var mask: texture_2d<f32>;

@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let c = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(c * 2.0 - 1.0, 0.0, 1.0);
}

fn load(t: texture_2d<f32>, at: vec2i) -> vec3f {
    let size = vec2i(textureDimensions(t));
    return round(textureLoad(t, clamp(at, vec2i(0), size - 1), 0).rgb * 255.0);
}
fn out(v: vec3f) -> vec4f { return vec4f(clamp(v, vec3f(0.0), vec3f(255.0)) / 255.0, 1.0); }

// One direction of the box blur.
@fragment fn blur(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let at = vec2i(pos.xy);
    let step = select(vec2i(1, 0), vec2i(0, 1), p.flags.x == 1u);
    let r = i32(p.grade.w);
    var sum = vec3f(0.0);
    for (var d = -r; d <= r; d++) { sum += load(a, at + step * d); }
    return out(floor(sum / f32(2 * r + 1)));
}

// Keep the person from `a`, take the rest from `b`.
@fragment fn background(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let at = vec2i(pos.xy);
    let size = vec2f(textureDimensions(a));
    let side = f32(textureDimensions(mask).x);
    let f = min(vec2f(at) * (side - 1.0) / size, vec2f(side - 2.0));
    let i = vec2i(f);
    let t = f - vec2f(i);
    let top = mix(textureLoad(mask, i, 0).r, textureLoad(mask, i + vec2i(1, 0), 0).r, t.x);
    let bottom = mix(textureLoad(mask, i + vec2i(0, 1), 0).r, textureLoad(mask, i + vec2i(1, 1), 0).r, t.x);
    let m = clamp((mix(top, bottom, t.y) - 0.3) / 0.4, 0.0, 1.0);
    return out(floor(load(a, at) * m + load(b, at) * (1.0 - m)));
}

@fragment fn grade(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    var x = load(a, vec2i(pos.xy)) / 255.0;
    if p.grade.y > 0.5 { x = pow(x, vec3f(0.7)); }
    x = (x * p.gain.xyz - 0.5) * p.gain.w + 0.5;
    var c = floor(clamp(x, vec3f(0.0), vec3f(1.0)) * 255.0);
    if p.grade.x != 256.0 {
        let y = floor(dot(c, vec3f(54.0, 183.0, 19.0)) / 256.0);
        c = y + floor((c - y) * p.grade.x / 256.0);
    }
    return out(c);
}

// Skin smoothing (`b` is a blurred copy), fill light, spotlight and film grain.
@fragment fn finish(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let at = vec2i(pos.xy);
    let size = vec2f(textureDimensions(a));
    var c = load(a, at);
    if p.grade.z > 0.0 {
        if c.r > 70.0 && c.g > 40.0 && c.b > 20.0 && c.r > c.g && c.g >= c.b - 10.0 && c.r - c.b > 15.0 {
            c = floor(c * (1.0 - p.grade.z) + load(b, at) * p.grade.z);
        }
    }
    if p.light.z > 0.0 || p.light.w > 0.0 {
        let dx = f32(at.x) / size.x - p.light.x;
        let dy = (f32(at.y) / size.y - p.light.y) * size.y / size.x;
        let d = sqrt(dx * dx + dy * dy);
        let lift = p.light.z / 10.0 * 0.6 * max(1.0 - d / 0.6, 0.0);
        var dim = 1.0;
        if p.light.w > 0.0 { dim = 1.0 - clamp((d - 0.18) / 0.25, 0.0, 1.0) * 0.7; }
        c = floor((c + (255.0 - c) * lift) * dim);
    }
    if p.flags.y == 1u {
        let i = u32(at.y) * u32(size.x) + u32(at.x);
        let grain = f32(((i * 2654435761u + p.flags.z * 97u) >> 7u) & 15u) - 7.0;
        c += vec3f(14.0, 4.0, -12.0) + grain;
    }
    return out(c);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Params {
    gain: [f32; 4],
    grade: [f32; 4],
    light: [f32; 4],
    flags: [u32; 4],
}

pub enum Behind<'a> {
    Blur(usize),
    Picture(&'a Shared),
    Green,
}

/// Everything to do to one camera picture.
pub struct Job<'a> {
    pub src: &'a Shared,
    pub rotate: u16,
    /// Size of the result.
    pub size: (usize, usize),
    /// 160x160 person mask and what to put behind the person.
    pub background: Option<(&'a [f32], Behind<'a>)>,
    pub grade: &'a Grade,
    pub retouch: f32,
    pub face: (f32, f32),
    pub fill: f32,
    pub spot: bool,
    pub warm: bool,
    pub tick: u64,
    /// Small shapes drawn on top (AR glasses, sparkles).
    pub shapes: Vec<([i32; 4], [u8; 4])>,
}

struct Images {
    size: (usize, usize),
    /// Two full size pictures to work between, and one for blurred or replacement content.
    work: [wgpu::Texture; 2],
    under: wgpu::Texture,
    small: [wgpu::Texture; 2],
    result: Arc<wgpu::Texture>,
}

pub struct Effects {
    gpu: Arc<Gpu>,
    blur: wgpu::RenderPipeline,
    background: wgpu::RenderPipeline,
    grade: wgpu::RenderPipeline,
    finish: wgpu::RenderPipeline,
    mask: wgpu::Texture,
    images: Option<Images>,
}

impl Effects {
    pub fn new(gpu: Arc<Gpu>) -> Result<Effects> {
        let device = &gpu.device;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let make = |entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: None,
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some(entry), targets: &[Some(wgpu::TextureFormat::Rgba8Unorm.into())], compilation_options: Default::default() }),
                multiview_mask: None,
                cache: None,
            })
        };
        let mask = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: MASK as u32, height: MASK as u32, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let (blur, background, grade, finish) = (make("blur"), make("background"), make("grade"), make("finish"));
        gpu.usable()?;
        Ok(Effects { gpu, blur, background, grade, finish, mask, images: None })
    }

    /// Run one full-picture pass. `uses` lists the bindings the entry point reads.
    fn pass(&self, pipeline: &wgpu::RenderPipeline, params: Params, uses: &[(u32, &wgpu::Texture)], to: &wgpu::Texture) {
        let device = &self.gpu.device;
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytes(&[params]), usage: wgpu::BufferUsages::UNIFORM });
        let views: Vec<_> = uses.iter().map(|(binding, t)| (*binding, t.create_view(&Default::default()))).collect();
        let mut entries: Vec<_> = views.iter().map(|(binding, v)| wgpu::BindGroupEntry { binding: *binding, resource: wgpu::BindingResource::TextureView(v) }).collect();
        // Only `blur`, `grade` and `finish` read the settings.
        if !std::ptr::eq(pipeline, &self.background) {
            entries.push(wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() });
        }
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &pipeline.get_bind_group_layout(0), entries: &entries });
        let view = to.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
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
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
        }
        self.gpu.queue.submit([encoder.finish()]);
    }

    /// Like `Frame::blurred`: blur a quarter size copy and scale it back up.
    fn blurred(&self, images: &Images, from: &wgpu::Texture, radius: usize, to: &wgpu::Texture) -> Result<()> {
        let [small, other] = &images.small;
        let full = |t: &wgpu::Texture| [0, 0, t.width() as i32, t.height() as i32];
        self.gpu.draw_to(small, &[Op::texture(from, full(small))], true)?;
        let params = |direction| Params { grade: [0.0, 0.0, 0.0, radius.max(1) as f32], flags: [direction, 0, 0, 0], ..Default::default() };
        self.pass(&self.blur, params(0), &[(1, small)], other);
        self.pass(&self.blur, params(1), &[(1, other)], small);
        self.gpu.draw_to(to, &[Op::texture(small, full(to))], true)
    }

    pub fn apply(&mut self, job: Job) -> Result<Arc<wgpu::Texture>> {
        let (w, h) = job.size;
        if self.images.as_ref().is_none_or(|i| i.size != job.size) {
            let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;
            let make = |w: usize, h: usize| texture(&self.gpu.device, w, h, usage);
            let (sw, sh) = ((w / 4).max(1), (h / 4).max(1));
            self.images = Some(Images { size: job.size, work: [make(w, h), make(w, h)], under: make(w, h), small: [make(sw, sh), make(sw, sh)], result: Arc::new(make(w, h)) });
        }
        let images = self.images.as_ref().context("no images")?;
        let full = [0, 0, w as i32, h as i32];
        let mut at = 0;
        let view = View { rotate: job.rotate, ..View::default() };
        self.gpu.draw_to(&images.work[at], &[Op::Draw { src: job.src.clone(), rect: full, view, opacity: 1.0 }], true)?;

        if let Some((mask, behind)) = job.background {
            match behind {
                Behind::Blur(radius) => self.blurred(images, &images.work[at], radius, &images.under)?,
                Behind::Picture(picture) => self.gpu.draw_to(&images.under, &[Op::Draw { src: picture.clone(), rect: full, view: View::default(), opacity: 1.0 }], true)?,
                // Chroma green, so the result can be keyed out downstream.
                Behind::Green => self.gpu.draw_to(&images.under, &[Op::Fill { rect: full, rgba: [0, 255, 0, 255] }], true)?,
            }
            self.gpu.queue.write_texture(
                self.mask.as_image_copy(),
                bytes(mask),
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(MASK as u32 * 4), rows_per_image: None },
                self.mask.size(),
            );
            self.pass(&self.background, Params::default(), &[(1, &images.work[at]), (2, &images.under), (3, &self.mask)], &images.work[1 - at]);
            at = 1 - at;
        }

        let g = job.grade;
        if !g.is_neutral() {
            let gain = 2f32.powf(g.exposure);
            let params = Params {
                gain: [gain * (1.0 + g.white_balance * 0.05), gain, gain * (1.0 - g.white_balance * 0.05), 1.0 + g.contrast * 0.1],
                grade: [((1.0 + g.saturation * 0.2) * 256.0).floor(), g.low_light as u32 as f32, 0.0, 0.0],
                ..Default::default()
            };
            self.pass(&self.grade, params, &[(1, &images.work[at])], &images.work[1 - at]);
            at = 1 - at;
        }

        if job.retouch > 0.0 {
            self.blurred(images, &images.work[at], 1, &images.under)?;
        }
        let params = Params {
            grade: [256.0, 0.0, job.retouch.max(0.0) / 12.0, 0.0],
            light: [job.face.0, job.face.1, job.fill.max(0.0), job.spot as u32 as f32],
            flags: [0, job.warm as u32, job.tick as u32, 0],
            ..Default::default()
        };
        self.pass(&self.finish, params, &[(1, &images.work[at]), (2, &images.under)], &images.result);
        if !job.shapes.is_empty() {
            let ops: Vec<Op> = job.shapes.into_iter().map(|(rect, rgba)| Op::Fill { rect, rgba }).collect();
            self.gpu.draw_to(&images.result, &ops, false)?;
        }
        self.gpu.usable()?;
        Ok(images.result.clone())
    }
}

/// Side of the person mask.
pub const MASK: usize = 160;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::{self, Background, Face};
    use crate::frame::Frame;
    use crate::gpu::tests::{difference, gpu, picture};

    #[test]
    fn matches_the_cpu() {
        let Some(gpu) = gpu() else { return };
        let mut fx = Effects::new(gpu.clone()).unwrap();
        // A picture with skin coloured areas, and a round "person" in the middle.
        let mut base = (*picture(640, 360, 255)).clone();
        base.fill([200, 80, 240, 200], [200, 150, 120, 255]);
        let src = Arc::new(base);
        let mask: Vec<f32> = (0..MASK * MASK).map(|i| (1.2 - ((i % MASK) as f32 - 80.0).hypot((i / MASK) as f32 - 90.0) / 60.0).clamp(0.0, 1.0)).collect();
        let replacement = picture(320, 180, 255);
        let neutral = Grade { exposure: 0.0, white_balance: 0.0, saturation: 0.0, contrast: 0.0, low_light: false };
        let strong = Grade { exposure: 0.4, white_balance: 2.0, saturation: -2.0, contrast: 1.5, low_light: true };
        let face = Face { cx: 0.5, cy: 0.4, w: 0.25, eyes: [(0.45, 0.38), (0.55, 0.38)] };

        for case in 0..7 {
            let (mut grade, mut retouch, mut fill, mut spot, mut ar, mut behind) = (&neutral, 0.0, 0.0, false, "None", None);
            match case {
                0 => behind = Some("Blur"),
                1 => behind = Some("Replace"),
                2 => behind = Some("Remove"),
                3 => grade = &strong,
                4 => retouch = 6.0,
                5 => (fill, spot) = (7.0, true),
                _ => ar = "Warm film",
            }
            let mut cpu = (*src).clone();
            if let Some(kind) = behind {
                let bg = match kind {
                    "Blur" => Background::Blur(5),
                    "Replace" => Background::Replace(&replacement),
                    _ => Background::Remove,
                };
                effects::background(&mut cpu, &mask, bg);
            }
            effects::grade(&mut cpu, grade);
            effects::retouch(&mut cpu, retouch);
            effects::light(&mut cpu, Some(face), fill, spot);
            effects::ar(&mut cpu, ar, Some(face), 3);

            let job = Job {
                src: &src,
                rotate: 0,
                size: (640, 360),
                background: behind.map(|k| {
                    let b = match k {
                        "Blur" => Behind::Blur(5),
                        "Replace" => Behind::Picture(&replacement),
                        _ => Behind::Green,
                    };
                    (&mask[..], b)
                }),
                grade,
                retouch,
                face: (face.cx, face.cy),
                fill,
                spot,
                warm: ar == "Warm film",
                tick: 3,
                shapes: effects::shapes(ar, Some(face), 3, 640, 360),
            };
            let out = fx.apply(job).unwrap();
            let got: Frame = gpu.paint(640, 360, &[Op::texture(&out, [0, 0, 640, 360])]).unwrap();
            let (mean, far) = difference(&got, &cpu);
            assert!(mean < 1.5 && far < 0.02, "case {case}: mean {mean}, far {far}");
        }
    }
}
