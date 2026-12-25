//! wgpu presenter shared by the image and video wallpaper runners.
//!
//! Draws one texture as a full-screen quad. A small uniform holds the UV
//! scale/offset that implements aspect-preserving "cover" fit, so changing the
//! window size never requires rebuilding the pipeline.

use bytemuck::{Pod, Zeroable};
use fe_core::Fit;
use wgpu::util::DeviceExt;

use crate::transform::{uv_transform, UvMode};
use crate::VideoError;

const SHADER: &str = r#"
struct Fit {
    scale: vec2<f32>,
    offset: vec2<f32>,
    rect: vec4<f32>,
    brightness: f32,
    saturation: f32,
    contrast: f32,
    mode: u32,
    hdr: u32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

@group(0) @binding(0) var frame_texture: texture_2d<f32>;
@group(0) @binding(1) var frame_sampler: sampler;
@group(0) @binding(2) var<uniform> fit: Fit;

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VsOut {
    // One oversized triangle covers the viewport. Across the visible area the
    // interpolated UV runs exactly from (0,0) top-left to (1,1) bottom-right.
    var corners = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = corners[index];
    var out: VsOut;
    out.position = vec4<f32>(p, 0.0, 1.0);
    out.uv = p * 0.5 + 0.5;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    var local: vec2<f32>;
    if (fit.mode == 2u) {
        // Tile: repeat the source rect across the viewport.
        local = fract(in.uv * fit.scale + fit.offset);
    } else {
        local = in.uv * fit.scale + fit.offset;
        if (fit.mode == 1u) {
            // Contain: anything outside the frame is a black letterbox bar.
            if (local.x < -0.0005 || local.x > 1.0005 || local.y < -0.0005 || local.y > 1.0005) {
                return vec4<f32>(0.0, 0.0, 0.0, 1.0);
            }
        }
    }
    let inside = clamp(local, vec2<f32>(0.0), vec2<f32>(1.0));
    let uv = clamp(fit.rect.xy + inside * fit.rect.zw, vec2<f32>(0.0), vec2<f32>(1.0));
    let color = textureSample(frame_texture, frame_sampler, uv);
    // Same formula as `transform::grade_pixel` (samples are linear light
    // because the frame texture is sRGB and the surface is sRGB, or the HDR
    // float surface is linear).
    var rgb = clamp(color.rgb, vec3<f32>(0.0), vec3<f32>(1.0)) * fit.brightness;
    let luma = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    rgb = mix(vec3<f32>(luma), rgb, fit.saturation);
    rgb = (rgb - vec3<f32>(0.5)) * fit.contrast + vec3<f32>(0.5);
    rgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    if (fit.hdr != 0u) {
        // Normalized Reinhard tone map: 0 -> 0, 1 -> 1, soft shoulder.
        rgb = clamp(rgb * 2.0 / (vec3<f32>(1.0) + rgb), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    return vec4<f32>(rgb, color.a);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct FitUniform {
    scale: [f32; 2],
    offset: [f32; 2],
    rect: [f32; 4],
    brightness: f32,
    saturation: f32,
    contrast: f32,
    mode: u32,
    hdr: u32,
    _pad: [f32; 3],
}

impl FitUniform {
    fn from_view(image_size: (u32, u32), target_size: (u32, u32), view: RenderView) -> Self {
        let uv = uv_transform(
            image_size,
            target_size,
            view.fit,
            view.align[0],
            view.align[1],
            view.source_rect,
        );
        let mode = match uv.mode {
            UvMode::Clamp => 0,
            UvMode::Black => 1,
            UvMode::Repeat => 2,
        };
        let brightness = if view.brightness.is_finite() {
            view.brightness.clamp(0.0, 4.0)
        } else {
            1.0
        };
        let saturation = if view.saturation.is_finite() {
            view.saturation.clamp(0.0, 2.0)
        } else {
            1.0
        };
        let contrast = if view.contrast.is_finite() {
            view.contrast.clamp(0.0, 2.0)
        } else {
            1.0
        };
        Self {
            scale: uv.scale,
            offset: uv.offset,
            rect: uv.rect,
            brightness,
            saturation,
            contrast,
            mode,
            hdr: u32::from(view.hdr),
            _pad: [0.0; 3],
        }
    }
}

/// Per-frame presentation settings read from the shared playback control.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderView {
    pub fit: Fit,
    pub align: [f32; 2],
    pub brightness: f32,
    /// Saturation multiplier (0 = grey, 1 = unchanged, 2 = double).
    pub saturation: f32,
    /// Contrast multiplier around 0.5 (1 = unchanged).
    pub contrast: f32,
    /// Prefer HDR surface output and apply the tone map.
    pub hdr: bool,
    /// `[u0, v0, u1, v1]` slice of the frame to show (span mode).
    pub source_rect: [f32; 4],
}

impl Default for RenderView {
    fn default() -> Self {
        Self {
            fit: Fit::Cover,
            align: [0.0, 0.0],
            brightness: 1.0,
            saturation: 1.0,
            contrast: 1.0,
            hdr: false,
            source_rect: [0.0, 0.0, 1.0, 1.0],
        }
    }
}

/// Compute UV scale and offset for aspect-preserving "cover" fit.
///
/// Returns `[scale_x, scale_y, offset_x, offset_y]`. The source image is
/// center-cropped to fill the target without stretching.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn cover_uv(image_size: (u32, u32), target_size: (u32, u32)) -> [f32; 4] {
    let uv = uv_transform(
        image_size,
        target_size,
        Fit::Cover,
        0.0,
        0.0,
        [0.0, 0.0, 1.0, 1.0],
    );
    [uv.scale[0], uv.scale[1], uv.offset[0], uv.offset[1]]
}

/// Owns the swap chain surface, pipeline and current frame texture.
pub(crate) struct Presenter {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    fit_buffer: wgpu::Buffer,
    texture_bind_group: Option<wgpu::BindGroup>,
    _texture: Option<wgpu::Texture>,
    texture_size: (u32, u32),
    max_dimension: u32,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Presenter {
    /// Create the surface configuration, request a GPU device and build the
    /// textured-quad pipeline. `width` and `height` are in physical pixels.
    /// When `prefer_hdr` is true an HDR-capable surface format
    /// (`Rgba16Float`) is used if the surface supports it; otherwise the
    /// format falls back to the usual sRGB one and a note is logged.
    pub(crate) fn new(
        surface: wgpu::Surface<'static>,
        adapter: &wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        width: u32,
        height: u32,
        prefer_hdr: bool,
    ) -> Result<Self, VideoError> {
        let caps = surface.get_capabilities(adapter);
        if caps.formats.is_empty() {
            return Err(VideoError::Surface(
                "surface reports no supported formats".to_string(),
            ));
        }
        let hdr_format = caps
            .formats
            .iter()
            .copied()
            .find(|f| *f == wgpu::TextureFormat::Rgba16Float);
        let hdr_surface = prefer_hdr && hdr_format.is_some();
        if prefer_hdr && hdr_format.is_none() {
            log::info!("fe-video: HDR surface format is unavailable; using the standard format");
        }
        // Prefer an sRGB surface so our sRGB frame textures round-trip colors;
        // an HDR request uses the floating-point surface when available.
        let format = if hdr_surface {
            hdr_format.unwrap_or(caps.formats[0])
        } else {
            caps.formats
                .iter()
                .copied()
                .find(|f| f.is_srgb())
                .unwrap_or(caps.formats[0])
        };
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Fifo) {
            wgpu::PresentMode::Fifo
        } else {
            caps.present_modes[0]
        };
        let alpha_mode = caps
            .alpha_modes
            .first()
            .copied()
            .unwrap_or(wgpu::CompositeAlphaMode::Auto);
        let max_dimension = device.limits().max_texture_dimension_2d.max(1);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: width.clamp(1, max_dimension),
            height: height.clamp(1, max_dimension),
            present_mode,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
        };
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rustpaper-video-shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });

