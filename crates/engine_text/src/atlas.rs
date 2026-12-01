//! Атлас глифов: одна текстура RGBA8, в которую по мере надобности добавляются глифы.
//!
//! - Обычный глиф: RGB — многоканальное поле расстояний (MSDF, `msdf.rs`): острые углы у
//!   крупного текста; A — точный SDF (`sdf.rs`): обводка и тень, которым нужны расстояния
//!   дальше от контура, где MSDF неточен.
//! - Цветной глиф (эмодзи из шрифта с COLR или растровыми картинками): RGBA картинки как
//!   есть, sRGB, без полей SDF; [`GlyphSlot::color`].
//!
//! Атлас живёт в главном потоке (там же вёрстка); рендеру уходят только изменения —
//! прямоугольники новых глифов ([`AtlasUpdate`]). Когда место кончается, атлас удваивается
//! (до [`MAX_SIZE`]) и заполняется заново: глифы, которые всё ещё нужны, растеризуются
//! снова при следующей вёрстке.

use std::collections::HashMap;

use cosmic_text::{CacheKey, FontSystem, SwashCache, SwashContent};
use engine_ecs::prelude::*;
use engine_math::Vec2;

/// Размер, в котором растеризуется глиф для SDF, пикселей на em. Текст любого размера
/// рисуется из этой растеризации.
pub const SDF_PX: f32 = 48.0;
/// Поле SDF вокруг глифа, пикселей. Определяет максимальную толщину обводки.
pub const SPREAD: usize = 6;
/// Байт на пиксель атласа (RGBA8).
pub const ATLAS_BYTES_PER_PIXEL: u32 = 4;
const START_SIZE: u32 = 1024;
/// 2048² RGBA — 16 МБ, как прежние 4096² R8.
const MAX_SIZE: u32 = 2048;

/// Место глифа в атласе.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphSlot {
    /// Текстурные координаты (0..1): левый верхний и правый нижний углы.
    pub uv_min: [f32; 2],
    pub uv_max: [f32; 2],
    /// Прямоугольник глифа относительно точки на базовой линии, в пикселях растеризации
    /// (`SDF_PX`), Y вниз: `left`, `top` (отрицательный — выше базовой линии), ширина, высота.
    /// Уже с полями SDF.
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    /// Цветной глиф: в атласе картинка RGBA, а не поле расстояний.
    pub color: bool,
}

/// Изменение текстуры атласа для рендера.
#[derive(Debug, Clone)]
pub struct AtlasUpdate {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// RGBA, [`ATLAS_BYTES_PER_PIXEL`] байта на пиксель, строки подряд.
    pub data: Vec<u8>,
}

/// Атлас глифов (ресурс ECS). Рендер забирает изменения через [`GlyphAtlas::take_changes`].
#[derive(Resource, Debug)]
pub struct GlyphAtlas {
    size: u32,
    /// Растёт при каждой пересборке атласа: вёрстка, сделанная раньше, устарела.
    generation: u64,
    packer: ShelfPacker,
    /// `None` — у глифа нет изображения (пробел).
    slots: HashMap<CacheKey, Option<GlyphSlot>>,
    /// Атлас пересоздан — рендеру надо создать текстуру заново (нового размера).
    reset: bool,
    updates: Vec<AtlasUpdate>,
}

impl Default for GlyphAtlas {
    fn default() -> Self {
        Self {
            size: START_SIZE,
            generation: 0,
            packer: ShelfPacker::new(START_SIZE),
            slots: HashMap::new(),
            reset: true,
            updates: Vec::new(),
        }
    }
}

/// Изменения атласа за кадр.
#[derive(Debug, Default)]
pub struct AtlasChanges {
    /// `Some(размер)` — создать текстуру заново (содержимое пустое).
    pub reset: Option<u32>,
    pub updates: Vec<AtlasUpdate>,
}

