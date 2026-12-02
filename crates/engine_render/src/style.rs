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
}

impl Default for StyleFrame {
    fn default() -> Self {
        Self {
            toon: false,
            ramp: None,
            rim_color: [0.0; 4],
            params: [0.0; 4],
            tonemap: Tonemap::Aces,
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
        Some(pack) => style_frame(pack, &server, &mut images, &mut cache),
        None => StyleFrame::default(),
    };
    frontend.snapshots.write().style = frame;
}

fn style_frame(
    pack: &StylePack,
    server: &AssetServer,
    images: &mut Assets<Image>,
    cache: &mut StyleCache,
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
}
