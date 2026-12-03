//! GPU-ресурсы сцены и отрисовка PBR: меши, текстуры, материалы, пайплайны.

use std::collections::{HashMap, VecDeque};
use std::num::NonZeroU64;

use bytemuck::{Pod, Zeroable};
use engine_assets::formats::{AlphaMode, ColorSpace, Image, Material, Mesh, Primitive};
use engine_assets::{Asset, AssetId};
use engine_math::{Aabb, Frustum, Mat4, Vec3, camera};
use wgpu::util::DeviceExt;

use crate::command::MaterialData;
use crate::lights::{LOCAL_SHADOW_LAYERS, LightSelection, MAX_LIGHTS};
use crate::shadows::{CASCADES, CameraView, Cascades, ShadowMap, ShadowSettings};
use crate::snapshot::{FrameSnapshot, interpolate};

pub(crate) const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// 256 матриц 4×4 — массив `Joints` в шейдере без storage.
const JOINTS_SIZE: u64 = (crate::extract::MAX_JOINTS * 64) as u64;
const MATRIX_SIZE: u64 = 64;

// ---------- данные для шейдера ----------
// [Rust] `#[repr(C)]` — раскладка полей как в C (без перестановок компилятором).
// `Pod` (plain old data) из bytemuck разрешает смотреть на структуру как на байты.
// Размеры и выравнивание совпадают с WGSL (std140): только vec4 и mat4.

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LightUniform {
    /// xyz — позиция, w — радиус действия.
    position_range: [f32; 4],
    /// rgb — цвет × интенсивность, w: 0 — точечный, 1 — прожектор.
    color_kind: [f32; 4],
    /// xyz — куда светит прожектор, w — косинус внешнего угла.
    direction_outer: [f32; 4],
    /// x — косинус внутреннего угла, y — первый слой тени (< 0 — без тени),
    /// z — размер текселя тени на 1 м расстояния.
    params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FrameUniform {
    view_proj: [[f32; 4]; 4],
    camera_position: [f32; 4],
    ambient: [f32; 4],
    sun_direction: [f32; 4],
    sun_color: [f32; 4],
    counts: [u32; 4],
    lights: [LightUniform; MAX_LIGHTS],
    camera_forward: [f32; 4],
    cascades: [[[f32; 4]; 4]; CASCADES],
    cascade_splits: [f32; 4],
    cascade_texel: [f32; 4],
    /// x = 1 — тени есть, y = 1 — подсветить каскады.
    shadow_params: [f32; 4],
    /// «Проекция × вид» слоёв теней прожекторов и граней точечных источников.
    local_shadows: [[[f32; 4]; 4]; LOCAL_SHADOW_LAYERS],
    /// Стиль «полосы» (ИГ-02): x — сила ободка, y — ширина, z — сила блика, w — порог.
    style: [f32; 4],
    /// rgb — цвет ободка.
    rim_color: [f32; 4],
    /// xy — размер цели кадра в пикселях: толщина контура задана в них (ИГ-03).
    screen: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MaterialUniform {
    base_color: [f32; 4],
    emissive: [f32; 4],
    params: [f32; 4],
}

/// Один экземпляр меша. Раскладка совпадает с атрибутами шейдера:
/// модель (0), нормали (64), кости (128): `x` — индекс матрицы, `y` — начало
/// уже посчитанных вершин, если этот экземпляр прошёл через compute; контур (144).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct InstanceData {
    model: [[f32; 4]; 4],
    normal_matrix: [[f32; 4]; 4],
    joint_offset: [u32; 4],
    /// rgb — линейный цвет контура, w — толщина в пикселях (ИГ-03).
    outline: [f32; 4],
    /// Подсветка (ИГ-07): тинт (rgb, a — сила) и свечение (rgb с яркостью).
    tint: [f32; 4],
    glow: [f32; 4],
}

impl InstanceData {
    fn from_model(
        model: Mat4,
        joint_offset: u32,
        outline: [f32; 4],
        highlight: HighlightFrame,
    ) -> Self {
        Self {
            model: model.to_cols_array_2d(),
            normal_matrix: model.inverse().transpose().to_cols_array_2d(),
            joint_offset: [joint_offset, 0, 0, 0],
            outline,
            tint: highlight.tint,
            glow: highlight.glow,
        }
    }
}

/// Подсветка экземпляра в кадре (ИГ-07), уже линейная.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct HighlightFrame {
    pub tint: [f32; 4],
    pub glow: [f32; 4],
}

const fn attr(
    shader_location: u32,
    offset: u64,
    format: wgpu::VertexFormat,
) -> wgpu::VertexAttribute {
    wgpu::VertexAttribute {
        format,
        offset,
        shader_location,
    }
}

const F4: wgpu::VertexFormat = wgpu::VertexFormat::Float32x4;

/// Модель, нормали и подсветка (14, 15 — на байтах 160 и 176, после контура). Смещение
/// костей не входит: обычный меш его не читает.
const PBR_STATIC_ATTRS: &[wgpu::VertexAttribute] = &[
    attr(5, 0, F4),
    attr(6, 16, F4),
    attr(7, 32, F4),
    attr(8, 48, F4),
    attr(9, 64, F4),
    attr(10, 80, F4),
    attr(11, 96, F4),
    attr(12, 112, F4),
    attr(14, 160, F4),
    attr(15, 176, F4),
];

/// То же плюс `joint_offset` на байте 128.
const PBR_SKINNED_ATTRS: &[wgpu::VertexAttribute] = &[
    attr(5, 0, F4),
    attr(6, 16, F4),
    attr(7, 32, F4),
    attr(8, 48, F4),
    attr(9, 64, F4),
    attr(10, 80, F4),
    attr(11, 96, F4),
    attr(12, 112, F4),
    attr(13, 128, wgpu::VertexFormat::Uint32x4),
    attr(14, 160, F4),
    attr(15, 176, F4),
];

/// Контур (ИГ-03): всё вместе с костями и цветом-толщиной на байте 144. Шейдер оболочки без
/// скелета кости не читает — лишний атрибут раскладке не мешает.
const OUTLINE_ATTRS: &[wgpu::VertexAttribute] = &wgpu::vertex_attr_array![
    5 => Float32x4,
    6 => Float32x4,
    7 => Float32x4,
    8 => Float32x4,
    9 => Float32x4,
    10 => Float32x4,
    11 => Float32x4,
    12 => Float32x4,
    13 => Uint32x4,
    14 => Float32x4
];

/// Тени: только модель. Нормали в шейдере теней нет.
const SHADOW_STATIC_ATTRS: &[wgpu::VertexAttribute] = &wgpu::vertex_attr_array![
    5 => Float32x4,
    6 => Float32x4,
    7 => Float32x4,
    8 => Float32x4
];

/// Тени скелета: модель и начало костей. Нормали между ними пропускаем — смещение вручную.
const SHADOW_SKINNED_ATTRS: &[wgpu::VertexAttribute] = &[
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 0,
        shader_location: 5,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 16,
        shader_location: 6,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 32,
        shader_location: 7,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 48,
        shader_location: 8,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Uint32x4,
        offset: 128,
        shader_location: 13,
    },
];

/// Вершина: позиция, нормаль, UV — 32 байта.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
}

// ---------- GPU-ресурсы ----------

struct GpuPrimitive {
    vertices: wgpu::Buffer,
    /// Индексы костей и веса — у скелетных мешей и у мешей с морфами (одна кость).
    skin: Option<wgpu::Buffer>,
    /// Сдвиги форм морфов и их число (АН-15) — только для compute.
    morphs: Option<(wgpu::Buffer, u32)>,
    indices: wgpu::Buffer,
    index_count: u32,
    vertex_count: u32,
    bounds: Aabb,
}

impl GpuPrimitive {
    fn gpu_bytes(&self) -> u64 {
        self.vertices.size()
            + self.indices.size()
            + self.skin.as_ref().map_or(0, wgpu::Buffer::size)
            + self.morphs.as_ref().map_or(0, |(buffer, _)| buffer.size())
    }
}

pub(crate) struct GpuTexture {
    pub(crate) view: wgpu::TextureView,
    pub(crate) bytes: u64,
}

enum PendingUpload {
    Mesh(PendingMesh),
    Image {
        id: AssetId<Image>,
        image: Box<Image>,
    },
}

struct PendingMesh {
    id: AssetId<Mesh>,
    mesh: Box<Mesh>,
    next: usize,
    built: Vec<GpuPrimitive>,
}

struct GpuMaterial {
    data: MaterialData,
    uniform: wgpu::Buffer,
    /// Группа привязок и какие текстуры в ней были настоящими (остальные — заглушки).
    bind_group: Option<(wgpu::BindGroup, [bool; 5])>,
}

/// Как лежат кости: один storage на кадр или uniform на скелет.
#[derive(Clone, Copy, PartialEq, Eq)]
enum JointMode {
    Storage,
    Uniform,
}

impl JointMode {
    fn storage(self) -> bool {
        matches!(self, Self::Storage)
    }
}

/// Вариант пайплайна поверхности: 2 × 2 × 2 × 2 = 16 сочетаний (с ИГ-02 — и стиль).
// Ключ — набор независимых да/нет, перечисление сочетаний читалось бы хуже
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct PipelineKind {
    blend: bool,
    double_sided: bool,
    skinned: bool,
    /// Полосы (`toon.wgsl`), иначе PBR.
    toon: bool,
}

/// Вариант пайплайна контура (ИГ-03): откуда вершина берёт позу.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum OutlineKind {
    Static,
    Skinned,
    /// Поза уже посчитана compute.
    Preskinned,
}

/// Рампа стиля «полосы» (ИГ-02) в группе кадра: своя по умолчанию и какая картинка сейчас.
struct RampState {
    default: wgpu::TextureView,
    sampler: wgpu::Sampler,
    bound: Option<AssetId<Image>>,
    /// Картинку рампы перезалили (правка файла): группу кадра нужно собрать заново.
    dirty: bool,
}

impl RampState {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        // Пока стиль кадра не дал свою — три ступени
        let image = crate::style::ramp_image(3, 0.05, [0.35, 0.35, 0.4]);
        Self {
            default: create_texture(device, queue, &image).view,
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("ramp"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            bound: None,
            dirty: false,
        }
    }
}

/// Объект кадра. В список попадают и невидимые камере: тень может отбрасывать и то, что за кадром.
#[derive(Clone, Copy)]
struct DrawEntry {
    index: usize,
    kind: PipelineKind,
    /// Материал с альфа-маской — в тени нужны «дырки».
    masked: bool,
    distance: f32,
    /// Начало матриц костей: индекс в storage или номер слота uniform.
    joint_slot: Option<u32>,
    /// Начало вершин в буфере compute. `None` — скиннинг в вершинном шейдере.
    skin_base: Option<u32>,
    /// Начало весов морфов в буфере кадра; `None` — у примитива нет морфов.
    morph: Option<u32>,
    model: Mat4,
    bounds: Aabb,
    /// Прошёл отсечение по фрустуму камеры.
    in_view: bool,
    /// Контур (ИГ-03): rgb — линейный цвет, w — толщина в пикселях; 0 — без контура.
    outline: [f32; 4],
    /// Подсветка (ИГ-07).
    highlight: HighlightFrame,
}

/// Ключ склейки: один вызов на одинаковые меш, примитив, материал и пайплайн.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct BatchKey {
    kind: PipelineKind,
    masked: bool,
    mesh: AssetId<Mesh>,
    primitive: u32,
    material: Option<AssetId<Material>>,
}

/// Кусок вершинного буфера экземпляров.
struct DrawBatch {
    /// Индекс в `entries` — по нему берутся меш и материал.
    entry: u32,
    first: u32,
    count: u32,
    /// Вершины уже посчитаны compute, вершинный шейдер их только читает.
    preskinned: bool,
    /// Хоть у одного экземпляра есть контур: после поверхности — проход оболочки (ИГ-03).
    outline: bool,
}

/// Один вызов, у которого поза уже лежит в storage.
struct Preskin<'a, 'b> {
    entry: &'a DrawEntry,
    primitive: &'a GpuPrimitive,
    material: &'a wgpu::BindGroup,
    instances: &'b wgpu::Buffer,
    first: u32,
    count: u32,
    shadow: bool,
}

/// Индексы четырёх костей и их веса — 24 байта на вершину.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SkinVertex {
    joints: [u16; 4],
    weights: [f32; 4],
}

/// Статистика кадра.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct DrawStats {
    pub drawn: u32,
    pub culled: u32,
    pub missing: u32,
    /// Вызовы `draw` прохода сцены. Тени сюда не входят.
    pub draw_calls: u32,
    /// Скелетных примитивов, посчитанных compute. Остальные — вершинный шейдер.
    pub skin_compute: u32,
}

