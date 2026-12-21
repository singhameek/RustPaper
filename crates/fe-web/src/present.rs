//! wgpu presenter for the built-in web engine (Windows only).
//! Adapted from the image/video presenter: one RGBA texture on a full-screen quad.
//!
//! Draws one texture as a full-screen quad. A small uniform holds the UV
//! scale/offset that implements aspect-preserving "cover" fit, so changing the
//! window size never requires rebuilding the pipeline.

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

/// Errors raised by the GPU presenter; converted to [`crate::WebError`].
#[derive(Debug)]
pub(crate) enum PresentError {
    Surface(String),
    Gpu(String),
}

impl From<PresentError> for crate::WebError {
    fn from(err: PresentError) -> Self {
        match err {
            PresentError::Surface(msg) => crate::WebError::Render(format!("surface: {msg}")),
            PresentError::Gpu(msg) => crate::WebError::Render(format!("gpu: {msg}")),
        }
    }
}

const SHADER: &str = r#"
struct Fit {
    scale: vec2<f32>,
    offset: vec2<f32>,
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
    let uv = clamp(in.uv * fit.scale + fit.offset, vec2<f32>(0.0), vec2<f32>(1.0));
    return textureSample(frame_texture, frame_sampler, uv);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct FitUniform {
    scale: [f32; 2],
    offset: [f32; 2],
}

/// Compute UV scale and offset for aspect-preserving "cover" fit.
///
/// Returns `[scale_x, scale_y, offset_x, offset_y]`. The source image is
/// center-cropped to fill the target without stretching.
pub(crate) fn cover_uv(image_size: (u32, u32), target_size: (u32, u32)) -> [f32; 4] {
    let (iw, ih) = image_size;
    let (tw, th) = target_size;
    if iw == 0 || ih == 0 || tw == 0 || th == 0 {
        return [1.0, 1.0, 0.0, 0.0];
    }
    let image_aspect = iw as f32 / ih as f32;
    let target_aspect = tw as f32 / th as f32;
    if target_aspect > image_aspect {
        // Target is wider than the image: crop top and bottom.
        let visible = (image_aspect / target_aspect).clamp(0.0, 1.0);
        [1.0, visible, 0.0, (1.0 - visible) * 0.5]
    } else {
        // Target is taller than the image: crop left and right.
        let visible = (target_aspect / image_aspect).clamp(0.0, 1.0);
        [visible, 1.0, (1.0 - visible) * 0.5, 0.0]
    }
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

impl Presenter {
    /// Create the surface configuration, request a GPU device and build the
    /// textured-quad pipeline. `width` and `height` are in physical pixels.
    pub(crate) fn new(
        surface: wgpu::Surface<'static>,
        adapter: &wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        width: u32,
        height: u32,
    ) -> Result<Self, PresentError> {
        let caps = surface.get_capabilities(adapter);
        if caps.formats.is_empty() {
            return Err(PresentError::Surface(
                "surface reports no supported formats".to_string(),
            ));
        }
        // Prefer an sRGB surface so our sRGB frame textures round-trip colors.
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .unwrap_or(caps.formats[0]);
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
            label: Some("rustpaper-web-shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });

        let bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("rustpaper-web-bind-layout"),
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
            label: Some("rustpaper-web-pipeline-layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rustpaper-web-pipeline"),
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
            label: Some("rustpaper-web-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let fit_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("rustpaper-web-fit"),
            contents: bytemuck::bytes_of(&FitUniform {
                scale: [1.0, 1.0],
                offset: [0.0, 0.0],
            }),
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

    /// Upload a tightly packed RGBA8 frame and make it the active texture.
    pub(crate) fn set_texture(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), PresentError> {
        if width == 0 || height == 0 {
            return Err(PresentError::Gpu("frame has zero size".to_string()));
        }
        if width > self.max_dimension || height > self.max_dimension {
            return Err(PresentError::Gpu(format!(
                "frame {width}x{height} exceeds GPU limit {}",
                self.max_dimension
            )));
        }
        let needed = width as usize * height as usize * 4;
        if rgba.len() < needed {
            return Err(PresentError::Gpu(format!(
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
            label: Some("rustpaper-web-frame"),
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
            label: Some("rustpaper-web-bind-group"),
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
    pub(crate) fn render(&mut self, clear: [f64; 4]) -> Result<(), wgpu::SurfaceError> {
        let uv = cover_uv(self.texture_size, self.size());
        let fit = FitUniform {
            scale: [uv[0], uv[1]],
            offset: [uv[2], uv[3]],
        };
        self.queue
            .write_buffer(&self.fit_buffer, 0, bytemuck::bytes_of(&fit));

        let frame = self.surface.get_current_texture()?;
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("rustpaper-web-encoder"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rustpaper-web-pass"),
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
    use super::cover_uv;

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
