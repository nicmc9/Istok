//! Стили поверхности (ИГ-02): как освещён пиксель меша — PBR или полосы (toon) — и чем
//! кадр сжимается в экранные цвета.
//!
//! Стиль — пакет данных (`*.style.ron`), а не шейдер: один шейдер полос, разница между
//! «мягко, как Genshin» и «грубо, как сага» — числа и картинка рампы.
//!
//! ```ron
//! // assets/styles/soft.style.ron
//! (
//!     shading: Toon,
//!     bands: 3, softness: 0.08, shadow: (0.42, 0.44, 0.55),  // рампа, если нет файла
//!     // ramp: "styles/my.ramp.png",                          // или картинкой
//!     rim: (strength: 0.6, width: 0.3, color: (1.0, 0.95, 0.88)),
//!     specular: (strength: 0.5, threshold: 0.985),
//!     tonemap: Soft,
//!     outline: (width: 2.0, color: (0.03, 0.02, 0.02)),     // оболочка у полос (ИГ-03)
//!     contour: (width: 1.0, opacity: 0.85),                  // экранный контур по глубине
//! )
//! ```
//!
//! - Стиль кадра — у камеры: компонент [`SurfaceStyle`]. Без него — CVar `render.style`
//!   (путь к пакету; пусто — PBR как раньше). CVar меняется на лету: `render.style styles/saga.style.ron`.
//! - Исключение — у материала: `Material::shading` (честный металл в мультяшной сцене).
//! - Рампа: по X — освещённость 0..1, цвет — во сколько раз светлее. Из файла — картинка
//!   (правка видна на лету); иначе строится из `bands`, `softness`, `shadow` и хранится
//!   линейной: уровни ступеней не искажает sRGB.
//! - Тонмаппинг: `Aces` — как для PBR; `Soft` — мягкий плечевой изгиб, не съедает ступени.

use std::borrow::Cow;
use std::collections::HashMap;

use engine_assets::formats::{ColorSpace, Image};
use engine_assets::{AssetId, AssetServer, Assets, Handle};
use engine_core::{CVar, CVarString};
use engine_ecs::prelude::*;
use engine_scene::Camera;
use serde::Deserialize;

use crate::frontend::RenderFrontend;
use crate::post::Tonemap;

pub static RENDER_STYLE: CVar<CVarString> = CVar::new(
    "render.style",
    Cow::Borrowed(""),
    "Стиль поверхности кадра: путь к пакету *.style.ron (пусто — PBR); камера с SurfaceStyle важнее",
);

/// Вид освещения поверхности в пакете.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub enum StyleShading {
    #[default]
    Pbr,
    Toon,
}

/// Ободок по краю силуэта.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default)]
pub struct RimStyle {
    pub strength: f32,
    /// Доля края силуэта, 0..1.
    pub width: f32,
    /// Линейный цвет.
    pub color: [f32; 3],
}

impl Default for RimStyle {
    fn default() -> Self {
        Self {
            strength: 0.0,
            width: 0.3,
            color: [1.0, 1.0, 1.0],
        }
    }
}

/// Блик пятном.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default)]
pub struct SpecularStyle {
    pub strength: f32,
    /// Порог совпадения нормали с полувектором: ближе к 1 — пятно меньше.
    pub threshold: f32,
}

impl Default for SpecularStyle {
    fn default() -> Self {
        Self {
            strength: 0.0,
            threshold: 0.98,
        }
    }
}

/// Контур пакета (ИГ-03): вывернутая оболочка у всего, что нарисовано полосами.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default)]
pub struct OutlineStyle {
    /// Толщина, точки экрана; 0 — без контура.
    pub width: f32,
    /// Линейный цвет.
    pub color: [f32; 3],
}

impl Default for OutlineStyle {
    fn default() -> Self {
        Self {
            width: 0.0,
            color: [0.02, 0.02, 0.03],
        }
    }
}

