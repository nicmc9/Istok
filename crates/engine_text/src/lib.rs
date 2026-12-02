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
mod strings;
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
pub use strings::{
    Entry, LOCALE, LOCALE_FALLBACK, Localized, PluralCategory, PluralForms, StringTable, Strings,
    plural_category,
};
pub use text::{Outline, PlacedGlyph, Text, TextAlign, TextLayout, TextMode};

/// Подключает текст. Требует `AssetPlugin`.
#[derive(Debug, Default)]
pub struct TextPlugin;

impl Plugin for TextPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<Text>()
            .register_type::<Localized>()
            .register_cvar(&LOCALE)
            .register_cvar(&LOCALE_FALLBACK)
            .register_loader(FontLoader)
            .add_data_asset::<StringTable>()
            .init_resource::<TextSystem>()
            .init_resource::<GlyphAtlas>()
            .init_resource::<Strings>()
            // Строки (ИГ-10): таблицы языка — до логики игры, ключи в `Text` — до вёрстки
            .add_systems(Stage::PreUpdate, strings::sync_strings)
            .add_systems(
                Stage::PostUpdate,
                // [Rust] `.chain()` — системы кортежа выполняются строго по порядку
                (
                    strings::apply_localized,
                    layout::register_fonts,
                    layout::layout_texts,
                )
                    .chain()
                    .in_set(TextSystems),
            );
    }
}
