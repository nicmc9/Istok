//! Наложения на поверхность (ИГ-06): клетки, пути, многоугольники — проекцией, как декали.
//!
//! Каждая фигура — экземпляр: коробка над её следом (`±thickness` по Y сущности) и параметры
//! фигуры. Фрагмент восстанавливает точку поверхности по глубине кадра, переводит в плоскость
//! сущности и считает расстояние до фигуры: квадрат и шестиугольник — формулой, путь —
//! отрезками со срезом по биссектрисе на изломе (соседние отрезки не перекрываются, двойного
//! наложения нет), многоугольник — треугольниками (ушная триангуляция на CPU; рамка — только
//! по внешним рёбрам). Все фигуры кадра — один вызов. Буфер экземпляров растёт по степеням
//! двойки и переписывается на месте.

use bytemuck::{Pod, Zeroable};
use engine_core::Time;
use engine_ecs::prelude::*;
use engine_math::{Mat4, Vec2, Vec3};
use engine_scene::{
    CellKind, GlobalTransform, OverlayShape, OverlayStyle, SurfaceOverlay, Visibility, is_visible,
};
use std::collections::HashMap;

use crate::frontend::RenderFrontend;
use crate::scene::camera_view_proj;
use crate::snapshot::FrameSnapshot;

const KIND_SQUARE: f32 = 0.0;
const KIND_HEX: f32 = 1.0;
const KIND_SEGMENT: f32 = 2.0;
const KIND_TRIANGLE: f32 = 3.0;

/// Экземпляр фигуры; раскладка совпадает с атрибутами `overlays.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub(crate) struct OverlayInstance {
    /// Единичный куб (−0.5..0.5) → коробка следа в мире.
    world: [[f32; 4]; 4],
    /// Мир → плоскость сущности.
    to_local: [[f32; 4]; 4],
    /// x — вид, y — ширина рамки, z — пульсация (раз/с), w — флаги (концы пути, внешние рёбра).
    shape: [f32; 4],
    /// Клетка: центр, половина размера, поворот. Отрезок и треугольник: точки `a`, `b`.
    p0: [f32; 4],
    /// Отрезок: нормали срезов в начале и в конце. Треугольник: точка `c`.
    p1: [f32; 4],
    /// x — половина ширины пути.
    extra: [f32; 4],
    fill: [f32; 4],
    border: [f32; 4],
}

#[derive(Clone, Debug, Default)]
pub(crate) struct OverlayList {
    pub items: Vec<OverlayInstance>,
    /// Секунды с начала — фаза пульсации.
    pub time: f32,
}

/// Переиспользуемые буферы сборки: без выделений памяти в каждом кадре.
#[derive(Default)]
pub(crate) struct Scratch {
    indices: Vec<usize>,
    triangles: Vec<[usize; 3]>,
}

pub(crate) fn extract_overlays(
    time: Res<Time>,
    overlays: Query<(Entity, &SurfaceOverlay, &GlobalTransform)>,
    visibility: Query<(&Visibility, Option<&ChildOf>)>,
    mut frontend: NonSendMut<RenderFrontend>,
    mut scratch: Local<Scratch>,
) {
    let _zone = tracing::trace_span!("extract_overlays").entered();
    let list = &mut frontend.snapshots.write().overlays;
    list.items.clear();
    // Фаза пульсации повторяется — остаток не теряет точность f32 за часы игры
    #[allow(clippy::cast_possible_truncation)]
    let phase = (time.elapsed().as_secs_f64() % 3600.0) as f32;
    list.time = phase;
    for (entity, overlay, global) in &overlays {
        if overlay.shapes.is_empty() || !is_visible(entity, &visibility) {
            continue;
        }
        let frame = Frame {
            global: global.0,
            to_local: global.0.inverse(),
            thickness: overlay.thickness.max(1e-3),
        };
        for shape in &overlay.shapes {
            push_shape(&mut list.items, &frame, shape, &mut scratch);
        }
    }
}

struct Frame {
    global: Mat4,
    to_local: Mat4,
    thickness: f32,
}

