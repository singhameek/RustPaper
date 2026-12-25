//! wgpu 0.20 runner for scene layers on a Windows host window.
//!
//! The GPU pipeline code is compiled on every platform so type errors are
//! caught during Linux checks; only the surface creation and window-size query
//! are Windows specific. Behaviour without a GPU is untested in CI (the Linux
//! VM has no adapter); the CPU compositor is the tested reference.
//!
//! The runner draws textured image and text layers, particle layers (as small
//! alpha-blended quads over a white texture), honours [[fe_core::PlaybackControl]]
//! (fit, brightness, reduced motion, GPU preference, source rectangle for span
//! mode, playback rate) and uses a layer's validated custom WGSL fragment
//! shader when it compiles, falling back to the built-in pipeline otherwise.
//!
//! Spatial effects (`blur`, `bloom`, `twist`/`warp`, `wave`/`water`) run live
//! on the GPU: a layer with any of them is rendered alone into an offscreen
//! target (same pixels as the CPU patch), filtered by full-frame post-process
//! shaders from [`crate::effects`] in listed order, and composited over the
//! scene with premultiplied-alpha blending. `pulse`, `tint` and `shake` stay
//! folded into the vertex path. The CPU compositor remains the fallback and
//! preview renderer, and its effect maths are unchanged.

#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(windows)]
use std::sync::Arc;
#[cfg(windows)]
use std::time::{Duration, Instant};

use fe_audio::{AudioBus, Spectrum};
use fe_core::{Fit, GpuPreference, PlaybackControl};
use image::RgbaImage;
use wgpu::util::DeviceExt;

use crate::audio::band_level;
use crate::cpu::{parallax_offset, SceneRuntime};
use crate::effects::{self, EffectUniform};
use crate::model::{timeline_value, LayerKind, SceneDocument, SceneLayer};
use crate::particles::simulate;
use crate::{SceneError, SceneOptions};

const MAX_FPS: u32 = 240;
const AUDIO_PULSE_AMOUNT: f32 = 0.10;
const SHAKE_AMPLITUDE: f32 = 6.0;
/// Hard cap on vertices uploaded per frame (bounds particle vertex memory).
const MAX_VERTICES: usize = 300_000;

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct SceneVertex {
    position: [f32; 3],
    uv: [f32; 2],
    color: [f32; 4],
}

impl SceneVertex {
    const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<SceneVertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
            wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: 12,
                shader_location: 1,
                format: wgpu::VertexFormat::Float32x2,
            },
            wgpu::VertexAttribute {
                offset: 20,
                shader_location: 2,
                format: wgpu::VertexFormat::Float32x4,
            },
        ],
    };
}

const SHADER: &str = r#"
struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@group(0) @binding(0) var layer_texture: texture_2d<f32>;
@group(0) @binding(1) var layer_sampler: sampler;

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_position = vec4<f32>(in.position, 1.0);
    out.uv = in.uv;
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let tex = textureSample(layer_texture, layer_sampler, in.uv);
    let color = tex * in.color;
    return color;
}
"#;

struct GpuTexture {
    bind_group: wgpu::BindGroup,
}

/// One draw call: a contiguous range of vertices drawn with the texture (or
/// white quad texture) of layer `index`.
struct DrawCall {
    layer: usize,
    white: bool,
    start: u32,
    count: u32,
}

/// Pipelines for the GPU effect passes (full-screen triangle-list quads).
struct EffectPipelines {
    bright: wgpu::RenderPipeline,
    blur: wgpu::RenderPipeline,
    bloom_add: wgpu::RenderPipeline,
    twist: wgpu::RenderPipeline,
    wave: wgpu::RenderPipeline,
    composite: wgpu::RenderPipeline,
}

/// One offscreen effect render target (same pixel format as the surface).
struct EffectTarget {
    width: u32,
    height: u32,
    view: wgpu::TextureView,
}

pub(crate) struct SceneRenderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    custom_pipelines: Vec<Option<wgpu::RenderPipeline>>,
    white_bind_group: wgpu::BindGroup,
    vertex_buffer: wgpu::Buffer,
    vertex_capacity: usize,
    textures: Vec<Option<GpuTexture>>,
    max_dimension: u32,
    sampler: wgpu::Sampler,
    effect_bind_layout: wgpu::BindGroupLayout,
    effect_pipelines: EffectPipelines,
    fullscreen_quad: wgpu::Buffer,
    targets: [Option<EffectTarget>; 3],
}

/// Picks an adapter honouring the user's [`GpuPreference`], falling back to
/// other adapters so a wallpaper always starts when any adapter exists.
fn pick_adapter(
    instance: &wgpu::Instance,
    surface: &wgpu::Surface<'static>,
    preference: GpuPreference,
) -> Option<wgpu::Adapter> {
    let try_one = |power: wgpu::PowerPreference, fallback: bool| {
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: power,
            compatible_surface: Some(surface),
            force_fallback_adapter: fallback,
        }))
    };
    let (first, second, software_first) = match preference {
        GpuPreference::Auto => (
            wgpu::PowerPreference::HighPerformance,
            wgpu::PowerPreference::LowPower,
            false,
        ),
        GpuPreference::HighPerformance => (
            wgpu::PowerPreference::HighPerformance,
            wgpu::PowerPreference::LowPower,
            false,
        ),
        GpuPreference::LowPower => (
            wgpu::PowerPreference::LowPower,
            wgpu::PowerPreference::HighPerformance,
            false,
        ),
        GpuPreference::Software => (
            wgpu::PowerPreference::LowPower,
            wgpu::PowerPreference::LowPower,
            true,
        ),
    };
    if software_first {
        return try_one(second, true)
            .or_else(|| try_one(first, false))
            .or_else(|| try_one(second, false));
    }
    try_one(first, false)
        .or_else(|| try_one(second, false))
        .or_else(|| try_one(second, true))
}