impl GlyphAtlas {
    pub fn size(&self) -> u32 {
        self.size
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Изменения с прошлого вызова — для отправки рендеру.
    pub fn take_changes(&mut self) -> AtlasChanges {
        AtlasChanges {
            reset: std::mem::take(&mut self.reset).then_some(self.size),
            updates: std::mem::take(&mut self.updates),
        }
    }

    /// Место глифа; растеризует и добавляет, если его ещё нет.
    /// `Err(())` — атлас переполнен и пересоздан: вёрстку нужно повторить.
    pub(crate) fn glyph(
        &mut self,
        key: CacheKey,
        fonts: &mut FontSystem,
        swash: &mut SwashCache,
    ) -> Result<Option<GlyphSlot>, ()> {
        if let Some(slot) = self.slots.get(&key) {
            return Ok(*slot);
        }
        let slot = self.rasterize(key, fonts, swash)?;
        self.slots.insert(key, slot);
        Ok(slot)
    }

    fn rasterize(
        &mut self,
        key: CacheKey,
        fonts: &mut FontSystem,
        swash: &mut SwashCache,
    ) -> Result<Option<GlyphSlot>, ()> {
        let Some(image) = swash.get_image_uncached(fonts, key) else {
            return Ok(None);
        };
        if image.placement.width == 0 || image.placement.height == 0 {
            return Ok(None);
        }
        let (w, h) = (
            image.placement.width as usize,
            image.placement.height as usize,
        );
        let (left, top) = (image.placement.left, image.placement.top);
        match image.content {
            SwashContent::Mask => {
                let sdf = crate::sdf::build(&image.data, w, h, SPREAD);
                // Размер с полями SDF
                let (padded_w, padded_h) = (w + 2 * SPREAD, h + 2 * SPREAD);
                // Центр левого верхнего пикселя сетки в координатах контура (Y вверх)
                #[allow(clippy::cast_precision_loss)]
                let origin = Vec2::new(
                    left as f32 - SPREAD as f32 + 0.5,
                    top as f32 + SPREAD as f32 - 0.5,
                );
                let msdf = swash
                    .get_outline_commands_uncached(fonts, key)
                    .and_then(|commands| {
                        crate::msdf::build(&commands, &sdf, padded_w, padded_h, origin, SPREAD)
                    });
                // Без контура (только растр) — точный SDF во все каналы
                let data = match msdf {
                    Some(msdf) => msdf
                        .iter()
                        .zip(&sdf)
                        .flat_map(|(rgb, &a)| [rgb[0], rgb[1], rgb[2], a])
                        .collect(),
                    None => sdf.iter().flat_map(|&a| [a, a, a, a]).collect(),
                };
                #[allow(clippy::cast_precision_loss)]
                let spread = SPREAD as f32;
                #[allow(clippy::cast_precision_loss)]
                let rect = [
                    left as f32 - spread,
                    -(top as f32) - spread,
                    padded_w as f32,
                    padded_h as f32,
                ];
                self.place(padded_w, padded_h, data, rect, false)
            }
            SwashContent::Color => {
                #[allow(clippy::cast_precision_loss)]
                let rect = [left as f32, -(top as f32), w as f32, h as f32];
                self.place(w, h, image.data, rect, true)
            }
            // Субпиксельную маску swash даёт только по запросу — мы её не просим
            SwashContent::SubpixelMask => Ok(None),
        }
    }

    /// Место в атласе под картинку `w × h` (RGBA) и её прямоугольник относительно
    /// базовой линии: `[left, top, width, height]` в пикселях растеризации, Y вниз.
    fn place(
        &mut self,
        w: usize,
        h: usize,
        data: Vec<u8>,
        rect: [f32; 4],
        color: bool,
    ) -> Result<Option<GlyphSlot>, ()> {
        let (slot_w, slot_h) = (u32::try_from(w).unwrap_or(0), u32::try_from(h).unwrap_or(0));
        let Some((x, y)) = self.packer.allocate(slot_w, slot_h) else {
            self.grow();
            return Err(());
        };
        self.updates.push(AtlasUpdate {
            x,
            y,
            width: slot_w,
            height: slot_h,
            data,
        });
        #[allow(clippy::cast_precision_loss)]
        let size = self.size as f32;
        #[allow(clippy::cast_precision_loss)]
        Ok(Some(GlyphSlot {
            uv_min: [x as f32 / size, y as f32 / size],
            uv_max: [(x + slot_w) as f32 / size, (y + slot_h) as f32 / size],
            left: rect[0],
            top: rect[1],
            width: rect[2],
            height: rect[3],
            color,
        }))
    }

    /// Места нет: удваиваем атлас (или очищаем на максимальном размере).
    fn grow(&mut self) {
        let size = (self.size * 2).min(MAX_SIZE);
        if size == self.size {
            tracing::warn!("Атлас глифов {size}² заполнен — очищаем");
        } else {
            tracing::info!("Атлас глифов: {} → {size}²", self.size);
        }
        self.size = size;
        self.invalidate();
    }

    /// Забыть все глифы и пересоздать текстуру того же размера. Вёрстка устаревает и
    /// повторяется. Нужен, когда текстура на GPU пропала (потеря устройства).
    pub fn invalidate(&mut self) {
        self.packer = ShelfPacker::new(self.size);
        self.slots.clear();
        self.updates.clear();
        self.reset = true;
        self.generation += 1;
    }
}

/// Упаковка прямоугольников «полками»: строки фиксированной высоты, заполняемые слева
/// направо. Глифы одного размера шрифта близки по высоте — потери небольшие.
#[derive(Debug)]
struct ShelfPacker {
    size: u32,
    /// (y, высота, занято по x)
    shelves: Vec<(u32, u32, u32)>,
    next_y: u32,
}

impl ShelfPacker {
    fn new(size: u32) -> Self {
        Self {
            size,
            shelves: Vec::new(),
            next_y: 0,
        }
    }

