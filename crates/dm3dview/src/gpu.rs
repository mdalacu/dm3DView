//! Draws the model on eframe's own wgpu device into an offscreen 4× MSAA texture that egui
//! shows as an image. Draws only when something changed.

use eframe::egui;
use eframe::egui_wgpu::{self, wgpu};
use glam::Mat4;
use wgpu::util::DeviceExt;

use crate::model::{Alpha, Model, Vtx};

const SHADER: &str = r#"
struct G {
    mvp: mat4x4<f32>, mv: mat4x4<f32>, opts: vec4<f32>, wire: vec4<f32>,
    vp: mat4x4<f32>, grid: vec4<f32>, grid2: vec4<f32>, cut: vec4<f32>, more: vec4<f32>,
    proj: mat4x4<f32>, cap: vec4<f32>,
};
@group(0) @binding(0) var<uniform> g: G;
struct M { color: vec4<f32>, flags: vec4<f32> };
@group(1) @binding(0) var<uniform> mat: M;
@group(1) @binding(1) var tex: texture_2d<f32>;
@group(1) @binding(2) var samp: sampler;

struct V {
    @builtin(position) pos: vec4<f32>,
    @location(0) n: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) c: vec4<f32>,
    @location(3) vp: vec3<f32>,
};

@vertex
fn vs(@location(0) p: vec3<f32>, @location(1) n: vec3<f32>, @location(2) uv: vec2<f32>,
      @location(3) c: vec4<f32>) -> V {
    var o: V;
    o.pos = g.mvp * vec4<f32>(p, 1.0);
    o.n = (g.mv * vec4<f32>(n, 0.0)).xyz;
    o.vp = (g.mv * vec4<f32>(p, 1.0)).xyz;
    o.uv = uv;
    o.c = c;
    return o;
}

/// Leaves out what is on the far side of the section plane (given in view space).
fn section(p: vec3<f32>) {
    if (g.more.x > 0.5 && dot(g.cut.xyz, p) > g.cut.w) { discard; }
}

fn lin(c: vec3<f32>) -> vec3<f32> { return pow(max(c, vec3<f32>(0.0)), vec3<f32>(2.2)); }

/// Base colour (linear) and alpha of a fragment from material, texture and vertex colour.
fn base_color(v: V) -> vec4<f32> {
    var c = vec4<f32>(lin(mat.color.rgb), mat.color.a);
    if (mat.flags.x > 0.5) {
        c = c * textureSample(tex, samp, v.uv);
    }
    if (mat.flags.y > 0.5) {
        c = vec4<f32>(c.rgb * lin(v.c.rgb), c.a * v.c.a);
    }
    return c;
}

/// Colour of a fragment (linear) and its opacity, lit as the options say.
fn shade(v: V, front: bool) -> vec4<f32> {
    // opts: x = colour mode (0 colours, 1 clay, 2 normals), y = lighting on, z = flat shading.
    let toward = normalize(-v.vp);
    var nf = normalize(cross(dpdx(v.vp), dpdy(v.vp)));
    if (dot(nf, toward) < 0.0) { nf = -nf; }
    var n = v.n;
    if (dot(n, n) < 1e-8 || g.opts.z > 0.5) {
        n = nf;
    } else {
        n = normalize(n);
        if (dot(n, nf) < 0.0) { n = -n; }
        // Normals averaged across a sharp edge: use the face's own (CAD parts stay crisp).
        if (g.wire.w > 0.5 && dot(n, nf) < 0.8) { n = nf; }
    }
    if (g.opts.x > 1.5) {
        // Normals in model space.
        let w = transpose(mat3x3<f32>(g.mv[0].xyz, g.mv[1].xyz, g.mv[2].xyz)) * n;
        return vec4<f32>(w * 0.5 + 0.5, 1.0);
    }
    var base = vec3<f32>(0.62, 0.60, 0.57);
    var spec_k = 0.25;
    var alpha = 1.0;
    if (g.opts.x < 0.5) {
        let c = base_color(v);
        base = c.rgb;
        alpha = c.a;
        spec_k = 0.06;
    }
    var lit = base;
    if (g.opts.y > 0.5) {
        let l1 = normalize(vec3<f32>(-0.35, 0.45, 1.0));
        let l2 = normalize(vec3<f32>(0.6, -0.3, 0.5));
        let d = 0.20 + 0.72 * max(dot(n, l1), 0.0) + 0.22 * max(dot(n, l2), 0.0);
        let h = normalize(l1 + toward);
        let s = spec_k * pow(max(dot(n, h), 0.0), 48.0);
        lit = base * d + vec3<f32>(s);
    }
    if (!front && g.opts.w > 0.5) {
        // Inside of the surface (holes in scans): tinted blue.
        lit = lit * 0.45 + vec3<f32>(0.0, 0.02, 0.10);
    }
    return vec4<f32>(lit, alpha);
}

