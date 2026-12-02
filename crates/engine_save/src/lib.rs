//! Сохранения игры (ИГ-10, L-10): именованные слоты в папке данных пользователя.
//!
//! ```ignore
//! fn save(saves: Res<Saves>, mut pending: Local<Option<SaveTask<()>>>) {
//!     *pending = Some(saves.write("slot1", FORMAT_VERSION, bytes));
//! }
//! fn load(saves: Res<Saves>, ...) {
//!     let task = saves.read("slot1");
//!     // ... позже, в следующих кадрах:
//!     if let Some(Ok(Some(save))) = task.try_take() { migrate(save.version, save.bytes) }
//! }
//! ```
//!
//! - Что внутри — решает проект: движок хранит байты и номер версии формата. Миграция старых
//!   версий — тоже у проекта: [`SaveData::version`] говорит, какой был формат.
//! - Операции возвращают [`SaveTask`]: на desktop и телефонах ответ готов сразу, на Web
//!   (IndexedDB) — через кадр-другой. Код один и тот же.
//! - Запись атомарная: сначала `слот.sav.tmp`, сброс на диск, потом переименование поверх
//!   старого. Оборвалось посередине (выключили питание) — старый слот цел.
//! - Папка — `paths::data_dir(save.app)/saves` (macOS — `~/Library/Application Support`,
//!   Linux — `~/.local/share`, Windows — `%APPDATA%`, Android и iOS — внутри приложения).
//!   CVar `save.app` — имя папки игры; `save.dir` — своя папка целиком (тесты, переносная
//!   сборка).

use std::borrow::Cow;
use std::sync::{Arc, Mutex};

use engine_core::{App, CVar, CVarString, Plugin};
use engine_ecs::prelude::*;

#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(target_arch = "wasm32")]
mod web;

pub static SAVE_APP: CVar<CVarString> = CVar::new(
    "save.app",
    Cow::Borrowed("istok"),
    "Имя папки игры в папке данных пользователя (сохранения)",
);

pub static SAVE_DIR: CVar<CVarString> = CVar::new(
    "save.dir",
    Cow::Borrowed(""),
    "Своя папка сохранений целиком (пусто — папка данных пользователя / save.app / saves)",
);

/// Подключает сохранения: ресурс [`Saves`].
#[derive(Debug, Default)]
pub struct SavePlugin;

impl Plugin for SavePlugin {
    fn build(&self, app: &mut App) {
        app.register_cvar(&SAVE_APP).register_cvar(&SAVE_DIR);
        app.insert_resource(Saves::from_cvars());
    }
}

/// Содержимое слота.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveData {
    /// Версия формата, с которой записали. Старше текущей — проект мигрирует.
    pub version: u32,
    pub bytes: Vec<u8>,
    /// Когда записан: секунды Unix.
    pub modified: u64,
}

/// Слот в списке.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotInfo {
    pub name: String,
    pub version: u32,
    /// Секунды Unix.
    pub modified: u64,
    /// Байт данных (без заголовка).
    pub size: u64,
}

/// Результат операции: готов сразу (файлы) или позже (IndexedDB). Опрашивать каждый кадр.
#[derive(Debug)]
pub struct SaveTask<T> {
    slot: Arc<Mutex<Option<Result<T, String>>>>,
}

// [Rust] Не `derive`: тот потребовал бы `T: Clone`, а клонируется только общий указатель
impl<T> Clone for SaveTask<T> {
    fn clone(&self) -> Self {
        Self {
            slot: Arc::clone(&self.slot),
        }
    }
}

impl<T> SaveTask<T> {
    fn new() -> Self {
        Self {
            slot: Arc::new(Mutex::new(None)),
        }
    }

    fn ready(result: Result<T, String>) -> Self {
        let task = Self::new();
        task.finish(result);
        task
    }

    fn finish(&self, result: Result<T, String>) {
        if let Ok(mut slot) = self.slot.lock() {
            *slot = Some(result);
        }
    }