pub(crate) struct SceneRenderer {
    frame_layout: wgpu::BindGroupLayout,
    material_layout: wgpu::BindGroupLayout,
    joints_layout: wgpu::BindGroupLayout,
    /// Кости всех скелетов — один storage-буфер, экземпляр хранит индекс первой матрицы.
    /// Без vertex storage остаётся uniform на 256 костей и отдельный вызов на скелет.
    joints: JointMode,
    joint_buffer: wgpu::Buffer,
    joint_bind_group: wgpu::BindGroup,
    joint_capacity: u64,
    joint_stride: u64,
    joint_data: Vec<u8>,
    /// Начало скелета в снимке → индекс матрицы (storage) или номер слота (uniform).
    joint_slots: HashMap<u32, u32>,
    pipelines: HashMap<PipelineKind, wgpu::RenderPipeline>,
    outline_pipelines: HashMap<OutlineKind, wgpu::RenderPipeline>,
    frame_buffer: wgpu::Buffer,
    frame_bind_group: wgpu::BindGroup,
    ramp: RampState,
    instance_data: Vec<InstanceData>,
    instance_buffer: Option<(wgpu::Buffer, u64)>,
    camera_batches: Vec<DrawBatch>,
    shadow_batches: Vec<Vec<DrawBatch>>,
    sampler: wgpu::Sampler,
    /// Заглушки: белая (sRGB и линейная), «плоская» нормаль.
    white_srgb: wgpu::TextureView,
    white_linear: wgpu::TextureView,
    flat_normal: wgpu::TextureView,
    default_material: GpuMaterial,
    meshes: HashMap<AssetId<Mesh>, Vec<GpuPrimitive>>,
    textures: HashMap<AssetId<Image>, GpuTexture>,
    /// Меши и текстуры, которые не влезли в бюджет этого кадра.
    pending: VecDeque<PendingUpload>,
    staging: crate::upload::Staging,
    materials: HashMap<AssetId<Material>, GpuMaterial>,
    manual_srgb: bool,
    /// Объекты кадра (см. [`DrawEntry`]).
    entries: Vec<DrawEntry>,
    shadows: ShadowResources,
    /// Каскады этого кадра; `None` — теней нет (выключены или нет солнца).
    cascades: Option<Cascades>,
    /// Глубины видимого (ближнее, дальнее) вдоль взгляда в прошлом кадре: по ним каскады
    /// орто-камеры (ИГ-04).
    visible_depth: Option<(f32, f32)>,
    shadow_debug: bool,
    /// Локальные источники кадра и их слои теней.
    lights: LightSelection,
    /// Линии с проверкой глубины и линии поверх всего.
    line_pipeline: [wgpu::RenderPipeline; 2],
    color_format: wgpu::TextureFormat,
    /// Рисуем в HDR-текстуру (тональная компрессия — отдельным проходом).
    hdr: bool,
    line_buffer: Option<(wgpu::Buffer, u64)>,
    line_count: u32,
    /// Сколько последних линий рисуются поверх сцены.
    overlay_count: u32,
    skin: SkinState,
}

/// Compute-скиннинг кадра: пайплайны чтения и группы, которые в него попали.
struct SkinState {
    gpu: Option<crate::skin::SkinGpu>,
    /// (blend, двусторонний, полосы).
    preskin: HashMap<(bool, bool, bool), wgpu::RenderPipeline>,
    jobs: Vec<PendingSkin>,
    instances: Vec<crate::skin::SkinInstance>,
    /// Куда в `instance_data` попал каждый объект кадра (сцена и все слои теней).
    entry_slots: Vec<Vec<u32>>,
    /// Веса морфов кадра, смешанные по `alpha`, и начало каждого меша в них.
    morph_weights: Vec<f32>,
    morph_slots: HashMap<u32, u32>,
}

struct SkinGroup {
    mesh: AssetId<Mesh>,
    primitive: u32,
    vertex_count: u32,
    entries: Vec<usize>,
    /// У примитива морфы: без compute их не посчитать, группа идёт туда вне очереди.
    morphs: bool,
}

impl SkinGroup {
    fn bytes(&self) -> u64 {
        u64::from(self.vertex_count)
            .saturating_mul(u64::try_from(self.entries.len()).unwrap_or(u64::MAX))
            .saturating_mul(crate::skin::OUTPUT_STRIDE)
    }
}

/// Один примитив, который целиком считается на compute.
struct PendingSkin {
    mesh: AssetId<Mesh>,
    primitive: u32,
    vertex_count: u32,
    instance_base: u32,
    instance_count: u32,
}

/// Всё для прохода теней: карта, матрицы каскадов (по смещению в буфере), пайплайны.
struct ShadowResources {
    /// Каскады солнца.
    map: ShadowMap,
    /// Прожекторы и грани точечных источников.
    local: ShadowMap,
    sampler: wgpu::Sampler,
    view_layout: wgpu::BindGroupLayout,
    view_buffer: wgpu::Buffer,
    view_bind_group: wgpu::BindGroup,
    view_stride: u64,
    /// Ключ: (скелетный, альфа-маска).
    pipelines: HashMap<(bool, bool), wgpu::RenderPipeline>,
    /// Уже посчитанные compute вершины. Ключ — альфа-маска.
    preskin: HashMap<bool, wgpu::RenderPipeline>,
}

/// Куда рисовать кадр.
pub(crate) struct FrameTarget<'a> {
    pub color: &'a wgpu::TextureView,
    pub depth: &'a wgpu::TextureView,
    /// Метки времени GPU для прохода (если поддерживаются).
    pub timestamps: Option<wgpu::RenderPassTimestampWrites<'a>>,
    /// Сохранить глубину после прохода: её читают текст в мире, частицы и декали.
    /// Иначе она выбрасывается — на мобильных GPU запись из тайловой памяти стоит заметно.
    pub keep_depth: bool,
}

/// Матрица вид-проекция камеры кадра — для проходов вне сцены (текст).
pub(crate) fn camera_view_proj(snapshot: &FrameSnapshot, size: (u32, u32), alpha: f32) -> Mat4 {
    #[allow(clippy::cast_precision_loss)]
    let aspect = size.0 as f32 / size.1.max(1) as f32;
    frame_camera(snapshot, aspect, alpha).view_proj()
}

/// Мировая матрица камеры кадра. Без камеры — вид издалека на начало координат.
/// Нужна проходам, которым мало одной матрицы вид-проекция (билборд смотрит осями камеры).
pub(crate) fn camera_world(snapshot: &FrameSnapshot, alpha: f32) -> Mat4 {
    snapshot.camera.map_or_else(
        || camera::look_at(Vec3::new(0.0, 1.0, 5.0), Vec3::ZERO, Vec3::Y).inverse(),
        |camera| interpolate(&camera.prev, &camera.curr, alpha),
    )
}

/// Камера кадра (интерполированная). Без камеры — вид издалека на начало координат.
fn frame_camera(snapshot: &FrameSnapshot, aspect: f32, alpha: f32) -> CameraView {
    let camera = snapshot.camera.as_ref();
    CameraView {
        world: camera_world(snapshot, alpha),
        // Тени строят каскады из этого же вида, поэтому сторона обзора учтена и там
        fov_y: camera.map_or(0.9, |c| c.fit.fov_y(c.fov, aspect)),
        aspect,
        near: camera.map_or(0.05, |c| c.near),
        far: camera.map_or(1000.0, |c| c.far),
        ortho_height: camera.and_then(|c| match c.projection {
            engine_scene::Projection::Perspective => None,
            engine_scene::Projection::Orthographic { size } => {
                Some(c.fit.height(size.max(1e-4), aspect))
            }
        }),
    }
}

impl CameraView {
    fn view_proj(&self) -> Mat4 {
        self.projection(self.near, self.far) * self.world.inverse()
    }

    fn position(&self) -> Vec3 {
        self.world.w_axis.truncate()
    }

    /// Направление взгляда (−Z камеры).
    fn forward(&self) -> Vec3 {
        -self.world.z_axis.truncate().normalize_or_zero()
    }
}