fn out(c: vec3<f32>) -> vec4<f32> {
    // egui shows the texture as display (gamma-encoded) values.
    return vec4<f32>(pow(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / 2.2)), 1.0);
}

@fragment
fn fs(v: V, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    section(v.vp);
    let c = shade(v, front);
    // flags.z: opacity below which nothing is drawn. In grey everything is solid.
    if (g.opts.x < 0.5 && c.a < mat.flags.z) { discard; }
    if (g.opts.x > 1.5) { return vec4<f32>(c.rgb, 1.0); }
    return out(c.rgb);
}

// Cut open, the inside of a body is painted where the cut goes through it. A sight line is
// inside a body at the cut if beyond it more faces are left than entered: they are counted
// first (backs up, fronts down), then the plane is drawn where the count says so.
@fragment
fn fs_count(v: V) -> @location(0) vec4<f32> {
    section(v.vp);
    return vec4<f32>(0.0);
}

@vertex
fn vs_cap(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    var c = array<vec2<f32>, 6>(vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
                                vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0));
    let n = g.cut.xyz;
    var s = vec3<f32>(1.0, 0.0, 0.0);
    if (abs(n.x) > 0.8) { s = vec3<f32>(0.0, 1.0, 0.0); }
    let a = normalize(cross(n, s));
    let b = cross(n, a);
    return g.proj * vec4<f32>(g.cap.xyz + (a * c[i].x + b * c[i].y) * g.cap.w, 1.0);
}

@fragment
fn fs_cap() -> @location(0) vec4<f32> {
    return out(vec3<f32>(0.66, 0.22, 0.06) * (0.7 + 0.3 * abs(g.cut.z)));
}

// The see-through parts, over everything solid.
@fragment
fn fs_glass(v: V, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    section(v.vp);
    let c = shade(v, front);
    if (c.a >= 0.99 || c.a < 0.004) { discard; }
    return vec4<f32>(out(c.rgb).rgb * c.a, c.a);
}
// A point is a small disc that faces the viewer: more.y pixels wide.
@vertex
fn vs_points(@builtin(vertex_index) i: u32, @location(0) p: vec3<f32>, @location(1) n: vec3<f32>,
             @location(2) uv: vec2<f32>, @location(3) c: vec4<f32>) -> V {
    var q = array<vec2<f32>, 6>(vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
                                vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0));
    var o: V;
    let a = g.mvp * vec4<f32>(p, 1.0);
    o.pos = vec4<f32>(a.xy + q[i] * g.more.y / g.grid2.zw * a.w, a.z, a.w);
    o.n = (g.mv * vec4<f32>(n, 0.0)).xyz;
    o.vp = (g.mv * vec4<f32>(p, 1.0)).xyz;
    o.uv = q[i];
    o.c = c;
    return o;
}

@fragment
fn fs_points(v: V) -> @location(0) vec4<f32> {
    section(v.vp);
    if (dot(v.uv, v.uv) > 1.0) { discard; }
    var c = vec3<f32>(0.55);
    if (g.opts.x < 0.5 && mat.flags.y > 0.5) { c = lin(v.c.rgb); }
    let l = dot(v.n, v.n);
    if (l > 1e-8) {
        let n = v.n / sqrt(l);
        if (g.opts.x > 1.5) {
            let w = transpose(mat3x3<f32>(g.mv[0].xyz, g.mv[1].xyz, g.mv[2].xyz)) * n;
            return vec4<f32>(w * 0.5 + 0.5, 1.0);
        }
        if (g.opts.y > 0.5) {
            c = c * (0.35 + 0.75 * abs(dot(n, normalize(vec3<f32>(-0.35, 0.45, 1.0)))));
        }
    }
    return out(c);
}

// Reference plate: a square on z = grid.z around grid.xy (half size grid.w), millimetres.
struct GV { @builtin(position) pos: vec4<f32>, @location(0) w: vec2<f32> };