impl Frame {
    fn instance(&self, min: Vec2, max: Vec2, style: &OverlayStyle) -> OverlayInstance {
        let center = (min + max) * 0.5;
        let size = (max - min).max(Vec2::splat(1e-3));
        let local = Mat4::from_scale_rotation_translation(
            Vec3::new(size.x, self.thickness * 2.0, size.y),
            engine_math::Quat::IDENTITY,
            Vec3::new(center.x, 0.0, center.y),
        );
        OverlayInstance {
            world: (self.global * local).to_cols_array_2d(),
            to_local: self.to_local.to_cols_array_2d(),
            shape: [0.0, style.border_width.max(0.0), style.pulse, 0.0],
            p0: [0.0; 4],
            p1: [0.0; 4],
            extra: [0.0; 4],
            fill: style.fill,
            border: style.border,
        }
    }
}

fn push_shape(
    items: &mut Vec<OverlayInstance>,
    frame: &Frame,
    shape: &OverlayShape,
    scratch: &mut Scratch,
) {
    match shape {
        OverlayShape::Cell {
            kind,
            center,
            size,
            rotation,
            style,
        } => {
            let half = size.abs() * 0.5;
            // Шестиугольник: от центра до вершины — 2/√3 половины размера
            let reach = match kind {
                CellKind::Square => half * std::f32::consts::SQRT_2,
                CellKind::Hex => half * 1.155,
            };
            let mut item = frame.instance(*center - reach, *center + reach, style);
            item.shape[0] = match kind {
                CellKind::Square => KIND_SQUARE,
                CellKind::Hex => KIND_HEX,
            };
            item.p0 = [center.x, center.y, half, *rotation];
            items.push(item);
        }
        OverlayShape::Path {
            points,
            width,
            style,
        } => push_path(items, frame, points, width.abs() * 0.5, style),
        OverlayShape::Polygon { points, style } => {
            triangulate(points, scratch);
            let n = points.len();
            for &[a, b, c] in &scratch.triangles {
                // Ребро внешнее, если его концы — соседи в исходном обходе
                let outer = |i: usize, j: usize| (i + 1) % n == j || (j + 1) % n == i;
                let flags =
                    u8::from(outer(a, b)) | u8::from(outer(b, c)) << 1 | u8::from(outer(c, a)) << 2;
                let (pa, pb, pc) = (points[a], points[b], points[c]);
                let mut item = frame.instance(pa.min(pb).min(pc), pa.max(pb).max(pc), style);
                item.shape[0] = KIND_TRIANGLE;
                item.shape[3] = f32::from(flags);
                item.p0 = [pa.x, pa.y, pb.x, pb.y];
                item.p1 = [pc.x, pc.y, 0.0, 0.0];
                items.push(item);
            }
        }
    }
}

/// Отрезки пути. Срез на изломе — плоскость по биссектрисе: отрезок до неё, следующий — после.
fn push_path(
    items: &mut Vec<OverlayInstance>,
    frame: &Frame,
    points: &[Vec2],
    half: f32,
    style: &OverlayStyle,
) {
    let direction = |i: usize| (points[i + 1] - points[i]).normalize_or_zero();
    let segments = points.len().saturating_sub(1);
    for i in 0..segments {
        let (a, b) = (points[i], points[i + 1]);
        let d = direction(i);
        if d == Vec2::ZERO {
            continue;
        }
        let start = if i > 0 {
            (direction(i - 1) + d).normalize_or(d)
        } else {
            d
        };
        let end = if i + 1 < segments {
            (d + direction(i + 1)).normalize_or(d)
        } else {
            d
        };
        // Углы среза: точка на краю полосы, лежащая на плоскости среза. Острый угол ограничен
        // четырьмя полуширинами — дальше коробка следа его обрезает
        let side = d.perp() * half;
        let corner = |at: Vec2, n: Vec2, s: Vec2| {
            let along = (-s.dot(n) / d.dot(n).max(0.05)).clamp(-4.0 * half, 4.0 * half);
            at + s + d * along
        };
        let corners = [
            corner(a, start, side),
            corner(a, start, -side),
            corner(b, end, side),
            corner(b, end, -side),
        ];
        let min = corners
            .iter()
            .copied()
            .fold(Vec2::splat(f32::INFINITY), Vec2::min);
        let max = corners
            .iter()
            .copied()
            .fold(Vec2::splat(f32::NEG_INFINITY), Vec2::max);
        let mut item = frame.instance(min, max, style);
        item.shape[0] = KIND_SEGMENT;
        // Концы пути получают рамку поперёк; внутренние стыки — нет
        item.shape[3] = f32::from(u8::from(i == 0) | u8::from(i + 1 == segments) << 1);
        item.p0 = [a.x, a.y, b.x, b.y];
        item.p1 = [start.x, start.y, end.x, end.y];
        item.extra = [half, 0.0, 0.0, 0.0];
        items.push(item);
    }
}