impl SceneRenderer {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        color_format: wgpu::TextureFormat,
        hdr: bool,
        joint_storage: bool,
        compute: bool,
        sources: &HashMap<String, String>,
    ) -> Self {
        let _zone = tracing::trace_span!("scene_renderer_new").entered();
        let joints = if joint_storage {
            JointMode::Storage
        } else {
            JointMode::Uniform
        };
        let (frame_layout, material_layout, joints_layout) = create_layouts(device, joint_storage);

        // Смещение uniform обязано быть кратно min_uniform_buffer_offset_alignment (обычно 256).
        let alignment = u64::from(device.limits().min_uniform_buffer_offset_alignment);

        let frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame"),
            size: std::mem::size_of::<FrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let defaults = ShadowSettings::default();
        let shadows = ShadowResources::new(device, alignment, defaults.size, defaults.local_size);
        let ramp = RampState::new(device, queue);
        let frame_bind_group = create_frame_bind_group(
            device,
            &frame_layout,
            &frame_buffer,
            &shadows,
            (&ramp.default, &ramp.sampler),
        );
        // Скелет без storage — 256 матриц (16 КБ). Со storage ёмкость — число матриц.
        let joint_stride = JOINTS_SIZE.div_ceil(alignment) * alignment;
        let joint_capacity = if joint_storage { 256 } else { 4 };
        let (joint_buffer, joint_bind_group) = if joint_storage {
            create_joint_storage(device, &joints_layout, joint_capacity * MATRIX_SIZE)
        } else {
            create_object_buffer(
                device,
                &joints_layout,
                joint_stride,
                joint_capacity,
                JOINTS_SIZE,
            )
        };

        let sampler = material_sampler(device);
        let [white_srgb, white_linear, flat_normal] = fallback_textures(device, queue);

        let (pipelines, outline_pipelines, line_pipeline, shadows, skin) = assemble_pipelines(
            device,
            sources,
            ShaderSetup {
                color_format,
                hdr,
                joint_storage,
                compute,
            },
            shadows,
            [&frame_layout, &material_layout, &joints_layout],
        );
        let default_material = GpuMaterial::new(device, MaterialData::from(&Material::default()));
        Self {
            frame_layout,
            material_layout,
            joints_layout,
            joints,
            joint_buffer,
            joint_bind_group,
            joint_capacity,
            joint_stride,
            joint_data: Vec::new(),
            joint_slots: HashMap::new(),
            pipelines,
            outline_pipelines,
            frame_buffer,
            frame_bind_group,
            ramp,
            instance_data: Vec::new(),
            instance_buffer: None,
            camera_batches: Vec::new(),
            shadow_batches: Vec::new(),
            sampler,
            white_srgb,
            white_linear,
            flat_normal,
            default_material,
            meshes: HashMap::new(),
            textures: HashMap::new(),
            pending: VecDeque::new(),
            staging: crate::upload::Staging::new(device),
            materials: HashMap::new(),
            // В HDR кодирование делает проход тональной компрессии
            manual_srgb: !hdr && !color_format.is_srgb(),
            entries: Vec::new(),
            shadows,
            cascades: None,
            visible_depth: None,
            shadow_debug: false,
            lights: LightSelection::default(),
            line_pipeline,
            color_format,
            hdr,
            line_buffer: None,
            line_count: 0,
            overlay_count: 0,
            skin,
        }
    }

    /// Пересобирает пайплайны из новых исходников шейдеров. При ошибке старые остаются.
    pub fn rebuild_shaders(
        &mut self,
        device: &wgpu::Device,
        sources: &HashMap<String, String>,
    ) -> Result<(), String> {
        let read = self.skin.gpu.as_ref().map(|gpu| gpu.read_layout().clone());
        let skin_pipeline = self
            .skin
            .gpu
            .as_ref()
            .map(|gpu| gpu.recompile(device, sources))
            .transpose()?;
        let built = build_pipelines(
            device,
            [
                &self.frame_layout,
                &self.material_layout,
                &self.joints_layout,
                &self.shadows.view_layout,
            ],
            self.color_format,
            self.hdr,
            self.joints.storage(),
            read.as_ref(),
            sources,
        )?;
        self.pipelines = built.pbr;
        self.outline_pipelines = built.outline;
        self.line_pipeline = built.lines;
        self.shadows.pipelines = built.shadows;
        self.shadows.preskin = built.shadow_preskin;
        self.skin.preskin = built.preskin;
        if let Some(pipeline) = skin_pipeline
            && let Some(gpu) = self.skin.gpu.as_mut()
        {
            gpu.install(pipeline);
        }
        Ok(())
    }

    /// Поставить меш в очередь. На GPU он попадёт в [`Self::flush_uploads`].
    pub fn upload_mesh(&mut self, id: AssetId<Mesh>, mesh: Box<Mesh>) {
        self.pending.retain(|item| match item {
            PendingUpload::Mesh(pending) => pending.id != id,
            PendingUpload::Image { .. } => true,
        });
        self.meshes.remove(&id);
        self.pending.push_back(PendingUpload::Mesh(PendingMesh {
            id,
            mesh,
            next: 0,
            built: Vec::new(),
        }));
    }

    /// Поставить текстуру в очередь. На GPU она попадёт в [`Self::flush_uploads`].
    pub fn upload_image(&mut self, id: AssetId<Image>, image: Box<Image>) {
        self.pending.retain(|item| match item {
            PendingUpload::Image { id: queued, .. } => *queued != id,
            PendingUpload::Mesh(_) => true,
        });
        self.textures.remove(&id);
        self.pending.push_back(PendingUpload::Image { id, image });
    }

    /// Скопировать из очереди столько, сколько позволяет бюджет кадра.
    /// Копии пишутся в `encoder` раньше отрисовки этого кадра.
    pub fn flush_uploads(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder) {
        let _zone = tracing::trace_span!("gpu_upload").entered();
        let _ = device.poll(wgpu::PollType::Poll);
        let budget = crate::upload::budget_bytes();
        let mut spent = 0u64;
        let compute_skin = self.skin.gpu.is_some();
        loop {
            let Some(item) = self.pending.pop_front() else {
                break;
            };
            match item {
                PendingUpload::Image { id, image } => {
                    let cost = image.memory_size();
                    if !crate::upload::fits(spent, cost, budget) {
                        self.pending.push_front(PendingUpload::Image { id, image });
                        break;
                    }
                    let texture = upload_image_staged(device, encoder, &mut self.staging, &image);
                    // Перезалили текущую рампу (правка файла) — группа кадра держит старую
                    if self.ramp.bound == Some(id) {
                        self.ramp.dirty = true;
                    }
                    self.textures.insert(id, texture);
                    spent = spent.saturating_add(cost);
                }
                PendingUpload::Mesh(mut pending) => {
                    while pending.next < pending.mesh.primitives.len() {
                        let primitive = &pending.mesh.primitives[pending.next];
                        let cost = primitive_copy_bytes(primitive);
                        if !crate::upload::fits(spent, cost, budget) {
                            self.pending.push_front(PendingUpload::Mesh(pending));
                            self.log_upload_left(spent);
                            return;
                        }
                        pending.built.push(write_primitive(
                            &mut self.staging,
                            device,
                            encoder,
                            primitive,
                            compute_skin,
                        ));
                        pending.next += 1;
                        spent = spent.saturating_add(cost);
                    }
                    self.meshes.insert(pending.id, pending.built);
                }
            }
        }
        self.log_upload_left(spent);
    }

    fn log_upload_left(&self, spent: u64) {
        if self.pending.is_empty() {
            return;
        }
        tracing::debug!(
            "Заливка GPU: {spent} байт в этом кадре, в очереди {}",
            self.pending.len()
        );
    }

    /// Перед `submit`: закрыть пояс и вернуть его куски, когда GPU докопирует.
    pub fn finish_uploads(&mut self, encoder: &wgpu::CommandEncoder) {
        self.staging.finish_on_submit(encoder);
    }

    pub fn upload_material(
        &mut self,
        device: &wgpu::Device,
        id: AssetId<Material>,
        data: MaterialData,
    ) {
        self.materials.insert(id, GpuMaterial::new(device, data));
    }

    pub fn remove_mesh(&mut self, id: AssetId<Mesh>) {
        self.pending.retain(|item| match item {
            PendingUpload::Mesh(pending) => pending.id != id,
            PendingUpload::Image { .. } => true,
        });
        self.meshes.remove(&id);
    }
    pub fn remove_image(&mut self, id: AssetId<Image>) {
        self.pending.retain(|item| match item {
            PendingUpload::Image { id: queued, .. } => *queued != id,
            PendingUpload::Mesh(_) => true,
        });
        if self.ramp.bound == Some(id) {
            self.ramp.dirty = true;
        }
        self.textures.remove(&id);
    }

    /// Белая текстура (sRGB): у прямоугольника без картинки цвет — только множитель.
    pub(crate) fn white_view(&self) -> &wgpu::TextureView {
        &self.white_srgb
    }

    pub(crate) fn image_view(&self, id: AssetId<Image>) -> Option<&wgpu::TextureView> {
        self.textures.get(&id).map(|texture| &texture.view)
    }
    pub fn remove_material(&mut self, id: AssetId<Material>) {
        self.materials.remove(&id);
    }

    pub fn counts(&self) -> (usize, usize, usize) {
        (self.meshes.len(), self.textures.len(), self.materials.len())
    }

    /// Видеопамять мешей, текстур и карт теней. Цели кадра и постэффекты сюда не входят:
    /// они живут один кадр в пуле графа.
    pub fn gpu_bytes(&self) -> u64 {
        let meshes: u64 = self
            .meshes
            .values()
            .flat_map(|primitives| primitives.iter().map(GpuPrimitive::gpu_bytes))
            .sum();
        let textures: u64 = self.textures.values().map(|texture| texture.bytes).sum();
        meshes + textures + self.shadows.map.bytes + self.shadows.local.bytes
    }

    /// Рисует сцену. `alpha` — коэффициент интерполяции между шагами логики.
    /// Подготовка кадра до проходов: отсечение, матрицы объектов и костей, каскады теней,
    /// данные кадра, материалы. Потом — [`Self::render_shadows`] и [`Self::render`].
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: (u32, u32),
        snapshot: &FrameSnapshot,
        alpha: f32,
    ) -> DrawStats {
        let _zone = tracing::trace_span!("prepare_scene").entered();
        let mut stats = DrawStats::default();
        #[allow(clippy::cast_precision_loss)]
        let aspect = size.0 as f32 / size.1.max(1) as f32;
        let camera = frame_camera(snapshot, aspect, alpha);
        let view_proj = camera.view_proj();
        let camera_position = camera.position();

        self.prepare_shadows(device, queue, snapshot, &camera, &view_proj);
        self.cull_and_collect(snapshot, alpha, &view_proj, camera_position, &mut stats);
        self.visible_depth = camera
            .ortho_height
            .and_then(|height| self.ortho_depth_range(&camera, height));
        self.build_batches(snapshot);
        stats.skin_compute = self.assign_skin_compute(snapshot);
        self.upload_instances(device, queue);
        let joint_count = if self.joints.storage() {
            u64::try_from(self.joint_data.len() / usize::try_from(MATRIX_SIZE).unwrap_or(64))
                .unwrap_or(0)
        } else {
            u64::try_from(self.joint_slots.len()).unwrap_or(0)
        };
        self.ensure_joint_capacity(device, joint_count);
        if !self.joint_data.is_empty() {
            queue.write_buffer(&self.joint_buffer, 0, &self.joint_data);
        }
        self.upload_skin(device, queue);
        // Рампа стиля: картинка ещё не на GPU — пока своя по умолчанию
        let ramp = snapshot
            .style
            .ramp
            .filter(|id| self.textures.contains_key(id));
        if ramp != self.ramp.bound || self.ramp.dirty {
            self.ramp.bound = ramp;
            self.ramp.dirty = false;
            self.rebuild_frame_group(device);
        }
        let mut frame = self.frame_uniform(snapshot, &view_proj, &camera);
        #[allow(clippy::cast_precision_loss)]
        let screen = [size.0 as f32, size.1.max(1) as f32, 0.0, 0.0];
        frame.screen = screen;
        queue.write_buffer(&self.frame_buffer, 0, bytemuck::bytes_of(&frame));
        self.prepare_materials(device, snapshot);
        self.upload_lines(device, queue, snapshot);
        stats
    }

    /// Группа кадра заново: сменились карты теней или рампа стиля.
    fn rebuild_frame_group(&mut self, device: &wgpu::Device) {
        let ramp = self
            .ramp
            .bound
            .and_then(|id| self.textures.get(&id))
            .map_or(&self.ramp.default, |texture| &texture.view);
        self.frame_bind_group = create_frame_bind_group(
            device,
            &self.frame_layout,
            &self.frame_buffer,
            &self.shadows,
            (ramp, &self.ramp.sampler),
        );
    }

    /// Каскады теней кадра; пересоздаёт карту, если сменился размер.
    /// Каскады солнца и отбор локальных источников; пересоздаёт карты при смене размера.
    /// Матрицы всех слоёв — в буфер видов: 0..4 — каскады, 4.. — локальные слои.
    fn prepare_shadows(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        snapshot: &FrameSnapshot,
        camera: &CameraView,
        view_proj: &Mat4,
    ) {
        let settings = snapshot.shadows;
        self.shadow_debug = settings.debug;
        let max_size = device.limits().max_texture_dimension_2d;
        let (sun_size, local_size) = (
            settings.size.min(max_size),
            settings.local_size.min(max_size),
        );
        if self.shadows.map.size != sun_size || self.shadows.local.size != local_size {
            if self.shadows.map.size != sun_size {
                self.shadows.map = ShadowMap::new(device, sun_size, CASCADES, "shadow_sun");
            }
            if self.shadows.local.size != local_size {
                self.shadows.local =
                    ShadowMap::new(device, local_size, LOCAL_SHADOW_LAYERS, "shadow_local");
            }
            // Группа кадра ссылается на старые текстуры — пересоздаём
            self.rebuild_frame_group(device);
        }

        self.cascades = snapshot
            .lights
            .sun
            .filter(|sun| sun.shadows && settings.enabled)
            .map(|sun| {
                crate::shadows::compute_cascades(
                    camera,
                    sun.direction,
                    settings.distance,
                    sun_size,
                    self.visible_depth,
                )
            });
        self.lights = crate::lights::select_lights(
            &snapshot.lights.local,
            &Frustum::from_view_projection(view_proj),
            camera.position(),
            settings.enabled,
            local_size,
        );

        let stride = usize::try_from(self.shadows.view_stride).unwrap_or(256);
        let mut data = vec![0u8; stride * (CASCADES + LOCAL_SHADOW_LAYERS)];
        let cascades = self.cascades.map(|c| c.view_proj).unwrap_or_default();
        for (slot, matrix) in cascades.iter().chain(&self.lights.shadow_views).enumerate() {
            let offset = slot * stride;
            data[offset..offset + 64]
                .copy_from_slice(bytemuck::bytes_of(&matrix.to_cols_array_2d()));
        }
        queue.write_buffer(&self.shadows.view_buffer, 0, &data);
    }

    /// Проход теней: по проходу на каждый слой (каскады солнца, прожекторы, грани точечных),
    /// в каждый — объекты внутри его фрустума. Прозрачные (blend) тень не отбрасывают.
    pub fn render_shadows(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        snapshot: &FrameSnapshot,
        timestamps: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) {
        // (матрица, слой-цель, слот в буфере видов)
        let mut layers: Vec<(&Mat4, &wgpu::TextureView, usize)> = Vec::new();
        if let Some(cascades) = &self.cascades {
            for (i, view) in self.shadows.map.layer_views.iter().enumerate() {
                layers.push((&cascades.view_proj[i], view, i));
            }
        }
        for (i, matrix) in self.lights.shadow_views.iter().enumerate() {
            layers.push((matrix, &self.shadows.local.layer_views[i], CASCADES + i));
        }
        if layers.is_empty() {
            return;
        }
        let _zone = tracing::trace_span!("render_shadows").entered();
        let count = layers.len();
        for (index, (_matrix, view, slot)) in layers.into_iter().enumerate() {
            // Метка начала — в первом проходе, конца — в последнем: время всех слоёв.
            // Средним проходам метки не передаём вовсе (пустые wgpu не принимает).
            let (first, last) = (index == 0, index == count - 1);
            let timestamps = timestamps.as_ref().filter(|_| first || last).map(|t| {
                wgpu::RenderPassTimestampWrites {
                    query_set: t.query_set,
                    beginning_of_pass_write_index: t
                        .beginning_of_pass_write_index
                        .filter(|_| first),
                    end_of_pass_write_index: t.end_of_pass_write_index.filter(|_| last),
                }
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow_layer"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store, // карта нужна проходу сцены
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: timestamps,
                ..Default::default()
            });
            let view_offset = u32::try_from(slot as u64 * self.shadows.view_stride).unwrap_or(0);
            pass.set_bind_group(0, &self.shadows.view_bind_group, &[view_offset]);
            if let Some(batches) = self.shadow_batches.get(index) {
                self.draw_batches(&mut pass, snapshot, batches, true, None);
            }
        }
    }

    /// Проход сцены (после [`Self::prepare`] и теней).
    pub fn render(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &FrameTarget<'_>,
        snapshot: &FrameSnapshot,
        alpha: f32,
        stats: &mut DrawStats,
    ) {
        let _zone = tracing::trace_span!("render_scene").entered();
        self.draw(encoder, target, snapshot, alpha, stats);
    }

    /// Отсечение по фрустуму. Матрицы экземпляров собирает [`Self::build_batches`].
    /// Орто (ИГ-04): глубины того, что видно, — сетка лучей 8×8 через кадр, у каждого
    /// ближайшее попадание в рамку видимого объекта. Рамки целиком не годятся: пол на 160 м
    /// растянул бы каскады на всю свою длину, и тени стали бы мыльными.
    fn ortho_depth_range(&self, camera: &CameraView, height: f32) -> Option<(f32, f32)> {
        const GRID: usize = 8;
        let forward = camera.forward();
        let (half_h, half_w) = (height * 0.5, height * 0.5 * camera.aspect);
        let mut range: Option<(f32, f32)> = None;
        for iy in 0..=GRID {
            for ix in 0..=GRID {
                #[allow(clippy::cast_precision_loss)]
                let (u, v) = (
                    ix as f32 / GRID as f32 * 2.0 - 1.0,
                    iy as f32 / GRID as f32 * 2.0 - 1.0,
                );
                let origin = camera
                    .world
                    .transform_point3(Vec3::new(u * half_w, v * half_h, 0.0));
                let ray = engine_math::Ray::new(origin, forward);
                let nearest = self
                    .entries
                    .iter()
                    .filter(|e| e.in_view)
                    .filter_map(|e| ray.intersect_aabb(&e.bounds))
                    .reduce(f32::min);
                if let Some(depth) = nearest {
                    range =
                        Some(range.map_or((depth, depth), |(a, b)| (a.min(depth), b.max(depth))));
                }
            }
        }
        // Запас: между лучами и под ними (тени падают и за видимый край)
        range.map(|(near, far)| {
            let pad = (far - near).max(1.0) * 0.15;
            (near - pad, far + pad)
        })
    }

    fn cull_and_collect(
        &mut self,
        snapshot: &FrameSnapshot,
        alpha: f32,
        view_proj: &Mat4,
        camera_position: Vec3,
        stats: &mut DrawStats,
    ) {
        let _zone = tracing::trace_span!("cull").entered();
        let frustum = Frustum::from_view_projection(view_proj);
        self.entries.clear();
        self.joint_data.clear();
        self.joint_slots.clear();
        self.skin.morph_weights.clear();
        self.skin.morph_slots.clear();
        for (index, draw) in snapshot.draws.iter().enumerate() {
            let Some(primitive) = self
                .meshes
                .get(&draw.mesh)
                .and_then(|p| p.get(draw.primitive as usize))
            else {
                stats.missing += 1;
                continue;
            };
            let model = interpolate(&draw.prev, &draw.curr, alpha);
            let skin = draw.skin.filter(|_| primitive.skin.is_some());
            let morphs = primitive.morphs.is_some();
            let mut world_bounds = primitive.bounds.transformed(&model);
            if skin.is_some() {
                // Анимация выводит конечности за AABB позы привязки — берём с запасом
                let (center, half) = (world_bounds.center(), world_bounds.half_extents() * 1.5);
                world_bounds = engine_math::Aabb {
                    min: center - half,
                    max: center + half,
                };
            }
            let in_view = frustum.intersects_aabb(&world_bounds);
            if !in_view {
                stats.culled += 1;
                // Без теней невидимый объект не нужен вовсе
                if self.cascades.is_none() {
                    continue;
                }
            }
            let material = draw
                .material
                .and_then(|id| self.materials.get(&id))
                .map_or(&self.default_material.data, |m| &m.data);
            let kind = PipelineKind {
                blend: material.alpha_mode == AlphaMode::Blend,
                double_sided: material.double_sided,
                skinned: skin.is_some(),
                // Стиль материала важнее стиля кадра (ИГ-02)
                toon: material.shading.map_or(snapshot.style.toon, |shading| {
                    shading == engine_assets::formats::Shading::Toon
                }),
            };
            // [Rust] Считаем сразу: `material` — ссылка внутрь `self.materials`, и пока она
            // жива, вызвать `self.joint_slot(..)` (нужен `&mut self`) borrow checker не даст
            let masked = matches!(material.alpha_mode, AlphaMode::Mask(_));
            // Скелетный меш: вершины уже в мире после скиннинга, матрица модели — единичная
            let model = if skin.is_some() {
                Mat4::IDENTITY
            } else {
                model
            };
            let joint_slot = skin.map(|index| self.joint_slot(snapshot, index, alpha));
            let morph = draw
                .morph
                .filter(|_| skin.is_some() && morphs)
                .map(|(start, count)| self.morph_slot(snapshot, start, count, alpha));
            let distance = (world_bounds.center() - camera_position).length_squared();
            // Контур: с сущности, иначе из стиля — у нарисованного полосами (ИГ-03)
            let outline = draw.outline.unwrap_or(if kind.toon {
                snapshot.style.outline
            } else {
                [0.0; 4]
            });
            self.entries.push(DrawEntry {
                index,
                kind,
                masked,
                distance,
                joint_slot,
                skin_base: None,
                morph,
                model,
                bounds: world_bounds,
                in_view,
                outline,
                highlight: draw.highlight,
            });
        }
    }

    /// Слот матриц скелета: один на скелет, даже если у меша несколько примитивов.
    /// Со storage матрицы лежат подряд. Без него слот дополняется до размера uniform.
    /// Матрицы смешиваются между двумя шагами логики по `alpha` (АН-05).
    /// Неподвижный скелет (`prev == None`) не смешивается: матрицы как есть (Б-21).
    fn joint_slot(&mut self, snapshot: &FrameSnapshot, index: u32, alpha: f32) -> u32 {
        if let Some(&slot) = self.joint_slots.get(&index) {
            return slot;
        }
        let skin = &snapshot.skins[index as usize];
        let prev = skin.prev.as_deref();
        let matrices = skin.curr.iter().enumerate().map(|(i, curr)| match prev {
            Some(prev) => crate::snapshot::interpolate_joint(&prev[i], curr, alpha),
            None => *curr,
        });
        let slot = if self.joints.storage() {
            let matrices_before =
                self.joint_data.len() / usize::try_from(MATRIX_SIZE).unwrap_or(64);
            u32::try_from(matrices_before).unwrap_or(0)
        } else {
            u32::try_from(self.joint_slots.len()).unwrap_or(0)
        };
        self.joint_slots.insert(index, slot);
        let begin = self.joint_data.len();
        for matrix in matrices {
            self.joint_data
                .extend_from_slice(bytemuck::bytes_of(&matrix.to_cols_array_2d()));
        }
        if !self.joints.storage() {
            self.joint_data.resize(
                begin + usize::try_from(self.joint_stride).unwrap_or(16384),
                0,
            );
        }
        slot
    }

    /// Веса морфов меша, смешанные между шагами по `alpha`: один отрезок на меш, даже если
    /// примитивов несколько.
    fn morph_slot(&mut self, snapshot: &FrameSnapshot, start: u32, count: u32, alpha: f32) -> u32 {
        if let Some(&slot) = self.skin.morph_slots.get(&start) {
            return slot;
        }
        let slot = u32::try_from(self.skin.morph_weights.len()).unwrap_or(0);
        let range = start as usize..(start + count) as usize;
        let weights = snapshot.morphs[range.clone()]
            .iter()
            .zip(&snapshot.prev_morphs[range])
            .map(|(curr, prev)| prev + (curr - prev) * alpha);
        self.skin.morph_weights.extend(weights);
        self.skin.morph_slots.insert(start, slot);
        slot
    }

    /// Непрозрачные с одним мешем и материалом — один вызов. Прозрачные по одному:
    /// порядок «дальние раньше» нельзя отдать одному вызову. Скелеты без storage тоже
    /// по одному: у каждого свой uniform костей.
    fn build_batches(&mut self, snapshot: &FrameSnapshot) {
        let mut opaque = Vec::new();
        let mut transparent = Vec::new();
        for (index, entry) in self.entries.iter().enumerate() {
            if !entry.in_view {
                continue;
            }
            if entry.kind.blend {
                transparent.push(index);
            } else {
                opaque.push(index);
            }
        }
        opaque.sort_by_key(|&index| self.batch_key(snapshot, index));
        transparent.sort_by(|&a, &b| {
            self.entries[b]
                .distance
                .total_cmp(&self.entries[a].distance)
        });

        self.instance_data.clear();
        self.reset_entry_slots();
        let mut camera = self.push_batches(&opaque, snapshot);
        camera.append(&mut self.push_batches(&transparent, snapshot));
        self.camera_batches = camera;

        let layers = self.shadow_layer_matrices();
        self.shadow_batches.clear();
        for matrix in &layers {
            let frustum = Frustum::from_view_projection(matrix);
            let mut indices = Vec::new();
            for (index, entry) in self.entries.iter().enumerate() {
                if entry.kind.blend || !frustum.intersects_aabb(&entry.bounds) {
                    continue;
                }
                indices.push(index);
            }
            indices.sort_by_key(|&index| self.batch_key(snapshot, index));
            let batches = self.push_batches(&indices, snapshot);
            self.shadow_batches.push(batches);
        }
    }

    fn shadow_layer_matrices(&self) -> Vec<Mat4> {
        let mut layers = Vec::new();
        if let Some(cascades) = &self.cascades {
            layers.extend(cascades.view_proj);
        }
        layers.extend(self.lights.shadow_views.iter().copied());
        layers
    }

    fn batch_key(&self, snapshot: &FrameSnapshot, index: usize) -> BatchKey {
        let entry = &self.entries[index];
        let draw = &snapshot.draws[entry.index];
        BatchKey {
            kind: entry.kind,
            masked: entry.masked,
            mesh: draw.mesh,
            primitive: draw.primitive,
            material: draw.material,
        }
    }

    /// Скелет без общего буфера костей не склеивается: смещение uniform одно на вызов.
    fn can_merge(&self, index: usize) -> bool {
        let entry = &self.entries[index];
        !entry.kind.blend && (!entry.kind.skinned || self.joints.storage())
    }

    fn push_batches(&mut self, indices: &[usize], snapshot: &FrameSnapshot) -> Vec<DrawBatch> {
        let ranges = group_runs(indices.len(), |i| {
            let prev = indices[i - 1];
            let curr = indices[i];
            self.can_merge(prev) && self.batch_key(snapshot, prev) == self.batch_key(snapshot, curr)
        });
        ranges
            .into_iter()
            .map(|range| {
                let first = u32::try_from(self.instance_data.len()).unwrap_or(u32::MAX);
                let entry = u32::try_from(indices[range.start]).unwrap_or(0);
                let count = u32::try_from(range.len()).unwrap_or(0);
                let mut outline = false;
                for &index in &indices[range] {
                    let e = &self.entries[index];
                    let (model, joint, highlight) =
                        (e.model, e.joint_slot.unwrap_or(0), e.highlight);
                    // Прозрачному оболочка не нужна: она видна бы сквозь него
                    let thickness = if e.kind.blend { 0.0 } else { e.outline[3] };
                    let mut color_width = e.outline;
                    color_width[3] = thickness;
                    outline |= thickness > 0.0;
                    let slot = u32::try_from(self.instance_data.len()).unwrap_or(u32::MAX);
                    self.skin.entry_slots[index].push(slot);
                    self.instance_data.push(InstanceData::from_model(
                        model,
                        joint,
                        color_width,
                        highlight,
                    ));
                }
                DrawBatch {
                    entry,
                    first,
                    count,
                    preskinned: false,
                    outline,
                }
            })
            .collect()
    }

    fn reset_entry_slots(&mut self) {
        self.skin.entry_slots.truncate(self.entries.len());
        self.skin.entry_slots.resize(self.entries.len(), Vec::new());
        for slots in &mut self.skin.entry_slots {
            slots.clear();
        }
    }

    /// Маленькие группы скелетов забирают бюджет первыми. Не влезшие остаются на вершинном шейдере.
    fn assign_skin_compute(&mut self, snapshot: &FrameSnapshot) -> u32 {
        self.skin.jobs.clear();
        self.skin.instances.clear();
        if self.skin.gpu.is_none() || !crate::skin::RENDER_SKIN_COMPUTE.get() {
            if self.entries.iter().any(|e| e.morph.is_some()) {
                warn_morphs_without_compute();
            }
            return 0;
        }
        let mut groups: Vec<SkinGroup> = Vec::new();
        let mut index_of: HashMap<(AssetId<Mesh>, u32), usize> = HashMap::new();
        for (index, entry) in self.entries.iter().enumerate() {
            if !entry.kind.skinned || self.skin.entry_slots[index].is_empty() {
                continue;
            }
            let draw = &snapshot.draws[entry.index];
            let vertex_count = self.meshes[&draw.mesh][draw.primitive as usize].vertex_count;
            let key = (draw.mesh, draw.primitive);
            if let Some(&slot) = index_of.get(&key) {
                groups[slot].entries.push(index);
            } else {
                index_of.insert(key, groups.len());
                groups.push(SkinGroup {
                    mesh: draw.mesh,
                    primitive: draw.primitive,
                    vertex_count,
                    entries: vec![index],
                    morphs: entry.morph.is_some(),
                });
            }
        }
        let sizes: Vec<u64> = groups.iter().map(SkinGroup::bytes).collect();
        let required: Vec<bool> = groups.iter().map(|g| g.morphs).collect();
        let budget = crate::skin::skin_budget_bytes();
        let chosen = crate::skin::select_skin_groups(&sizes, &required, budget);
        let mut cursor = 0u32;
        let mut count = 0u32;
        for (group, on) in groups.iter().zip(chosen) {
            if !on {
                continue;
            }
            let instance_base = u32::try_from(self.skin.instances.len()).unwrap_or(0);
            for &index in &group.entries {
                let joint = self.entries[index].joint_slot.unwrap_or(0);
                self.entries[index].skin_base = Some(cursor);
                for &slot in &self.skin.entry_slots[index] {
                    self.instance_data[slot as usize].joint_offset[1] = cursor;
                }
                self.skin.instances.push(crate::skin::SkinInstance {
                    joint_offset: joint,
                    output_base: cursor,
                    morph_offset: self.entries[index].morph.unwrap_or(0),
                });
                cursor = cursor.saturating_add(group.vertex_count);
                count += 1;
            }
            self.skin.jobs.push(PendingSkin {
                mesh: group.mesh,
                primitive: group.primitive,
                vertex_count: group.vertex_count,
                instance_base,
                instance_count: u32::try_from(group.entries.len()).unwrap_or(0),
            });
        }
        let preskinned: Vec<bool> = self
            .entries
            .iter()
            .map(|entry| entry.skin_base.is_some())
            .collect();
        for batch in &mut self.camera_batches {
            batch.preskinned = preskinned[batch.entry as usize];
        }
        for layer in &mut self.shadow_batches {
            for batch in layer {
                batch.preskinned = preskinned[batch.entry as usize];
            }
        }
        count
    }

    /// Буферы compute ссылаются на кости, поэтому зовётся после их заливки.
    fn upload_skin(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if self.skin.gpu.is_none() {
            return;
        }
        if self.skin.jobs.is_empty() {
            if let Some(gpu) = self.skin.gpu.as_mut() {
                gpu.reset();
            }
            return;
        }
        // [Rust] `Buffer` — хэндл. Копия нужна, чтобы отдать буферы меша в `skin`,
        // не держа ссылку на `self.meshes` одновременно с `&mut self.skin`.
        let owned: Vec<_> = self
            .skin
            .jobs
            .iter()
            .filter_map(|job| {
                let primitive = &self.meshes[&job.mesh][job.primitive as usize];
                primitive.skin.as_ref().map(|weights| {
                    (
                        primitive.vertices.clone(),
                        weights.clone(),
                        primitive.morphs.clone(),
                        job.vertex_count,
                        job.instance_base,
                        job.instance_count,
                    )
                })
            })
            .collect();
        let joints = self.joint_buffer.clone();
        let instances = self.skin.instances.clone();
        let passes: Vec<_> = owned
            .iter()
            .map(
                |(vertices, weights, morphs, vertex_count, instance_base, instance_count)| {
                    crate::skin::SkinPass {
                        vertices,
                        weights,
                        morphs: morphs.as_ref().map(|(buffer, count)| (buffer, *count)),
                        vertex_count: *vertex_count,
                        instance_base: *instance_base,
                        instance_count: *instance_count,
                    }
                },
            )
            .collect();
        let gpu = self
            .skin
            .gpu
            .as_mut()
            .unwrap_or_else(|| panic!("compute-скиннинг не создан"));
        let morph_weights = self.skin.morph_weights.clone();
        gpu.upload(device, queue, &joints, &instances, &morph_weights, &passes);
    }

    /// До теней и сцены: поза пишется один раз и дальше только читается.
    pub fn dispatch_skin(&self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(gpu) = &self.skin.gpu {
            gpu.dispatch(encoder);
        }
    }

    fn upload_instances(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if self.instance_data.is_empty() {
            return;
        }
        let bytes = bytemuck::cast_slice(&self.instance_data);
        let needed = bytes.len() as u64;
        if self
            .instance_buffer
            .as_ref()
            .is_none_or(|(_, capacity)| *capacity < needed)
        {
            let capacity = needed.next_power_of_two();
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("instances"),
                size: capacity,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.instance_buffer = Some((buffer, capacity));
        }
        if let Some((buffer, _)) = &self.instance_buffer {
            queue.write_buffer(buffer, 0, bytes);
        }
    }

    /// Группы привязок материалов: создаются при первой нужде и пересоздаются,
    /// когда догрузились текстуры.
    fn prepare_materials(&mut self, device: &wgpu::Device, snapshot: &FrameSnapshot) {
        // [Rust] Обход по индексу, а не `for x in &self.entries`: ссылка на `self.entries`
        // жила бы весь цикл, а `prepare_material` требует `&mut self` — borrow checker
        // запрещает такое пересечение (в C++ это была бы потенциальная инвалидация итератора).
        for slot in 0..self.entries.len() {
            let index = self.entries[slot].index;
            if let Some(id) = snapshot.draws[index].material {
                self.prepare_material(device, id);
            }
        }
        if self.default_material.bind_group.is_none() {
            let bind_group = self.material_bind_group(
                device,
                &self.default_material.data,
                &self.default_material.uniform,
            );
            self.default_material.bind_group = Some((bind_group, [false; 5]));
        }
    }

    fn draw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &FrameTarget<'_>,
        snapshot: &FrameSnapshot,
        alpha: f32,
        stats: &mut DrawStats,
    ) {
        let mut clear = snapshot.interpolated_clear_color(alpha).to_wgpu();
        if self.manual_srgb {
            // Цвет очистки не проходит через шейдер: на поверхности без sRGB (Web, GLES)
            // кодируем его сами, как шейдер кодирует пиксели
            let encode = |c: f64| {
                if c <= 0.003_130_8 {
                    c * 12.92
                } else {
                    1.055 * c.powf(1.0 / 2.4) - 0.055
                }
            };
            clear = wgpu::Color {
                r: encode(clear.r),
                g: encode(clear.g),
                b: encode(clear.b),
                a: clear.a,
            };
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target.color,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: target.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: if target.keep_depth {
                        wgpu::StoreOp::Store
                    } else {
                        wgpu::StoreOp::Discard
                    },
                }),
                stencil_ops: None,
            }),
            timestamp_writes: target.timestamps.clone(),
            ..Default::default()
        });
        pass.set_bind_group(0, &self.frame_bind_group, &[]);
        self.draw_batches(
            &mut pass,
            snapshot,
            &self.camera_batches,
            false,
            Some(stats),
        );
        // Отладочные линии: сначала с проверкой глубины, потом последние — поверх всего
        if let Some((buffer, _)) = &self.line_buffer
            && self.line_count > 0
        {
            let split = self.line_count - self.overlay_count.min(self.line_count);
            pass.set_vertex_buffer(0, buffer.slice(..));
            if split > 0 {
                pass.set_pipeline(&self.line_pipeline[0]);
                pass.draw(0..split, 0..1);
            }
            if split < self.line_count {
                pass.set_pipeline(&self.line_pipeline[1]);
                pass.draw(split..self.line_count, 0..1);
            }
        }
    }

    /// Копирует отладочные линии в GPU. Буфер растёт по мере надобности.
    fn upload_lines(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        snapshot: &FrameSnapshot,
    ) {
        self.line_count = u32::try_from(snapshot.lines.len()).unwrap_or(0);
        self.overlay_count = snapshot.overlay_lines;
        if snapshot.lines.is_empty() {
            return;
        }
        let bytes: &[u8] = bytemuck::cast_slice(&snapshot.lines);
        let needed = bytes.len() as u64;
        if self
            .line_buffer
            .as_ref()
            .is_none_or(|(_, capacity)| *capacity < needed)
        {
            let capacity = needed.next_power_of_two();
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("debug_lines"),
                size: capacity,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.line_buffer = Some((buffer, capacity));
        }
        if let Some((buffer, _)) = &self.line_buffer {
            queue.write_buffer(buffer, 0, bytes);
        }
    }

    fn frame_uniform(
        &self,
        snapshot: &FrameSnapshot,
        view_proj: &Mat4,
        camera: &CameraView,
    ) -> FrameUniform {
        let camera_position = camera.position();
        let lights = &snapshot.lights;
        let mut light_data = [LightUniform::zeroed(); MAX_LIGHTS];
        for (slot, selected) in light_data.iter_mut().zip(&self.lights.lights) {
            let light = &selected.light;
            let (kind, direction, cos_inner, cos_outer) = light.spot.map_or(
                (0.0, Vec3::ZERO, 1.0, 1.0),
                // smoothstep в шейдере не определён при равных границах — разводим их
                |spot| {
                    let cos_outer = spot.outer.cos();
                    (
                        1.0,
                        spot.direction,
                        spot.inner.cos().max(cos_outer + 1e-4),
                        cos_outer,
                    )
                },
            );
            // [Rust] `as f32` из u32 точен до 2^24 — слоёв единицы
            #[allow(clippy::cast_precision_loss)]
            let shadow_layer = selected.shadow_layer.map_or(-1.0, |layer| layer as f32);
            let p = light.position;
            *slot = LightUniform {
                position_range: [p.x, p.y, p.z, light.range],
                color_kind: [light.color[0], light.color[1], light.color[2], kind],
                direction_outer: [direction.x, direction.y, direction.z, cos_outer],
                params: [cos_inner, shadow_layer, selected.texel_per_meter, 0.0],
            };
        }
        let mut local_shadows = [Mat4::IDENTITY.to_cols_array_2d(); LOCAL_SHADOW_LAYERS];
        for (slot, matrix) in local_shadows.iter_mut().zip(&self.lights.shadow_views) {
            *slot = matrix.to_cols_array_2d();
        }
        let (sun_direction, sun_color) = lights.sun.map_or(([0.0; 4], [0.0; 4]), |sun| {
            let (dir, color) = (sun.direction, sun.color);
            (
                [dir.x, dir.y, dir.z, 1.0],
                [color[0], color[1], color[2], 0.0],
            )
        });
        let cascades = self.cascades.unwrap_or(Cascades {
            view_proj: [Mat4::IDENTITY; CASCADES],
            splits: [0.0; CASCADES],
            texel: [0.0; CASCADES],
        });
        FrameUniform {
            view_proj: view_proj.to_cols_array_2d(),
            // w > 0 — орто-камера и её видимая высота (ИГ-04): взгляд один на весь кадр
            camera_position: camera_position
                .extend(camera.ortho_height.unwrap_or(0.0))
                .to_array(),
            ambient: [lights.ambient[0], lights.ambient[1], lights.ambient[2], 0.0],
            sun_direction,
            sun_color,
            counts: [
                u32::try_from(self.lights.lights.len()).unwrap_or(0),
                u32::from(self.manual_srgb),
                0,
                0,
            ],
            lights: light_data,
            camera_forward: camera.forward().extend(0.0).to_array(),
            cascades: cascades.view_proj.map(|m| m.to_cols_array_2d()),
            cascade_splits: cascades.splits,
            cascade_texel: cascades.texel,
            shadow_params: [
                if self.cascades.is_some() { 1.0 } else { 0.0 },
                if self.shadow_debug { 1.0 } else { 0.0 },
                0.0,
                0.0,
            ],
            local_shadows,
            style: snapshot.style.params,
            rim_color: snapshot.style.rim_color,
            screen: [1.0, 1.0, 0.0, 0.0],
        }
    }

    fn ensure_joint_capacity(&mut self, device: &wgpu::Device, count: u64) {
        if count <= self.joint_capacity {
            return;
        }
        self.joint_capacity = count.next_power_of_two();
        let (buffer, bind_group) = if self.joints.storage() {
            create_joint_storage(
                device,
                &self.joints_layout,
                self.joint_capacity * MATRIX_SIZE,
            )
        } else {
            create_object_buffer(
                device,
                &self.joints_layout,
                self.joint_stride,
                self.joint_capacity,
                JOINTS_SIZE,
            )
        };
        self.joint_buffer = buffer;
        self.joint_bind_group = bind_group;
    }

    /// `shadow` — пайплайны карты теней. Статистика считается только для прохода сцены.
    fn draw_batches<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        snapshot: &FrameSnapshot,
        batches: &[DrawBatch],
        shadow: bool,
        mut stats: Option<&mut DrawStats>,
    ) {
        // [Rust] `Buffer` — хэндл, клон дешёвый. Держать ссылку на поле `self` нельзя:
        // ниже тот же `self` отдаёт пайплайны и меши.
        let Some(instances) = self
            .instance_buffer
            .as_ref()
            .map(|(buffer, _)| buffer.clone())
        else {
            return;
        };
        let mut scene_pipeline = None;
        let mut shadow_pipeline = None;
        for batch in batches {
            let entry = &self.entries[batch.entry as usize];
            let draw = &snapshot.draws[entry.index];
            let primitive = &self.meshes[&draw.mesh][draw.primitive as usize];
            let material = draw
                .material
                .and_then(|id| self.materials.get(&id))
                .unwrap_or(&self.default_material);
            let Some((bind_group, _)) = material.bind_group.as_ref() else {
                continue;
            };
            if batch.preskinned {
                scene_pipeline = None;
                shadow_pipeline = None;
                self.draw_preskinned(
                    pass,
                    &Preskin {
                        entry,
                        primitive,
                        material: bind_group,
                        instances: &instances,
                        first: batch.first,
                        count: batch.count,
                        shadow,
                    },
                );
            } else {
                if shadow {
                    let key = (entry.kind.skinned, entry.masked);
                    if shadow_pipeline != Some(key) {
                        pass.set_pipeline(&self.shadows.pipelines[&key]);
                        shadow_pipeline = Some(key);
                    }
                } else if scene_pipeline != Some(entry.kind) {
                    pass.set_pipeline(&self.pipelines[&entry.kind]);
                    scene_pipeline = Some(entry.kind);
                }
                pass.set_bind_group(1, bind_group, &[]);
                pass.set_vertex_buffer(0, primitive.vertices.slice(..));
                let instance_slot = if let (Some(joint_slot), Some(skin)) =
                    (entry.joint_slot, primitive.skin.as_ref())
                {
                    if self.joints.storage() {
                        pass.set_bind_group(2, &self.joint_bind_group, &[]);
                    } else {
                        let offset =
                            u32::try_from(u64::from(joint_slot) * self.joint_stride).unwrap_or(0);
                        pass.set_bind_group(2, &self.joint_bind_group, &[offset]);
                    }
                    pass.set_vertex_buffer(1, skin.slice(..));
                    2
                } else {
                    1
                };
                pass.set_vertex_buffer(instance_slot, instances.slice(..));
                pass.set_index_buffer(primitive.indices.slice(..), wgpu::IndexFormat::Uint32);
                let end = batch.first.saturating_add(batch.count);
                pass.draw_indexed(0..primitive.index_count, 0, batch.first..end);
            }
            // Контур (ИГ-03): те же буферы и привязки, другой пайплайн — оболочка
            let outline_kind = match (batch.preskinned, entry.kind.skinned) {
                (true, _) => OutlineKind::Preskinned,
                (false, true) => OutlineKind::Skinned,
                (false, false) => OutlineKind::Static,
            };
            let outline = (batch.outline && !shadow)
                .then(|| self.outline_pipelines.get(&outline_kind))
                .flatten();
            if let Some(pipeline) = outline {
                pass.set_pipeline(pipeline);
                scene_pipeline = None;
                let end = batch.first.saturating_add(batch.count);
                pass.draw_indexed(0..primitive.index_count, 0, batch.first..end);
            }
            if let Some(stats) = stats.as_mut() {
                stats.drawn += batch.count;
                stats.draw_calls += 1 + u32::from(outline.is_some());
            }
        }
    }

    /// Вершинный шейдер не считает кости: позиция и нормаль уже в storage.
    fn draw_preskinned<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, draw: &Preskin<'a, '_>) {
        let read = self
            .skin
            .gpu
            .as_ref()
            .and_then(crate::skin::SkinGpu::read_group)
            .unwrap_or_else(|| panic!("нет буфера compute-скиннинга"));
        if draw.shadow {
            pass.set_pipeline(&self.shadows.preskin[&draw.entry.masked]);
        } else {
            let kind = draw.entry.kind;
            let key = (kind.blend, kind.double_sided, kind.toon);
            pass.set_pipeline(&self.skin.preskin[&key]);
        }
        pass.set_bind_group(1, draw.material, &[]);
        pass.set_bind_group(2, read, &[]);
        // Без UV (непрозрачная тень) буфер вершин не нужен: позиция берётся из storage.
        let instance_slot = if draw.shadow && !draw.entry.masked {
            0
        } else {
            pass.set_vertex_buffer(0, draw.primitive.vertices.slice(..));
            1
        };
        pass.set_vertex_buffer(instance_slot, draw.instances.slice(..));
        pass.set_index_buffer(draw.primitive.indices.slice(..), wgpu::IndexFormat::Uint32);
        let end = draw.first.saturating_add(draw.count);
        pass.draw_indexed(0..draw.primitive.index_count, 0, draw.first..end);
    }

    fn prepare_material(&mut self, device: &wgpu::Device, id: AssetId<Material>) {
        let Some(material) = self.materials.get(&id) else {
            return;
        };
        let available = texture_slots(&material.data)
            .map(|t| t.is_some_and(|id| self.textures.contains_key(&id)));
        if material
            .bind_group
            .as_ref()
            .is_some_and(|(_, ready)| *ready == available)
        {
            return;
        }
        let bind_group = self.material_bind_group(device, &material.data, &material.uniform);
        if let Some(material) = self.materials.get_mut(&id) {
            material.bind_group = Some((bind_group, available));
        }
    }

    fn material_bind_group(
        &self,
        device: &wgpu::Device,
        data: &MaterialData,
        uniform: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        let [base, mr, normal, occlusion, emissive] = texture_slots(data);
        let view =
            |id: Option<AssetId<Image>>, fallback: &'_ wgpu::TextureView| -> wgpu::TextureView {
                id.and_then(|id| self.textures.get(&id))
                    .map_or_else(|| fallback.clone(), |t| t.view.clone())
            };
        let views = [
            view(base, &self.white_srgb),
            view(mr, &self.white_linear),
            view(normal, &self.flat_normal),
            view(occlusion, &self.white_linear),
            view(emissive, &self.white_srgb),
        ];
        let mut entries = vec![wgpu::BindGroupEntry {
            binding: 0,
            resource: uniform.as_entire_binding(),
        }];
        for (i, view) in views.iter().enumerate() {
            entries.push(wgpu::BindGroupEntry {
                binding: u32::try_from(i + 1).unwrap_or(1),
                resource: wgpu::BindingResource::TextureView(view),
            });
        }
        entries.push(wgpu::BindGroupEntry {
            binding: 6,
            resource: wgpu::BindingResource::Sampler(&self.sampler),
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("material"),
            layout: &self.material_layout,
            entries: &entries,
        })
    }

    #[allow(dead_code)]
    fn layouts(&self) -> (&wgpu::BindGroupLayout, &wgpu::BindGroupLayout) {
        (&self.frame_layout, &self.material_layout)
    }
}