@vertex
fn vs_grid(@builtin(vertex_index) i: u32) -> GV {
    var c = array<vec2<f32>, 6>(vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
                                vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0));
    let w = g.grid.xy + c[i] * g.grid.w;
    var o: GV;
    o.pos = g.vp * vec4<f32>(w, g.grid.z, 1.0);
    o.w = w;
    return o;
}

/// Coverage of 1-pixel lines every `step` mm, faded out where they get closer than ~10 px.
fn grid_lines(p: vec2<f32>, step: f32) -> f32 {
    let c = p / step;
    let d = max(fwidth(c), vec2<f32>(1e-6));
    let dist = abs(fract(c - 0.5) - 0.5) / d;
    let l = 1.0 - min(min(dist.x, dist.y), 1.0);
    let spacing = 1.0 / max(d.x, d.y);
    return l * clamp((spacing - 4.0) / 8.0, 0.0, 1.0);
}

@fragment
fn fs_grid(v: GV) -> @location(0) vec4<f32> {
    let r = length(v.w - g.grid.xy) / g.grid.w;
    let fade = 1.0 - smoothstep(0.15, 1.0, r);
    let lines = max(max(0.10 * grid_lines(v.w, 1.0), 0.30 * grid_lines(v.w, 10.0)),
                    0.55 * grid_lines(v.w, 100.0));
    var la = lines * fade;
    var fa = 0.10 * fade;
    if (g.grid2.y < 0.0) {
        // Seen from below: fainter, so the model stays visible.
        la = la * 0.5;
        fa = fa * 0.4;
    }
    // Premultiplied (display values): lines over a faint plate.
    let fill = vec3<f32>(0.42, 0.47, 0.55) * fa;
    let line = vec3<f32>(0.88, 0.91, 0.95) * la;
    return vec4<f32>(line + fill * (1.0 - la), la + fa * (1.0 - la));
}

@fragment
fn fs_wire(v: V) -> @location(0) vec4<f32> {
    section(v.vp);
    return vec4<f32>(g.wire.rgb, 1.0);
}

