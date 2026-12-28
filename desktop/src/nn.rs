//! Runs the person segmentation (u2netp) and face detection (BlazeFace) models with
//! wgpu compute shaders. They need only a handful of operations, so no inference
//! library is required. Tensors
//! are stored as planes of four channels, the natural size for a GPU.
use crate::gpu::{bytes, Gpu};
use anyhow::{bail, ensure, Context, Result};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tract_onnx::pb::{GraphProto, NodeProto, TensorProto};
use tract_tflite::tflite;
use wgpu::util::DeviceExt;

const CONV: &str = r#"
struct P { in_w: u32, in_h: u32, out_w: u32, out_h: u32, in_g: u32, out_g: u32, kernel: u32, stride: u32, pad: u32, dilation: u32, pad0: u32, pad1: u32 }
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<storage, read> src: array<vec4f>;
@group(0) @binding(2) var<storage, read_write> dst: array<vec4f>;
@group(0) @binding(3) var<storage, read> weights: array<mat4x4f>;
@group(0) @binding(4) var<storage, read> bias: array<vec4f>;

@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= p.out_w || id.y >= p.out_h { return; }
    let og = id.z;
    var sum = bias[og];
    for (var ky = 0u; ky < p.kernel; ky++) {
        let y = i32(id.y * p.stride + ky * p.dilation) - i32(p.pad);
        if y < 0 || y >= i32(p.in_h) { continue; }
        for (var kx = 0u; kx < p.kernel; kx++) {
            let x = i32(id.x * p.stride + kx * p.dilation) - i32(p.pad);
            if x < 0 || x >= i32(p.in_w) { continue; }
            let at = u32(y) * p.in_w + u32(x);
            let w = (og * p.kernel * p.kernel + ky * p.kernel + kx) * p.in_g;
            for (var ig = 0u; ig < p.in_g; ig++) {
                sum += weights[w + ig] * src[ig * p.in_w * p.in_h + at];
            }
        }
    }
    dst[(og * p.out_h + id.y) * p.out_w + id.x] = sum;
}
"#;

/// Each channel has its own filter.
const DEPTHWISE: &str = r#"
struct P { in_w: u32, in_h: u32, out_w: u32, out_h: u32, in_g: u32, out_g: u32, kernel: u32, stride: u32, pad: u32, dilation: u32, pad0: u32, pad1: u32 }
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<storage, read> src: array<vec4f>;
@group(0) @binding(2) var<storage, read_write> dst: array<vec4f>;
@group(0) @binding(3) var<storage, read> weights: array<vec4f>;
@group(0) @binding(4) var<storage, read> bias: array<vec4f>;

@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= p.out_w || id.y >= p.out_h { return; }
    let g = id.z;
    var sum = bias[g];
    for (var ky = 0u; ky < p.kernel; ky++) {
        let y = i32(id.y * p.stride + ky * p.dilation) - i32(p.pad);
        if y < 0 || y >= i32(p.in_h) { continue; }
        for (var kx = 0u; kx < p.kernel; kx++) {
            let x = i32(id.x * p.stride + kx * p.dilation) - i32(p.pad);
            if x < 0 || x >= i32(p.in_w) { continue; }
            sum += weights[(g * p.kernel + ky) * p.kernel + kx] * src[(g * p.in_h + u32(y)) * p.in_w + u32(x)];
        }
    }
    dst[(g * p.out_h + id.y) * p.out_w + id.x] = sum;
}
"#;

/// Max pooling (2x2, stride 2) and bilinear resizing.
const SPATIAL: &str = r#"
struct P { in_w: u32, in_h: u32, out_w: u32, out_h: u32 }
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<storage, read> src: array<vec4f>;
@group(0) @binding(2) var<storage, read_write> dst: array<vec4f>;

fn texel(g: u32, x: u32, y: u32) -> vec4f {
    return src[(g * p.in_h + min(y, p.in_h - 1u)) * p.in_w + min(x, p.in_w - 1u)];
}

@compute @workgroup_size(8, 8) fn pool(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= p.out_w || id.y >= p.out_h { return; }
    let x = id.x * 2u;
    let y = id.y * 2u;
    let g = id.z;
    dst[(g * p.out_h + id.y) * p.out_w + id.x] = max(max(texel(g, x, y), texel(g, x + 1u, y)), max(texel(g, x, y + 1u), texel(g, x + 1u, y + 1u)));
}

