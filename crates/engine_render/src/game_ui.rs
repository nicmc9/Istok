//! Интерфейс игры (ИГ-09а, `engine_ui`): панели и текст элементов одним проходом после
//! постэффектов и экранного текста, до отладочного egui.
//!
//! - Главный поток (extract): видимые элементы по порядку вёрстки → прямоугольники и глифы
//!   в снимке кадра; соседние с одной картинкой и одной обрезкой склеиваются в пачку.
//! - Рендер: один проход, на пачку — своя область отсечения (scissor). Прямоугольники —
//!   свой шейдер, глифы — шейдер текста из общего атласа (`TextRenderer::draw_ui`).

use std::ops::Range;

use bytemuck::{Pod, Zeroable};
use engine_assets::AssetId;
use engine_assets::formats::Image;
use engine_core::Window;
use engine_ecs::prelude::*;
use engine_math::Vec2;
use engine_text::{GlyphAtlas, Text, TextLayout, TextMode};
use engine_ui::{UiBar, UiPanel, UiRect};

use crate::frontend::RenderFrontend;
use crate::scene::SceneRenderer;
use crate::text::{TextRenderer, TextVertex, push_ui_text};

// ---------- главный поток ----------

/// Прямоугольник панели, пиксели цели.
#[derive(Debug, Clone, Copy)]
pub(crate) struct UiQuad {
    min: [f32; 2],
    max: [f32; 2],
    uv: [f32; 4],
    /// Линейный цвет.
    color: [f32; 4],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum UiBatchKind {
    /// Прямоугольники; `None` — без картинки (белая текстура).
    Quads(Option<AssetId<Image>>),
    Glyphs,
}

/// Пачка: что рисовать, какие элементы (номера прямоугольников или вершин глифов), обрезка.
#[derive(Debug, Clone)]
pub(crate) struct UiBatch {
    kind: UiBatchKind,
    range: Range<u32>,
    /// Обрезка `[x0, y0, x1, y1]` в пикселях; `None` — без неё.
    clip: Option<[f32; 4]>,
}

/// Интерфейс кадра. Коллекции очищаются через `clear()` — память переиспользуется.
#[derive(Debug, Clone, Default)]
pub(crate) struct GameUiFrame {
    quads: Vec<UiQuad>,
    glyphs: Vec<TextVertex>,
    batches: Vec<UiBatch>,
}

impl GameUiFrame {
    pub fn glyphs(&self) -> &[TextVertex] {
        &self.glyphs
    }

    pub fn is_empty(&self) -> bool {
        self.batches.is_empty()
    }

    pub fn clear(&mut self) {
        self.quads.clear();
        self.glyphs.clear();
        self.batches.clear();
    }

