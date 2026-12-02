//! Команды консоли `save` и `load`: сцена в файл `assets/scenes/<имя>.scene` и обратно.
//!
//! Только desktop: на мобильных и Web папки ресурсов не записать. Загрузка сцены из файла на
//! любой платформе — через `--cvar sandbox.scene=scenes/<имя>.scene` (сервер ресурсов).

use engine::prelude::*;

// [Rust] Модуль целиком под условием компиляции: на других платформах его нет вовсе —
// ни функций, ни импортов (иначе компилятор предупредит о неиспользуемом)
#[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
mod files {
    use engine::prelude::*;
    use engine::serialize::{load_scene, save_scene, scene_entities};

    /// Файл сцены по имени из консоли.
    fn path(args: &[String]) -> Result<String, String> {
        let name = match args {
            [] => "quick",
            [name] => name.as_str(),
            _ => return Err("использование: save|load [имя]".to_owned()),
        };
        if name.contains(['/', '\\', '.']) {
            return Err("имя без пути и расширения: save demo".to_owned());
        }
        Ok(format!(
            "{}/scenes/{name}.scene",
            engine::assets::ASSETS_ROOT.get()
        ))
    }

    pub fn save(world: &mut World, args: &[String]) -> CommandResult {
        let path = path(args)?;
        let count = scene_entities(world).len();
        let text = save_scene(world).map_err(|e| e.to_string())?;
        if let Some(dir) = std::path::Path::new(&path).parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{path}: {e}"))?;
        }
        std::fs::write(&path, &text).map_err(|e| format!("{path}: {e}"))?;
        Ok(format!("сохранено {count} сущностей → {path}"))
    }

    pub fn load(world: &mut World, args: &[String]) -> CommandResult {
        let path = path(args)?;
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
        // Сначала проверяем, что файл читается, — и только потом заменяем текущую сцену
        let old = scene_entities(world);
        let created = load_scene(world, &text).map_err(|e| e.to_string())?;
        for entity in old {
            // Потомки уже удалены вместе с родителем
            if world.get_entity(entity).is_ok() {
                world.despawn(entity);
            }
        }
        Ok(format!("загружено {} сущностей ← {path}", created.len()))
    }
}

#[cfg(any(target_arch = "wasm32", target_os = "android", target_os = "ios"))]
mod files {
    use engine::prelude::*;

    pub fn save(_: &mut World, _: &[String]) -> CommandResult {
        Err("сохранение в файл — только на desktop".to_owned())
    }

    pub fn load(_: &mut World, _: &[String]) -> CommandResult {
        Err("на этой платформе: --cvar sandbox.scene=scenes/<имя>.scene".to_owned())
    }
}

/// Версия формата слота sandbox: текст сцены. Поменяется формат — растёт номер, а чтение
/// старых номеров мигрирует (у проекта, не у движка).
const SLOT_VERSION: u32 = 1;

/// Операции со слотами в работе: на Web IndexedDB отвечает не сразу.
#[derive(Resource, Default)]
pub(crate) struct PendingSlots(Vec<Pending>);

enum Pending {
    Done(String, SaveTask<()>),
    Read(String, SaveTask<Option<engine::save::SaveData>>),
    List(SaveTask<Vec<engine::save::SlotInfo>>),
}

fn slot_command(world: &mut World, args: &[String]) -> CommandResult {
    let (action, name) = match args {
        [action] => (action.as_str(), "quick"),
        [action, name] => (action.as_str(), name.as_str()),
        _ => return Err("использование: slot save|load|delete [имя]".to_owned()),
    };
    let saves = world.resource::<Saves>().clone();
    let pending = match action {
        "save" => {
            let text = engine::serialize::save_scene(world).map_err(|e| e.to_string())?;
            Pending::Done(
                format!("сохранено в слот «{name}»"),
                saves.write(name, SLOT_VERSION, text.into_bytes()),
            )
        }
        "load" => Pending::Read(name.to_owned(), saves.read(name)),
        "delete" => Pending::Done(format!("слот «{name}» удалён"), saves.delete(name)),
        other => return Err(format!("«{other}»: save, load или delete")),
    };
    world.resource_mut::<PendingSlots>().0.push(pending);
    Ok(answer(world))
}