@compute @workgroup_size(8, 8) fn resize(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= p.out_w || id.y >= p.out_h { return; }
    // PyTorch half pixel mapping.
    let scale = vec2f(f32(p.in_w) / f32(p.out_w), f32(p.in_h) / f32(p.out_h));
    let at = max((vec2f(f32(id.x), f32(id.y)) + 0.5) * scale - 0.5, vec2f(0.0));
    let x = u32(at.x);
    let y = u32(at.y);
    let f = fract(at);
    let g = id.z;
    let top = mix(texel(g, x, y), texel(g, x + 1u, y), f.x);
    let bottom = mix(texel(g, x, y + 1u), texel(g, x + 1u, y + 1u), f.x);
    dst[(g * p.out_h + id.y) * p.out_w + id.x] = mix(top, bottom, f.y);
}
"#;

/// Value by value operations.
const POINT: &str = r#"
@group(0) @binding(0) var<storage, read> a: array<vec4f>;
@group(0) @binding(1) var<storage, read_write> dst: array<vec4f>;
@group(0) @binding(2) var<storage, read> b: array<vec4f>;

@compute @workgroup_size(64) fn relu(@builtin(global_invocation_id) id: vec3u) {
    let i = id.x + id.y * 4194240u;
    if i < arrayLength(&dst) { dst[i] = max(a[i], vec4f(0.0)); }
}
@compute @workgroup_size(64) fn sigmoid(@builtin(global_invocation_id) id: vec3u) {
    let i = id.x + id.y * 4194240u;
    if i < arrayLength(&dst) { dst[i] = 1.0 / (1.0 + exp(-a[i])); }
}
@compute @workgroup_size(64) fn add(@builtin(global_invocation_id) id: vec3u) {
    let i = id.x + id.y * 4194240u;
    if i < arrayLength(&dst) { dst[i] = a[i] + b[i]; }
}
"#;

/// Copies one channel; used to join tensors whose channel count is not a multiple of four.
const CHANNEL: &str = r#"
struct P { pixels: u32, src_at: u32, dst_at: u32, pad: u32 }
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<storage, read> src: array<vec4f>;
@group(0) @binding(2) var<storage, read_write> dst: array<vec4f>;

@compute @workgroup_size(64) fn main(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= p.pixels { return; }
    dst[(p.dst_at / 4u) * p.pixels + id.x][p.dst_at % 4u] = src[(p.src_at / 4u) * p.pixels + id.x][p.src_at % 4u];
}
"#;

#[derive(Clone)]
struct Tensor {
    buffer: Arc<wgpu::Buffer>,
    c: usize,
    h: usize,
    w: usize,
}
impl Tensor {
    fn size(&self) -> u64 {
        (self.c.div_ceil(4) * self.h * self.w * 16) as u64
    }
}

enum Step {
    Dispatch { pipeline: usize, bind: wgpu::BindGroup, x: u32, y: u32, z: u32 },
    Copy { from: Arc<wgpu::Buffer>, to: Arc<wgpu::Buffer>, offset: u64, size: u64 },
    Clear(Arc<wgpu::Buffer>),
}

/// The model laid out as a fixed list of GPU commands.
pub struct Net {
    gpu: Arc<Gpu>,
    pipelines: Vec<wgpu::ComputePipeline>,
    steps: Vec<Step>,
    input: Tensor,
    outputs: Vec<Tensor>,
    readback: wgpu::Buffer,
}

// Indices into `pipelines`.
const P_CONV: usize = 0;
const P_POOL: usize = 1;
const P_RESIZE: usize = 2;
const P_RELU: usize = 3;
const P_SIGMOID: usize = 4;
const P_ADD: usize = 5;
const P_CHANNEL: usize = 6;
const P_DEPTHWISE: usize = 7;