/// Экранный контур пакета (ИГ-03): линии по глубине кадра, отдельный проход.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default)]
pub struct ContourStyle {
    /// Толщина, точки экрана; 0 — без прохода.
    pub width: f32,
    /// Линейный цвет.
    pub color: [f32; 3],
    /// Непрозрачность линии.
    pub opacity: f32,
    /// Силуэт: сосед дальше хотя бы на эту долю глубины.
    pub depth_threshold: f32,
    /// Излом: относительная вторая разность глубины. Меньше — больше линий на сгибах.
    pub crease_threshold: f32,
}

impl Default for ContourStyle {
    fn default() -> Self {
        Self {
            width: 0.0,
            color: [0.02, 0.02, 0.03],
            opacity: 1.0,
            depth_threshold: 0.04,
            crease_threshold: 0.02,
        }
    }
}

/// Экранный контур кадра: всё уже в пикселях и линейных цветах.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ContourFrame {
    /// rgb — цвет, a — непрозрачность.
    pub color: [f32; 4],
    pub width: f32,
    pub depth_threshold: f32,
    pub crease_threshold: f32,
}

/// Контур модели (ИГ-03): вывернутая оболочка — те же вершины и скиннинг, выдавленные по
/// нормали на `width` точек экрана, рисуются тыльными гранями своим цветом. Ставится на
/// сущность меша или любого предка (корень модели — и вся модель с контуром). Важнее контура
/// из пакета стиля; `width: 0` — без контура даже в стиле с контуром.
#[derive(Component, Debug, Clone, Copy, PartialEq, Reflect)]
#[reflect(Component, Default)]
pub struct Outline {
    /// Толщина, точки экрана.
    pub width: f32,
    /// sRGB.
    pub color: [f32; 4],
}

impl Default for Outline {
    fn default() -> Self {
        Self {
            width: 1.5,
            color: [0.0, 0.0, 0.0, 1.0],
        }
    }
}

/// Пакет стиля: файл данных `*.style.ron`.
#[derive(Debug, Clone, PartialEq, Deserialize, TypePath)]
#[serde(default)]
pub struct StylePack {
    pub shading: StyleShading,
    /// Рампа картинкой (путь как в `server.load`). Без неё — строится из полос.
    pub ramp: Option<String>,
    /// Число ступеней рампы.
    pub bands: u32,
    /// Мягкость края ступени, доля оси освещённости.
    pub softness: f32,
    /// Цвет самой тёмной ступени (линейный): тень может быть холоднее света.
    pub shadow: [f32; 3],
    pub rim: RimStyle,
    pub specular: SpecularStyle,
    pub tonemap: Tonemap,
    /// Контур по умолчанию у всего, что нарисовано полосами.
    pub outline: OutlineStyle,
    /// Экранный контур по глубине.
    pub contour: ContourStyle,
}

impl Default for StylePack {
    fn default() -> Self {
        Self {
            shading: StyleShading::Pbr,
            ramp: None,
            bands: 3,
            softness: 0.05,
            shadow: [0.35, 0.35, 0.4],
            rim: RimStyle::default(),
            specular: SpecularStyle::default(),
            tonemap: Tonemap::Aces,
            outline: OutlineStyle::default(),
            contour: ContourStyle::default(),
        }
    }
}

impl engine_assets::Asset for StylePack {}

/// Стиль поверхности камеры. Без него — CVar `render.style`.
#[derive(Component, Debug, Clone)]
pub struct SurfaceStyle(pub Handle<StylePack>);

/// Стиль кадра в снимке.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct StyleFrame {
    pub toon: bool,
    pub ramp: Option<AssetId<Image>>,
    /// Ободок: rgb — цвет.
    pub rim_color: [f32; 4],
    /// x — сила ободка, y — ширина, z — сила блика, w — порог блика.
    pub params: [f32; 4],
    pub tonemap: Tonemap,
    /// Контур по умолчанию для полос: rgb — линейный цвет, w — толщина в пикселях (0 — нет).
    pub outline: [f32; 4],
    /// Экранный контур; `None` — прохода нет.
    pub contour: Option<ContourFrame>,
}

