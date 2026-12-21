//! wgpu 0.20 runner for textured scene layers on a Windows host window.
//!
//! The GPU pipeline code is compiled on every platform so type errors are
//! caught during Linux checks; only the surface creation and window-size query
//! are Windows specific. Behaviour without a GPU is untested in CI (the Linux
//! VM has no adapter); the CPU compositor is the tested reference.

#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(windows)]
use std::sync::Arc;
#[cfg(windows)]
use std::time::{Duration, Instant};

use fe_audio::AudioBus;
use fe_core::PlaybackControl;
use image::RgbaImage;
use wgpu::util::DeviceExt;

use crate::cpu::{parallax_offset, scene_projection, SceneRuntime};
use crate::{SceneError, SceneOptions};

const MAX_FPS: u32 = 240;
const AUDIO_PULSE_AMOUNT: f32 = 0.06;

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

pub(crate) struct SceneRenderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    vertex_buffer: wgpu::Buffer,
    vertex_capacity: usize,
    textures: Vec<Option<GpuTexture>>,
    max_dimension: u32,
}

impl SceneRenderer {
    fn from_surface(
        instance: &wgpu::Instance,
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
        runtime: &SceneRuntime,
    ) -> Result<Self, SceneError> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        }))
        .or_else(|| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            }))
        })
        .or_else(|| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: Some(&surface),
                force_fallback_adapter: true,
            }))
        })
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

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("RustPaper scene shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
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
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("RustPaper scene pipeline"),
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
        });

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

        let visible_count = runtime
            .document
            .layers
            .iter()
            .zip(textures.iter())
            .filter(|(layer, tex)| tex.is_some() && crate::SceneDocument::is_renderable_image(layer))
            .count();
        let vertex_capacity = (visible_count.max(1)) * 6;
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
            vertex_buffer,
            vertex_capacity,
            textures,
            max_dimension: max_dim,
        })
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
        low_audio: f32,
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

        let vertices = build_layer_vertices(runtime, self.config.width, self.config.height, time, low_audio);
        // The capacity is sized for the fixed layer list, so overflow means a
        // runtime bug; draw what fits instead of failing the wallpaper.
        let usable = vertices.len().min(self.vertex_capacity) / 6 * 6;
        if usable > 0 {
            self.queue
                .write_buffer(&self.vertex_buffer, 0, bytemuck::cast_slice(&vertices[..usable]));
        }
        let drawn = (usable / 6) as u32;

        let clear = runtime.document.clear_color;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("RustPaper scene encoder"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("RustPaper scene pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: clear[0] as f64 * clear[3] as f64,
                            g: clear[1] as f64 * clear[3] as f64,
                            b: clear[2] as f64 * clear[3] as f64,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
            let mut base = 0u32;
            for (layer, texture) in runtime.document.layers.iter().zip(self.textures.iter()) {
                if base >= drawn * 6 {
                    break;
                }
                if let Some(gpu) = texture {
                    if crate::SceneDocument::is_renderable_image(layer) {
                        pass.set_bind_group(0, &gpu.bind_group, &[]);
                        pass.draw(base..base + 6, 0..1);
                        base += 6;
                    }
                }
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

fn build_layer_vertices(
    runtime: &SceneRuntime,
    out_w: u32,
    out_h: u32,
    time: f32,
    low_audio: f32,
) -> Vec<SceneVertex> {
    let doc = &runtime.document;
    let (fit, off_x, off_y) = scene_projection(doc, out_w, out_h);
    let w = out_w.max(1) as f32;
    let h = out_h.max(1) as f32;
    let mut out = Vec::new();
    let pulse = 1.0 + AUDIO_PULSE_AMOUNT * low_audio.clamp(0.0, 1.0);

    for (layer, texture) in doc.layers.iter().zip(runtime.textures.iter()) {
        let Some(image) = texture.as_deref() else {
            continue;
        };
        if !crate::SceneDocument::is_renderable_image(layer) {
            continue;
        }
        let tw = image.width() as f32;
        let th = image.height() as f32;
        if tw <= 0.0 || th <= 0.0 {
            continue;
        }
        let hw = tw * layer.scale[0] * fit * 0.5 * pulse;
        let hh = th * layer.scale[1] * fit * 0.5 * pulse;
        if hw.abs() < 1e-6 || hh.abs() < 1e-6 {
            continue;
        }
        let sway = parallax_offset(layer.parallax, time);
        let cx = layer.origin[0] * fit + off_x + sway[0];
        let cy = layer.origin[1] * fit + off_y + sway[1];
        let theta = layer.angles_deg[2].to_radians();
        let (sin_t, cos_t) = theta.sin_cos();

        let to_ndc = |px: f32, py: f32| -> [f32; 3] {
            [px / w * 2.0 - 1.0, 1.0 - py / h * 2.0, 0.0]
        };
        let world = |lx: f32, ly: f32| -> [f32; 3] {
            let wx = cx + lx * cos_t - ly * sin_t;
            let wy = cy + lx * sin_t + ly * cos_t;
            to_ndc(wx, wy)
        };

        // Corners in clockwise order for a Y-down coordinate system:
        // top-left, top-right, bottom-right, bottom-left.
        let tl = world(-hw, -hh);
        let tr = world(hw, -hh);
        let br = world(hw, hh);
        let bl = world(-hw, hh);
        let color = [
            layer.color[0].clamp(0.0, 4.0),
            layer.color[1].clamp(0.0, 4.0),
            layer.color[2].clamp(0.0, 4.0),
            layer.alpha.clamp(0.0, 1.0),
        ];
        let v = |p: [f32; 3], uv: [f32; 2]| SceneVertex { position: p, uv, color };
        out.extend_from_slice(&[
            v(tl, [0.0, 0.0]),
            v(tr, [1.0, 0.0]),
            v(br, [1.0, 1.0]),
            v(tl, [0.0, 0.0]),
            v(br, [1.0, 1.0]),
            v(bl, [0.0, 1.0]),
        ]);
    }
    out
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
    let mut renderer = SceneRenderer::from_surface(&instance, surface, size.0, size.1, &runtime)?;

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
        time += dt;

        let size = query_window_size(hwnd, (renderer.config.width, renderer.config.height));
        renderer.resize(size.0, size.1);

        let low_audio = if options.audio_enabled {
            match &audio {
                Some(bus) => {
                    let spectrum = bus.snapshot();
                    let value = spectrum.iter().take(16).sum::<f32>() / 16.0;
                    if value.is_finite() {
                        value.clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                }
                None => 0.0,
            }
        } else {
            0.0
        };

        renderer.render(&runtime, time, low_audio)?;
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