fn ints(t: &TensorProto) -> Vec<i64> {
    if !t.int64_data.is_empty() {
        t.int64_data.clone()
    } else {
        t.raw_data.chunks_exact(8).map(|c| i64::from_le_bytes(c.try_into().unwrap())).collect()
    }
}
fn floats(t: &TensorProto) -> Vec<f32> {
    if !t.float_data.is_empty() {
        t.float_data.clone()
    } else {
        t.raw_data.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect()
    }
}
fn attr(n: &NodeProto, name: &str) -> Vec<i64> {
    n.attribute.iter().find(|a| a.name == name).map(|a| if a.ints.is_empty() { vec![a.i] } else { a.ints.clone() }).unwrap_or_default()
}
/// The first of a per-axis attribute, checking that all axes agree.
fn same(n: &NodeProto, name: &str, default: i64) -> Result<u32> {
    let v = attr(n, name);
    ensure!(v.windows(2).all(|p| p[0] == p[1]), "uneven {name} is not supported");
    Ok(v.first().copied().unwrap_or(default) as u32)
}

/// Names the output depends on.
fn needed(graph: &GraphProto) -> HashSet<&str> {
    let mut wanted: HashSet<&str> = graph.output.first().map(|o| o.name.as_str()).into_iter().collect();
    for n in graph.node.iter().rev() {
        if n.output.iter().any(|o| wanted.contains(o.as_str())) {
            wanted.extend(n.input.iter().map(String::as_str));
        }
    }
    wanted
}

fn pipelines(device: &wgpu::Device) -> Vec<wgpu::ComputePipeline> {
    let shader = |source: &str| device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(source.into()) });
    let (conv, spatial, point, channel, depthwise) = (shader(CONV), shader(SPATIAL), shader(POINT), shader(CHANNEL), shader(DEPTHWISE));
    [(&conv, "main"), (&spatial, "pool"), (&spatial, "resize"), (&point, "relu"), (&point, "sigmoid"), (&point, "add"), (&channel, "main"), (&depthwise, "main")]
        .map(|(module, entry)| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: None, layout: None, module, entry_point: Some(entry), compilation_options: Default::default(), cache: None })
        })
        .into_iter()
        .collect()
}

