//! Данные проекта как ресурсы (ИГ-11): любой тип с `serde::Deserialize` из RON или JSON.
//!
//! ```ignore
//! #[derive(Deserialize, TypePath)]
//! struct UnitDefs { units: Vec<UnitDef> }
//! impl Asset for UnitDefs {}
//!
//! app.add_data_asset::<UnitDefs>();
//! let units: Handle<UnitDefs> = server.load("data/units.ron");   // или units.json
//! ```
//!
//! - Формат — по расширению: `.ron` или `.json`. Загрузчиков на `.ron` может быть много (у
//!   каждого типа данных свой, плюс граф анимаций): сервер берёт тот, чей тип запрошен в
//!   `load::<T>`. Поэтому данные грузятся только типизированно.
//! - Ошибка разбора — с файлом, строкой и колонкой: `data/units.ron: строка 3, колонка 14: …`.
//! - В RON включено `implicit_some`: необязательное поле — просто значение (`gap: 8.0`).
//! - Горячая перезагрузка (`assets.watch`) — как у любого ресурса. Файл с ошибкой при
//!   перезагрузке не стирает прежнее значение: игра работает со старыми данными, ошибка — в логе
//!   и в окне «Статистика».
//! - Это данные проекта: правила, баланс, кампания. Сущности мира — в сценах (`.scene`).

use std::marker::PhantomData;

use engine_core::tasks::BoxedFuture;
use serde::de::DeserializeOwned;

use crate::source::Bytes;
use crate::{Asset, AssetError, AssetLoader, LoadContext};

/// Загрузчик RON и JSON для типа `T`. Регистрируется через `app.add_data_asset::<T>()`.
// [Rust] `PhantomData<fn() -> T>`: загрузчик «про» тип T, но не хранит его значение. Форма
// `fn() -> T` делает загрузчик Send + Sync независимо от T
pub struct DataLoader<T>(PhantomData<fn() -> T>);

impl<T> std::fmt::Debug for DataLoader<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DataLoader<{}>", std::any::type_name::<T>())
    }
}

impl<T> Default for DataLoader<T> {
    fn default() -> Self {
        Self(PhantomData)
    }
}

impl<T: Asset + DeserializeOwned> AssetLoader for DataLoader<T> {
    type Asset = T;

    fn extensions(&self) -> &[&'static str] {
        &["ron", "json"]
    }

    fn load<'a>(
        &'a self,
        bytes: Bytes,
        ctx: &'a mut LoadContext,
    ) -> BoxedFuture<'a, Result<T, AssetError>> {
        Box::pin(async move {
            let path = ctx.path().to_string();
            let json = ctx.path().extension().as_deref() == Some("json");
            parse(&bytes, json).map_err(|reason| AssetError::Format {
                path,
                reason: reason.into(),
            })
        })
    }
}

/// Разбор с местом ошибки: «строка N, колонка M: что не так».
pub fn parse<T: DeserializeOwned>(bytes: &[u8], json: bool) -> Result<T, String> {
    if json {
        serde_json::from_slice(bytes).map_err(|error| {
            // serde_json пишет место в конце сообщения («at line 3 column 14») — переносим
            // в начало по-русски, сообщение без хвоста
            let text = error.to_string();
            let message = text
                .rsplit_once(" at line ")
                .map_or(text.as_str(), |(message, _)| message);
            format!(
                "строка {}, колонка {}: {message}",
                error.line(),
                error.column()
            )
        })
    } else {
        // `implicit_some`: необязательное поле пишется как есть (`gap: 8.0`), без `Some(...)` —
        // файлы правят люди. `Some(8.0)` тоже работает
        ron::Options::default()
            .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
            .from_bytes(bytes)
            .map_err(|error| {
                format!(
                    "строка {}, колонка {}: {}",
                    error.span.start.line, error.span.start.col, error.code
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::parse;
    use serde::Deserialize;

    #[derive(Debug, Deserialize, PartialEq)]
    struct Unit {
        name: String,
        hp: u32,
    }

    #[test]
    fn ron_and_json_give_the_same_value() {
        let ron: Unit = parse(r#"(name: "Рук", hp: 12)"#.as_bytes(), false).unwrap();
        let json: Unit = parse(r#"{"name": "Рук", "hp": 12}"#.as_bytes(), true).unwrap();
        assert_eq!(ron, json);
    }

    #[test]
    fn error_has_line_and_column() {
        let ron = parse::<Unit>("(\n  name: \"Рук\",\n  hp: \"много\",\n)".as_bytes(), false)
            .unwrap_err();
        assert!(ron.starts_with("строка 3, колонка"), "{ron}");
        let json = parse::<Unit>(
            "{\n  \"name\": \"Рук\",\n  \"hp\": \"много\"\n}".as_bytes(),
            true,
        )
        .unwrap_err();
        assert!(json.starts_with("строка 3, колонка"), "{json}");
        assert!(!json.contains(" at line "), "{json}");
    }
}