// Defect edges as quads 3 pixels wide, one instance each: from `first` to `second`; uv.x the
// side (-1 or 1), uv.y 1 at the second end; grid2.zw is the image size in pixels.
@vertex
fn vs_edge(@builtin(vertex_index) i: u32, @location(0) first: vec3<f32>,
           @location(1) second: vec3<f32>, @location(2) unused: vec2<f32>,
           @location(3) c: vec4<f32>) -> V {
    var q = array<vec2<f32>, 6>(vec2<f32>(-1.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
                                vec2<f32>(-1.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0));
    let uv = q[i];
    let p = mix(first, second, uv.y);   // this end
    let n = mix(second, first, uv.y);   // the other one
    var o: V;
    o.n = vec3<f32>(0.0);
    o.uv = uv;
    o.c = c;
    o.vp = (g.mv * vec4<f32>(p, 1.0)).xyz;
    let a = g.mvp * vec4<f32>(p, 1.0);
    let b = g.mvp * vec4<f32>(n, 1.0);
    if (a.w <= 1e-6 || b.w <= 1e-6) {
        // An end behind the camera: leave the edge out.
        o.pos = vec4<f32>(0.0, 0.0, 2.0, 1.0);
        return o;
    }
    var d = (b.xy / b.w - a.xy / a.w) * g.grid2.zw;
    if (uv.y > 0.5) { d = -d; }
    let len = max(length(d), 1e-6);
    // The opacity of its colour stands for its width.
    let side = vec2<f32>(-d.y, d.x) / len * uv.x * 1.5 * c.a;
    o.pos = vec4<f32>(a.xy + side * 2.0 / g.grid2.zw * a.w, a.z, a.w);
    return o;
}

@fragment
fn fs_edge(v: V) -> @location(0) vec4<f32> {
    section(v.vp);
    return vec4<f32>(v.c.rgb, 1.0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Globals {
    pub mvp: [[f32; 4]; 4],
    pub mv: [[f32; 4]; 4],
    /// x colour mode, y lighting, z flat, w tint back faces.
    pub opts: [f32; 4],
    /// rgb wireframe colour, w: normals were computed (flatten sharp edges).
    pub wire: [f32; 4],
    /// World view-projection (the plate is not moved with the model).
    pub vp: [[f32; 4]; 4],
    /// Plate centre x, y, height z, half size (mm).
    pub grid: [f32; 4],
    /// x: plate shown, y: camera above (+1) or below (-1) it, zw: image size in pixels.
    pub grid2: [f32; 4],
    /// Section plane in view space: what has `dot(xyz, p) > w` is left out.
    pub cut: [f32; 4],
    /// x: section on, y: size of a point in pixels, z: paint the inside where it is cut.
    pub more: [f32; 4],
    pub proj: [[f32; 4]; 4],
    /// Centre (in view space) and half size of the painted plane.
    pub cap: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MatU {
    color: [f32; 4],
    flags: [f32; 4],
}

/// What is drawn over the shaded model.
#[derive(Clone, Copy, PartialEq)]
pub struct Overlays {
    /// The triangles' outlines.
    pub wire: bool,
    /// The edges of a CAD part.
    pub lines: bool,
    /// The defect edges given to [`Renderer::set_edges`].
    pub edges: bool,
}

const COLOR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth24PlusStencil8;
/// The count of faces beyond the cut starts here, to go both ways.
const ZERO: u32 = 128;
const MSAA: u32 = 4;

struct Target {
    size: [u32; 2],
    msaa: wgpu::TextureView,
    resolve: wgpu::Texture,
    resolve_view: wgpu::TextureView,
    depth: wgpu::TextureView,
}

struct GpuModel {
    vb: wgpu::Buffer,
    ib: Option<wgpu::Buffer>,
    /// First, count, see-through, material.
    parts: Vec<(u32, u32, bool, wgpu::BindGroup)>,
    points: bool,
}

pub struct Renderer {
    solid: wgpu::RenderPipeline,
    /// For a model cut open: counts the faces beyond the cut, and paints it.
    count: wgpu::RenderPipeline,
    cap: wgpu::RenderPipeline,
    glass: wgpu::RenderPipeline,
    points: wgpu::RenderPipeline,
    wire: Option<wgpu::RenderPipeline>,
    grid: wgpu::RenderPipeline,
    globals: wgpu::Buffer,
    globals_bg: wgpu::BindGroup,
    mat_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// Defect edges (see [`Renderer::set_edges`]): pipeline, ends of each, how many.
    edge: wgpu::RenderPipeline,
    edges: Option<(wgpu::Buffer, u32)>,
    /// The edges of a CAD part, likewise.
    lines: Option<(wgpu::Buffer, u32)>,
    model: Option<GpuModel>,
    target: Option<Target>,
    pub texture_id: Option<egui::TextureId>,
    /// Bytes of the model on the GPU (vertices, indices, textures).
    pub model_bytes: u64,
    drawn: Option<(u64, [u32; 2], Globals, Overlays)>,
}

impl Renderer {
    pub fn new(device: &wgpu::Device) -> Renderer {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("dm3dview"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let mat_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&globals_layout), Some(&mat_layout)],
            immediate_size: 0,
        });
        let grid_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&globals_layout)],
            immediate_size: 0,
        });
        /// How a pipeline differs from drawing solid triangles.
        #[derive(Clone, Copy, PartialEq)]
        enum Kind {
            /// Pushed back a little, so the wireframe sits on top.
            Solid,
            Wire,
            Glass,
            Points,
            Lines,
            Count,
            Cap,
        }
        let attributes = wgpu::vertex_attr_array![
            0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Unorm8x4
        ];
        let pipeline = |layout: &wgpu::PipelineLayout, vs: &str, fs: &str, kind: Kind| {
            let buffers = [Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<Vtx>() as u64,
                step_mode: if matches!(kind, Kind::Points | Kind::Lines) {
                    wgpu::VertexStepMode::Instance
                } else {
                    wgpu::VertexStepMode::Vertex
                },
                attributes: &attributes,
            })];
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: if kind == Kind::Cap { &[] } else { &buffers },
                },
                primitive: wgpu::PrimitiveState {
                    polygon_mode: if kind == Kind::Wire {
                        wgpu::PolygonMode::Line
                    } else {
                        wgpu::PolygonMode::Fill
                    },
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(!matches!(kind, Kind::Glass | Kind::Count)),
                    depth_compare: Some(if kind == Kind::Count {
                        wgpu::CompareFunction::Always
                    } else {
                        wgpu::CompareFunction::LessEqual
                    }),
                    stencil: match kind {
                        Kind::Count => counting(),
                        Kind::Cap => above_zero(),
                        _ => Default::default(),
                    },
                    bias: if matches!(kind, Kind::Solid | Kind::Glass | Kind::Cap) {
                        wgpu::DepthBiasState {
                            constant: 2,
                            slope_scale: 1.5,
                            clamp: 0.0,
                        }
                    } else {
                        Default::default()
                    },
                }),
                multisample: wgpu::MultisampleState {
                    count: MSAA,
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: COLOR,
                        blend: (kind == Kind::Glass)
                            .then_some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: if kind == Kind::Count {
                            wgpu::ColorWrites::empty()
                        } else {
                            wgpu::ColorWrites::ALL
                        },
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        // The edges need no material: the layout with the globals only.
        let edge = pipeline(&grid_layout, "vs_edge", "fs_edge", Kind::Lines);
        let solid = pipeline(&layout, "vs", "fs", Kind::Solid);
        let count = pipeline(&layout, "vs", "fs_count", Kind::Count);
        let cap = pipeline(&grid_layout, "vs_cap", "fs_cap", Kind::Cap);
        let glass = pipeline(&layout, "vs", "fs_glass", Kind::Glass);
        let points = pipeline(&layout, "vs_points", "fs_points", Kind::Points);
        let wire = device
            .features()
            .contains(wgpu::Features::POLYGON_MODE_LINE)
            .then(|| pipeline(&layout, "vs", "fs_wire", Kind::Wire));
        let grid = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("grid"),
            layout: Some(&grid_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_grid"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: MSAA,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_grid"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: COLOR,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &globals_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: globals.as_entire_binding(),
            }],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 8,
            ..Default::default()
        });
        Renderer {
            solid,
            count,
            cap,
            glass,
            points,
            wire,
            grid,
            globals,
            globals_bg,
            mat_layout,
            sampler,
            edge,
            edges: None,
            lines: None,
            model: None,
            target: None,
            texture_id: None,
            model_bytes: 0,
            drawn: None,
        }
    }

    pub fn has_wireframe(&self) -> bool {
        self.wire.is_some()
    }

    /// The edges to draw over the model when asked to: open ones red, over-shared ones yellow.
    /// Replaces the previous set; an empty list removes them.
    /// Returns how many are drawn: all of them, unless the graphics card cannot hold so many.
    pub fn set_edges(
        &mut self,
        device: &wgpu::Device,
        edges: &[crate::analysis::DefectEdge],
    ) -> usize {
        self.drawn = None;
        let color = |shared| {
            if shared {
                [255, 205, 40, 255]
            } else {
                [255, 70, 50, 255]
            }
        };
        // The old ones first: both together may be too much.
        self.edges = None;
        self.edges = segments(device, edges.iter().map(|e| (e.a, e.b, color(e.shared))));
        self.edges.as_ref().map_or(0, |e| e.1 as usize)
    }

    /// Uploads a new model (replacing the old one).
    pub fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        m: &Model,
    ) -> Result<(), String> {
        self.edges = None;
        self.lines = segments(
            device,
            m.lines.iter().map(|l| (l[0], l[1], [22, 25, 32, 105])),
        );
        self.model = None;
        self.drawn = None;
        let need = std::mem::size_of_val(m.verts.as_slice()).max(4 * m.indices.len()) as u64;
        let most = device.limits().max_buffer_size;
        if need > most {
            return Err(format!(
                "too large for this graphics card: {:.1} GB in one piece, it takes {:.1}",
                need as f64 / 1e9,
                most as f64 / 1e9
            ));
        }
        let max = device.limits().max_texture_dimension_2d;
        let textures: Vec<wgpu::TextureView> = m
            .textures
            .iter()
            .map(|t| {
                let (w, h, data) = fit_texture(t, max);
                // Smaller and smaller copies: without them a picture seen from afar sparkles.
                let (levels, data) = with_mips(w, h, &data);
                let tex = device.create_texture_with_data(
                    queue,
                    &wgpu::TextureDescriptor {
                        label: Some("model texture"),
                        size: wgpu::Extent3d {
                            width: w,
                            height: h,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: levels,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba8UnormSrgb,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                    },
                    wgpu::util::TextureDataOrder::LayerMajor,
                    &data,
                );
                tex.create_view(&Default::default())
            })
            .collect();
        let white = device
            .create_texture_with_data(
                queue,
                &wgpu::TextureDescriptor {
                    label: Some("white"),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8UnormSrgb,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &[255; 4],
            )
            .create_view(&Default::default());
        let parts = m
            .parts
            .iter()
            .map(|p| {
                let mat = &m.materials[p.material];
                let tex = mat.texture.and_then(|t| textures.get(t));
                let u = MatU {
                    color: mat.color,
                    flags: [
                        f32::from(u8::from(tex.is_some())),
                        f32::from(u8::from(mat.vcolor)),
                        match mat.alpha {
                            // What is solid of a see-through part; the rest comes after.
                            _ if mat.see_through() => 0.99,
                            Alpha::Opaque => 0.0,
                            Alpha::Mask(c) => c,
                            _ => 0.02,
                        },
                        0.0,
                    ],
                };
                let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: None,
                    contents: bytemuck::bytes_of(&u),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &self.mat_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(tex.unwrap_or(&white)),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&self.sampler),
                        },
                    ],
                });
                (p.start, p.count, mat.see_through(), bg)
            })
            .collect();
        let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("vertices"),
            contents: bytemuck::cast_slice(&m.verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let ib = (!m.points).then(|| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("indices"),
                contents: bytemuck::cast_slice(&m.indices),
                usage: wgpu::BufferUsages::INDEX,
            })
        });
        self.model = Some(GpuModel {
            vb,
            ib,
            parts,
            points: m.points,
        });
        let tex: u64 = m
            .textures
            .iter()
            .map(|t| {
                let (w, h, _) = fit_texture_size(t, max);
                u64::from(w) * u64::from(h) * 4 * 4 / 3
            })
            .sum();
        self.model_bytes = std::mem::size_of_val(m.verts.as_slice()) as u64
            + if m.points {
                0
            } else {
                4 * m.indices.len() as u64
            }
            + tex;
        Ok(())
    }

    /// Renders (if anything changed) at `px` pixels; `gen` changes with the model. With
    /// `measure`, draws every time and waits for the GPU: returns how long it took.
    pub fn render(
        &mut self,
        rs: &egui_wgpu::RenderState,
        px: [u32; 2],
        g: Globals,
        over: Overlays,
        gen_: u64,
        measure: bool,
    ) -> Option<std::time::Duration> {
        let Overlays { wire, lines, edges } = over;
        if measure {
            self.drawn = None;
        }
        let device = &rs.device;
        if self.target.as_ref().is_none_or(|t| t.size != px) {
            let t = Target::new(device, px);
            let mut r = rs.renderer.write();
            match self.texture_id {
                Some(id) => r.update_egui_texture_from_wgpu_texture(
                    device,
                    &t.resolve_view,
                    wgpu::FilterMode::Linear,
                    id,
                ),
                None => {
                    self.texture_id = Some(r.register_native_texture(
                        device,
                        &t.resolve_view,
                        wgpu::FilterMode::Linear,
                    ))
                }
            }
            self.target = Some(t);
            self.drawn = None;
        }
        let key = (gen_, px, g, over);
        if self.drawn == Some(key) {
            return None;
        }
        let t0 = std::time::Instant::now();
        rs.queue
            .write_buffer(&self.globals, 0, bytemuck::bytes_of(&g));
        let t = self.target.as_ref().unwrap();
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("model"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.msaa,
                    depth_slice: None,
                    resolve_target: Some(&t.resolve_view),
                    ops: wgpu::Operations {
                        // Transparent: egui's background gradient shows through.
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(ZERO),
                        store: wgpu::StoreOp::Discard,
                    }),
                }),
                ..Default::default()
            });
            if let Some(m) = &self.model {
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_vertex_buffer(0, m.vb.slice(..));
                if m.points {
                    pass.set_pipeline(&self.points);
                    for (s, n, _, bg) in &m.parts {
                        pass.set_bind_group(1, bg, &[]);
                        pass.draw(0..6, *s..s + n);
                    }
                } else if let Some(ib) = &m.ib {
                    pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    if g.more[2] > 0.5 {
                        pass.set_pipeline(&self.count);
                        for (s, n, _, bg) in &m.parts {
                            pass.set_bind_group(1, bg, &[]);
                            pass.draw_indexed(*s..s + n, 0, 0..1);
                        }
                        pass.set_pipeline(&self.cap);
                        pass.set_stencil_reference(ZERO);
                        pass.draw(0..6, 0..1);
                    }
                    let mut pipes = vec![&self.solid];
                    if wire && let Some(w) = &self.wire {
                        pipes.push(w);
                    }
                    for p in pipes {
                        pass.set_pipeline(p);
                        for (s, n, _, bg) in &m.parts {
                            pass.set_bind_group(1, bg, &[]);
                            pass.draw_indexed(*s..s + n, 0, 0..1);
                        }
                    }
                }
            }
            let both = [(lines, &self.lines), (edges, &self.edges)];
            for (vb, n) in both.iter().filter(|b| b.0).filter_map(|b| b.1.as_ref()) {
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_pipeline(&self.edge);
                pass.set_vertex_buffer(0, vb.slice(..));
                pass.draw(0..6, 0..*n);
            }
            // The plate late: blended over the background, hidden behind the model.
            if g.grid2[0] > 0.5 {
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_pipeline(&self.grid);
                pass.draw(0..6, 0..1);
            }
            // See-through parts over all that is solid (in colour only; grey shows the shape).
            if let Some(m) = self.model.as_ref().filter(|_| g.opts[0] < 0.5)
                && let Some(ib) = &m.ib
                && m.parts.iter().any(|p| p.2)
            {
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_vertex_buffer(0, m.vb.slice(..));
                pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                pass.set_pipeline(&self.glass);
                for (s, n, _, bg) in m.parts.iter().filter(|p| p.2) {
                    pass.set_bind_group(1, bg, &[]);
                    pass.draw_indexed(*s..s + n, 0, 0..1);
                }
            }
        }
        rs.queue.submit([enc.finish()]);
        self.drawn = Some(key);
        if measure {
            rs.device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
            return Some(t0.elapsed());
        }
        None
    }

    /// Bytes of the offscreen images at the current size (4× MSAA colour and depth, resolve).
    pub fn target_bytes(&self) -> u64 {
        self.target.as_ref().map_or(0, |t| {
            u64::from(t.size[0]) * u64::from(t.size[1]) * 4 * (MSAA as u64 * 2 + 1)
        })
    }

    /// The last rendered image as RGBA (straight alpha), for a screenshot.
    pub fn read_image(&self, rs: &egui_wgpu::RenderState) -> Option<(u32, u32, Vec<u8>)> {
        let t = self.target.as_ref()?;
        let [w, h] = t.size;
        let row = (w * 4).next_multiple_of(256);
        let buf = rs.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("screenshot"),
            size: u64::from(row * h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = rs.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            t.resolve.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        rs.queue.submit([enc.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        buf.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        rs.device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
        rx.recv().ok()?.ok()?;
        let data = buf.slice(..).get_mapped_range().ok()?;
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h as usize {
            for px in data[y * row as usize..][..w as usize * 4].chunks_exact(4) {
                // Premultiplied → straight alpha.
                let a = px[3];
                let un = |c: u8| {
                    if a == 0 {
                        0
                    } else {
                        ((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8
                    }
                };
                out.extend_from_slice(&[un(px[0]), un(px[1]), un(px[2]), a]);
            }
        }
        Some((w, h, out))
    }
}

/// Every back of a face adds one, every front takes one away.
fn counting() -> wgpu::StencilState {
    let op = |pass_op| wgpu::StencilFaceState {
        compare: wgpu::CompareFunction::Always,
        fail_op: wgpu::StencilOperation::Keep,
        depth_fail_op: wgpu::StencilOperation::Keep,
        pass_op,
    };
    wgpu::StencilState {
        front: op(wgpu::StencilOperation::DecrementWrap),
        back: op(wgpu::StencilOperation::IncrementWrap),
        read_mask: 0xff,
        write_mask: 0xff,
    }
}

/// Only where the count is above [`ZERO`] (the reference).
fn above_zero() -> wgpu::StencilState {
    let face = wgpu::StencilFaceState {
        compare: wgpu::CompareFunction::Less,
        ..Default::default()
    };
    wgpu::StencilState {
        front: face,
        back: face,
        read_mask: 0xff,
        write_mask: 0,
    }
}

/// Memory of one line of the edge pipeline on the graphics card.
pub const LINE_BYTES: usize = std::mem::size_of::<Vtx>();

/// Lines with a width for the edge pipeline: ends and colour of each. As many as fit.
fn segments(
    device: &wgpu::Device,
    lines: impl Iterator<Item = ([f32; 3], [f32; 3], [u8; 4])>,
) -> Option<(wgpu::Buffer, u32)> {
    let most = device.limits().max_buffer_size / LINE_BYTES as u64;
    let v: Vec<Vtx> = lines
        .take(most.min(u64::from(u32::MAX)) as usize)
        .map(|(a, b, color)| Vtx {
            pos: a,
            normal: b,
            uv: [0.0; 2],
            color,
        })
        .collect();
    if v.is_empty() {
        return None;
    }
    let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("lines"),
        contents: bytemuck::cast_slice(&v),
        usage: wgpu::BufferUsages::VERTEX,
    });
    Some((vb, v.len() as u32))
}

/// Size a texture gets on the GPU (see [`fit_texture`]).
fn fit_texture_size(t: &crate::model::Texture, max: u32) -> (u32, u32, u32) {
    let k = t.w.max(t.h).div_ceil(max).max(1);
    (t.w / k, t.h / k, k)
}

/// The picture followed by copies of half the size each, down to one pixel: how many, and all
/// their pixels. Colours count by their opacity, so that empty ones do not bleed in.
fn with_mips(w: u32, h: u32, rgba: &[u8]) -> (u32, Vec<u8>) {
    use rayon::prelude::*;
    let mut out = Vec::with_capacity(rgba.len() * 4 / 3 + 64);
    out.extend_from_slice(rgba);
    let (mut w, mut h) = (w as usize, h as usize);
    let (mut from, mut levels) = (0, 1);
    while w > 1 || h > 1 {
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let old = &out[from..from + w * h * 4];
        let mut new = vec![0u8; nw * nh * 4];
        new.par_chunks_mut(nw * 4).enumerate().for_each(|(y, row)| {
            for (x, px) in row.chunks_exact_mut(4).enumerate() {
                let mut s = [0u32; 4];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let at = ((2 * y + dy).min(h - 1) * w + (2 * x + dx).min(w - 1)) * 4;
                    let a = u32::from(old[at + 3]);
                    for c in 0..3 {
                        s[c] += u32::from(old[at + c]) * a;
                    }
                    s[3] += a;
                }
                for c in 0..3 {
                    px[c] = ((s[c] + s[3] / 2) / s[3].max(1)) as u8;
                }
                px[3] = ((s[3] + 2) / 4) as u8;
            }
        });
        from = out.len();
        out.extend_from_slice(&new);
        (w, h) = (nw, nh);
        levels += 1;
    }
    (levels, out)
}

/// Shrinks a texture larger than the device allows (box filter by an integer factor).
fn fit_texture(t: &crate::model::Texture, max: u32) -> (u32, u32, std::borrow::Cow<'_, [u8]>) {
    let k = t.w.max(t.h).div_ceil(max).max(1);
    if k == 1 {
        return (t.w, t.h, t.rgba.as_slice().into());
    }
    let (w, h) = (t.w / k, t.h / k);
    let mut out = vec![0u8; w as usize * h as usize * 4];
    for y in 0..h {
        for x in 0..w {
            let mut s = [0u32; 4];
            for dy in 0..k {
                for dx in 0..k {
                    let i = (((y * k + dy) * t.w + x * k + dx) * 4) as usize;
                    for (acc, v) in s.iter_mut().zip(&t.rgba[i..i + 4]) {
                        *acc += u32::from(*v);
                    }
                }
            }
            let o = ((y * w + x) * 4) as usize;
            for (dst, acc) in out[o..o + 4].iter_mut().zip(s) {
                *dst = (acc / (k * k)) as u8;
            }
        }
    }
    (w, h, out.into())
}

impl Target {
    fn new(device: &wgpu::Device, size: [u32; 2]) -> Target {
        let tex = |format, usage, samples| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("view"),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        use wgpu::TextureUsages as U;
        let resolve = tex(
            COLOR,
            U::RENDER_ATTACHMENT | U::TEXTURE_BINDING | U::COPY_SRC,
            1,
        );
        Target {
            size,
            msaa: tex(COLOR, U::RENDER_ATTACHMENT, MSAA).create_view(&Default::default()),
            resolve_view: resolve.create_view(&Default::default()),
            resolve,
            depth: tex(DEPTH, U::RENDER_ATTACHMENT, MSAA).create_view(&Default::default()),
        }
    }
}

/// Helper for callers: a glam matrix as the uniform layout.
pub fn mat(m: Mat4) -> [[f32; 4]; 4] {
    m.to_cols_array_2d()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shaders_are_valid() {
        let m = wgpu::naga::front::wgsl::parse_str(SHADER).expect("parses");
        wgpu::naga::valid::Validator::new(Default::default(), Default::default())
            .validate(&m)
            .expect("is valid");
    }

    #[test]
    fn smaller_copies_of_a_picture() {
        // Two pixels, one of them empty: its colour does not count.
        let (n, d) = with_mips(2, 1, &[200, 100, 0, 255, 0, 0, 250, 0]);
        assert_eq!((n, d.len()), (2, 12));
        assert_eq!(d[8..], [200, 100, 0, 128]);
        assert_eq!(with_mips(5, 3, &[7; 60]).0, 3);
    }
}