/// Раскладки групп привязок: 0 — кадр, 1 — материал, 2 — кости.
fn create_layouts(
    device: &wgpu::Device,
    joint_storage: bool,
) -> (
    wgpu::BindGroupLayout,
    wgpu::BindGroupLayout,
    wgpu::BindGroupLayout,
) {
    let uniform = |binding, visibility, dynamic: bool| wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: dynamic,
            min_binding_size: None,
        },
        count: None,
    };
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
    let frame = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("frame"),
        entries: &[
            uniform(0, wgpu::ShaderStages::VERTEX_FRAGMENT, false),
            // Карта теней: массив глубины + сэмплер сравнения
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                count: None,
            },
            // Тени прожекторов и точечных источников
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            // Рампа стиля «полосы» (ИГ-02) и её сэмплер
            texture(4),
            wgpu::BindGroupLayoutEntry {
                binding: 5,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    });
    let material = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("material"),
        entries: &[
            uniform(0, wgpu::ShaderStages::FRAGMENT, false),
            texture(1),
            texture(2),
            texture(3),
            texture(4),
            texture(5),
            wgpu::BindGroupLayoutEntry {
                binding: 6,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    });
    // Со storage все скелеты в одном буфере. Без него — один скелет на вызов, по смещению.
    let joints = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("joints"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: if joint_storage {
                    wgpu::BufferBindingType::Storage { read_only: true }
                } else {
                    wgpu::BufferBindingType::Uniform
                },
                has_dynamic_offset: !joint_storage,
                min_binding_size: None,
            },
            count: None,
        }],
    });
    (frame, material, joints)
}