    /// Готово — забрать результат (второй раз — `None`).
    pub fn try_take(&self) -> Option<Result<T, String>> {
        self.slot.lock().ok().and_then(|mut slot| slot.take())
    }

    pub fn is_ready(&self) -> bool {
        self.slot.lock().is_ok_and(|slot| slot.is_some())
    }
}

/// Хранилище слотов.
#[derive(Resource, Debug, Clone)]
pub struct Saves {
    #[cfg(not(target_arch = "wasm32"))]
    dir: Option<std::path::PathBuf>,
    #[cfg(target_arch = "wasm32")]
    database: String,
}

impl Saves {
    /// Папка из CVar `save.dir` или папка данных пользователя для `save.app`.
    pub fn from_cvars() -> Self {
        let app = SAVE_APP.get().to_string();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let custom = SAVE_DIR.get().to_string();
            let dir = if custom.is_empty() {
                engine_platform::paths::data_dir(&app).map(|d| d.join("saves"))
            } else {
                Some(std::path::PathBuf::from(custom))
            };
            if dir.is_none() {
                tracing::warn!("Сохранения: папка данных пользователя недоступна");
            }
            Self { dir }
        }
        #[cfg(target_arch = "wasm32")]
        {
            Self { database: app }
        }
    }

    /// Слоты в своей папке (тесты, переносная сборка).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn at(dir: impl Into<std::path::PathBuf>) -> Self {
        Self {
            dir: Some(dir.into()),
        }
    }

    /// Папка слотов (на Web — `None`: там база IndexedDB с именем `save.app`).
    pub fn location(&self) -> Option<String> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.dir.as_ref().map(|d| d.display().to_string())
        }
        #[cfg(target_arch = "wasm32")]
        {
            Some(format!("IndexedDB «{}»", self.database))
        }
    }

    /// Записать слот: `version` — версия формата данных проекта.
    pub fn write(&self, slot: &str, version: u32, bytes: Vec<u8>) -> SaveTask<()> {
        if let Err(error) = check_name(slot) {
            return SaveTask::ready(Err(error));
        }
        self.backend_write(slot, version, bytes)
    }

    /// Прочитать слот; нет такого — `Ok(None)`.
    pub fn read(&self, slot: &str) -> SaveTask<Option<SaveData>> {
        if let Err(error) = check_name(slot) {
            return SaveTask::ready(Err(error));
        }
        self.backend_read(slot)
    }

    /// Все слоты, свежие первыми.
    pub fn list(&self) -> SaveTask<Vec<SlotInfo>> {
        self.backend_list()
    }

    /// Удалить слот; не было — не ошибка.
    pub fn delete(&self, slot: &str) -> SaveTask<()> {
        if let Err(error) = check_name(slot) {
            return SaveTask::ready(Err(error));
        }
        self.backend_delete(slot)
    }
}

/// Имя слота — без путей и точек: буквы, цифры, `_`, `-`.
fn check_name(slot: &str) -> Result<(), String> {
    let ok = !slot.is_empty()
        && slot.len() <= 64
        && slot
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "имя слота «{slot}»: только буквы, цифры, _ и -, до 64 байт"
        ))
    }
}

/// Заголовок файла слота: метка и версия формата проекта.
const MAGIC: &[u8; 4] = b"ISAV";

fn encode(version: u32, bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 8);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(bytes);
    out
}

fn decode(file: &[u8]) -> Result<(u32, &[u8]), String> {
    if file.len() < 8 || &file[..4] != MAGIC {
        return Err("не файл сохранения (нет заголовка ISAV)".to_owned());
    }
    let version = u32::from_le_bytes([file[4], file[5], file[6], file[7]]);
    Ok((version, &file[8..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_header() {
        assert!(check_name("slot_1").is_ok());
        assert!(check_name("сага-2").is_ok());
        assert!(check_name("../etc").is_err());
        assert!(check_name("a.b").is_err());
        assert!(check_name("").is_err());
        let file = encode(7, b"data");
        assert_eq!(decode(&file).unwrap(), (7, &b"data"[..]));
        assert!(decode(b"junk").is_err());
    }
}