/// Ответ команды: готово сразу (файлы) — результат, иначе (IndexedDB) — «ждём».
fn answer(world: &mut World) -> String {
    let lines = take_finished(world);
    if lines.is_empty() {
        "запрос отправлен, ответ — в логе".to_owned()
    } else {
        lines.join("\n")
    }
}

// Сигнатура команды консоли: ошибок у списка нет, но тип общий
#[allow(clippy::unnecessary_wraps)]
fn slots_command(world: &mut World, _: &[String]) -> CommandResult {
    let task = world.resource::<Saves>().list();
    world
        .resource_mut::<PendingSlots>()
        .0
        .push(Pending::List(task));
    let folder = world
        .resource::<Saves>()
        .location()
        .unwrap_or_else(|| "—".to_owned());
    Ok(format!("папка: {folder}\n{}", answer(world)))
}

/// Система: готовые операции — в лог (на Web ответ приходит через кадр-другой).
pub(crate) fn finish_slots(world: &mut World) {
    for line in take_finished(world) {
        engine::log::info!("Слоты: {line}");
    }
}

/// Готовые операции: строки результата; прочитанный слот — сцена.
fn take_finished(world: &mut World) -> Vec<String> {
    let mut lines = Vec::new();
    let pending = std::mem::take(&mut world.resource_mut::<PendingSlots>().0);
    let mut waiting = Vec::new();
    for item in pending {
        match item {
            Pending::Done(message, task) => match task.try_take() {
                Some(Ok(())) => lines.push(message),
                Some(Err(error)) => lines.push(format!("ошибка: {error}")),
                None => waiting.push(Pending::Done(message, task)),
            },
            Pending::Read(name, task) => match task.try_take() {
                Some(Ok(Some(save))) => lines.push(load_slot(world, &name, &save)),
                Some(Ok(None)) => lines.push(format!("слота «{name}» нет")),
                Some(Err(error)) => lines.push(format!("ошибка: {error}")),
                None => waiting.push(Pending::Read(name, task)),
            },
            Pending::List(task) => match task.try_take() {
                Some(Ok(slots)) if slots.is_empty() => lines.push("слотов нет".to_owned()),
                Some(Ok(slots)) => {
                    for slot in slots {
                        lines.push(format!(
                            "«{}» — версия {}, {} байт, записан {} (Unix)",
                            slot.name, slot.version, slot.size, slot.modified
                        ));
                    }
                }
                Some(Err(error)) => lines.push(format!("ошибка: {error}")),
                None => waiting.push(Pending::List(task)),
            },
        }
    }
    world.resource_mut::<PendingSlots>().0.extend(waiting);
    lines
}

fn load_slot(world: &mut World, name: &str, save: &engine::save::SaveData) -> String {
    // Миграция — здесь: старые версии формата переводятся в текущую
    if save.version != SLOT_VERSION {
        return format!("«{name}» версии {}, умею {SLOT_VERSION}", save.version);
    }
    let Ok(text) = std::str::from_utf8(&save.bytes) else {
        return format!("«{name}» — не текст");
    };
    let old = engine::serialize::scene_entities(world);
    match engine::serialize::load_scene(world, text) {
        Ok(created) => {
            for entity in old {
                if world.get_entity(entity).is_ok() {
                    world.despawn(entity);
                }
            }
            format!("загружено {} сущностей из «{name}»", created.len())
        }
        Err(error) => format!("«{name}»: {error}"),
    }
}

pub fn console_commands() -> [ConsoleCommand; 4] {
    [
        ConsoleCommand::new(
            "slot",
            "Слот сохранения в папке данных пользователя (ИГ-10): записать сцену, загрузить, удалить",
            slot_command,
        )
        .with_usage("slot save|load|delete [имя]"),
        ConsoleCommand::new("slots", "Список слотов: версия, размер, дата", slots_command),
        ConsoleCommand::new(
            "save",
            "Сохранить сцену в assets/scenes/<имя>.scene",
            files::save,
        )
        .with_usage("save [имя]"),
        ConsoleCommand::new("load", "Заменить сцену на сохранённую", files::load)
            .with_usage("load [имя]"),
    ]
}