impl Net {
    /// Lay out the ONNX graph for a `channels` x `side` x `side` input.
    pub fn load(gpu: Arc<Gpu>, path: &std::path::Path, channels: usize, side: usize) -> Result<Net> {
        use tract_onnx::prelude::Framework;
        let model = tract_onnx::onnx().proto_model_for_path(path).map_err(|e| anyhow::anyhow!("{e:#}"))?;
        let graph = model.graph.context("no graph")?;
        let device = &gpu.device;
        let pipelines = pipelines(device);

        let constants: HashMap<&str, &TensorProto> = graph.initializer.iter().map(|t| (t.name.as_str(), t)).collect();
        // Small integer values used to compute resize targets.
        let mut numbers: HashMap<String, Vec<i64>> = graph.initializer.iter().filter(|t| t.data_type == 7).map(|t| (t.name.clone(), ints(t))).collect();
        let wanted = needed(&graph);
        let mut last_use: HashMap<&str, usize> = HashMap::new();
        for (i, n) in graph.node.iter().enumerate() {
            n.input.iter().for_each(|name| {
                last_use.insert(name, i);
            });
        }

        let mut spare: HashMap<u64, Vec<Arc<wgpu::Buffer>>> = HashMap::new();
        let make = |spare: &mut HashMap<u64, Vec<Arc<wgpu::Buffer>>>, c: usize, h: usize, w: usize| {
            let size = (c.div_ceil(4) * h * w * 16) as u64;
            let buffer = spare.get_mut(&size).and_then(Vec::pop).unwrap_or_else(|| {
                let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST;
                Arc::new(device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage, mapped_at_creation: false }))
            });
            Tensor { buffer, c, h, w }
        };
        let storage = |data: &[u8]| device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: data, usage: wgpu::BufferUsages::STORAGE });
        let uniform = |data: &[u32]| device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytes(data), usage: wgpu::BufferUsages::UNIFORM });
        let bind = |pipeline: usize, entries: &[(u32, &wgpu::Buffer)]| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipelines[pipeline].get_bind_group_layout(0),
                entries: &entries.iter().map(|(binding, b)| wgpu::BindGroupEntry { binding: *binding, resource: b.as_entire_binding() }).collect::<Vec<_>>(),
            })
        };
        let groups = |n: usize| (n as u32).div_ceil(8);

        let input_name = graph.input.iter().find(|i| !constants.contains_key(i.name.as_str())).context("no input")?.name.clone();
        let input = make(&mut spare, channels, side, side);
        let mut tensors: HashMap<String, Tensor> = HashMap::from([(input_name, input.clone())]);
        let mut steps = Vec::new();

        for (i, n) in graph.node.iter().enumerate() {
            let out = n.output[0].clone();
            if !wanted.contains(out.as_str()) {
                continue;
            }
            let number = |name: &str| numbers.get(name).cloned().with_context(|| format!("unknown value {name}"));
            let tensor = |k: usize| tensors.get(&n.input[k]).cloned().with_context(|| format!("unknown tensor {}", n.input[k]));
            let result = match n.op_type.as_str() {
                "Constant" => {
                    let t = n.attribute.iter().find_map(|a| a.t.as_ref()).context("constant without a value")?;
                    if t.data_type == 7 {
                        numbers.insert(out, ints(t));
                    }
                    continue;
                }
                "Shape" => {
                    let t = tensor(0)?;
                    numbers.insert(out, vec![1, t.c as i64, t.h as i64, t.w as i64]);
                    continue;
                }
                "Gather" => {
                    let v = number(&n.input[0])?;
                    let at = number(&n.input[1])?;
                    numbers.insert(out, at.iter().map(|&a| v[a as usize]).collect());
                    continue;
                }
                "Unsqueeze" | "Cast" => {
                    let v = number(&n.input[0])?;
                    numbers.insert(out, v);
                    continue;
                }
                "Slice" => {
                    let v = number(&n.input[0])?;
                    let start = number(&n.input[1])?[0].max(0) as usize;
                    let end = (number(&n.input[2])?[0].max(0) as usize).min(v.len());
                    numbers.insert(out, v[start.min(end)..end].to_vec());
                    continue;
                }
                "Concat" if numbers.contains_key(&n.input[0]) => {
                    let mut v = Vec::new();
                    for name in &n.input {
                        v.extend(number(name)?);
                    }
                    numbers.insert(out, v);
                    continue;
                }
                "Concat" => {
                    let parts = (0..n.input.len()).map(tensor).collect::<Result<Vec<_>>>()?;
                    let (h, w) = (parts[0].h, parts[0].w);
                    let t = make(&mut spare, parts.iter().map(|p| p.c).sum(), h, w);
                    let aligned = parts[..parts.len() - 1].iter().all(|p| p.c % 4 == 0);
                    let mut channel = 0;
                    for part in &parts {
                        if aligned {
                            steps.push(Step::Copy { from: part.buffer.clone(), to: t.buffer.clone(), offset: (channel / 4 * h * w * 16) as u64, size: part.size() });
                            channel += part.c;
                            continue;
                        }
                        for from in 0..part.c {
                            let p = uniform(&[(h * w) as u32, from as u32, channel as u32, 0]);
                            let bind = bind(P_CHANNEL, &[(0, &p), (1, &part.buffer), (2, &t.buffer)]);
                            steps.push(Step::Dispatch { pipeline: P_CHANNEL, bind, x: ((h * w) as u32).div_ceil(64), y: 1, z: 1 });
                            channel += 1;
                        }
                    }
                    t
                }
                "Conv" => {
                    let a = tensor(0)?;
                    let weights = constants.get(n.input[1].as_str()).context("convolution without weights")?;
                    let &[oc, ic, k, k2] = weights.dims.as_slice() else { bail!("not a 2D convolution") };
                    let (oc, ic, k) = (oc as usize, ic as usize, k as usize);
                    ensure!(k as i64 == k2 && ic == a.c && attr(n, "group").first().is_none_or(|&g| g == 1), "unsupported convolution");
                    let (stride, pad, dilation) = (same(n, "strides", 1)?, same(n, "pads", 0)?, same(n, "dilations", 1)?);
                    let size = |len: usize| (len + 2 * pad as usize - dilation as usize * (k - 1) - 1) / stride as usize + 1;
                    let (w, h) = (size(a.w), size(a.h));
                    let (ig, og) = (ic.div_ceil(4), oc.div_ceil(4));
                    let values = floats(weights);
                    let mut packed = vec![0.0f32; og * k * k * ig * 16];
                    for o in 0..oc {
                        for c in 0..ic {
                            for q in 0..k * k {
                                // Column of the matrix: input lane; row: output lane.
                                packed[((o / 4 * k * k + q) * ig + c / 4) * 16 + (c % 4) * 4 + o % 4] = values[(o * ic + c) * k * k + q];
                            }
                        }
                    }
                    let mut bias = vec![0.0f32; og * 4];
                    if let Some(name) = n.input.get(2) {
                        let b = floats(constants.get(name.as_str()).context("bias is not a constant")?);
                        bias[..b.len()].copy_from_slice(&b);
                    }
                    let t = make(&mut spare, oc, h, w);
                    let p = uniform(&[a.w as u32, a.h as u32, w as u32, h as u32, ig as u32, og as u32, k as u32, stride, pad, dilation, 0, 0]);
                    let bind = bind(P_CONV, &[(0, &p), (1, &a.buffer), (2, &t.buffer), (3, &storage(bytes(&packed))), (4, &storage(bytes(&bias)))]);
                    steps.push(Step::Dispatch { pipeline: P_CONV, bind, x: groups(w), y: groups(h), z: og as u32 });
                    t
                }
                "MaxPool" | "Resize" => {
                    let a = tensor(0)?;
                    let (pipeline, h, w) = if n.op_type == "MaxPool" {
                        ensure!(attr(n, "kernel_shape") == [2, 2] && attr(n, "strides") == [2, 2], "unsupported pooling");
                        (P_POOL, a.h.div_ceil(2), a.w.div_ceil(2))
                    } else {
                        let sizes = number(n.input.get(3).context("resize without sizes")?)?;
                        ensure!(sizes.len() == 4, "unsupported resize");
                        (P_RESIZE, sizes[2] as usize, sizes[3] as usize)
                    };
                    let t = make(&mut spare, a.c, h, w);
                    let p = uniform(&[a.w as u32, a.h as u32, w as u32, h as u32]);
                    let bind = bind(pipeline, &[(0, &p), (1, &a.buffer), (2, &t.buffer)]);
                    steps.push(Step::Dispatch { pipeline, bind, x: groups(w), y: groups(h), z: a.c.div_ceil(4) as u32 });
                    t
                }
                "Relu" | "Sigmoid" | "Add" => {
                    let a = tensor(0)?;
                    let t = make(&mut spare, a.c, a.h, a.w);
                    let (pipeline, bind) = if n.op_type == "Add" {
                        let b = tensor(1)?;
                        ensure!((a.c, a.h, a.w) == (b.c, b.h, b.w), "unsupported broadcast");
                        (P_ADD, bind(P_ADD, &[(0, &a.buffer), (1, &t.buffer), (2, &b.buffer)]))
                    } else {
                        let pipeline = if n.op_type == "Relu" { P_RELU } else { P_SIGMOID };
                        (pipeline, bind(pipeline, &[(0, &a.buffer), (1, &t.buffer)]))
                    };
                    let count = (t.size() / 16) as u32;
                    ensure!(count <= 4194240, "tensor too large");
                    steps.push(Step::Dispatch { pipeline, bind, x: count.div_ceil(64), y: 1, z: 1 });
                    t
                }
                other => bail!("unsupported operation {other}"),
            };
            tensors.insert(out, result);
            // Buffers that nothing reads any more are used again.
            let done: HashSet<&String> = n.input.iter().filter(|name| last_use.get(name.as_str()) == Some(&i)).collect();
            for name in done {
                if let Some(t) = tensors.remove(name) {
                    if !Arc::ptr_eq(&t.buffer, &input.buffer) {
                        spare.entry(t.size()).or_default().push(t.buffer);
                    }
                }
            }
        }

        let output = tensors.get(&graph.output.first().context("no output")?.name).context("output was not computed")?.clone();
        Net::finish(gpu, pipelines, steps, input, vec![output])
    }

    fn finish(gpu: Arc<Gpu>, pipelines: Vec<wgpu::ComputePipeline>, steps: Vec<Step>, input: Tensor, outputs: Vec<Tensor>) -> Result<Net> {
        let size = outputs.iter().map(Tensor::size).sum();
        let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        gpu.usable()?;
        Ok(Net { gpu, pipelines, steps, input, outputs, readback })
    }

    /// Lay out a TensorFlow Lite model. The outputs are what the reshapes at its end
    /// would read: one tensor per detection head, still as a picture.
    pub fn load_tflite(gpu: Arc<Gpu>, path: &std::path::Path) -> Result<Net> {
        use tflite::BuiltinOperator as Kind;
        let file = std::fs::read(path).with_context(|| format!("{}", path.display()))?;
        let model = tflite::root_as_model(&file).map_err(|e| anyhow::anyhow!("{e}"))?;
        let codes = model.operator_codes().context("no operators")?;
        let graph = model.subgraphs().context("no graph")?.get(0);
        let infos = graph.tensors().context("no tensors")?;
        let buffers = model.buffers().context("no buffers")?;
        let device = &gpu.device;
        let pipelines = pipelines(device);

        // NHWC, with a batch of one.
        let shape = |i: i32| -> Result<Vec<usize>> { Ok(infos.get(i as usize).shape().context("no shape")?.iter().map(|d| d as usize).collect()) };
        let raw = |i: i32| -> Result<&[u8]> { Ok(buffers.get(infos.get(i as usize).buffer() as usize).data().context("not a constant")?.bytes()) };
        let make = |c: usize, h: usize, w: usize| {
            let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST;
            let buffer = Arc::new(device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (c.div_ceil(4) * h * w * 16) as u64, usage, mapped_at_creation: false }));
            Tensor { buffer, c, h, w }
        };
        let storage = |data: &[u8]| device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: data, usage: wgpu::BufferUsages::STORAGE });
        let bind = |pipeline: usize, entries: &[(u32, &wgpu::Buffer)]| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipelines[pipeline].get_bind_group_layout(0),
                entries: &entries.iter().map(|(binding, b)| wgpu::BindGroupEntry { binding: *binding, resource: b.as_entire_binding() }).collect::<Vec<_>>(),
            })
        };
        let point = |pipeline: usize, t: &Tensor, entries: &[(u32, &wgpu::Buffer)]| Step::Dispatch { pipeline, bind: bind(pipeline, entries), x: ((t.size() / 16) as u32).div_ceil(64), y: 1, z: 1 };

        let at = graph.inputs().context("no input")?.get(0);
        let &[1, ih, iw, ic] = shape(at)?.as_slice() else { bail!("unexpected input shape") };
        let input = make(ic, ih, iw);
        let mut tensors: HashMap<i32, Tensor> = HashMap::from([(at, input.clone())]);
        // Half precision constants, expanded once here.
        let mut constants: HashMap<i32, Vec<f32>> = HashMap::new();
        let mut reshaped: HashMap<i32, Tensor> = HashMap::new();
        let mut joined: HashMap<i32, Vec<Tensor>> = HashMap::new();
        let mut steps = Vec::new();

        for op in graph.operators().context("no operators")? {
            let code = codes.get(op.opcode_index() as usize);
            let kind = Kind(code.builtin_code().0.max(code.deprecated_builtin_code() as i32));
            let inputs: Vec<i32> = op.inputs().context("no inputs")?.iter().collect();
            let out = op.outputs().context("no outputs")?.get(0);
            let tensor = |k: usize| tensors.get(&inputs[k]).cloned().with_context(|| format!("unknown tensor {}", inputs[k]));
            match kind {
                Kind::DEQUANTIZE => {
                    ensure!(infos.get(inputs[0] as usize).type_() == tflite::TensorType::FLOAT16, "unsupported constant");
                    constants.insert(out, raw(inputs[0])?.chunks_exact(2).map(|b| half(u16::from_le_bytes([b[0], b[1]]))).collect());
                }
                Kind::RESHAPE => {
                    reshaped.insert(out, tensor(0)?);
                }
                Kind::CONCATENATION => {
                    let parts = inputs.iter().map(|i| reshaped.get(i).cloned().context("unsupported concatenation")).collect::<Result<Vec<_>>>()?;
                    joined.insert(out, parts);
                }
                Kind::CONV_2D | Kind::DEPTHWISE_CONV_2D => {
                    let a = tensor(0)?;
                    let depthwise = kind == Kind::DEPTHWISE_CONV_2D;
                    let (same, stride, activation) = if depthwise {
                        let o = op.builtin_options_as_depthwise_conv_2_doptions().context("no options")?;
                        ensure!(o.depth_multiplier() == 1 && o.stride_w() == o.stride_h(), "unsupported convolution");
                        (o.padding() == tflite::Padding::SAME, o.stride_w() as usize, o.fused_activation_function())
                    } else {
                        let o = op.builtin_options_as_conv_2_doptions().context("no options")?;
                        ensure!(o.stride_w() == o.stride_h(), "uneven strides are not supported");
                        (o.padding() == tflite::Padding::SAME, o.stride_w() as usize, o.fused_activation_function())
                    };
                    let &[n0, k, k2, n3] = shape(inputs[1])?.as_slice() else { bail!("not a 2D convolution") };
                    let oc = if depthwise { n3 } else { n0 };
                    ensure!(k == k2 && a.c == if depthwise { oc } else { n3 }, "unsupported convolution");
                    let size = |len: usize| if same { len.div_ceil(stride) } else { (len - k) / stride + 1 };
                    let (w, h) = (size(a.w), size(a.h));
                    // "Same" padding puts the smaller half first.
                    let pad = if same { ((w - 1) * stride + k).saturating_sub(a.w) / 2 } else { 0 };
                    let (ig, og) = (a.c.div_ceil(4), oc.div_ceil(4));
                    let values = constants.get(&inputs[1]).context("convolution without weights")?;
                    let packed = if depthwise {
                        let mut packed = vec![0.0f32; og * k * k * 4];
                        for c in 0..oc {
                            for q in 0..k * k {
                                packed[(c / 4 * k * k + q) * 4 + c % 4] = values[q * oc + c];
                            }
                        }
                        packed
                    } else {
                        let mut packed = vec![0.0f32; og * k * k * ig * 16];
                        for o in 0..oc {
                            for q in 0..k * k {
                                for c in 0..a.c {
                                    packed[((o / 4 * k * k + q) * ig + c / 4) * 16 + (c % 4) * 4 + o % 4] = values[(o * k * k + q) * a.c + c];
                                }
                            }
                        }
                        packed
                    };
                    let mut bias = vec![0.0f32; og * 4];
                    if let Some(name) = inputs.get(2) {
                        let b = constants.get(name).context("bias is not a constant")?;
                        bias[..b.len()].copy_from_slice(b);
                    }
                    let t = make(oc, h, w);
                    let p: [u32; 12] = [a.w as u32, a.h as u32, w as u32, h as u32, ig as u32, og as u32, k as u32, stride as u32, pad as u32, 1, 0, 0];
                    let p = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytes(&p), usage: wgpu::BufferUsages::UNIFORM });
                    let pipeline = if depthwise { P_DEPTHWISE } else { P_CONV };
                    let bind = bind(pipeline, &[(0, &p), (1, &a.buffer), (2, &t.buffer), (3, &storage(bytes(&packed))), (4, &storage(bytes(&bias)))]);
                    steps.push(Step::Dispatch { pipeline, bind, x: (w as u32).div_ceil(8), y: (h as u32).div_ceil(8), z: og as u32 });
                    match activation {
                        tflite::ActivationFunctionType::NONE => {
                            tensors.insert(out, t);
                        }
                        tflite::ActivationFunctionType::RELU => {
                            let r = make(oc, h, w);
                            steps.push(point(P_RELU, &r, &[(0, &t.buffer), (1, &r.buffer)]));
                            tensors.insert(out, r);
                        }
                        other => bail!("unsupported activation {other:?}"),
                    }
                }
                Kind::ADD | Kind::RELU => {
                    let a = tensor(0)?;
                    let t = make(a.c, a.h, a.w);
                    if kind == Kind::ADD {
                        let fused = op.builtin_options_as_add_options().map(|o| o.fused_activation_function());
                        ensure!(fused.is_none_or(|f| f == tflite::ActivationFunctionType::NONE), "unsupported activation");
                        let b = tensor(1)?;
                        ensure!((a.c, a.h, a.w) == (b.c, b.h, b.w), "unsupported broadcast");
                        steps.push(point(P_ADD, &t, &[(0, &a.buffer), (1, &t.buffer), (2, &b.buffer)]));
                    } else {
                        steps.push(point(P_RELU, &t, &[(0, &a.buffer), (1, &t.buffer)]));
                    }
                    tensors.insert(out, t);
                }
                Kind::PAD => {
                    // Only used to add empty channels, which in planes of four is a copy.
                    let a = tensor(0)?;
                    let &[1, h, w, c] = shape(out)?.as_slice() else { bail!("unexpected padded shape") };
                    ensure!((h, w) == (a.h, a.w), "padding of the picture is not supported");
                    let t = make(c, h, w);
                    steps.push(Step::Clear(t.buffer.clone()));
                    steps.push(Step::Copy { from: a.buffer.clone(), to: t.buffer.clone(), offset: 0, size: a.size() });
                    tensors.insert(out, t);
                }
                Kind::MAX_POOL_2D => {
                    let a = tensor(0)?;
                    let o = op.builtin_options_as_pool_2_doptions().context("no options")?;
                    let sizes = [o.filter_width(), o.filter_height(), o.stride_w(), o.stride_h()];
                    ensure!(sizes == [2; 4] && o.fused_activation_function() == tflite::ActivationFunctionType::NONE, "unsupported pooling");
                    let t = make(a.c, a.h.div_ceil(2), a.w.div_ceil(2));
                    let p: [u32; 4] = [a.w as u32, a.h as u32, t.w as u32, t.h as u32];
                    let p = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytes(&p), usage: wgpu::BufferUsages::UNIFORM });
                    let bind = bind(P_POOL, &[(0, &p), (1, &a.buffer), (2, &t.buffer)]);
                    steps.push(Step::Dispatch { pipeline: P_POOL, bind, x: (t.w as u32).div_ceil(8), y: (t.h as u32).div_ceil(8), z: a.c.div_ceil(4) as u32 });
                    tensors.insert(out, t);
                }
                other => bail!("unsupported operation {other:?}"),
            }
        }

        let mut outputs = Vec::new();
        for o in graph.outputs().context("no outputs")? {
            outputs.extend(joined.remove(&o).context("unexpected output")?);
        }
        Net::finish(gpu, pipelines, steps, input, outputs)
    }

    /// `values`: channels x height x width. Returns every output with its channels
    /// last (height x width x channels).
    pub fn run(&self, values: &[f32]) -> Result<Vec<Vec<f32>>> {
        let (c, pixels) = (self.input.c, self.input.h * self.input.w);
        ensure!(values.len() == c * pixels, "wrong input size");
        let mut packed = vec![0.0f32; c.div_ceil(4) * pixels * 4];
        for ch in 0..c {
            for i in 0..pixels {
                packed[(ch / 4 * pixels + i) * 4 + ch % 4] = values[ch * pixels + i];
            }
        }
        let gpu = &self.gpu;
        gpu.queue.write_buffer(&self.input.buffer, 0, bytes(&packed));
        // Short submissions, waited for one by one, so that drawing the video can run in between.
        let mut submitted = None;
        for chunk in self.steps.chunks(16) {
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            for step in chunk {
                match step {
                    Step::Dispatch { pipeline, bind, x, y, z } => {
                        let mut pass = encoder.begin_compute_pass(&Default::default());
                        pass.set_pipeline(&self.pipelines[*pipeline]);
                        pass.set_bind_group(0, bind, &[]);
                        pass.dispatch_workgroups(*x, *y, *z);
                    }
                    Step::Copy { from, to, offset, size } => encoder.copy_buffer_to_buffer(from, 0, to, *offset, *size),
                    Step::Clear(buffer) => encoder.clear_buffer(buffer, 0, None),
                }
            }
            if let Some(previous) = submitted.take() {
                gpu.wait(previous)?;
            }
            submitted = gpu.queue.submit([encoder.finish()]);
        }
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let mut offset = 0;
        for t in &self.outputs {
            encoder.copy_buffer_to_buffer(&t.buffer, 0, &self.readback, offset, t.size());
            offset += t.size();
        }
        let last = gpu.queue.submit([encoder.finish()]).context("nothing was submitted")?;
        let data = gpu.read(&self.readback, last)?;
        let all: Vec<f32> = data.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
        let mut at = 0;
        let out = self
            .outputs
            .iter()
            .map(|t| {
                let pixels = t.h * t.w;
                let planes = &all[at..at + t.size() as usize / 4];
                at += planes.len();
                (0..pixels * t.c).map(|i| planes[(i % t.c / 4 * pixels + i / t.c) * 4 + i % t.c % 4]).collect()
            })
            .collect();
        drop(data);
        self.readback.unmap();
        gpu.usable()?;
        Ok(out)
    }
}

/// IEEE half precision to single.
fn half(v: u16) -> f32 {
    let sign = if v & 0x8000 != 0 { -1.0 } else { 1.0 };
    let (e, m) = ((v >> 10 & 31) as i32, (v & 1023) as f32);
    sign * match e {
        0 => m * 2f32.powi(-24),
        31 => f32::INFINITY,
        _ => (1.0 + m / 1024.0) * 2f32.powi(e - 15),
    }
}