impl Default for StyleFrame {
    fn default() -> Self {
        Self {
            toon: false,
            ramp: None,
            rim_color: [0.0; 4],
            params: [0.0; 4],
            tonemap: Tonemap::Aces,
            outline: [0.0; 4],
            contour: None,
        }
    }
}

/// Что держит стиль кадра: пакет из CVar и рампы (иначе выгрузятся).
#[derive(Resource, Default)]
pub(crate) struct StyleCache {
    /// Путь CVar и его пакет.
    cvar: Option<(String, Handle<StylePack>)>,
    /// Построенные рампы по параметрам и загруженные по путям.
    ramps: HashMap<String, Handle<Image>>,
}

/// Стиль кадра → снимок. Стадия `Extract`, до `extract_frame` (он публикует снимок).
#[allow(clippy::needless_pass_by_value)] // система ECS
pub(crate) fn extract_style(
    cameras: Query<(&Camera, Option<&SurfaceStyle>)>,
    packs: Option<Res<Assets<StylePack>>>,
    server: Option<Res<AssetServer>>,
    images: Option<ResMut<Assets<Image>>>,
    window: Res<engine_core::Window>,
    mut cache: ResMut<StyleCache>,
    mut frontend: NonSendMut<RenderFrontend>,
) {
    let (Some(packs), Some(server), Some(mut images)) = (packs, server, images) else {
        return;
    };
    // Стиль камеры кадра (с наименьшим order), иначе — из CVar
    let camera_style = cameras
        .iter()
        .min_by_key(|(camera, _)| camera.order)
        .and_then(|(_, style)| style.map(|s| s.0.clone()));
    let handle = camera_style.or_else(|| {
        let path = RENDER_STYLE.get();
        if path.is_empty() {
            cache.cvar = None;
            return None;
        }
        if cache.cvar.as_ref().is_none_or(|(p, _)| p != path.as_ref()) {
            cache.cvar = Some((path.to_string(), server.load(path.as_ref())));
        }
        cache.cvar.as_ref().map(|(_, h)| h.clone())
    });
    let frame = match handle.as_ref().and_then(|h| packs.get_loaded(h)) {
        Some(pack) => style_frame(
            pack,
            &server,
            &mut images,
            &mut cache,
            pixels_per_point(&window),
        ),
        None => StyleFrame::default(),
    };
    frontend.snapshots.write().style = frame;
}

fn style_frame(
    pack: &StylePack,
    server: &AssetServer,
    images: &mut Assets<Image>,
    cache: &mut StyleCache,
    pixels_per_point: f32,
) -> StyleFrame {
    let toon = pack.shading == StyleShading::Toon;
    let ramp = toon.then(|| {
        let key = pack.ramp.clone().unwrap_or_else(|| {
            format!(
                "engine://ramp/{}/{:.3}/{:.3}/{:.3}/{:.3}",
                pack.bands, pack.softness, pack.shadow[0], pack.shadow[1], pack.shadow[2]
            )
        });
        cache
            .ramps
            .entry(key.clone())
            .or_insert_with(|| match &pack.ramp {
                Some(path) => server.load(path),
                None => images.add_named(&key, ramp_image(pack.bands, pack.softness, pack.shadow)),
            })
            .id()
    });
    let rim = pack.rim;
    StyleFrame {
        toon,
        ramp,
        rim_color: [rim.color[0], rim.color[1], rim.color[2], 0.0],
        params: [
            rim.strength.max(0.0),
            rim.width.clamp(0.0, 1.0),
            pack.specular.strength.max(0.0),
            pack.specular.threshold.clamp(0.0, 0.999),
        ],
        tonemap: pack.tonemap,
        outline: pack_outline(pack, pixels_per_point),
        contour: pack_contour(pack, pixels_per_point),
    }
}

/// Контур пакета для полос: rgb — цвет, w — пиксели. У PBR контура по умолчанию нет.
fn pack_outline(pack: &StylePack, pixels_per_point: f32) -> [f32; 4] {
    if pack.shading != StyleShading::Toon {
        return [0.0; 4];
    }
    let o = pack.outline;
    [
        o.color[0],
        o.color[1],
        o.color[2],
        o.width.max(0.0) * pixels_per_point,
    ]
}

