use engine_assets::AssetId;
use engine_assets::formats::{Material, Mesh};
use engine_math::{Mat4, Quat, Vec3};
use engine_platform::{Duration, Instant};
use std::sync::Arc;

use crate::Color;

/// Состояние кадра, которое логика передаёт рендеру через тройной буфер.
///
/// Только то, что меняется каждый кадр. Меши, текстуры и материалы приходят командами,
/// здесь — только их id. Коллекции очищаются через `clear()` — память переиспользуется.
#[derive(Debug, Clone, Default)]
pub(crate) struct FrameSnapshot {
    pub frame: u64,
    pub prev_clear_color: Color,
    pub clear_color: Color,
    pub step: Duration,
    pub published_at: Option<Instant>,
    pub overstep: f32,
    pub camera: Option<CameraSnapshot>,
    pub lights: LightsSnapshot,
    pub draws: Vec<DrawItem>,
    /// Отладочные линии (пары вершин), уже в мировых координатах.
    pub lines: Vec<crate::debug_draw::LineVertex>,
    /// Сколько последних вершин `lines` рисуются поверх сцены, без проверки глубины.
    pub overlay_lines: u32,
    /// Матрицы костей скелетных мешей кадра; `DrawItem::skin` — номер своего.
    pub skins: Vec<SkinMatrices>,
    /// Веса морфов кадра подряд (АН-15); `DrawItem::morph` — начало своих. Как кости —
    /// на двух шагах логики, рендер смешивает по `alpha`.
    pub morphs: Vec<f32>,
    pub prev_morphs: Vec<f32>,
    pub ui: crate::ui::UiFrame,
    /// Интерфейс игры (ИГ-09а): панели и глифы элементов по порядку.
    pub game_ui: crate::game_ui::GameUiFrame,
    /// Вершины глифов текста (в мире и поверх кадра).
    pub text: crate::text::TextFrame,
    /// Спрайты и их ортографическая камера.
    pub sprites: crate::sprites::SpriteList,
    /// Билборды частиц. Позиции уже в мире, их посчитал CPU.
    pub particles: crate::particles::ParticleList,
    /// Коробки декалей. Рендер проецирует их текстуру по глубине кадра.
    pub decals: crate::decals::DecalList,
    /// Фигуры наложений (ИГ-06), уже экземплярами для GPU.
    pub overlays: crate::overlays::OverlayList,
    pub post: crate::post::PostSettings,
    /// Стиль поверхности кадра (ИГ-02): PBR или полосы, рампа, ободок, блик, тонмаппинг.
    pub style: crate::style::StyleFrame,
    pub shadows: crate::shadows::ShadowSettings,
}