fn create_joint_storage(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    size: u64,
) -> (wgpu::Buffer, wgpu::BindGroup) {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("joints"),
        size: size.max(MATRIX_SIZE),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("joints"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: buffer.as_entire_binding(),
        }],
    });
    (buffer, bind_group)
}

fn create_frame_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    buffer: &wgpu::Buffer,
    shadows: &ShadowResources,
    (ramp, ramp_sampler): (&wgpu::TextureView, &wgpu::Sampler),
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("frame"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&shadows.map.array_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(&shadows.sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&shadows.local.array_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(ramp),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::Sampler(ramp_sampler),
            },
        ],
    })
}

impl ShadowResources {
    /// Пайплайны заполняются позже — вместе с остальными, из исходников шейдеров.
    fn new(device: &wgpu::Device, alignment: u64, size: u32, local_size: u32) -> Self {
        let view_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow_view"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true, // матрица каскада — по смещению
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let view_stride = 64u64.div_ceil(alignment) * alignment;
        let (view_buffer, view_bind_group) = create_object_buffer(
            device,
            &view_layout,
            view_stride,
            (CASCADES + LOCAL_SHADOW_LAYERS) as u64,
            64,
        );
        Self {
            map: ShadowMap::new(device, size, CASCADES, "shadow_sun"),
            local: ShadowMap::new(device, local_size, LOCAL_SHADOW_LAYERS, "shadow_local"),
            sampler: crate::shadows::comparison_sampler(device),
            view_layout,
            view_buffer,
            view_bind_group,
            view_stride,
            pipelines: HashMap::new(),
            preskin: HashMap::new(),
        }
    }
}