/// Экранный контур пакета; `None` — толщина 0, прохода нет. Тоньше пикселя не бывает.
fn pack_contour(pack: &StylePack, pixels_per_point: f32) -> Option<ContourFrame> {
    let c = pack.contour;
    (c.width > 0.0).then(|| ContourFrame {
        color: [
            c.color[0],
            c.color[1],
            c.color[2],
            c.opacity.clamp(0.0, 1.0),
        ],
        width: (c.width * pixels_per_point).max(1.0),
        depth_threshold: c.depth_threshold.max(1e-4),
        crease_threshold: c.crease_threshold.max(1e-4),
    })
}

/// Пикселей в точке экрана. Окна ещё нет (тест без раннера) — 1.
pub(crate) fn pixels_per_point(window: &engine_core::Window) -> f32 {
    #[allow(clippy::cast_possible_truncation)]
    let scale = window.scale_factor as f32;
    if scale > 0.0 { scale } else { 1.0 }
}

/// Иерархия для поиска оформления меша: свои `Outline`, `Highlight` и родитель.
pub(crate) type OutlineTree<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static Outline>,
        Option<&'static crate::Highlight>,
        Option<&'static ChildOf>,
    ),
>;

/// Оформление меша с сущности или ближайшего предка: контур (ИГ-03; rgb — линейный цвет,
/// w — толщина в пикселях; `None` — не задан, решает пакет стиля) и подсветка (ИГ-07).
/// Каждое — от ближайшего, у кого оно есть.
pub(crate) fn find_decor(
    entity: Entity,
    tree: &OutlineTree,
    pixels_per_point: f32,
) -> (Option<[f32; 4]>, crate::scene::HighlightFrame) {
    let mut outline_found = None;
    let mut highlight_found = None;
    let mut current = Some(entity);
    // Глубина иерархии модели — единицы; предел — защита от цикла
    for _ in 0..64 {
        let Some((outline, highlight, parent)) = current.and_then(|e| tree.get(e).ok()) else {
            break;
        };
        if outline_found.is_none()
            && let Some(outline) = outline
        {
            let c = outline.color;
            outline_found = Some([
                srgb_to_linear(c[0]),
                srgb_to_linear(c[1]),
                srgb_to_linear(c[2]),
                outline.width.max(0.0) * pixels_per_point,
            ]);
        }
        if highlight_found.is_none() {
            highlight_found = highlight.map(crate::Highlight::frame);
        }
        if outline_found.is_some() && highlight_found.is_some() {
            break;
        }
        current = parent.map(ChildOf::parent);
    }
    (outline_found, highlight_found.unwrap_or_default())
}

pub(crate) fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Ширина построенной рампы, пикселей.
const RAMP_WIDTH: u32 = 256;