/// Ушная триангуляция простого многоугольника: индексы вершин в `scratch.triangles`.
// a, b, c — вершины уха, n, m — число вершин: как в описании алгоритма
#[allow(clippy::many_single_char_names)]
pub(crate) fn triangulate(points: &[Vec2], scratch: &mut Scratch) {
    scratch.triangles.clear();
    let n = points.len();
    if n < 3 {
        return;
    }
    let area: f32 = (0..n)
        .map(|i| points[i].perp_dot(points[(i + 1) % n]))
        .sum();
    // Обход против часовой — «выпуклый» угол имеет положительное векторное произведение
    let sign = if area >= 0.0 { 1.0 } else { -1.0 };
    let indices = &mut scratch.indices;
    indices.clear();
    indices.extend(0..n);
    let mut guard = 0;
    while indices.len() > 3 && guard < n * n {
        guard += 1;
        let m = indices.len();
        let mut clipped = false;
        for k in 0..m {
            let (ia, ib, ic) = (indices[(k + m - 1) % m], indices[k], indices[(k + 1) % m]);
            let (a, b, c) = (points[ia], points[ib], points[ic]);
            if (b - a).perp_dot(c - b) * sign <= 0.0 {
                continue; // вогнутый угол — не ухо
            }
            let inside = indices.iter().any(|&j| {
                j != ia && j != ib && j != ic && point_in_triangle(points[j], a, b, c, sign)
            });
            if inside {
                continue;
            }
            scratch.triangles.push([ia, ib, ic]);
            indices.remove(k);
            clipped = true;
            break;
        }
        if !clipped {
            break; // вырожденный или самопересекающийся — сколько получилось
        }
    }
    if indices.len() == 3 {
        scratch.triangles.push([indices[0], indices[1], indices[2]]);
    }
}