    /// Добавить в пачку: продолжает последнюю, если та же и подряд.
    fn push(&mut self, kind: UiBatchKind, range: Range<u32>, clip: Option<[f32; 4]>) {
        if range.is_empty() {
            return;
        }
        if let Some(last) = self.batches.last_mut()
            && last.kind == kind
            && last.clip == clip
            && last.range.end == range.start
        {
            last.range.end = range.end;
            return;
        }
        self.batches.push(UiBatch { kind, range, clip });
    }
}

fn linear(c: [f32; 4]) -> [f32; 4] {
    [
        srgb_to_linear(c[0]),
        srgb_to_linear(c[1]),
        srgb_to_linear(c[2]),
        c[3],
    ]
}

/// Прямоугольник панели: один или девять (9-slice). `slice` — края в пикселях картинки и её
/// размер; на экране край — столько же точек, но не больше половины прямоугольника.
fn push_panel(
    out: &mut Vec<UiQuad>,
    (min, max): (Vec2, Vec2),
    uv: [f32; 4],
    color: [f32; 4],
    slice: Option<([f32; 4], (u32, u32))>,
    pixels_per_point: f32,
) {
    let Some((edges, (width, height))) = slice else {
        out.push(UiQuad {
            min: min.to_array(),
            max: max.to_array(),
            uv,
            color,
        });
        return;
    };
    let [left, top, right, bottom] = edges;
    let size = max - min;
    let half = size * 0.5;
    // Края на экране
    let sx = [
        min.x,
        min.x + (left * pixels_per_point).min(half.x),
        max.x - (right * pixels_per_point).min(half.x),
        max.x,
    ];
    let sy = [
        min.y,
        min.y + (top * pixels_per_point).min(half.y),
        max.y - (bottom * pixels_per_point).min(half.y),
        max.y,
    ];
    // Края в текстуре: доли внутри `uv`
    let [u0, v0, u1, v1] = uv;
    #[allow(clippy::cast_precision_loss)]
    let (tw, th) = (width.max(1) as f32, height.max(1) as f32);
    let tu = [u0, u0 + left / tw, u1 - right / tw, u1];
    let tv = [v0, v0 + top / th, v1 - bottom / th, v1];
    for row in 0..3 {
        for column in 0..3 {
            if sx[column + 1] <= sx[column] || sy[row + 1] <= sy[row] {
                continue;
            }
            out.push(UiQuad {
                min: [sx[column], sy[row]],
                max: [sx[column + 1], sy[row + 1]],
                uv: [tu[column], tv[row], tu[column + 1], tv[row + 1]],
                color,
            });
        }
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Элементы интерфейса → снимок кадра. Стадия `Extract`, после текста (атлас уже обновлён).
#[allow(clippy::type_complexity, clippy::needless_pass_by_value)] // система ECS
pub(crate) fn extract_game_ui(
    elements: Query<(
        Entity,
        &UiRect,
        Option<&UiPanel>,
        Option<&UiBar>,
        Option<&Text>,
        Option<&TextLayout>,
    )>,
    images: Option<Res<engine_assets::Assets<Image>>>,
    atlas: Option<Res<GlyphAtlas>>,
    window: Res<Window>,
    mut frontend: NonSendMut<RenderFrontend>,
    mut order: Local<Vec<(u32, Entity)>>,
) {
    let _zone = tracing::trace_span!("extract_game_ui").entered();
    let frame = &mut frontend.snapshots.write().game_ui;
    frame.clear();
    order.clear();
    order.extend(
        elements
            .iter()
            .filter(|(_, rect, ..)| rect.visible)
            .map(|(entity, rect, ..)| (rect.order, entity)),
    );
    order.sort_unstable_by_key(|&(order, _)| order);
    #[allow(clippy::cast_possible_truncation)]
    let pixels_per_point = window.scale_factor as f32;
    for &(_, entity) in &*order {
        let Ok((_, rect, panel, bar, text, layout)) = elements.get(entity) else {
            continue;
        };
        let clip = rect.clip.map(|[a, b]| [a.x, a.y, b.x, b.y]);
        if let Some(panel) = panel
            && panel.color[3] > 0.0
        {
            let image = panel.image.as_ref().map(engine_assets::Handle::id);
            // 9-slice: края картинки в её пикселях → края на экране (точки × плотность)
            let slice = panel.slice.zip(image).and_then(|(edges, id)| {
                let image = images
                    .as_deref()?
                    .get_by_id(id)
                    .filter(engine_assets::Resolved::is_ready)?
                    .asset;
                Some((
                    [edges.left, edges.top, edges.right, edges.bottom],
                    (image.width, image.height),
                ))
            });
            let start = u32::try_from(frame.quads.len()).unwrap_or(u32::MAX);
            push_panel(
                &mut frame.quads,
                (rect.min, rect.max()),
                panel.uv,
                linear(panel.color),
                slice,
                pixels_per_point,
            );
            let end = u32::try_from(frame.quads.len()).unwrap_or(u32::MAX);
            frame.push(UiBatchKind::Quads(image), start..end, clip);
        }
        if let Some(bar) = bar {
            // Заливка внутри отступов, на долю значения: слева направо или снизу вверх
            let [left, top, right, bottom] = rect.padding;
            let min = rect.min + Vec2::new(left, top);
            let max = rect.max() - Vec2::new(right, bottom);
            let share = bar.value.clamp(0.0, 1.0);
            let (min, max) = if bar.vertical {
                (Vec2::new(min.x, max.y - (max.y - min.y) * share), max)
            } else {
                (min, Vec2::new(min.x + (max.x - min.x) * share, max.y))
            };
            if share > 0.0 && max.x > min.x && max.y > min.y {
                let index = u32::try_from(frame.quads.len()).unwrap_or(u32::MAX);
                frame.quads.push(UiQuad {
                    min: min.to_array(),
                    max: max.to_array(),
                    uv: [0.0, 0.0, 1.0, 1.0],
                    color: linear(bar.fill),
                });
                frame.push(UiBatchKind::Quads(None), index..index + 1, clip);
            }
        }
        if let (Some(text), Some(layout), Some(atlas)) = (text, layout, atlas.as_deref())
            && text.mode == TextMode::Ui
        {
            // Точка привязки блока — по `text.anchor` внутри содержимого элемента
            let [left, top, right, bottom] = rect.padding;
            let content_min = rect.min + Vec2::new(left, top);
            let content = (rect.size - Vec2::new(left + right, top + bottom)).max(Vec2::ZERO);
            let anchor = content_min + text.anchor * content;
            let start = u32::try_from(frame.glyphs.len()).unwrap_or(u32::MAX);
            let added = push_ui_text(
                &mut frame.glyphs,
                text,
                layout,
                atlas,
                anchor,
                pixels_per_point,
            );
            let end = start + u32::try_from(added).unwrap_or(0);
            frame.push(UiBatchKind::Glyphs, start..end, clip);
        }
    }
}

// ---------- рендер ----------

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct UiVertex {
    position: [f32; 2],
    uv: [f32; 2],
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct UiUniform {
    screen: [f32; 4],
}

pub(crate) struct GameUiRenderer {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    uniform: wgpu::Buffer,
    vertices: Option<(wgpu::Buffer, u64)>,
    /// Вершины кадра: буфер живёт между кадрами — без выделений в устоявшемся кадре.
    scratch: Vec<UiVertex>,
    encode: bool,
}

impl GameUiRenderer {
    pub fn new(
        device: &wgpu::Device,
        sources: &std::collections::HashMap<String, String>,
        format: wgpu::TextureFormat,
    ) -> Result<Self, String> {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("game_ui"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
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
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("game_ui"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let module = crate::shaders::compile(device, sources, "shaders/game_ui.wgsl", &[])?;
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("game_ui"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<UiVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4],
                })],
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
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("game_ui"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("game_ui_uniform"),
            size: std::mem::size_of::<UiUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Ok(Self {
            layout,
            pipeline,
            sampler,
            uniform,
            vertices: None,
            scratch: Vec::new(),
            encode: !format.is_srgb(),
        })
    }

    /// Вершины прямоугольников и размер цели. Глифы готовит `TextRenderer::prepare_ui`.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &GameUiFrame,
        size: (u32, u32),
    ) {
        self.scratch.clear();
        for quad in &frame.quads {
            let [x0, y0] = quad.min;
            let [x1, y1] = quad.max;
            let [u0, v0, u1, v1] = quad.uv;
            for (x, y, u, v) in [
                (x0, y0, u0, v0),
                (x0, y1, u0, v1),
                (x1, y1, u1, v1),
                (x0, y0, u0, v0),
                (x1, y1, u1, v1),
                (x1, y0, u1, v0),
            ] {
                self.scratch.push(UiVertex {
                    position: [x, y],
                    uv: [u, v],
                    color: quad.color,
                });
            }
        }
        if !self.scratch.is_empty() {
            let bytes = (self.scratch.len() * std::mem::size_of::<UiVertex>()) as u64;
            if self
                .vertices
                .as_ref()
                .is_none_or(|(_, capacity)| *capacity < bytes)
            {
                let capacity = bytes.next_power_of_two().max(256);
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("game_ui_vertices"),
                    size: capacity,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                self.vertices = Some((buffer, capacity));
            }
            if let Some((buffer, _)) = &self.vertices {
                queue.write_buffer(buffer, 0, bytemuck::cast_slice(&self.scratch));
            }
        }
        #[allow(clippy::cast_precision_loss)]
        let uniform = UiUniform {
            screen: [
                size.0 as f32,
                size.1 as f32,
                if self.encode { 1.0 } else { 0.0 },
                0.0,
            ],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
    }

    /// Один проход поверх цели: пачки по порядку, у каждой своя обрезка.
    #[allow(clippy::too_many_arguments)] // проход читает и свои пачки, и текст, и картинки сцены
    pub fn render(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        size: (u32, u32),
        frame: &GameUiFrame,
        scene: &SceneRenderer,
        text: Option<&TextRenderer>,
    ) {
        // Группы привязок — по картинке, до прохода (проход держит ссылки на них)
        let mut groups: Vec<(Option<AssetId<Image>>, wgpu::BindGroup)> = Vec::new();
        for batch in &frame.batches {
            let UiBatchKind::Quads(image) = batch.kind else {
                continue;
            };
            if groups.iter().any(|(id, _)| *id == image) {
                continue;
            }
            let view = match image {
                Some(id) => scene.image_view(id),
                None => Some(scene.white_view()),
            };
            let Some(view) = view else {
                continue; // картинка ещё не на GPU
            };
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("game_ui"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            groups.push((image, group));
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("game_ui"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            ..Default::default()
        });
        for batch in &frame.batches {
            let Some([x, y, w, h]) = scissor(batch.clip, size) else {
                continue; // обрезано целиком
            };
            pass.set_scissor_rect(x, y, w, h);
            match batch.kind {
                UiBatchKind::Quads(image) => {
                    let (Some((_, group)), Some((buffer, _))) =
                        (groups.iter().find(|(id, _)| *id == image), &self.vertices)
                    else {
                        continue;
                    };
                    pass.set_pipeline(&self.pipeline);
                    pass.set_bind_group(0, group, &[]);
                    pass.set_vertex_buffer(0, buffer.slice(..));
                    pass.draw(batch.range.start * 6..batch.range.end * 6, 0..1);
                }
                UiBatchKind::Glyphs => {
                    if let Some(text) = text {
                        text.draw_ui(&mut pass, batch.range.clone());
                    }
                }
            }
        }
    }
}

/// Область отсечения в пикселях цели: обрезка элемента ∩ цель. `None` — пусто.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // пиксели в пределах цели
fn scissor(clip: Option<[f32; 4]>, (width, height): (u32, u32)) -> Option<[u32; 4]> {
    let [x0, y0, x1, y1] = clip.unwrap_or([0.0, 0.0, f32::MAX, f32::MAX]);
    let x0 = x0.max(0.0).floor() as u32;
    let y0 = y0.max(0.0).floor() as u32;
    let x1 = (x1.ceil().max(0.0) as u32).min(width);
    let y1 = (y1.ceil().max(0.0) as u32).min(height);
    (x1 > x0 && y1 > y0).then(|| [x0, y0, x1 - x0, y1 - y0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_merge_only_same_kind_and_clip() {
        let mut frame = GameUiFrame::default();
        frame.push(UiBatchKind::Quads(None), 0..1, None);
        frame.push(UiBatchKind::Quads(None), 1..2, None);
        frame.push(UiBatchKind::Glyphs, 0..6, None);
        frame.push(UiBatchKind::Quads(None), 2..3, Some([0.0, 0.0, 10.0, 10.0]));
        frame.push(UiBatchKind::Glyphs, 6..6, None); // пусто — не пачка
        assert_eq!(frame.batches.len(), 3);
        assert_eq!(frame.batches[0].range, 0..2);
    }

    #[test]
    fn nine_slice_keeps_corners() {
        let mut quads = Vec::new();
        push_panel(
            &mut quads,
            (Vec2::ZERO, Vec2::new(100.0, 40.0)),
            [0.0, 0.0, 1.0, 1.0],
            [1.0; 4],
            Some(([8.0, 8.0, 8.0, 8.0], (32, 32))),
            2.0,
        );
        assert_eq!(quads.len(), 9);
        // Угол: 8 пикселей картинки → 16 пикселей экрана, uv — четверть картинки
        assert_eq!(quads[0].max, [16.0, 16.0]);
        assert_eq!(quads[0].uv, [0.0, 0.0, 0.25, 0.25]);
        // Середина тянется
        assert_eq!(quads[4].min, [16.0, 16.0]);
        assert_eq!(quads[4].max, [84.0, 24.0]);
        // Без среза — один прямоугольник
        quads.clear();
        push_panel(
            &mut quads,
            (Vec2::ZERO, Vec2::ONE),
            [0.0, 0.0, 1.0, 1.0],
            [1.0; 4],
            None,
            1.0,
        );
        assert_eq!(quads.len(), 1);
    }

    #[test]
    fn scissor_is_clamped_to_target() {
        assert_eq!(scissor(None, (100, 50)), Some([0, 0, 100, 50]));
        assert_eq!(
            scissor(Some([-5.0, 10.2, 40.5, 80.0]), (100, 50)),
            Some([0, 10, 41, 40])
        );
        assert_eq!(scissor(Some([60.0, 0.0, 50.0, 10.0]), (100, 50)), None);
    }
}