/// Рампа ступенями: `bands` уровней от `shadow` до белого, края ступеней размыты на `softness`
/// оси освещённости. Линейная картинка 256×1.
pub fn ramp_image(bands: u32, softness: f32, shadow: [f32; 3]) -> Image {
    let bands = bands.clamp(1, 16);
    let half = (softness * 0.5).max(1e-4);
    let mut data = Vec::with_capacity((RAMP_WIDTH * 4) as usize);
    for x in 0..RAMP_WIDTH {
        #[allow(clippy::cast_precision_loss)]
        let t = (x as f32 + 0.5) / RAMP_WIDTH as f32;
        // Доля пройденных границ ступеней (каждая размыта smoothstep)
        let mut level = if bands == 1 { 1.0 } else { 0.0 };
        for k in 1..bands {
            #[allow(clippy::cast_precision_loss)]
            let edge = k as f32 / bands as f32;
            level += smoothstep(edge - half, edge + half, t);
        }
        #[allow(clippy::cast_precision_loss)]
        let level = if bands == 1 {
            1.0
        } else {
            level / (bands - 1) as f32
        };
        for channel in shadow {
            let value = channel + (1.0 - channel) * level;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            data.push((value.clamp(0.0, 1.0) * 255.0).round() as u8);
        }
        data.push(255);
    }
    Image {
        width: RAMP_WIDTH,
        height: 1,
        color_space: ColorSpace::Linear,
        data,
        mips: Vec::new(),
        basis: Vec::new(),
    }
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(image: &Image, x: usize) -> u8 {
        image.data[x * 4]
    }

    #[test]
    fn ramp_has_flat_bands_from_shadow_to_white() {
        let image = ramp_image(3, 0.02, [0.2, 0.2, 0.2]);
        assert_eq!((image.width, image.height), (256, 1));
        assert_eq!(image.color_space, ColorSpace::Linear);
        // Три ступени: тень, середина, свет — внутри ступени ровно
        assert_eq!(level(&image, 10), 51);
        assert_eq!(level(&image, 40), 51);
        assert_eq!(level(&image, 128), 153);
        assert_eq!(level(&image, 250), 255);
        // Мягкость: на границе — промежуточное значение
        let soft = ramp_image(2, 0.2, [0.0, 0.0, 0.0]);
        let middle = level(&soft, 128);
        assert!(middle > 50 && middle < 205, "{middle}");
    }

    #[test]
    fn pack_parses_with_defaults() {
        let pack: StylePack = engine_assets::formats::parse_data(
            "(shading: Toon, bands: 4, rim: (strength: 0.5), tonemap: Soft)".as_bytes(),
            false,
        )
        .unwrap();
        assert_eq!(pack.shading, StyleShading::Toon);
        assert_eq!(pack.bands, 4);
        assert!((pack.rim.width - 0.3).abs() < 1e-6, "поле по умолчанию");
        assert_eq!(pack.tonemap, Tonemap::Soft);
    }

    /// ИГ-03: контур и экранный контур пакета — в пикселях; контур — только у полос.
    #[test]
    fn pack_outline_and_contour_in_pixels() {
        let pack: StylePack = engine_assets::formats::parse_data(
            "(shading: Toon, outline: (width: 2.0), contour: (width: 0.5, opacity: 2.0))"
                .as_bytes(),
            false,
        )
        .unwrap();
        let outline = pack_outline(&pack, 2.0);
        assert!((outline[3] - 4.0).abs() < 1e-6, "{outline:?}");
        let contour = pack_contour(&pack, 2.0).expect("контур задан");
        assert!((contour.width - 1.0).abs() < 1e-6, "не тоньше пикселя");
        assert!((contour.color[3] - 1.0).abs() < 1e-6, "непрозрачность ≤ 1");

        let pbr = StylePack {
            shading: StyleShading::Pbr,
            ..pack
        };
        assert!(
            pack_outline(&pbr, 2.0)[3] <= 0.0,
            "PBR без контура по умолчанию"
        );
        assert!(pack_contour(&StylePack::default(), 1.0).is_none());
    }

    /// Контур берётся с ближайшего предка; `width: 0` у потомка гасит контур предка.
    #[test]
    fn outline_comes_from_nearest_ancestor() {
        use engine_ecs::prelude::bevy_ecs::system::{In, RunSystemOnce};
        let mut world = World::new();
        let root = world
            .spawn(Outline {
                width: 1.0,
                color: [1.0, 1.0, 1.0, 1.0],
            })
            .id();
        let child = world.spawn(ChildOf(root)).id();
        let leaf = world.spawn(ChildOf(child)).id();
        let off = world
            .spawn((
                ChildOf(root),
                Outline {
                    width: 0.0,
                    ..Default::default()
                },
            ))
            .id();
        let lone = world.spawn_empty().id();
        let mut run = |entity: Entity| {
            world
                .run_system_once_with(
                    |In(entity): In<Entity>, tree: OutlineTree| find_decor(entity, &tree, 2.0).0,
                    entity,
                )
                .unwrap()
        };
        let found = run(leaf).expect("от корня");
        assert!((found[3] - 2.0).abs() < 1e-6 && (found[0] - 1.0).abs() < 1e-6);
        assert_eq!(run(off).map(|o| o[3]), Some(0.0));
        assert_eq!(run(lone), None);
    }
}