impl SceneRenderer {
    fn from_surface(
        instance: &wgpu::Instance,
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
        runtime: &SceneRuntime,
        preference: GpuPreference,
    ) -> Result<Self, SceneError> {
        let adapter = pick_adapter(instance, &surface, preference)
            .ok_or_else(|| SceneError::Gpu("no compatible graphics adapter".into()))?;

        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("RustPaper scene device"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::downlevel_defaults()
                    .using_resolution(adapter.limits()),
            },
            None,
        ))
        .map_err(|e| SceneError::Gpu(format!("could not create graphics device: {e}")))?;

        let caps = surface.get_capabilities(&adapter);
        if caps.formats.is_empty() {
            return Err(SceneError::Surface("surface has no formats".into()));
        }
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .unwrap_or(caps.formats[0]);
        let max_dim = adapter.limits().max_texture_dimension_2d.max(1);
        let width = width.clamp(1, max_dim);
        let height = height.clamp(1, max_dim);
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Fifo) {
            wgpu::PresentMode::Fifo
        } else {
            caps.present_modes.first().copied().unwrap_or(wgpu::PresentMode::Fifo)
        };
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width,
            height,
            present_mode,
            alpha_mode: caps.alpha_modes.first().copied().unwrap_or(wgpu::CompositeAlphaMode::Opaque),
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("RustPaper scene texture layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("RustPaper scene pipeline layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let build_pipeline = |label: &str, source: &str| -> wgpu::RenderPipeline {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: "vs_main",
                    buffers: &[SceneVertex::LAYOUT],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: "fs_main",
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview: None,
            })
        };

        let pipeline = build_pipeline("RustPaper scene pipeline", SHADER);

        // GPU effect passes: a shared full-screen bind layout (source texture,
        // sampler, uniform, optional glow texture + sampler) and one pipeline
        // per effect shader. Intermediate passes replace the target; the final
        // composite blends premultiplied alpha over the scene surface.
        let effect_bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("RustPaper scene effect layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let effect_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("RustPaper scene effect pipeline layout"),
            bind_group_layouts: &[&effect_bind_layout],
            push_constant_ranges: &[],
        });
        let vs_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("RustPaper scene effect vertex shader"),
            source: wgpu::ShaderSource::Wgsl(effects::EFFECT_VS.into()),
        });
        let build_effect_pipeline =
            |label: &str, source: &str, blend: Option<wgpu::BlendState>| -> wgpu::RenderPipeline {
                let fs_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some(label),
                    source: wgpu::ShaderSource::Wgsl(source.into()),
                });
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&effect_pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &vs_module,
                        entry_point: "vs_main",
                        buffers: &[SceneVertex::LAYOUT],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &fs_module,
                        entry_point: "fs_main",
                        targets: &[Some(wgpu::ColorTargetState {
                            format,
                            blend,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: Default::default(),
                    }),
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        cull_mode: None,
                        ..Default::default()
                    },
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview: None,
                })
            };
        let effect_pipelines = EffectPipelines {
            bright: build_effect_pipeline("RustPaper scene bright pass", effects::BRIGHT_FS, None),
            blur: build_effect_pipeline("RustPaper scene blur pass", effects::BLUR_FS, None),
            bloom_add: build_effect_pipeline(
                "RustPaper scene bloom add pass",
                effects::BLOOM_ADD_FS,
                None,
            ),
            twist: build_effect_pipeline("RustPaper scene twist pass", effects::TWIST_FS, None),
            wave: build_effect_pipeline("RustPaper scene wave pass", effects::WAVE_FS, None),
            composite: build_effect_pipeline(
                "RustPaper scene effect composite",
                effects::COMPOSITE_FS,
                Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            ),
        };
        let fullscreen_quad_vertices: [SceneVertex; 6] = [
            SceneVertex { position: [-1.0, 1.0, 0.0], uv: [0.0, 0.0], color: [1.0; 4] },
            SceneVertex { position: [1.0, 1.0, 0.0], uv: [1.0, 0.0], color: [1.0; 4] },
            SceneVertex { position: [1.0, -1.0, 0.0], uv: [1.0, 1.0], color: [1.0; 4] },
            SceneVertex { position: [-1.0, 1.0, 0.0], uv: [0.0, 0.0], color: [1.0; 4] },
            SceneVertex { position: [1.0, -1.0, 0.0], uv: [1.0, 1.0], color: [1.0; 4] },
            SceneVertex { position: [-1.0, -1.0, 0.0], uv: [0.0, 1.0], color: [1.0; 4] },
        ];
        let fullscreen_quad = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("RustPaper scene fullscreen quad"),
            contents: bytemuck::cast_slice(&fullscreen_quad_vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });

        // Custom shader pipelines: a bad shader is reported by the GPU
        // validation scope and falls back to the built-in pipeline.
        let mut custom_pipelines: Vec<Option<wgpu::RenderPipeline>> =
            Vec::with_capacity(runtime.shaders.len());
        for (index, source) in runtime.shaders.iter().enumerate() {
            let Some(source) = source else {
                custom_pipelines.push(None);
                continue;
            };
            let label = format!("RustPaper scene custom shader #{index}");
            device.push_error_scope(wgpu::ErrorFilter::Validation);
            let custom = build_pipeline(&label, source);
            let error = pollster::block_on(device.pop_error_scope());
            if error.is_some() {
                log::warn!("scene: custom shader #{index} failed to compile; using built-in pipeline");
                custom_pipelines.push(None);
            } else {
                custom_pipelines.push(Some(custom));
            }
        }

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("RustPaper scene sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let mut textures: Vec<Option<GpuTexture>> = Vec::with_capacity(runtime.textures.len());
        for image in &runtime.textures {
            match image.as_deref() {
                Some(img) => textures.push(Some(upload_texture(
                    &device,
                    &queue,
                    &bind_group_layout,
                    &sampler,
                    img,
                    &caps,
                )?)),
                None => textures.push(None),
            }
        }
        let white = RgbaImage::from_pixel(1, 1, image::Rgba([255, 255, 255, 255]));
        let white_bind_group = upload_texture(&device, &queue, &bind_group_layout, &sampler, &white, &caps)?
            .bind_group;

        // Vertex capacity: six vertices per drawn image/text layer and six per
        // live particle quad, bounded by MAX_VERTICES.
        let mut capacity = 0usize;
        for (layer, texture) in runtime.document.layers.iter().zip(runtime.textures.iter()) {
            let count = match layer.kind {
                LayerKind::Image | LayerKind::Text => {
                    if texture.is_some() && SceneDocument::is_renderable_layer(layer) {
                        6
                    } else {
                        0
                    }
                }
                LayerKind::Particle => {
                    if SceneDocument::is_renderable_particle(layer) {
                        layer
                            .particle
                            .as_ref()
                            .map(|p| p.max_particles.saturating_mul(6))
                            .unwrap_or(0)
                    } else {
                        0
                    }
                }
                LayerKind::Unsupported(_) => 0,
            };
            capacity = capacity.saturating_add(count).min(MAX_VERTICES);
        }
        let vertex_capacity = capacity.max(1);
        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("RustPaper scene vertices"),
            contents: bytemuck::cast_slice(&vec![blank_vertex(); vertex_capacity]),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });

        Ok(Self {
            surface,
            device,
            queue,
            config,
            pipeline,
            custom_pipelines,
            white_bind_group,
            vertex_buffer,
            vertex_capacity,
            textures,
            max_dimension: max_dim,
            sampler,
            effect_bind_layout,
            effect_pipelines,
            fullscreen_quad,
            targets: [None, None, None],
        })
    }

    /// Creates (or reuses) the three offscreen targets used by effect layers.
    /// They match the surface pixel format so the scene pipelines and the
    /// final premultiplied composite work in the same colour space.
    fn ensure_targets(&mut self) {
        let width = self.config.width.max(1);
        let height = self.config.height.max(1);
        if let Some(target) = &self.targets[0] {
            if target.width == width && target.height == height {
                return;
            }
        }
        let mut targets: [Option<EffectTarget>; 3] = [None, None, None];
        for slot in targets.iter_mut() {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("RustPaper scene effect target"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.config.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            *slot = Some(EffectTarget {
                width,
                height,
                view,
            });
        }
        self.targets = targets;
    }

    /// Builds the bind group for one effect pass (source view, sampler, uniform
    /// buffer, optional glow view and sampler).
    fn effect_bind_group(
        &self,
        src: &wgpu::TextureView,
        glow: Option<&wgpu::TextureView>,
        uniform: &EffectUniform,
    ) -> wgpu::BindGroup {
        let buffer = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("RustPaper scene effect uniform"),
            contents: bytemuck::bytes_of(uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let glow = glow.unwrap_or(src);
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("RustPaper scene effect bind group"),
            layout: &self.effect_bind_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(src),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(glow),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        })
    }

    /// Records one full-screen effect pass from `src` (and optional `glow`) into
    /// `dst`, clearing the target first.
    #[allow(clippy::too_many_arguments)]
    fn run_effect_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        src: &wgpu::TextureView,
        glow: Option<&wgpu::TextureView>,
        dst: &wgpu::TextureView,
        uniform: &EffectUniform,
    ) {
        let bind_group = self.effect_bind_group(src, glow, uniform);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("RustPaper scene effect pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: dst,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.set_vertex_buffer(0, self.fullscreen_quad.slice(..));
        pass.draw(0..6, 0..1);
    }

    /// Renders one layer with spatial effects: layer to offscreen target,
    /// effect chain in listed order, then premultiplied composite over the
    /// scene surface (within the layer's screen bounding box).
    #[allow(clippy::too_many_arguments)]
    fn encode_effect_layer(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        surface_view: &wgpu::TextureView,
        call: &DrawCall,
        vertices: &[SceneVertex],
        usable: u32,
        layer: &SceneLayer,
        time: f32,
    ) {
        let start = call.start.min(usable);
        let end = (call.start + call.count).min(usable);
        if end <= start {
            return;
        }
        let slice = &vertices[start as usize..end as usize];
        let mut min = [f32::INFINITY; 2];
        let mut max = [f32::NEG_INFINITY; 2];
        for v in slice {
            min[0] = min[0].min(v.position[0]);
            min[1] = min[1].min(v.position[1]);
            max[0] = max[0].max(v.position[0]);
            max[1] = max[1].max(v.position[1]);
        }
        let Some(rect) = effects::pixel_bounds_from_ndc(min, max, self.config.width, self.config.height)
        else {
            return;
        };
        let tex_size = [self.config.width, self.config.height];
        let (Some(t0), Some(t1), Some(t2)) = (
            self.targets[0].as_ref(),
            self.targets[1].as_ref(),
            self.targets[2].as_ref(),
        ) else {
            return;
        };
        let views = [&t0.view, &t1.view, &t2.view];

        // 1. Render the layer alone into target 0 (transparent clear).
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("RustPaper scene effect layer"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: views[0],
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
            match self.custom_pipelines.get(call.layer).and_then(|p| p.as_ref()) {
                Some(custom) => pass.set_pipeline(custom),
                None => pass.set_pipeline(&self.pipeline),
            }
            if call.white {
                pass.set_bind_group(0, &self.white_bind_group, &[]);
            } else if let Some(Some(gpu)) = self.textures.get(call.layer) {
                pass.set_bind_group(0, &gpu.bind_group, &[]);
            } else {
                return;
            }
            pass.draw(start..end, 0..1);
        }

        // 2. Apply blur/bloom/twist/wave in the order the scene lists them.
        let mut src = 0usize;
        for effect in effects::spatial_effects(layer) {
            match effect {
                effects::GpuEffect::Blur { amount } => {
                    let radius = effects::blur_radius(amount);
                    if radius == 0 {
                        continue;
                    }
                    let dst = (src + 1) % 3;
                    self.run_effect_pass(
                        encoder,
                        &self.effect_pipelines.blur,
                        views[src],
                        None,
                        views[dst],
                        &effects::blur_uniform(rect, tex_size, radius, [1.0, 0.0]),
                    );
                    self.run_effect_pass(
                        encoder,
                        &self.effect_pipelines.blur,
                        views[dst],
                        None,
                        views[src],
                        &effects::blur_uniform(rect, tex_size, radius, [0.0, 1.0]),
                    );
                }
                effects::GpuEffect::Bloom { amount } => {
                    let glow = (src + 1) % 3;
                    let scratch = (src + 2) % 3;
                    let radius = effects::blur_radius(amount).max(1);
                    self.run_effect_pass(
                        encoder,
                        &self.effect_pipelines.bright,
                        views[src],
                        None,
                        views[glow],
                        &effects::bright_uniform(rect, tex_size),
                    );
                    self.run_effect_pass(
                        encoder,
                        &self.effect_pipelines.blur,
                        views[glow],
                        None,
                        views[scratch],
                        &effects::blur_uniform(rect, tex_size, radius, [1.0, 0.0]),
                    );
                    self.run_effect_pass(
                        encoder,
                        &self.effect_pipelines.blur,
                        views[scratch],
                        None,
                        views[glow],
                        &effects::blur_uniform(rect, tex_size, radius, [0.0, 1.0]),
                    );
                    self.run_effect_pass(
                        encoder,
                        &self.effect_pipelines.bloom_add,
                        views[src],
                        Some(views[glow]),
                        views[scratch],
                        &effects::bloom_add_uniform(rect, tex_size, amount),
                    );
                    src = scratch;
                }
                effects::GpuEffect::Twist { amount } => {
                    let dst = (src + 1) % 3;
                    self.run_effect_pass(
                        encoder,
                        &self.effect_pipelines.twist,
                        views[src],
                        None,
                        views[dst],
                        &effects::twist_uniform(rect, tex_size, amount),
                    );
                    src = dst;
                }
                effects::GpuEffect::Wave { amount } => {
                    let dst = (src + 1) % 3;
                    self.run_effect_pass(
                        encoder,
                        &self.effect_pipelines.wave,
                        views[src],
                        None,
                        views[dst],
                        &effects::wave_uniform(rect, tex_size, amount, time),
                    );
                    src = dst;
                }
            }
        }

        // 3. Composite the filtered layer over the scene surface within its
        // bounding box (premultiplied alpha, preserving the surface contents).
        let bind_group = self.effect_bind_group(views[src], None, &effects::composite_uniform(rect, tex_size));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("RustPaper scene effect composite"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: surface_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        pass.set_pipeline(&self.effect_pipelines.composite);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.set_vertex_buffer(0, self.fullscreen_quad.slice(..));
        pass.draw(0..6, 0..1);
    }

    fn resize(&mut self, width: u32, height: u32) {
        let width = width.clamp(1, self.max_dimension);
        let height = height.clamp(1, self.max_dimension);
        if width == self.config.width && height == self.config.height {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    fn render(
        &mut self,
        runtime: &SceneRuntime,
        time: f32,
        inputs: &FrameInputs<'_>,
    ) -> Result<(), SceneError> {
        let frame = match self.surface.get_current_texture() {
            Ok(frame) => frame,
            Err(wgpu::SurfaceError::Lost) | Err(wgpu::SurfaceError::Outdated) => {
                self.surface.configure(&self.device, &self.config);
                return Ok(());
            }
            Err(wgpu::SurfaceError::Timeout) => return Ok(()),
            Err(wgpu::SurfaceError::OutOfMemory) => {
                return Err(SceneError::Surface("surface ran out of memory".into()))
            }
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let (vertices, calls) = build_frame(
            runtime,
            self.config.width,
            self.config.height,
            time,
            inputs,
            self.vertex_capacity,
        );
        let usable = vertices.len().min(self.vertex_capacity);
        if usable > 0 {
            self.queue
                .write_buffer(&self.vertex_buffer, 0, bytemuck::cast_slice(&vertices[..usable]));
        }

        let clear = runtime.document.clear_color;
        let brightness = if inputs.brightness.is_finite() {
            inputs.brightness.clamp(0.1, 1.5) as f64
        } else {
            1.0
        };
        let needs_effects = calls
            .iter()
            .any(|c| effects::has_spatial_effects(&runtime.document.layers[c.layer]));
        if needs_effects {
            self.ensure_targets();
        }
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("RustPaper scene encoder"),
            });
        // Layers are drawn in order. Consecutive plain layers share one surface
        // pass; a layer with spatial effects ends that pass, renders through
        // the offscreen effect chain and composites itself, then the next
        // surface pass resumes with `Load` so the order is preserved.
        let mut index = 0usize;
        let mut first_pass = true;
        loop {
            {
                let load = if first_pass {
                    wgpu::LoadOp::Clear(wgpu::Color {
                        r: (clear[0] as f64 * clear[3] as f64 * brightness).clamp(0.0, 1.0),
                        g: (clear[1] as f64 * clear[3] as f64 * brightness).clamp(0.0, 1.0),
                        b: (clear[2] as f64 * clear[3] as f64 * brightness).clamp(0.0, 1.0),
                        a: 1.0,
                    })
                } else {
                    wgpu::LoadOp::Load
                };
                first_pass = false;
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("RustPaper scene pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
                let mut current_pipeline: Option<usize> = None;
                while index < calls.len() {
                    let call = &calls[index];
                    if call.start >= usable as u32 {
                        index = calls.len();
                        break;
                    }
                    if effects::has_spatial_effects(&runtime.document.layers[call.layer]) {
                        break;
                    }
                    let end = (call.start + call.count).min(usable as u32);
                    if end <= call.start {
                        index += 1;
                        continue;
                    }
                    // `None` means the built-in pipeline; `Some(i)` the custom one.
                    let pipeline_key = if self.custom_pipelines.get(call.layer).map(|p| p.is_some()).unwrap_or(false) {
                        Some(call.layer)
                    } else {
                        None
                    };
                    if current_pipeline != pipeline_key {
                        match pipeline_key {
                            Some(layer_index) => {
                                pass.set_pipeline(self.custom_pipelines[layer_index].as_ref().unwrap())
                            }
                            None => pass.set_pipeline(&self.pipeline),
                        }
                        current_pipeline = pipeline_key;
                    }
                    if call.white {
                        pass.set_bind_group(0, &self.white_bind_group, &[]);
                    } else if let Some(Some(gpu)) = self.textures.get(call.layer) {
                        pass.set_bind_group(0, &gpu.bind_group, &[]);
                    } else {
                        index += 1;
                        continue;
                    }
                    pass.draw(call.start..end, 0..1);
                    index += 1;
                }
            }
            if index >= calls.len() {
                break;
            }
            let call = &calls[index];
            let layer = &runtime.document.layers[call.layer];
            self.encode_effect_layer(
                &mut encoder,
                &view,
                call,
                &vertices,
                usable as u32,
                layer,
                time,
            );
            index += 1;
            if index >= calls.len() {
                break;
            }
        }
        self.queue.submit(Some(encoder.finish()));
        frame.present();
        Ok(())
    }
}

fn blank_vertex() -> SceneVertex {
    SceneVertex {
        position: [0.0; 3],
        uv: [0.0; 2],
        color: [0.0; 4],
    }
}

/// Inputs resolved from the shared playback control for one frame.
struct FrameInputs<'a> {
    spectrum: Option<&'a Spectrum>,
    reduced_motion: bool,
    brightness: f32,
    source_rect: [f32; 4],
    fit: Fit,
    align: [f32; 2],
}

impl<'a> FrameInputs<'a> {
    fn from_control(control: &PlaybackControl, spectrum: Option<&'a Spectrum>) -> Self {
        Self {
            spectrum,
            reduced_motion: control.reduced_motion(),
            brightness: control.brightness(),
            source_rect: control.source_rect(),
            fit: control.fit(),
            align: [0.0, 0.0],
        }
    }
}

/// Scene-to-output projection for every fit mode. Returns
/// `(fit_x, fit_y, off_x, off_y)`.
fn projection_for_fit(
    doc: &SceneDocument,
    out_w: u32,
    out_h: u32,
    fit: Fit,
    align: [f32; 2],
) -> (f32, f32, f32, f32) {
    let dw = if doc.width.is_finite() && doc.width >= 1.0 {
        doc.width
    } else {
        1920.0
    };
    let dh = if doc.height.is_finite() && doc.height >= 1.0 {
        doc.height
    } else {
        1080.0
    };
    let ow = out_w.max(1) as f32;
    let oh = out_h.max(1) as f32;
    let (fx, fy) = match fit {
        Fit::Cover => {
            let f = (ow / dw).max(oh / dh);
            (f, f)
        }
        Fit::Contain | Fit::Tile => {
            let f = (ow / dw).min(oh / dh);
            (f, f)
        }
        Fit::Fill => (ow / dw, oh / dh),
    };
    // Tile anchors the scene at the top-left corner; the others follow the
    // alignment bias (0 = centered).
    let (ax, ay) = if fit == Fit::Tile {
        (-1.0, -1.0)
    } else {
        (align[0].clamp(-1.0, 1.0), align[1].clamp(-1.0, 1.0))
    };
    let slack_x = ow - dw * fx;
    let slack_y = oh - dh * fy;
    let off_x = slack_x * 0.5 * (1.0 + ax);
    let off_y = slack_y * 0.5 * (1.0 + ay);
    (fx, fy, off_x, off_y)
}

fn layer_audio_level(layer: &SceneLayer, spectrum: Option<&Spectrum>) -> f32 {
    let Some(spectrum) = spectrum else {
        return 0.0;
    };
    let band = layer
        .audio_band
        .as_deref()
        .or_else(|| {
            layer
                .particle
                .as_ref()
                .map(|p| p.audio_band.as_str())
                .filter(|b| !b.is_empty())
        })
        .filter(|b| !b.trim().is_empty());
    match band {
        Some(band) => band_level(spectrum, band),
        None => {
            if layer.audio_band.is_some() || layer.has_effect("pulse") {
                let sum: f32 = spectrum[..16].iter().map(|v| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }).sum();
                (sum / 16.0).clamp(0.0, 1.0)
            } else {
                0.0
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push_layer_quad(
    out: &mut Vec<SceneVertex>,
    layer: &SceneLayer,
    out_w: u32,
    out_h: u32,
    natural_w: f32,
    natural_h: f32,
    projection: (f32, f32, f32, f32),
    time: f32,
    inputs: &FrameInputs<'_>,
    capacity: usize,
) -> bool {
    if out.len() + 6 > capacity {
        return false;
    }
    let (fit_x, fit_y, off_x, off_y) = projection;
    let timeline_scale = timeline_value(layer, "scale", time)
        .map(|v| v.clamp(0.0, 16.0))
        .unwrap_or(1.0);
    let timeline_alpha = timeline_value(layer, "alpha", time)
        .map(|v| v.clamp(0.0, 1.0))
        .unwrap_or(1.0);
    let timeline_rotation = timeline_value(layer, "rotation", time)
        .map(|v| if v.is_finite() { v.clamp(-3600.0, 3600.0) } else { 0.0 })
        .unwrap_or(0.0);
    let opacity = layer.alpha.clamp(0.0, 1.0) * timeline_alpha;
    if opacity <= 0.0 || natural_w <= 0.0 || natural_h <= 0.0 {
        return false;
    }
    let band = layer_audio_level(layer, inputs.spectrum);
    let pulse_scale = layer
        .effect_amount("pulse")
        .map(|amount| {
            if inputs.reduced_motion {
                1.0
            } else {
                1.0 + AUDIO_PULSE_AMOUNT * amount * band
            }
        })
        .unwrap_or(1.0);
    let audio_brightness = if layer.audio_band.is_some() && !layer.has_effect("pulse") {
        1.0 + 0.35 * band
    } else {
        1.0
    };
    let hw = natural_w * layer.scale[0] * fit_x * timeline_scale * pulse_scale * 0.5;
    let hh = natural_h * layer.scale[1] * fit_y * timeline_scale * pulse_scale * 0.5;
    if hw.abs() < 1e-6 || hh.abs() < 1e-6 {
        return false;
    }
    let sway = if inputs.reduced_motion {
        [0.0, 0.0]
    } else {
        parallax_offset(layer.parallax, time)
    };
    let mut cx = layer.origin[0] * fit_x + off_x + sway[0];
    let mut cy = layer.origin[1] * fit_y + off_y + sway[1];
    let shake = layer.effect_amount("shake").unwrap_or(0.0);
    if shake > 0.0 && !inputs.reduced_motion {
        cx += SHAKE_AMPLITUDE * shake * (time * 37.0).sin();
        cy += SHAKE_AMPLITUDE * shake * (time * 29.0).cos();
    }
    let theta = (layer.angles_deg[2] + timeline_rotation).to_radians();
    let (sin_t, cos_t) = theta.sin_cos();
    let w = out_w.max(1) as f32;
    let h = out_h.max(1) as f32;
    let to_ndc = |px: f32, py: f32| -> [f32; 3] {
        [px / w * 2.0 - 1.0, 1.0 - py / h * 2.0, 0.0]
    };
    let world = |lx: f32, ly: f32| -> [f32; 3] {
        let wx = cx + lx * cos_t - ly * sin_t;
        let wy = cy + lx * sin_t + ly * cos_t;
        to_ndc(wx, wy)
    };
    let tl = world(-hw, -hh);
    let tr = world(hw, -hh);
    let br = world(hw, hh);
    let bl = world(-hw, hh);

    // Tint effect folds into the vertex colour.
    let mut tint = [1.0f32; 3];
    for spec in &layer.effect_specs {
        if spec.canonical() == Some("tint") {
            let color = spec.color.unwrap_or([1.0, 0.8, 0.6]);
            let amount = spec.amount.clamp(0.0, 4.0);
            for c in 0..3 {
                tint[c] = (1.0 + (color[c].clamp(0.0, 4.0) - 1.0) * amount).clamp(0.0, 4.0);
            }
        }
    }
    let brightness = if inputs.brightness.is_finite() {
        inputs.brightness.clamp(0.1, 1.5)
    } else {
        1.0
    };
    let color = [
        (layer.color[0].clamp(0.0, 4.0) * brightness * audio_brightness * tint[0]).clamp(0.0, 4.0),
        (layer.color[1].clamp(0.0, 4.0) * brightness * audio_brightness * tint[1]).clamp(0.0, 4.0),
        (layer.color[2].clamp(0.0, 4.0) * brightness * audio_brightness * tint[2]).clamp(0.0, 4.0),
        opacity.clamp(0.0, 1.0),
    ];
    let r = inputs.source_rect;
    let u0 = r[0];
    let v0 = r[1];
    let u1 = r[2];
    let v1 = r[3];
    let v = |p: [f32; 3], uv: [f32; 2]| SceneVertex { position: p, uv, color };
    out.extend_from_slice(&[
        v(tl, [u0, v0]),
        v(tr, [u1, v0]),
        v(br, [u1, v1]),
        v(tl, [u0, v0]),
        v(br, [u1, v1]),
        v(bl, [u0, v1]),
    ]);
    true
}

#[allow(clippy::too_many_arguments)]
fn push_particle_quads(
    out: &mut Vec<SceneVertex>,
    layer: &SceneLayer,
    seed: u64,
    out_w: u32,
    out_h: u32,
    projection: (f32, f32, f32, f32),
    time: f32,
    inputs: &FrameInputs<'_>,
    capacity: usize,
) -> bool {
    let Some(spec) = layer.particle.as_ref() else {
        return false;
    };
    if !SceneDocument::is_renderable_particle(layer) {
        return false;
    }
    let (fit_x, fit_y, off_x, off_y) = projection;
    let timeline_scale = timeline_value(layer, "scale", time)
        .map(|v| v.clamp(0.0, 16.0))
        .unwrap_or(1.0);
    let timeline_alpha = timeline_value(layer, "alpha", time)
        .map(|v| v.clamp(0.0, 1.0))
        .unwrap_or(1.0);
    let opacity = layer.alpha.clamp(0.0, 1.0) * timeline_alpha;
    if opacity <= 0.0 {
        return false;
    }
    let sway = if inputs.reduced_motion {
        [0.0, 0.0]
    } else {
        parallax_offset(layer.parallax, time)
    };
    let origin = [
        layer.origin[0] * fit_x + off_x + sway[0],
        layer.origin[1] * fit_y + off_y + sway[1],
    ];
    let band = layer_audio_level(layer, inputs.spectrum);
    let sim_time = if inputs.reduced_motion { 0.0 } else { time };
    let particles = simulate(spec, origin, sim_time, seed, band);
    let brightness = if inputs.brightness.is_finite() {
        inputs.brightness.clamp(0.1, 1.5)
    } else {
        1.0
    };
    let w = out_w.max(1) as f32;
    let h = out_h.max(1) as f32;
    for particle in particles {
        if out.len() + 6 > capacity {
            break;
        }
        let cx = origin[0] + particle.offset[0] * fit_x * timeline_scale;
        let cy = origin[1] + particle.offset[1] * fit_y * timeline_scale;
        let radius = (particle.radius * fit_x * timeline_scale).max(0.5);
        if !cx.is_finite() || !cy.is_finite() {
            continue;
        }
        let alpha = (particle.alpha * spec.alpha * opacity).clamp(0.0, 1.0);
        if alpha <= 0.0 {
            continue;
        }
        let color = [
            (layer.color[0].clamp(0.0, 4.0) * spec.color[0] * brightness).clamp(0.0, 4.0),
            (layer.color[1].clamp(0.0, 4.0) * spec.color[1] * brightness).clamp(0.0, 4.0),
            (layer.color[2].clamp(0.0, 4.0) * spec.color[2] * brightness).clamp(0.0, 4.0),
            alpha,
        ];
        let to_ndc = |px: f32, py: f32| -> [f32; 3] {
            [px / w * 2.0 - 1.0, 1.0 - py / h * 2.0, 0.0]
        };
        let tl = to_ndc(cx - radius, cy - radius);
        let tr = to_ndc(cx + radius, cy - radius);
        let br = to_ndc(cx + radius, cy + radius);
        let bl = to_ndc(cx - radius, cy + radius);
        let v = |p: [f32; 3]| SceneVertex {
            position: p,
            uv: [0.5, 0.5],
            color,
        };
        out.extend_from_slice(&[v(tl), v(tr), v(br), v(tl), v(br), v(bl)]);
    }
    true
}

/// Builds every vertex and draw call for one frame.
fn build_frame(
    runtime: &SceneRuntime,
    out_w: u32,
    out_h: u32,
    time: f32,
    inputs: &FrameInputs<'_>,
    capacity: usize,
) -> (Vec<SceneVertex>, Vec<DrawCall>) {
    let doc = &runtime.document;
    let projection = projection_for_fit(doc, out_w, out_h, inputs.fit, inputs.align);
    let mut out: Vec<SceneVertex> = Vec::new();
    let mut calls: Vec<DrawCall> = Vec::new();
    let time = if time.is_finite() { time } else { 0.0 };
    for (index, layer) in doc.layers.iter().enumerate() {
        let start = out.len() as u32;
        let white = match layer.kind {
            LayerKind::Image | LayerKind::Text => {
                let Some(Some(texture)) = runtime.textures.get(index) else {
                    continue;
                };
                if !SceneDocument::is_renderable_layer(layer) {
                    continue;
                }
                let (tw, th) = (texture.width() as f32, texture.height() as f32);
                if push_layer_quad(
                    &mut out, layer, out_w, out_h, tw, th, projection, time, inputs, capacity,
                ) {
                    false
                } else {
                    continue;
                }
            }
            LayerKind::Particle => {
                if push_particle_quads(
                    &mut out, layer, index as u64, out_w, out_h, projection, time, inputs, capacity,
                ) {
                    true
                } else {
                    continue;
                }
            }
            LayerKind::Unsupported(_) => continue,
        };
        let count = out.len() as u32 - start;
        if count > 0 {
            calls.push(DrawCall {
                layer: index,
                white,
                start,
                count,
            });
        }
    }
    (out, calls)
}

fn upload_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    image: &RgbaImage,
    caps: &wgpu::SurfaceCapabilities,
) -> Result<GpuTexture, SceneError> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Err(SceneError::Render("texture has zero size".into()));
    }
    let size = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("RustPaper scene layer texture"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::ImageCopyTexture {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        image.as_raw(),
        wgpu::ImageDataLayout {
            offset: 0,
            bytes_per_row: Some(4 * width),
            rows_per_image: Some(height),
        },
        size,
    );
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("RustPaper scene layer bind group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    let _ = caps;
    Ok(GpuTexture { bind_group })
}

#[cfg(windows)]
fn query_window_size(hwnd: isize, fallback: (u32, u32)) -> (u32, u32) {
    use std::ffi::c_void;
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
    if hwnd == 0 {
        return fallback;
    }
    let mut rect = RECT::default();
    let ok = unsafe { GetClientRect(HWND(hwnd as *mut c_void), &mut rect).is_ok() };
    if ok {
        let w = (rect.right - rect.left).max(0) as u32;
        let h = (rect.bottom - rect.top).max(0) as u32;
        if w > 0 && h > 0 {
            return (w, h);
        }
    }
    fallback
}

#[cfg(not(windows))]
fn query_window_size(_hwnd: isize, fallback: (u32, u32)) -> (u32, u32) {
    fallback
}

#[cfg(windows)]
fn create_surface(
    instance: &wgpu::Instance,
    hwnd: isize,
) -> Result<wgpu::Surface<'static>, SceneError> {
    if hwnd == 0 {
        return Err(SceneError::Surface("host window handle is null".into()));
    }
    let handle = std::ptr::NonNull::new(hwnd as *mut std::ffi::c_void)
        .ok_or_else(|| SceneError::Surface("host window handle is null".into()))?;
    let raw_window = raw_window_handle::Win32WindowHandle::new(
        std::num::NonZeroIsize::new(handle.as_ptr() as isize)
            .ok_or_else(|| SceneError::Surface("invalid window handle".into()))?,
    );
    let raw_display = raw_window_handle::WindowsDisplayHandle::new();
    let target = wgpu::SurfaceTargetUnsafe::RawHandle {
        raw_display_handle: raw_window_handle::RawDisplayHandle::Windows(raw_display),
        raw_window_handle: raw_window_handle::RawWindowHandle::Win32(raw_window),
    };
    unsafe { instance.create_surface_unsafe(target) }
        .map_err(|e| SceneError::Surface(format!("could not create surface: {e}")))
}

/// Drains the Win32 message queue of the calling thread (which owns the host
/// window). Returns true when a `WM_QUIT` message arrived.
#[cfg(windows)]
fn pump_messages() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage, WM_QUIT,
    };
    let mut msg = MSG::default();
    let mut quit = false;
    // SAFETY: standard message pump on the thread that owns the host window.
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                quit = true;
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    quit
}

#[cfg(windows)]
pub(crate) fn run(
    hwnd: isize,
    content: &std::path::Path,
    control: PlaybackControl,
    audio: Option<AudioBus>,
    options: SceneOptions,
) -> Result<(), SceneError> {
    let runtime = Arc::new(SceneRuntime::load(content)?);
    for warning in &runtime.runtime_warnings {
        log::warn!("scene: {warning}");
    }

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::DX12,
        ..Default::default()
    });
    let surface = create_surface(&instance, hwnd)?;
    let size = query_window_size(hwnd, (runtime.document.width as u32, runtime.document.height as u32));
    let mut renderer = SceneRenderer::from_surface(&instance, surface, size.0, size.1, &runtime, control.gpu())?;

    let mut last = Instant::now();
    let mut time = 0.0f32;
    let mut next_frame = Instant::now();
    // A scene that starts paused still draws one frame, then freezes on it.
    let mut painted_once = false;

    while !control.is_stopped() {
        // Pump the window's messages on every pass, paused or not.
        if pump_messages() {
            break;
        }
        if control.is_paused() && painted_once {
            last = Instant::now();
            next_frame = last;
            std::thread::sleep(Duration::from_millis(15));
            continue;
        }
        let fps = control.fps_cap().clamp(1, MAX_FPS);
        let interval = Duration::from_secs_f64(1.0 / fps as f64);
        let now = Instant::now();
        if now < next_frame {
            std::thread::sleep((next_frame - now).min(Duration::from_millis(8)));
            continue;
        }
        let dt = now.saturating_duration_since(last).as_secs_f32().min(0.1);
        last = now;
        next_frame = now + interval;
        // Playback speed scales scene time.
        time += dt * control.rate();

        let size = query_window_size(hwnd, (renderer.config.width, renderer.config.height));
        renderer.resize(size.0, size.1);

        let spectrum = if options.audio_enabled {
            audio.as_ref().map(|bus| bus.snapshot())
        } else {
            None
        };
        let inputs = FrameInputs::from_control(&control, spectrum.as_ref());
        renderer.render(&runtime, time, &inputs)?;
        painted_once = true;
    }
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn run(
    _hwnd: isize,
    _content: &std::path::Path,
    _control: PlaybackControl,
    _audio: Option<AudioBus>,
    _options: SceneOptions,
) -> Result<(), SceneError> {
    Err(SceneError::UnsupportedPlatform)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SceneDocument;
    use fe_audio::SPECTRUM_BINS;
    use std::sync::Arc;

    fn doc() -> SceneDocument {
        SceneDocument::from_json_str(
            r#"{"general":{"orthogonalprojection":{"width":100,"height":50}},"objects":[]}"#,
        )
        .unwrap()
    }

    #[test]
    fn projection_honours_fit_and_alignment() {
        let doc = doc();
        // 100x50 scene into a 200x200 output.
        let cover = projection_for_fit(&doc, 200, 200, Fit::Cover, [0.0, 0.0]);
        assert_eq!((cover.0, cover.1), (4.0, 4.0));
        assert_eq!((cover.2, cover.3), (-100.0, 0.0));
        let contain = projection_for_fit(&doc, 200, 200, Fit::Contain, [0.0, 0.0]);
        assert_eq!((contain.0, contain.1), (2.0, 2.0));
        assert_eq!((contain.2, contain.3), (0.0, 50.0));
        // Alignment top-left packs contain-mode content to the top-left corner.
        let top_left = projection_for_fit(&doc, 200, 200, Fit::Contain, [-1.0, -1.0]);
        assert_eq!((top_left.2, top_left.3), (0.0, 0.0));
        let fill = projection_for_fit(&doc, 200, 200, Fit::Fill, [0.0, 0.0]);
        assert_eq!((fill.0, fill.1), (2.0, 4.0));
        assert_eq!((fill.2, fill.3), (0.0, 0.0));
        let tile = projection_for_fit(&doc, 200, 200, Fit::Tile, [1.0, 1.0]);
        assert_eq!((tile.0, tile.1), (2.0, 2.0));
        assert_eq!((tile.2, tile.3), (0.0, 0.0), "tile anchors top-left");
    }

    #[test]
    fn source_rect_crops_uvs_and_brightness_scales_colour() {
        let doc = SceneDocument::from_json_str(
            r#"{"general":{"orthogonalprojection":{"width":100,"height":100}},
                "objects":[{"image":"a.png","origin":"50 50 0","color":"1 0.5 0.25"}]}"#,
        )
        .unwrap();
        let layer = &doc.layers[0];
        let mut out = Vec::new();
        let inputs = FrameInputs {
            spectrum: None,
            reduced_motion: false,
            brightness: 0.5,
            source_rect: [0.25, 0.0, 0.75, 1.0],
            fit: Fit::Cover,
            align: [0.0, 0.0],
        };
        assert!(push_layer_quad(
            &mut out,
            layer,
            100,
            100,
            100.0,
            100.0,
            (1.0, 1.0, 0.0, 0.0),
            0.0,
            &inputs,
            6,
        ));
        assert_eq!(out.len(), 6);
        // UV corners use the cropped rectangle.
        assert_eq!(out[0].uv, [0.25, 0.0]);
        assert_eq!(out[1].uv, [0.75, 0.0]);
        assert_eq!(out[2].uv, [0.75, 1.0]);
        // Colour is dimmed by brightness.
        assert_eq!(out[0].color, [0.5, 0.25, 0.125, 1.0]);
        // Capacity guard refuses to overflow.
        assert!(!push_layer_quad(
            &mut out,
            layer,
            100,
            100,
            100.0,
            100.0,
            (1.0, 1.0, 0.0, 0.0),
            0.0,
            &inputs,
            6,
        ));
    }

    #[test]
    fn frame_builder_emits_particle_quads_and_honours_reduced_motion() {
        let doc = SceneDocument::from_json_str(
            r#"{"general":{"orthogonalprojection":{"width":100,"height":100}},
                "objects":[{"name":"snow","particle":{"rate":20,"lifetime":2,"max_particles":200,"size":4,"velocity":"0 10","jitter":0,"emit_radius":0,"audio_band":"bass","audio_boost":1},"origin":"50 50 0"}]}"#,
        )
        .unwrap();
        // Build a minimal runtime without loading files.
        let runtime = SceneRuntime {
            document: doc,
            textures: vec![None],
            shaders: vec![None],
            drawable_layers: 1,
            unsupported_textures: vec![],
            unsupported_shaders: vec![],
            runtime_warnings: vec![],
        };
        let mut spectrum = [0.0f32; SPECTRUM_BINS];
        for bin in &mut spectrum[0..16] {
            *bin = 1.0;
        }
        let inputs = FrameInputs {
            spectrum: Some(&spectrum),
            reduced_motion: false,
            brightness: 1.0,
            source_rect: [0.0, 0.0, 1.0, 1.0],
            fit: Fit::Cover,
            align: [0.0, 0.0],
        };
        let (vertices, calls) = build_frame(&runtime, 100, 100, 3.0, &inputs, MAX_VERTICES);
        assert_eq!(calls.len(), 1);
        assert!(calls[0].white);
        assert!(calls[0].count >= 6 && calls[0].count % 6 == 0);
        assert_eq!(vertices.len() as u32, calls[0].count);
        // Louder audio emits more particles.
        let loud = vertices.len();
        let inputs_silent = FrameInputs {
            spectrum: None,
            ..inputs
        };
        let (quiet, _) = build_frame(&runtime, 100, 100, 3.0, &inputs_silent, MAX_VERTICES);
        assert!(quiet.len() < loud);
        // Reduced motion starts the emitter at t = 0 (few particles).
        let inputs_still = FrameInputs {
            reduced_motion: true,
            ..inputs
        };
        let (still, _) = build_frame(&runtime, 100, 100, 3.0, &inputs_still, MAX_VERTICES);
        assert!(still.len() <= 12);
    }

    #[test]
    fn build_frame_orders_texture_layers_and_respects_capacity() {
        let doc = SceneDocument::from_json_str(
            r#"{"general":{"orthogonalprojection":{"width":10,"height":10}},
                "objects":[
                    {"name":"img","image":"a.png","origin":"5 5 0"},
                    {"name":"txt","text":"hi","origin":"5 5 0"},
                    {"name":"particles","particle":{"rate":100,"lifetime":5,"max_particles":50,"emit_radius":0},"origin":"5 5 0"}
                ]}"#,
        )
        .unwrap();
        let img = RgbaImage::from_pixel(10, 10, image::Rgba([10, 20, 30, 255]));
        let txt = crate::text::rasterize_text("hi", 10.0).unwrap();
        let runtime = SceneRuntime {
            document: doc,
            textures: vec![Some(Arc::new(img)), Some(Arc::new(txt)), None],
            shaders: vec![None, None, None],
            drawable_layers: 3,
            unsupported_textures: vec![],
            unsupported_shaders: vec![],
            runtime_warnings: vec![],
        };
        let inputs = FrameInputs {
            spectrum: None,
            reduced_motion: false,
            brightness: 1.0,
            source_rect: [0.0, 0.0, 1.0, 1.0],
            fit: Fit::Cover,
            align: [0.0, 0.0],
        };
        let (vertices, calls) = build_frame(&runtime, 10, 10, 1.0, &inputs, MAX_VERTICES);
        assert_eq!(calls.len(), 3);
        assert_eq!((calls[0].layer, calls[0].white), (0, false));
        assert_eq!((calls[1].layer, calls[1].white), (1, false));
        assert_eq!((calls[2].layer, calls[2].white), (2, true));
        assert_eq!(calls[2].start, 12);
        assert_eq!(vertices.len() as u32, calls[2].start + calls[2].count);
        // A tiny capacity truncates particle quads but never overflows.
        let (small, calls) = build_frame(&runtime, 10, 10, 1.0, &inputs, 18);
        assert_eq!(small.len(), 18);
        assert!(calls.iter().all(|c| c.start + c.count <= 18));
    }

    #[test]
    fn gpu_shaders_parse_and_validate_with_naga() {
        // Headless compile proof: every WGSL module used by the GPU scene
        // runner (base layer shader, all effect passes, a custom-shader sample)
        // parses and passes naga validation without a GPU adapter.
        let custom_source = "@group(0) @binding(0) var layer_texture: texture_2d<f32>;\n\
@group(0) @binding(1) var layer_sampler: sampler;\n\
@fragment\n\
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {\n\
    return textureSample(layer_texture, layer_sampler, uv) * 0.5;\n\
}\n";
        let validated = crate::shader::validate_wgsl(custom_source).expect("custom sample validates");
        let mut sources: Vec<(&str, &str)> = vec![("base", SHADER)];
        sources.extend(crate::effects::shader_sources());
        sources.push(("custom_sample", validated.source.as_str()));
        assert_eq!(sources.len(), 9, "base + 7 effect modules + custom sample");
        for (label, source) in &sources {
            let module = naga::front::wgsl::parse_str(source)
                .unwrap_or_else(|err| panic!("{label}: WGSL parse failed: {err:?}"));
            let mut validator = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            );
            validator
                .validate(&module)
                .unwrap_or_else(|err| panic!("{label}: WGSL validation failed: {err:?}"));
        }
        // The proof is real: a syntax error and a type error are both rejected.
        assert!(naga::front::wgsl::parse_str("@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0);").is_err());
        let bad_type = naga::front::wgsl::parse_str(
            "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0) + vec3<f32>(0.0); }",
        )
        .expect("parses");
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        assert!(
            validator.validate(&bad_type).is_err(),
            "naga validation must reject a type error"
        );
        // The effect shaders are real WGSL modules with the expected entry points.
        for (label, source) in crate::effects::fragment_shader_sources() {
            assert!(source.contains("fn fs_main"), "{label} lacks fs_main");
            assert!(source.contains("textureSample"), "{label} does not sample");
        }
        assert!(crate::effects::EFFECT_VS.contains("fn vs_main"));
    }
}