        let bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("rustpaper-video-bind-layout"),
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
                ],
            });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rustpaper-video-pipeline-layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rustpaper-video-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: "vs_main",
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: "fs_main",
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rustpaper-video-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let fit_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("rustpaper-video-fit"),
            contents: bytemuck::bytes_of(&FitUniform::from_view(
                (1, 1),
                (1, 1),
                RenderView::default(),
            )),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        Ok(Self {
            surface,
            device,
            queue,
            config,
            pipeline,
            sampler,
            fit_buffer,
            texture_bind_group: None,
            _texture: None,
            texture_size: (0, 0),
            max_dimension,
        })
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    /// True when the swap chain uses the HDR floating-point format.
    pub(crate) fn uses_hdr_surface(&self) -> bool {
        self.config.format == wgpu::TextureFormat::Rgba16Float
    }

    /// Upload a tightly packed RGBA8 frame and make it the active texture.
    pub(crate) fn set_texture(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), VideoError> {
        if width == 0 || height == 0 {
            return Err(VideoError::Gpu("frame has zero size".to_string()));
        }
        if width > self.max_dimension || height > self.max_dimension {
            return Err(VideoError::Gpu(format!(
                "frame {width}x{height} exceeds GPU limit {}",
                self.max_dimension
            )));
        }
        let needed = width as usize * height as usize * 4;
        if rgba.len() < needed {
            return Err(VideoError::Gpu(format!(
                "frame buffer too small: {} bytes for {width}x{height}",
                rgba.len()
            )));
        }

        let layout = wgpu::ImageDataLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        };
        let extent = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };

        // Reuse the texture and bind group when the frame size did not change.
        // This is the common path for video and avoids allocating a texture
        // on every frame.
        if self.texture_size == (width, height) {
            if let Some(texture) = &self._texture {
                if self.texture_bind_group.is_some() {
                    self.queue.write_texture(
                        wgpu::ImageCopyTexture {
                            texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        &rgba[..needed],
                        layout,
                        extent,
                    );
                    return Ok(());
                }
            }
        }

        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rustpaper-video-frame"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.queue.write_texture(
            wgpu::ImageCopyTexture {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &rgba[..needed],
            layout,
            extent,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rustpaper-video-bind-group"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.fit_buffer.as_entire_binding(),
                },
            ],
        });
        self._texture = Some(texture);
        self.texture_bind_group = Some(bind_group);
        self.texture_size = (width, height);
        Ok(())
    }

    /// Resize the swap chain. Dimensions are clamped to valid GPU limits.
    pub(crate) fn reconfigure(&mut self, width: u32, height: u32) {
        let width = width.clamp(1, self.max_dimension);
        let height = height.clamp(1, self.max_dimension);
        if (width, height) == (self.config.width, self.config.height) {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    /// Draw the current frame and present it.
    ///
    /// Surface loss is returned to the caller, which can query the new window
    /// size, call [`Self::reconfigure`] and try again with the same texture.
    pub(crate) fn render(
        &mut self,
        clear: [f64; 4],
        view: RenderView,
    ) -> Result<(), wgpu::SurfaceError> {
        let fit = FitUniform::from_view(self.texture_size, self.size(), view);
        self.queue
            .write_buffer(&self.fit_buffer, 0, bytemuck::bytes_of(&fit));

        let frame = self.surface.get_current_texture()?;
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("rustpaper-video-encoder"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rustpaper-video-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: clear[0],
                            g: clear[1],
                            b: clear[2],
                            a: clear[3],
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            if let Some(bind_group) = &self.texture_bind_group {
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        self.queue.submit(Some(encoder.finish()));
        frame.present();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{cover_uv, FitUniform, RenderView};
    use fe_core::Fit;

    #[test]
    fn uniform_encodes_fit_alignment_source_rect_and_brightness() {
        let view = RenderView {
            fit: Fit::Contain,
            align: [1.0, 0.0],
            brightness: 0.5,
            saturation: 1.4,
            contrast: 0.75,
            hdr: true,
            source_rect: [0.25, 0.0, 0.75, 1.0],
        };
        let uniform = FitUniform::from_view((1000, 1000), (1600, 900), view);
        assert_eq!(uniform.mode, 1, "contain uses black bars");
        assert_eq!(uniform.brightness, 0.5);
        assert!((uniform.saturation - 1.4).abs() < 1e-6);
        assert!((uniform.contrast - 0.75).abs() < 1e-6);
        assert_eq!(uniform.hdr, 1);
        assert_eq!(uniform.rect, [0.25, 0.0, 0.5, 1.0]);
        // The [0.25..0.75] x [0..1] slice is a 500x1000 portrait frame fitted
        // into a 16:9 target: it fills the height and 28.125% of the width.
        let width_fraction = 0.5 / (1600.0 / 900.0);
        assert!((uniform.scale[0] - 1.0 / width_fraction).abs() < 1e-3);
        // Right-aligned contain: the frame ends flush with the right edge.
        assert!((uniform.offset[0] - (1.0 - uniform.scale[0])).abs() < 1e-3);
        let tile = FitUniform::from_view(
            (100, 100),
            (400, 300),
            RenderView {
                fit: Fit::Tile,
                ..RenderView::default()
            },
        );
        assert_eq!(tile.mode, 2);
        assert_eq!(tile.scale, [4.0, 3.0]);
        let bad = FitUniform::from_view(
            (10, 10),
            (10, 10),
            RenderView {
                brightness: f32::NAN,
                saturation: f32::INFINITY,
                contrast: f32::NAN,
                hdr: false,
                ..RenderView::default()
            },
        );
        assert_eq!(bad.brightness, 1.0);
        assert_eq!(bad.saturation, 1.0);
        assert_eq!(bad.contrast, 1.0);
        assert_eq!(bad.hdr, 0);
        assert_eq!(bad.mode, 0);
        // Clamps out-of-range factors.
        let clamped = FitUniform::from_view(
            (10, 10),
            (10, 10),
            RenderView {
                saturation: 9.0,
                contrast: -3.0,
                ..RenderView::default()
            },
        );
        assert_eq!(clamped.saturation, 2.0);
        assert_eq!(clamped.contrast, 0.0);
        // The struct matches the WGSL layout: 64 bytes, 16-byte aligned.
        assert_eq!(std::mem::size_of::<FitUniform>(), 64);
        let defaults = FitUniform::from_view((10, 10), (10, 10), RenderView::default());
        assert_eq!(defaults.saturation, 1.0);
        assert_eq!(defaults.contrast, 1.0);
        assert_eq!(defaults.hdr, 0);
    }

    #[test]
    fn cover_fit_wider_target_crops_top_and_bottom() {
        let uv = cover_uv((1000, 1000), (1600, 900));
        assert!((uv[0] - 1.0).abs() < 1e-6);
        assert!((uv[1] - 0.5625).abs() < 1e-6);
        assert!(uv[2].abs() < 1e-6);
        assert!((uv[3] - 0.21875).abs() < 1e-6);
    }

    #[test]
    fn cover_fit_taller_target_crops_sides() {
        let uv = cover_uv((1600, 900), (800, 600));
        assert!((uv[0] - 0.75).abs() < 1e-6);
        assert!((uv[1] - 1.0).abs() < 1e-6);
        assert!((uv[2] - 0.125).abs() < 1e-6);
        assert!(uv[3].abs() < 1e-6);
    }

    #[test]
    fn cover_fit_matching_aspect_is_identity() {
        let uv = cover_uv((1920, 1080), (1280, 720));
        assert_eq!(uv, [1.0, 1.0, 0.0, 0.0]);
    }

    #[test]
    fn cover_fit_handles_zero_sizes() {
        assert_eq!(cover_uv((0, 0), (100, 100)), [1.0, 1.0, 0.0, 0.0]);
    }
}