/// Текстуры-заглушки 1×1 для пустых слотов материала: белая sRGB, белая линейная,
/// «плоская» нормаль (0, 0, 1).
/// Сэмплер текстур материалов: повтор, трилинейная фильтрация.
fn material_sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("material"),
        address_mode_u: wgpu::AddressMode::Repeat,
        address_mode_v: wgpu::AddressMode::Repeat,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        ..Default::default()
    })
}

fn fallback_textures(device: &wgpu::Device, queue: &wgpu::Queue) -> [wgpu::TextureView; 3] {
    let solid = |rgba: [u8; 4], color_space| {
        let image = Image {
            width: 1,
            height: 1,
            color_space,
            data: rgba.to_vec(),
            mips: Vec::new(),
            basis: Vec::new(),
        };
        create_texture(device, queue, &image).view
    };
    [
        solid([255; 4], ColorSpace::Srgb),
        solid([255; 4], ColorSpace::Linear),
        solid([128, 128, 255, 255], ColorSpace::Linear),
    ]
}

fn texture_slots(data: &MaterialData) -> [Option<AssetId<Image>>; 5] {
    [
        data.base_color_texture,
        data.metallic_roughness_texture,
        data.normal_texture,
        data.occlusion_texture,
        data.emissive_texture,
    ]
}

impl GpuMaterial {
    fn new(device: &wgpu::Device, data: MaterialData) -> Self {
        let alpha_cutoff = match data.alpha_mode {
            AlphaMode::Mask(cutoff) => f32::from(cutoff) / 255.0,
            _ => -1.0,
        };
        let uniform = MaterialUniform {
            base_color: data.base_color,
            emissive: [
                data.emissive[0],
                data.emissive[1],
                data.emissive[2],
                alpha_cutoff,
            ],
            params: [
                data.metallic,
                data.roughness,
                1.0,
                if data.normal_texture.is_some() {
                    1.0
                } else {
                    0.0
                },
            ],
        };
        Self {
            uniform: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("material"),
                contents: bytemuck::bytes_of(&uniform),
                usage: wgpu::BufferUsages::UNIFORM,
            }),
            data,
            bind_group: None,
        }
    }
}

/// Буфер «много элементов по смещению»: объекты (матрица модели) или скелеты (матрицы костей).
/// Шейдер видит один элемент размером `item_size`; какой — задаёт смещение при отрисовке.
fn create_object_buffer(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    stride: u64,
    capacity: u64,
    item_size: u64,
) -> (wgpu::Buffer, wgpu::BindGroup) {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("objects"),
        size: stride * capacity,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("objects"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &buffer,
                offset: 0,
                size: NonZeroU64::new(item_size),
            }),
        }],
    });
    (buffer, bind_group)
}

