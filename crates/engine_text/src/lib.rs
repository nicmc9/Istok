//! Текст (R2-03): шрифты, вёрстка, SDF-атлас глифов.
//!
//! - [`Text`] — компонент: строка, шрифт, размер, цвет, обводка, режим ([`TextMode`]):
//!   в мире, подпись над точкой или на экране.
//! - [`Font`] — шрифт как ресурс (`.ttf`, `.otf`). Без шрифта — встроенный Ubuntu Light
//!   (латиница и кириллица); недостающие символы ищутся в остальных загруженных шрифтах.
//! - Вёрстка — `cosmic-text` (шейпинг HarfBuzz-совместимым `harfrust`, переносы, двунаправленный
//!   текст), растеризация — `swash`. Результат — компонент [`TextLayout`].
//! - Глифы хранятся как поля расстояний в общем атласе [`GlyphAtlas`]: одна растеризация на
//!   глиф для любых размеров, чёткие края, обводка без затрат. RGB — многоканальное поле
//!   (MSDF, `msdf.rs`): острые углы у крупного текста; A — точный SDF (`sdf.rs`) для обводки.
//! - Цветные глифы (эмодзи) — картинкой RGBA в том же атласе. Нужен шрифт с ними (COLR или
//!   растровые CBDT/sbix), загруженный как [`Font`]: он станет запасным для недостающих
//!   символов.
//!
//! Рисует текст `engine_render`: читает `TextLayout` и изменения атласа.

mod atlas;
mod font;
mod layout;
mod msdf;
mod sdf;
mod text;

use engine_assets::AssetAppExt;
use engine_core::{App, Plugin, Stage};
use engine_ecs::prelude::*;

pub use atlas::{ATLAS_BYTES_PER_PIXEL, AtlasChanges, AtlasUpdate, GlyphAtlas, SDF_PX, SPREAD};
pub use font::{Font, FontLoader};
pub use layout::TextSystem;

/// Вёрстка текстов (`PostUpdate`). После неё известен размер каждого блока (`TextLayout`):
/// вёрстка интерфейса идёт `.after(TextSystems)`.
#[derive(engine_ecs::prelude::SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct TextSystems;
pub use text::{Outline, PlacedGlyph, Text, TextAlign, TextLayout, TextMode};

/// Подключает текст. Требует `AssetPlugin`.
#[derive(Debug, Default)]
pub struct TextPlugin;

impl Plugin for TextPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<Text>()
            .register_loader(FontLoader)
            .init_resource::<TextSystem>()
            .init_resource::<GlyphAtlas>()
            .add_systems(
                Stage::PostUpdate,
                // [Rust] `.chain()` — системы кортежа выполняются строго по порядку
                (layout::register_fonts, layout::layout_texts)
                    .chain()
                    .in_set(TextSystems),
            );
    }
}