/// Солнце кадра.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SunSnapshot {
    /// Куда светит.
    pub direction: Vec3,
    /// Цвет × интенсивность.
    pub color: [f32; 3],
    pub shadows: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct CameraSnapshot {
    pub prev: Mat4,
    pub curr: Mat4,
    /// Угол обзора и сторона, по которой он держится: вертикальный угол зависит от
    /// соотношения сторон цели, его знает только рендер.
    pub fov: f32,
    pub fit: engine_scene::FitAxis,
    /// Перспектива или орто (ИГ-04).
    pub projection: engine_scene::Projection,
    pub near: f32,
    pub far: f32,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct LightsSnapshot {
    pub ambient: [f32; 3],
    /// Направление (куда светит) и цвет × интенсивность.
    pub sun: Option<SunSnapshot>,
    /// Точечные и прожекторы — все в мире; отбор в кадр делает рендер.
    pub local: Vec<crate::lights::LocalLight>,
}

/// Матрицы костей скелета на текущем и предыдущем шаге логики. Рендер смешивает их по
/// `alpha`, иначе скелет на частом экране движется ступеньками.
///
/// `Arc`, а не копия (Б-21): логика хранит матрицы у себя, снимок только держит ссылку.
/// Неподвижный скелет не копируется вовсе; двигавшийся — копия при записи, если рендер ещё
/// держит прежние (`Arc::make_mut`). Тысяча скелетов по 69 костей — это 4.4 МБ на кадр,
/// которые раньше копировались в снимок дважды.
#[derive(Debug, Clone)]
pub(crate) struct SkinMatrices {
    pub curr: Arc<Vec<Mat4>>,
    /// `None` — скелет не двигался целый шаг: предыдущие равны текущим, не смешиваются.
    pub prev: Option<Arc<Vec<Mat4>>>,
}

/// Один примитив меша в мире: трансформ на предыдущем и текущем шаге логики.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DrawItem {
    pub mesh: AssetId<Mesh>,
    pub primitive: u32,
    pub material: Option<AssetId<Material>>,
    pub prev: Mat4,
    pub curr: Mat4,
    /// Скелетный меш: номер его матриц в `FrameSnapshot::skins`. `prev`/`curr` тогда — поза
    /// привязки, только для отсечения.
    pub skin: Option<u32>,
    /// Примитив с морфами: начало и число весов в `FrameSnapshot::morphs`.
    pub morph: Option<(u32, u32)>,
    /// Контур (ИГ-03) с сущности или предка: rgb — линейный цвет, w — толщина в пикселях.
    /// `None` — не задан, решает стиль кадра.
    pub outline: Option<[f32; 4]>,
    /// Подсветка (ИГ-07) с сущности или предка; по умолчанию — никакой.
    pub highlight: crate::scene::HighlightFrame,
}

impl FrameSnapshot {
    /// Коэффициент интерполяции между предыдущим и текущим шагом на момент `now`.
    ///
    /// Рендер показывает мир с задержкой в один шаг: в момент последнего шага
    /// alpha = 0 (показываем предыдущее состояние), через шаг — 1 (текущее).
    pub fn alpha(&self, now: Instant) -> f32 {
        let Some(published_at) = self.published_at else {
            return 1.0;
        };
        if self.step.is_zero() {
            return 1.0;
        }
        let since_publish = now.saturating_duration_since(published_at);
        let alpha = self.overstep + since_publish.as_secs_f32() / self.step.as_secs_f32();
        alpha.clamp(0.0, 1.0)
    }

    pub fn interpolated_clear_color(&self, alpha: f32) -> Color {
        self.prev_clear_color.lerp(self.clear_color, alpha)
    }
}

/// Матрица кости между шагами логики: покомпонентно, без разложения на TRS.
///
/// Разложение со slerp стоит ~100 нс на матрицу — на тысячу скелетов это миллисекунды
/// в потоке рендера. За один шаг кость поворачивается на градусы, и покомпонентная
/// смесь почти не «сжимает» поворот (на 10° — меньше 0.4 %). Скиннинг в шейдере
/// и так смешивает матрицы соседних костей покомпонентно.
pub(crate) fn interpolate_joint(prev: &Mat4, curr: &Mat4, alpha: f32) -> Mat4 {
    if alpha >= 1.0 {
        return *curr;
    }
    *prev + (*curr - *prev) * alpha
}

/// Интерполяция трансформа: позиция и масштаб линейно, поворот — сферически (slerp).
/// Линейная интерполяция матриц целиком искажает поворот (объект «сжимается» по пути).
pub(crate) fn interpolate(prev: &Mat4, curr: &Mat4, alpha: f32) -> Mat4 {
    if alpha >= 1.0 || prev == curr {
        return *curr;
    }
    let (s0, r0, t0): (Vec3, Quat, Vec3) = prev.to_scale_rotation_translation();
    let (s1, r1, t1) = curr.to_scale_rotation_translation();
    Mat4::from_scale_rotation_translation(
        s0.lerp(s1, alpha),
        r0.slerp(r1, alpha),
        t0.lerp(t1, alpha),
    )
}