fn primitive_copy_bytes(primitive: &Primitive) -> u64 {
    let vertices = u64::try_from(primitive.positions.len()).unwrap_or(0)
        * u64::try_from(std::mem::size_of::<Vertex>()).unwrap_or(0);
    let indices = u64::try_from(primitive.indices.len()).unwrap_or(0) * 4;
    let skin = if needs_skin(primitive) {
        u64::try_from(primitive.positions.len()).unwrap_or(0)
            * u64::try_from(std::mem::size_of::<SkinVertex>()).unwrap_or(0)
    } else {
        0
    };
    let morphs =
        u64::try_from(primitive.morph_targets.len() * primitive.positions.len() * 24).unwrap_or(0);
    vertices + indices + skin + morphs
}

fn is_skinned(primitive: &Primitive) -> bool {
    !primitive.joints.is_empty() && primitive.joints.len() == primitive.positions.len()
}

/// Формы морфов, которые подходят к вершинам примитива.
fn has_morphs(primitive: &Primitive) -> bool {
    !primitive.morph_targets.is_empty()
        && primitive
            .morph_targets
            .iter()
            .all(|t| t.positions.len() == primitive.positions.len())
}

/// Примитив идёт через скиннинг: скелетный или с морфами (тогда одна кость — сам узел).
fn needs_skin(primitive: &Primitive) -> bool {
    is_skinned(primitive) || has_morphs(primitive)
}

/// Не раз в кадр: морфы без compute не считаются, меш рисуется в позе без форм.
fn warn_morphs_without_compute() {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        tracing::warn!("Морфы считаются на compute: он выключен или недоступен, формы не видны");
    }
}

/// Сдвиги форм для compute: по формам, внутри — по вершинам, шесть f32 (позиция, нормаль).
fn morph_deltas(primitive: &Primitive) -> Vec<f32> {
    let mut out = Vec::with_capacity(primitive.morph_targets.len() * primitive.positions.len() * 6);
    for target in &primitive.morph_targets {
        for vertex in 0..primitive.positions.len() {
            out.extend(target.positions[vertex]);
            out.extend(target.normals.get(vertex).copied().unwrap_or_default());
        }
    }
    out
}

fn write_primitive(
    staging: &mut crate::upload::Staging,
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    primitive: &Primitive,
    compute_skin: bool,
) -> GpuPrimitive {
    let vertices: Vec<Vertex> = (0..primitive.positions.len())
        .map(|i| Vertex {
            position: primitive.positions[i],
            normal: primitive.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]),
            uv: primitive.uvs.get(i).copied().unwrap_or_default(),
        })
        .collect();
    let skinned = needs_skin(primitive);
    let mut usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
    if compute_skin && skinned {
        usage |= wgpu::BufferUsages::STORAGE;
    }
    let vertex_bytes: &[u8] = bytemuck::cast_slice(&vertices);
    let vertices = staged_buffer(staging, device, encoder, "vertices", vertex_bytes, usage);
    let index_bytes: &[u8] = bytemuck::cast_slice(&primitive.indices);
    let indices = staged_buffer(
        staging,
        device,
        encoder,
        "indices",
        index_bytes,
        wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
    );
    let skin = skinned.then(|| {
        // Меш с морфами без скелета — одна кость на все вершины
        let single = [[0_u16; 4]];
        let joints: &[[u16; 4]] = if is_skinned(primitive) {
            &primitive.joints
        } else {
            &single
        };
        let skin: Vec<SkinVertex> = joints
            .iter()
            .cycle()
            .take(primitive.positions.len())
            .zip(
                primitive
                    .weights
                    .iter()
                    .chain(std::iter::repeat(&[1.0, 0.0, 0.0, 0.0])),
            )
            .map(|(joints, weights)| SkinVertex {
                joints: *joints,
                weights: *weights,
            })
            .collect();
        staged_buffer(
            staging,
            device,
            encoder,
            "skin",
            bytemuck::cast_slice(&skin),
            usage,
        )
    });
    let morphs = (compute_skin && has_morphs(primitive)).then(|| {
        let deltas = morph_deltas(primitive);
        let buffer = staged_buffer(
            staging,
            device,
            encoder,
            "morphs",
            bytemuck::cast_slice(&deltas),
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let count = u32::try_from(primitive.morph_targets.len()).unwrap_or(0);
        (buffer, count)
    });
    GpuPrimitive {
        vertices,
        skin,
        morphs,
        indices,
        index_count: u32::try_from(primitive.indices.len()).unwrap_or(u32::MAX),
        vertex_count: u32::try_from(primitive.positions.len()).unwrap_or(0),
        bounds: primitive.bounds,
    }
}

fn staged_buffer(
    staging: &mut crate::upload::Staging,
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    bytes: &[u8],
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    let size = crate::upload::aligned_size(bytes.len());
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size.get(),
        usage,
        mapped_at_creation: false,
    });
    staging.copy_buffer(encoder, &buffer, bytes);
    buffer
}

fn upload_image_staged(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    staging: &mut crate::upload::Staging,
    image: &Image,
) -> GpuTexture {
    if image.basis.is_empty() {
        upload_rgba_staged(device, encoder, staging, image)
    } else {
        crate::ktx::upload_basis_staged(device, encoder, staging, image)
    }
}

fn create_texture(device: &wgpu::Device, queue: &wgpu::Queue, image: &Image) -> GpuTexture {
    if image.basis.is_empty() {
        upload_rgba(device, queue, image)
    } else {
        crate::ktx::upload_basis(device, queue, image)
    }
}

pub(crate) fn upload_rgba(device: &wgpu::Device, queue: &wgpu::Queue, image: &Image) -> GpuTexture {
    let texture = rgba_texture(device, image);
    let levels = std::iter::once(&image.data).chain(image.mips.iter());
    for (level, data) in levels.enumerate() {
        let level = u32::try_from(level).unwrap_or(0);
        let width = (image.width >> level).max(1);
        let height = (image.height >> level).max(1);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }
    gpu_texture(texture, image)
}

pub(crate) fn upload_rgba_staged(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    staging: &mut crate::upload::Staging,
    image: &Image,
) -> GpuTexture {
    let texture = rgba_texture(device, image);
    let levels = std::iter::once(&image.data).chain(image.mips.iter());
    for (level, data) in levels.enumerate() {
        let level = u32::try_from(level).unwrap_or(0);
        let width = (image.width >> level).max(1);
        let height = (image.height >> level).max(1);
        staging.copy_texture(
            encoder,
            &texture,
            level,
            data,
            width.saturating_mul(4),
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }
    gpu_texture(texture, image)
}

fn rgba_texture(device: &wgpu::Device, image: &Image) -> wgpu::Texture {
    let format = match image.color_space {
        ColorSpace::Srgb => wgpu::TextureFormat::Rgba8UnormSrgb,
        ColorSpace::Linear => wgpu::TextureFormat::Rgba8Unorm,
    };
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("image"),
        size: wgpu::Extent3d {
            width: image.width,
            height: image.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: image.mip_level_count(),
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn gpu_texture(texture: wgpu::Texture, image: &Image) -> GpuTexture {
    GpuTexture {
        view: texture.create_view(&wgpu::TextureViewDescriptor::default()),
        bytes: image.memory_size(),
    }
}

struct BuiltPipelines {
    pbr: HashMap<PipelineKind, wgpu::RenderPipeline>,
    outline: HashMap<OutlineKind, wgpu::RenderPipeline>,
    lines: [wgpu::RenderPipeline; 2],
    shadows: HashMap<(bool, bool), wgpu::RenderPipeline>,
    preskin: HashMap<(bool, bool, bool), wgpu::RenderPipeline>,
    shadow_preskin: HashMap<bool, wgpu::RenderPipeline>,
}

/// Все пайплайны сцены из исходников шейдеров. Ошибка — текстом, без паники.
/// `read` — раскладка уже посчитанных вершин. Без неё compute-пайплайны не собираются.
fn build_pipelines(
    device: &wgpu::Device,
    layouts: [&wgpu::BindGroupLayout; 4],
    color_format: wgpu::TextureFormat,
    hdr: bool,
    joint_storage: bool,
    read: Option<&wgpu::BindGroupLayout>,
    sources: &HashMap<String, String>,
) -> Result<BuiltPipelines, String> {
    let mut pbr_defines = Vec::new();
    if hdr {
        pbr_defines.push("HDR_OUTPUT");
    }
    if joint_storage {
        pbr_defines.push("JOINT_STORAGE");
    }
    let shadow_defines: &[&str] = if joint_storage {
        &["JOINT_STORAGE"]
    } else {
        &[]
    };
    let pbr = crate::shaders::compile(device, sources, "shaders/pbr.wgsl", &pbr_defines)?;
    let toon = crate::shaders::compile(device, sources, "shaders/toon.wgsl", &pbr_defines)?;
    let outline = crate::shaders::compile(device, sources, "shaders/outline.wgsl", &pbr_defines)?;
    let debug = crate::shaders::compile(device, sources, "shaders/debug.wgsl", &pbr_defines)?;
    let shadow = crate::shaders::compile(device, sources, "shaders/shadow.wgsl", shadow_defines)?;
    let (preskin_module, shadow_preskin_module) = if read.is_some() {
        let mut defines = vec!["PRESKINNED"];
        if hdr {
            defines.push("HDR_OUTPUT");
        }
        let module = crate::shaders::compile(device, sources, "shaders/pbr.wgsl", &defines)?;
        let toon = crate::shaders::compile(device, sources, "shaders/toon.wgsl", &defines)?;
        let outline = crate::shaders::compile(device, sources, "shaders/outline.wgsl", &defines)?;
        let shadow =
            crate::shaders::compile(device, sources, "shaders/shadow.wgsl", &["PRESKINNED"])?;
        (Some((module, toon, outline)), Some(shadow))
    } else {
        (None, None)
    };
    let [frame, material, joints, shadow_view] = layouts;
    crate::shaders::checked(device, || BuiltPipelines {
        pbr: {
            let mut all =
                create_pipelines(device, [frame, material, joints], color_format, &pbr, false);
            all.extend(create_pipelines(
                device,
                [frame, material, joints],
                color_format,
                &toon,
                true,
            ));
            all
        },
        outline: {
            let mut all = HashMap::new();
            all.insert(
                OutlineKind::Static,
                create_outline_pipeline(device, &[frame, material], color_format, &outline, false),
            );
            all.insert(
                OutlineKind::Skinned,
                create_outline_pipeline(
                    device,
                    &[frame, material, joints],
                    color_format,
                    &outline,
                    true,
                ),
            );
            if let (Some((_, _, module)), Some(read)) = (preskin_module.as_ref(), read) {
                all.insert(
                    OutlineKind::Preskinned,
                    create_outline_preskin(device, [frame, material, read], color_format, module),
                );
            }
            all
        },
        lines: [
            create_line_pipeline(device, frame, color_format, &debug, false),
            create_line_pipeline(device, frame, color_format, &debug, true),
        ],
        shadows: create_shadow_pipelines(device, [shadow_view, material, joints], &shadow),
        preskin: match (preskin_module.as_ref(), read) {
            (Some((pbr, toon, _)), Some(read)) => {
                let layouts = [frame, material, read];
                let mut all = HashMap::new();
                for (module, is_toon) in [(pbr, false), (toon, true)] {
                    all.extend(
                        create_preskin_pipelines(device, layouts, color_format, module)
                            .into_iter()
                            .map(|((blend, double), pipeline)| {
                                ((blend, double, is_toon), pipeline)
                            }),
                    );
                }
                all
            }
            _ => HashMap::new(),
        },
        shadow_preskin: match (shadow_preskin_module.as_ref(), read) {
            (Some(module), Some(read)) => {
                create_shadow_preskin(device, [shadow_view, material, read], module)
            }
            _ => HashMap::new(),
        },
    })
}

struct ShaderSetup {
    color_format: wgpu::TextureFormat,
    hdr: bool,
    joint_storage: bool,
    compute: bool,
}

/// Пайплайны и compute-скиннинг. Шейдеры движка обязаны собираться.
// Кортеж разбирается сразу в поля `SceneRenderer` — отдельная структура ради одного места
#[allow(clippy::type_complexity)]
fn assemble_pipelines(
    device: &wgpu::Device,
    sources: &HashMap<String, String>,
    setup: ShaderSetup,
    mut shadows: ShadowResources,
    layouts: [&wgpu::BindGroupLayout; 3],
) -> (
    HashMap<PipelineKind, wgpu::RenderPipeline>,
    HashMap<OutlineKind, wgpu::RenderPipeline>,
    [wgpu::RenderPipeline; 2],
    ShadowResources,
    SkinState,
) {
    let enabled = setup.joint_storage && setup.compute;
    if !enabled {
        tracing::info!("Скиннинг: compute недоступен, остаётся вершинный шейдер");
    }
    let gpu = enabled.then(|| {
        crate::skin::SkinGpu::new(device, sources)
            .unwrap_or_else(|error| panic!("compute-скиннинг не собрался: {error}"))
    });
    let read = gpu.as_ref().map(|gpu| gpu.read_layout().clone());
    let built = build_pipelines(
        device,
        [layouts[0], layouts[1], layouts[2], &shadows.view_layout],
        setup.color_format,
        setup.hdr,
        setup.joint_storage,
        read.as_ref(),
        sources,
    )
    .unwrap_or_else(|error| panic!("шейдеры движка не собрались: {error}"));
    shadows.pipelines = built.shadows;
    shadows.preskin = built.shadow_preskin;
    let skin = SkinState {
        gpu,
        preskin: built.preskin,
        jobs: Vec::new(),
        instances: Vec::new(),
        entry_slots: Vec::new(),
        morph_weights: Vec::new(),
        morph_slots: HashMap::new(),
    };
    (built.pbr, built.outline, built.lines, shadows, skin)
}

/// UV исходного меша. Смещение 24 — после позиции и нормали; макрос раскладки так не умеет.
const PRESKIN_UV: &[wgpu::VertexAttribute] = &[wgpu::VertexAttribute {
    format: wgpu::VertexFormat::Float32x2,
    offset: 24,
    shader_location: 2,
}];

fn uv_layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Vertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: PRESKIN_UV,
    }
}

fn instance_layout(
    attributes: &'static [wgpu::VertexAttribute],
) -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<InstanceData>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes,
    }
}

