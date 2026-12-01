//! SMAA 1x (Б-16): морфологическое сглаживание вместо FXAA (`render.smaa`).
//!
//! Три прохода (`shaders/smaa.wgsl`): края → веса смешивания → смешивание с соседом. Веса
//! берутся из двух заранее посчитанных таблиц эталонной реализации (iryoku/smaa, MIT,
//! `smaa/LICENSE.txt`): `AreaTex` 160×560 RG8 — площадь под краем по длине и форме линии,
//! `SearchTex` 64×16 R8 — сколько добавить к длине на последнем шаге поиска. Таблицы
//! вшиты в бинарник (180 КБ) и заливаются на GPU один раз.
//!
//! [C++] Эталон — HLSL-заголовок с макросами под разные API; здесь перенос на WGSL с теми же
//! именами функций, без вариантов с глубиной, предсказанием и временным сглаживанием.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};

/// Таблица площадей: 160×560, RG8.
const AREA_TEX: &[u8] = include_bytes!("smaa/area.bin");
/// Таблица поиска: 64×16, R8.
const SEARCH_TEX: &[u8] = include_bytes!("smaa/search.bin");

/// Формат текстуры краёв: R — край слева, G — сверху.
pub(crate) const EDGES_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg8Unorm;
/// Формат весов смешивания: по два веса на горизонталь и вертикаль.
pub(crate) const WEIGHTS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SmaaParams {
    metrics: [f32; 4],
    output_linear: u32,
    _pad: [u32; 3],
}

/// Проход SMAA.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum SmaaStage {
    Edges,
    Weights,
    Blend,
}

impl SmaaStage {
    fn entry(self) -> &'static str {
        match self {
            Self::Edges => "fs_edges",
            Self::Weights => "fs_weights",
            Self::Blend => "fs_blend",
        }
    }
}

/// Входы и выход прохода. Неиспользуемые входы прохода заменяются пустой текстурой.
pub(crate) struct SmaaPass<'a> {
    pub stage: SmaaStage,
    pub color: Option<&'a wgpu::TextureView>,
    pub edges: Option<&'a wgpu::TextureView>,
    pub weights: Option<&'a wgpu::TextureView>,
    pub target: &'a wgpu::TextureView,
    pub target_format: wgpu::TextureFormat,
    pub timestamps: Option<wgpu::RenderPassTimestampWrites<'a>>,
}

pub(crate) struct SmaaRenderer {
    layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    module: wgpu::ShaderModule,
    linear: wgpu::Sampler,
    point: wgpu::Sampler,
    params: wgpu::Buffer,
    area: wgpu::TextureView,
    search: wgpu::TextureView,
    /// 1×1 на место входов, которых у прохода нет.
    empty: wgpu::TextureView,
    pipelines: HashMap<(SmaaStage, wgpu::TextureFormat), wgpu::RenderPipeline>,
}

/// Текстура из байт: `width × height`, `bytes` на пиксель.
fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    format: wgpu::TextureFormat,
    (width, height, bytes): (u32, u32, u32),
    data: &[u8],
) -> wgpu::TextureView {
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        texture.as_image_copy(),
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * bytes),
            rows_per_image: None,
        },
        size,
    );
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

impl SmaaRenderer {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        sources: &HashMap<String, String>,
    ) -> Result<Self, String> {
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let sampler = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("smaa"),
            entries: &[
                texture(0),
                texture(1),
                texture(2),
                texture(3),
                texture(4),
                sampler(5),
                sampler(6),
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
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
            label: Some("smaa"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let module = crate::shaders::compile(device, sources, "shaders/smaa.wgsl", &[])?;
        let linear = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("smaa_linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let point = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("smaa_point"),
            ..Default::default()
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("smaa_params"),
            size: std::mem::size_of::<SmaaParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let area = upload(
            device,
            queue,
            "smaa_area",
            wgpu::TextureFormat::Rg8Unorm,
            (160, 560, 2),
            AREA_TEX,
        );
        let search = upload(
            device,
            queue,
            "smaa_search",
            wgpu::TextureFormat::R8Unorm,
            (64, 16, 1),
            SEARCH_TEX,
        );
        let empty = upload(
            device,
            queue,
            "smaa_empty",
            wgpu::TextureFormat::Rgba8Unorm,
            (1, 1, 4),
            &[0; 4],
        );
        Ok(Self {
            layout,
            pipeline_layout,
            module,
            linear,
            point,
            params,
            area,
            search,
            empty,
            pipelines: HashMap::new(),
        })
    }

    /// Новые исходники шейдера (горячая перезагрузка). При ошибке остаётся прежний.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        sources: &HashMap<String, String>,
    ) -> Result<(), String> {
        self.module = crate::shaders::compile(device, sources, "shaders/smaa.wgsl", &[])?;
        self.pipelines.clear();
        Ok(())
    }

    /// Размер кадра и формат выхода. `output_linear` — цель в sRGB.
    pub fn write_params(&self, queue: &wgpu::Queue, size: (u32, u32), output_linear: bool) {
        #[allow(clippy::cast_precision_loss)]
        let (w, h) = (size.0.max(1) as f32, size.1.max(1) as f32);
        let params = SmaaParams {
            metrics: [1.0 / w, 1.0 / h, w, h],
            output_linear: u32::from(output_linear),
            _pad: [0; 3],
        };
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
    }

    pub fn run(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        pass: &SmaaPass<'_>,
    ) {
        let pipeline = self
            .pipeline(device, pass.stage, pass.target_format)
            .clone();
        let empty = &self.empty;
        let (color, edges, weights) = (
            pass.color.unwrap_or(empty),
            pass.edges.unwrap_or(empty),
            pass.weights.unwrap_or(empty),
        );
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(pass.stage.entry()),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(color),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(edges),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(weights),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&self.area),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(&self.search),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::Sampler(&self.linear),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::Sampler(&self.point),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: self.params.as_entire_binding(),
                },
            ],
        });
        let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(pass.stage.entry()),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: pass.target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    // Края и веса пишутся не везде (`discard`, нули) — остальное должно быть 0
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            timestamp_writes: pass.timestamps.clone(),
            ..Default::default()
        });
        render_pass.set_pipeline(&pipeline);
        render_pass.set_bind_group(0, &bind_group, &[]);
        render_pass.draw(0..3, 0..1);
    }

    fn pipeline(
        &mut self,
        device: &wgpu::Device,
        stage: SmaaStage,
        format: wgpu::TextureFormat,
    ) -> &wgpu::RenderPipeline {
        self.pipelines.entry((stage, format)).or_insert_with(|| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(stage.entry()),
                layout: Some(&self.pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &self.module,
                    entry_point: Some("vs_fullscreen"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &self.module,
                    entry_point: Some(stage.entry()),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_tables_have_reference_sizes() {
        assert_eq!(AREA_TEX.len(), 160 * 560 * 2);
        assert_eq!(SEARCH_TEX.len(), 64 * 16);
    }
}