fn point_in_triangle(p: Vec2, a: Vec2, b: Vec2, c: Vec2, sign: f32) -> bool {
    let edge = |u: Vec2, v: Vec2| (v - u).perp_dot(p - u) * sign >= 0.0;
    edge(a, b) && edge(b, c) && edge(c, a)
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct OverlayUniform {
    view_proj: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    /// x = 1 — кодировать sRGB в шейдере, y — время для пульсации.
    extra: [f32; 4],
}

pub(crate) struct OverlayRenderer {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    instances: Option<(wgpu::Buffer, u64)>,
    count: u32,
    encode: bool,
}

impl OverlayRenderer {
    pub fn new(
        device: &wgpu::Device,
        sources: &HashMap<String, String>,
        format: wgpu::TextureFormat,
        hdr: bool,
    ) -> Result<Self, String> {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("overlays"),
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
            label: Some("overlays_uniform"),
            size: std::mem::size_of::<OverlayUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Ok(Self {
            layout,
            pipeline,
            uniform,
            instances: None,
            count: 0,
            encode: !hdr && !format.is_srgb(),
        })
    }

    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        snapshot: &FrameSnapshot,
        size: (u32, u32),
        alpha: f32,
    ) {
        let list = &snapshot.overlays;
        self.count = u32::try_from(list.items.len()).unwrap_or(u32::MAX);
        if list.items.is_empty() {
            return;
        }
        let bytes = std::mem::size_of_val(list.items.as_slice()) as u64;
        if self
            .instances
            .as_ref()
            .is_none_or(|(_, capacity)| *capacity < bytes)
        {
            let capacity = bytes.next_power_of_two().max(4096);
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("overlay_instances"),
                size: capacity,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.instances = Some((buffer, capacity));
        }
        if let Some((buffer, _)) = &self.instances {
            queue.write_buffer(buffer, 0, bytemuck::cast_slice(&list.items));
        }
        let view_proj = camera_view_proj(snapshot, size, alpha);
        let uniform = OverlayUniform {
            view_proj: view_proj.to_cols_array_2d(),
            inv_view_proj: view_proj.inverse().to_cols_array_2d(),
            extra: [if self.encode { 1.0 } else { 0.0 }, list.time, 0.0, 0.0],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
    }

    pub fn has(&self) -> bool {
        self.count > 0
    }

    pub fn render(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        color: &wgpu::TextureView,
        depth: &wgpu::TextureView,
    ) {
        let Some((buffer, _)) = &self.instances else {
            return;
        };
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("overlays"),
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
            label: Some("overlays"),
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
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.set_vertex_buffer(0, buffer.slice(..));
        // Один вызов на все фигуры кадра
        pass.draw(0..36, 0..self.count);
    }
}

fn pipeline(
    device: &wgpu::Device,
    sources: &HashMap<String, String>,
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> Result<wgpu::RenderPipeline, String> {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("overlays"),
        bind_group_layouts: &[Some(layout)],
        ..Default::default()
    });
    let module = crate::shaders::compile(device, sources, "shaders/overlays.wgsl", &[])?;
    crate::shaders::checked(device, || {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("overlays"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<OverlayInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4,
                        4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4,
                        8 => Float32x4, 9 => Float32x4, 10 => Float32x4, 11 => Float32x4,
                        12 => Float32x4, 13 => Float32x4,
                    ],
                })],
            },
            // Лицевые грани коробки — каждый пиксель один раз. Камера внутри коробки следа
            // (она тонкая, над землёй) — фигура не видна: тогда тыльные
            primitive: wgpu::PrimitiveState {
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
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

#[cfg(test)]
mod tests {
    use super::*;

    fn area(points: &[Vec2], triangles: &[[usize; 3]]) -> f32 {
        triangles
            .iter()
            .map(|&[a, b, c]| {
                (points[b] - points[a])
                    .perp_dot(points[c] - points[a])
                    .abs()
                    * 0.5
            })
            .sum()
    }

    #[test]
    fn concave_polygon_splits_into_n_minus_2_triangles_of_full_area() {
        // Буква «Г» по часовой стрелке: площадь 3
        let points = [
            Vec2::new(0.0, 0.0),
            Vec2::new(0.0, 2.0),
            Vec2::new(2.0, 2.0),
            Vec2::new(2.0, 1.0),
            Vec2::new(1.0, 1.0),
            Vec2::new(1.0, 0.0),
        ];
        let mut scratch = Scratch::default();
        triangulate(&points, &mut scratch);
        assert_eq!(scratch.triangles.len(), 4);
        assert!((area(&points, &scratch.triangles) - 3.0).abs() < 1e-5);
        // Обратный обход — то же
        let reversed: Vec<Vec2> = points.iter().rev().copied().collect();
        triangulate(&reversed, &mut scratch);
        assert!((area(&reversed, &scratch.triangles) - 3.0).abs() < 1e-5);
    }

    #[test]
    fn path_segments_share_the_bisector_at_joints() {
        let frame = Frame {
            global: Mat4::IDENTITY,
            to_local: Mat4::IDENTITY,
            thickness: 1.0,
        };
        let points = [Vec2::ZERO, Vec2::new(4.0, 0.0), Vec2::new(4.0, 4.0)];
        let mut items = Vec::new();
        push_path(&mut items, &frame, &points, 0.5, &OverlayStyle::default());
        assert_eq!(items.len(), 2);
        // Конец первого и начало второго — одна плоскость среза (45°)
        assert_eq!(items[0].p1[2..4], items[1].p1[0..2]);
        let n = Vec2::new(items[0].p1[2], items[0].p1[3]);
        assert!((n - Vec2::new(1.0, 1.0).normalize()).length() < 1e-5);
        // Флаги концов: у первого — начало, у второго — конец
        assert_eq!((items[0].shape[3], items[1].shape[3]), (1.0, 2.0));
    }

    /// Смена подсветки каждый кадр: тот же Vec, ёмкость не растёт.
    #[test]
    fn rebuilding_keeps_capacity() {
        let frame = Frame {
            global: Mat4::IDENTITY,
            to_local: Mat4::IDENTITY,
            thickness: 1.0,
        };
        let mut scratch = Scratch::default();
        let mut items = Vec::new();
        let cell = OverlayShape::cell(Vec2::ZERO, 1.0, OverlayStyle::default());
        for _ in 0..3 {
            items.clear();
            for _ in 0..1000 {
                push_shape(&mut items, &frame, &cell, &mut scratch);
            }
        }
        let capacity = items.capacity();
        items.clear();
        for _ in 0..1000 {
            push_shape(&mut items, &frame, &cell, &mut scratch);
        }
        assert_eq!(items.capacity(), capacity);
    }
}