    fn allocate(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        const GAP: u32 = 1; // зазор: билинейная выборка не захватит соседа
        let (w, h) = (w + GAP, h + GAP);
        if w > self.size {
            return None;
        }
        // Подходящая полка: не ниже глифа и не слишком высокая (иначе пустое место)
        for shelf in &mut self.shelves {
            if h <= shelf.1 && h * 3 >= shelf.1 * 2 && shelf.2 + w <= self.size {
                let x = shelf.2;
                shelf.2 += w;
                return Some((x, shelf.0));
            }
        }
        if self.next_y + h > self.size {
            return None;
        }
        let y = self.next_y;
        self.next_y += h;
        self.shelves.push((y, h, w));
        Some((0, y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Глифы Noto Sans, на которых ловились ошибки MSDF: стыки перекладин («т», «4», «Ж»),
    /// острые углы («k», «М», «A»). Между центрами пикселей (как интерполирует GPU) медиана
    /// не должна рисовать края там, где точный SDF дальше пикселя от контура.
    #[test]
    // Каналы r, g, b, доли tx, ty — как в формуле билинейной интерполяции
    #[allow(clippy::many_single_char_names)]
    fn msdf_has_no_false_edges_in_noto() {
        let mut db = cosmic_text::fontdb::Database::new();
        db.load_font_data(
            std::fs::read(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../assets/fonts/NotoSans-Regular.ttf"
            ))
            .unwrap(),
        );
        let mut fonts = FontSystem::new_with_locale_and_db("en-US".to_owned(), db);
        let mut swash = SwashCache::new();
        let face = fonts.db().faces().next().unwrap().id;
        let charmap_font = fonts.get_font(face, cosmic_text::Weight::NORMAL).unwrap();
        let glyphs: Vec<u16> = "т4ЖжМkAx&%@ёЁ"
            .chars()
            .map(|ch| charmap_font.as_swash().charmap().map(ch))
            .collect();
        for glyph in glyphs {
            let (key, _, _) = CacheKey::new(
                face,
                glyph,
                SDF_PX,
                (0.0, 0.0),
                cosmic_text::Weight::NORMAL,
                cosmic_text::CacheKeyFlags::DISABLE_HINTING,
            );
            let image = swash.get_image_uncached(&mut fonts, key).unwrap();
            let (w, h) = (
                image.placement.width as usize,
                image.placement.height as usize,
            );
            let sdf = crate::sdf::build(&image.data, w, h, SPREAD);
            let (pw, ph) = (w + 2 * SPREAD, h + 2 * SPREAD);
            #[allow(clippy::cast_precision_loss)]
            let origin = Vec2::new(
                image.placement.left as f32 - SPREAD as f32 + 0.5,
                image.placement.top as f32 + SPREAD as f32 - 0.5,
            );
            let commands = swash
                .get_outline_commands_uncached(&mut fonts, key)
                .unwrap();
            let msdf = crate::msdf::build(&commands, &sdf, pw, ph, origin, SPREAD).unwrap();
            let lerp = |v: [f32; 4], tx: f32, ty: f32| {
                (v[0] * (1.0 - tx) + v[1] * tx) * (1.0 - ty) + (v[2] * (1.0 - tx) + v[3] * tx) * ty
            };
            #[allow(clippy::cast_precision_loss)]
            let pixel_step = 255.0 / (2.0 * SPREAD as f32);
            let mut false_edges = 0;
            for y in 0..ph - 1 {
                for x in 0..pw - 1 {
                    let at = [
                        y * pw + x,
                        y * pw + x + 1,
                        (y + 1) * pw + x,
                        (y + 1) * pw + x + 1,
                    ];
                    for (tx, ty) in [(0.25, 0.25), (0.5, 0.5), (0.75, 0.25), (0.25, 0.75)] {
                        let exact = lerp(at.map(|i| f32::from(sdf[i])), tx, ty);
                        let c = |k: usize| lerp(at.map(|i| f32::from(msdf[i][k])), tx, ty);
                        let (r, g, b) = (c(0), c(1), c(2));
                        let m = r.max(g).min(r.min(g).max(b));
                        // Медиана по ту сторону края заметно (не на округлении до байта),
                        // а точный SDF дальше полупикселя от контура
                        if (m >= 127.5) != (exact >= 127.5)
                            && (m - 127.5).abs() > 2.0
                            && (exact - 127.5).abs() > 0.5 * pixel_step
                        {
                            false_edges += 1;
                        }
                    }
                }
            }
            assert_eq!(false_edges, 0, "глиф {glyph}: ложные края между пикселями");
        }
    }

    #[test]
    fn packer_fills_shelves_and_reports_full() {
        let mut packer = ShelfPacker::new(64);
        let a = packer.allocate(20, 10).unwrap();
        let b = packer.allocate(20, 10).unwrap();
        assert_eq!(a, (0, 0));
        assert_eq!(b, (21, 0), "та же полка, правее");
        let c = packer.allocate(20, 30).unwrap();
        assert_eq!(c.1, 11, "высокий — на новую полку");
        // Заполняем до отказа
        let mut count = 0;
        while packer.allocate(20, 10).is_some() {
            count += 1;
            assert!(count < 100);
        }
        assert!(packer.allocate(70, 5).is_none(), "шире атласа");
    }
}
