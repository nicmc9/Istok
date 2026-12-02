//! Экранный контур (ИГ-03): линии по глубине кадра отдельным проходом графа.
//!
//! Дополняет вывернутую оболочку (`outline.wgsl`): оболочка даёт ровную полосу вокруг
//! модели, но рвётся на разделённых нормалях (рёбра куба) и не рисует внутренних изломов.
//! Контур по глубине видит и силуэт, и сгибы, и тонкое — без разрывов. Включается пакетом
//! стиля (`contour: (width: 1.0, …)`). Только с HDR: проход пишет в кадр сцены до тонмаппинга.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};

use crate::snapshot::FrameSnapshot;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ContourUniform {
    inv_view_proj: [[f32; 4]; 4],
    camera: [f32; 4],
    forward: [f32; 4],
    color: [f32; 4],
    params: [f32; 4],
}

pub(crate) struct ContourRenderer {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    /// Контур в этом кадре нужен (стиль задал толщину).
    active: bool,
}

impl ContourRenderer {
    pub fn new(
        device: &wgpu::Device,
        sources: &HashMap<String, String>,
        format: wgpu::TextureFormat,
    ) -> Result<Self, String> {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("contour"),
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
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let pipeline = pipeline(device, sources, &layout, format)?;
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("contour_uniform"),
            size: std::mem::size_of::<ContourUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Ok(Self {
            layout,
            pipeline,
            uniform,
            active: false,
        })
    }

    /// Новые исходники шейдера. При ошибке остаётся прежний пайплайн.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        sources: &HashMap<String, String>,
        format: wgpu::TextureFormat,
    ) -> Result<(), String> {
        self.pipeline = pipeline(device, sources, &self.layout, format)?;
        Ok(())
    }

    pub fn prepare(
        &mut self,
        queue: &wgpu::Queue,
        snapshot: &FrameSnapshot,
        size: (u32, u32),
        alpha: f32,
    ) {
        let Some(contour) = snapshot.style.contour else {
            self.active = false;
            return;
        };
        self.active = true;
        let inverse = crate::scene::camera_view_proj(snapshot, size, alpha).inverse();
        // Камера смотрит вдоль −Z своей мировой матрицы
        let world = crate::scene::camera_world(snapshot, alpha);
        let eye = world.w_axis.truncate();
        let forward = -world.z_axis.truncate().normalize_or_zero();
        let uniform = ContourUniform {
            inv_view_proj: inverse.to_cols_array_2d(),
            camera: eye.extend(1.0).to_array(),
            forward: forward.extend(0.0).to_array(),
            color: contour.color,
            params: [
                contour.width,
                contour.depth_threshold,
                contour.crease_threshold,
                0.0,
            ],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
    }

    pub fn has(&self) -> bool {
        self.active
    }

    pub fn render(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        color: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        timestamps: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) {
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("contour"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(depth),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("contour"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: timestamps,
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
}

fn pipeline(
    device: &wgpu::Device,
    sources: &HashMap<String, String>,
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> Result<wgpu::RenderPipeline, String> {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("contour"),
        bind_group_layouts: &[Some(layout)],
        ..Default::default()
    });
    let module = crate::shaders::compile(device, sources, "shaders/contour.wgsl", &[])?;
    crate::shaders::checked(device, || {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("contour"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    })
}