/// Пайплайны теней: скелетный × альфа-маска. Только глубина, без цвета.
fn create_shadow_pipelines(
    device: &wgpu::Device,
    layouts: [&wgpu::BindGroupLayout; 3],
    shader: &wgpu::ShaderModule,
) -> HashMap<(bool, bool), wgpu::RenderPipeline> {
    let static_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("shadow"),
        bind_group_layouts: &[Some(layouts[0]), Some(layouts[1])],
        ..Default::default()
    });
    let skinned_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("shadow_skinned"),
        bind_group_layouts: &layouts.map(Some),
        ..Default::default()
    });
    let vertex_layout = Some(wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Vertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2],
    });
    let skin_layout = Some(wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<SkinVertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![3 => Uint16x4, 4 => Float32x4],
    });
    let static_instance = Some(instance_layout(SHADOW_STATIC_ATTRS));
    let skinned_instance = Some(instance_layout(SHADOW_SKINNED_ATTRS));
    let skinned_buffers = [vertex_layout.clone(), skin_layout, skinned_instance];
    let static_buffers = [vertex_layout, static_instance];
    let mut pipelines = HashMap::new();
    for skinned in [false, true] {
        for masked in [false, true] {
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("shadow"),
                layout: Some(if skinned {
                    &skinned_layout
                } else {
                    &static_layout
                }),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some(if skinned { "vs_skinned" } else { "vs_main" }),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: if skinned {
                        &skinned_buffers
                    } else {
                        &static_buffers
                    },
                },
                // Без отсечения граней: тонкие плоскости (листья, ткань) тоже отбрасывают тень
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: wgpu::StencilState::default(),
                    // Сдвиг глубины по наклону поверхности — против «теневых прыщей»
                    // на поверхностях, почти параллельных лучам солнца
                    bias: wgpu::DepthBiasState {
                        constant: 2,
                        slope_scale: 2.0,
                        clamp: 0.0,
                    },
                }),
                multisample: wgpu::MultisampleState::default(),
                // Непрозрачным фрагментный шейдер не нужен — пишется только глубина
                fragment: masked.then_some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some("fs_masked"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[],
                }),
                multiview_mask: None,
                cache: None,
            });
            pipelines.insert((skinned, masked), pipeline);
        }
    }
    pipelines
}

/// Сцена читает уже посчитанные вершины. Ключ — (прозрачность, двусторонность).
fn create_preskin_pipelines(
    device: &wgpu::Device,
    layouts: [&wgpu::BindGroupLayout; 3],
    color_format: wgpu::TextureFormat,
    shader: &wgpu::ShaderModule,
) -> HashMap<(bool, bool), wgpu::RenderPipeline> {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("pbr_preskin"),
        bind_group_layouts: &layouts.map(Some),
        ..Default::default()
    });
    let uv = Some(uv_layout());
    let instance = Some(instance_layout(PBR_SKINNED_ATTRS));
    let buffers = [uv, instance];
    let mut pipelines = HashMap::new();
    for double_sided in [false, true] {
        for blend in [false, true] {
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("pbr_preskin"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some("vs_preskinned"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &buffers,
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: if double_sided {
                        None
                    } else {
                        Some(wgpu::Face::Back)
                    },
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(!blend),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: color_format,
                        blend: blend.then_some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
            pipelines.insert((blend, double_sided), pipeline);
        }
    }
    pipelines
}

/// Тени по уже посчитанным вершинам. Ключ — альфа-маска.
fn create_shadow_preskin(
    device: &wgpu::Device,
    layouts: [&wgpu::BindGroupLayout; 3],
    shader: &wgpu::ShaderModule,
) -> HashMap<bool, wgpu::RenderPipeline> {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("shadow_preskin"),
        bind_group_layouts: &layouts.map(Some),
        ..Default::default()
    });
    let masked_buffers = [
        Some(uv_layout()),
        Some(instance_layout(SHADOW_SKINNED_ATTRS)),
    ];
    let bare_buffers = [Some(instance_layout(SHADOW_SKINNED_ATTRS))];
    let mut pipelines = HashMap::new();
    for masked in [false, true] {
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow_preskin"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some(if masked {
                    "vs_preskinned_masked"
                } else {
                    "vs_preskinned"
                }),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: if masked {
                    &masked_buffers
                } else {
                    &bare_buffers
                },
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 2.0,
                    clamp: 0.0,
                },
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: masked.then_some(wgpu::FragmentState {
                module: shader,
                entry_point: Some("fs_masked"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[],
            }),
            multiview_mask: None,
            cache: None,
        });
        pipelines.insert(masked, pipeline);
    }
    pipelines
}

/// PBR-пайплайны для всех сочетаний: прозрачность × двусторонность × скиннинг.
/// Пайплайны поверхности одного стиля (`toon` — шейдер полос, иначе PBR).
fn create_pipelines(
    device: &wgpu::Device,
    layouts: [&wgpu::BindGroupLayout; 3],
    color_format: wgpu::TextureFormat,
    shader: &wgpu::ShaderModule,
    toon: bool,
) -> HashMap<PipelineKind, wgpu::RenderPipeline> {
    // Обычным мешам группа костей не нужна.
    let static_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("pbr"),
        bind_group_layouts: &[Some(layouts[0]), Some(layouts[1])],
        ..Default::default()
    });
    let skinned_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("pbr_skinned"),
        bind_group_layouts: &layouts.map(Some),
        ..Default::default()
    });
    let mut pipelines = HashMap::new();
    for skinned in [false, true] {
        for double_sided in [false, true] {
            for blend in [false, true] {
                let kind = PipelineKind {
                    blend,
                    double_sided,
                    skinned,
                    toon,
                };
                let layout = if skinned {
                    &skinned_layout
                } else {
                    &static_layout
                };
                pipelines.insert(
                    kind,
                    create_pipeline(device, layout, shader, color_format, kind),
                );
            }
        }
    }
    pipelines
}

fn create_line_pipeline(
    device: &wgpu::Device,
    frame_layout: &wgpu::BindGroupLayout,
    color_format: wgpu::TextureFormat,
    shader: &wgpu::ShaderModule,
    overlay: bool,
) -> wgpu::RenderPipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("debug"),
        bind_group_layouts: &[Some(frame_layout)],
        ..Default::default()
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("debug_lines"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<crate::debug_draw::LineVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4],
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::LineList,
            ..Default::default()
        },
        // Глубина не записывается. Обычные линии прячутся за объектами, линии поверх
        // (скелет внутри тела) — нет
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(if overlay {
                wgpu::CompareFunction::Always
            } else {
                wgpu::CompareFunction::LessEqual
            }),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: color_format,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn create_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    color_format: wgpu::TextureFormat,
    kind: PipelineKind,
) -> wgpu::RenderPipeline {
    let blend = kind.blend.then_some(wgpu::BlendState::ALPHA_BLENDING);
    let (double_sided, depth_write) = (kind.double_sided, !kind.blend);
    let vertex_layout = Some(wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Vertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2],
    });
    let skin_layout = Some(wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<SkinVertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![3 => Uint16x4, 4 => Float32x4],
    });
    let instance = Some(instance_layout(if kind.skinned {
        PBR_SKINNED_ATTRS
    } else {
        PBR_STATIC_ATTRS
    }));
    let skinned_buffers = [vertex_layout.clone(), skin_layout, instance.clone()];
    let static_buffers = [vertex_layout, instance];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pbr"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(if kind.skinned {
                "vs_skinned"
            } else {
                "vs_main"
            }),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: if kind.skinned {
                &skinned_buffers
            } else {
                &static_buffers
            },
        },
        primitive: wgpu::PrimitiveState {
            cull_mode: if double_sided {
                None
            } else {
                Some(wgpu::Face::Back)
            },
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(depth_write),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: color_format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Состояние глубины и цвета оболочки контура: тыльные грани, глубина пишется, без смешивания.
fn outline_states(
    color_format: wgpu::TextureFormat,
) -> (
    wgpu::PrimitiveState,
    wgpu::DepthStencilState,
    [Option<wgpu::ColorTargetState>; 1],
) {
    (
        wgpu::PrimitiveState {
            cull_mode: Some(wgpu::Face::Front),
            ..Default::default()
        },
        wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        },
        [Some(wgpu::ColorTargetState {
            format: color_format,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        })],
    )
}

/// Пайплайн оболочки (ИГ-03) с вершинами меша: обычный или со скиннингом в шейдере.
fn create_outline_pipeline(
    device: &wgpu::Device,
    layouts: &[&wgpu::BindGroupLayout],
    color_format: wgpu::TextureFormat,
    shader: &wgpu::ShaderModule,
    skinned: bool,
) -> wgpu::RenderPipeline {
    let layouts: Vec<Option<&wgpu::BindGroupLayout>> = layouts.iter().copied().map(Some).collect();
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("outline"),
        bind_group_layouts: &layouts,
        ..Default::default()
    });
    let vertex_layout = Some(wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Vertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2],
    });
    let skin_layout = Some(wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<SkinVertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![3 => Uint16x4, 4 => Float32x4],
    });
    let instance = Some(instance_layout(OUTLINE_ATTRS));
    let skinned_buffers = [vertex_layout.clone(), skin_layout, instance.clone()];
    let static_buffers = [vertex_layout, instance];
    let (primitive, depth, targets) = outline_states(color_format);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("outline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(if skinned {
                "vs_outline_skinned"
            } else {
                "vs_outline"
            }),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: if skinned {
                &skinned_buffers
            } else {
                &static_buffers
            },
        },
        primitive,
        depth_stencil: Some(depth),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_outline"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &targets,
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Пайплайн оболочки для позы из compute. Буферы — как у поверхности (UV меша и экземпляры),
/// чтобы рисовать тем же набором привязок сразу после неё.
fn create_outline_preskin(
    device: &wgpu::Device,
    layouts: [&wgpu::BindGroupLayout; 3],
    color_format: wgpu::TextureFormat,
    shader: &wgpu::ShaderModule,
) -> wgpu::RenderPipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("outline_preskin"),
        bind_group_layouts: &layouts.map(Some),
        ..Default::default()
    });
    let buffers = [Some(uv_layout()), Some(instance_layout(OUTLINE_ATTRS))];
    let (primitive, depth, targets) = outline_states(color_format);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("outline_preskin"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_outline_preskinned"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &buffers,
        },
        primitive,
        depth_stencil: Some(depth),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_outline"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &targets,
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Склеивает подряд идущие элементы. `continues(i)` — элемент `i` в том же вызове, что и `i - 1`.
fn group_runs(len: usize, continues: impl Fn(usize) -> bool) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = 0;
    for i in 1..=len {
        if i == len || !continues(i) {
            ranges.push(start..i);
            start = i;
        }
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::group_runs;

    #[test]
    fn identical_instances_become_one_draw() {
        let ranges = group_runs(5, |i| matches!(i, 1 | 2 | 4));
        assert_eq!(ranges, vec![0..3, 3..5]);
    }

    #[test]
    fn transparent_and_mixed_meshes_stay_split() {
        let ranges = group_runs(3, |_| false);
        assert_eq!(ranges, vec![0..1, 1..2, 2..3]);
    }
}
