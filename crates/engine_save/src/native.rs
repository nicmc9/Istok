//! Слоты файлами: `<папка>/<слот>.sav`. Запись — через `.tmp` и переименование.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::{SaveData, SaveTask, Saves, SlotInfo, decode, encode};

const EXTENSION: &str = "sav";

impl Saves {
    fn dir(&self) -> Result<&Path, String> {
        self.dir
            .as_deref()
            .ok_or_else(|| "папка сохранений недоступна".to_owned())
    }

    fn file(&self, slot: &str) -> Result<PathBuf, String> {
        Ok(self.dir()?.join(format!("{slot}.{EXTENSION}")))
    }

    pub(crate) fn backend_write(&self, slot: &str, version: u32, bytes: Vec<u8>) -> SaveTask<()> {
        SaveTask::ready(
            self.file(slot)
                .and_then(|path| write_atomic(&path, &encode(version, &bytes))),
        )
    }

    pub(crate) fn backend_read(&self, slot: &str) -> SaveTask<Option<SaveData>> {
        SaveTask::ready(self.file(slot).and_then(|path| read(&path)))
    }

    pub(crate) fn backend_list(&self) -> SaveTask<Vec<SlotInfo>> {
        SaveTask::ready(self.dir().and_then(list))
    }

    pub(crate) fn backend_delete(&self, slot: &str) -> SaveTask<()> {
        SaveTask::ready(
            self.file(slot)
                .and_then(|path| match fs::remove_file(&path) {
                    Ok(()) => Ok(()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(e) => Err(format!("{}: {e}", path.display())),
                }),
        )
    }
}

/// Новый файл рядом, сброс на диск, переименование поверх старого. Переименование в пределах
/// папки атомарно: читатель видит либо старый файл целиком, либо новый.
pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    let error = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(error)?;
    }
    let tmp = path.with_extension(format!("{EXTENSION}.tmp"));
    {
        let mut file = fs::File::create(&tmp).map_err(error)?;
        file.write_all(data).map_err(error)?;
        // Без этого после сбоя питания на месте файла могут оказаться нули
        file.sync_all().map_err(error)?;
    }
    fs::rename(&tmp, path).map_err(error)?;
    // Запись о переименовании в самой папке — тоже на диск (на Windows папку так не открыть)
    #[cfg(unix)]
    if let Some(dir) = path.parent()
        && let Ok(dir) = fs::File::open(dir)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

fn modified(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

fn read(path: &Path) -> Result<Option<SaveData>, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let meta = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let (version, payload) = decode(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Some(SaveData {
        version,
        bytes: payload.to_vec(),
        modified: modified(&meta),
    }))
}

fn list(dir: &Path) -> Result<Vec<SlotInfo>, String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    };
    let mut slots = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        // Оборванная запись (`.sav.tmp`) — не слот
        if path.extension().and_then(|e| e.to_str()) != Some(EXTENSION) {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        // Версия — из заголовка: первые 8 байт
        let version = fs::read(&path)
            .ok()
            .and_then(|b| decode(&b).ok().map(|(v, _)| v));
        let Some(version) = version else {
            continue; // чужой или испорченный файл
        };
        slots.push(SlotInfo {
            name: name.to_owned(),
            version,
            modified: modified(&meta),
            size: meta.len().saturating_sub(8),
        });
    }
    slots.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(slots)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        // Внутри target/: /tmp чистится, а тестам нужен свой угол
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-saves")
            .join(name);
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn take<T>(task: &SaveTask<T>) -> T {
        task.try_take().expect("готово сразу").expect("без ошибки")
    }

    #[test]
    fn write_read_list_delete() {
        let saves = Saves::at(temp_dir("basic"));
        assert_eq!(take(&saves.list()), Vec::new(), "папки ещё нет — пусто");
        assert_eq!(take(&saves.read("one")), None);
        take(&saves.write("one", 3, b"first".to_vec()));
        take(&saves.write("two", 4, b"second!".to_vec()));
        let one = take(&saves.read("one")).unwrap();
        assert_eq!((one.version, one.bytes.as_slice()), (3, &b"first"[..]));
        assert!(one.modified > 1_700_000_000, "дата записи");
        let list = take(&saves.list());
        let names: Vec<_> = list
            .iter()
            .map(|s| (s.name.as_str(), s.version, s.size))
            .collect();
        assert!(names.contains(&("one", 3, 5)) && names.contains(&("two", 4, 7)));
        take(&saves.write("one", 5, b"rewritten".to_vec()));
        assert_eq!(take(&saves.read("one")).unwrap().version, 5);
        take(&saves.delete("one"));
        take(&saves.delete("one")); // второй раз — не ошибка
        assert_eq!(take(&saves.read("one")), None);
        assert!(
            saves
                .write("../x", 1, Vec::new())
                .try_take()
                .unwrap()
                .is_err()
        );
    }

    /// Запись оборвалась посередине: остался недописанный `.tmp`, переименования не было.
    /// Старый слот цел, список его видит, следующая запись проходит.
    #[test]
    fn torn_write_keeps_old_slot() {
        let dir = temp_dir("torn");
        let saves = Saves::at(&dir);
        take(&saves.write("hero", 1, b"old and good".to_vec()));
        // Как будто write_atomic упал после части данных
        let full = encode(2, b"new data that never finished");
        fs::write(dir.join("hero.sav.tmp"), &full[..10]).unwrap();
        let hero = take(&saves.read("hero")).unwrap();
        assert_eq!(hero.bytes, b"old and good");
        assert_eq!(hero.version, 1);
        let list = take(&saves.list());
        assert_eq!(list.len(), 1, "недописанное — не слот: {list:?}");
        take(&saves.write("hero", 2, b"fresh".to_vec()));
        assert_eq!(take(&saves.read("hero")).unwrap().bytes, b"fresh");
        assert!(!dir.join("hero.sav.tmp").exists(), "временный файл заменён");
    }
}
