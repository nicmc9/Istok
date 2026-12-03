//! Команды консоли сервисов платформы (ИГ-15). Без Steam — пустой бэкенд (всё в памяти).
//! - `services` — бэкенд, язык платформы, оверлей;
//! - `achievement <id> [clear]` — открыть (закрыть) достижение;
//! - `stat <имя> [значение | +n]` — статистика;
//! - `cloud list | read <имя> | write <имя> <текст> | delete <имя>` — облачный слот.
//!
//! С тестовым App ID Steam: `cargo run -p sandbox --features steam -- --cvar steam.app_id=480`,
//! затем `achievement ACH_WIN_ONE_GAME` (достижение Spacewar).

use engine::prelude::*;

fn services(world: &mut World) -> engine::ecs::prelude::bevy_ecs::world::Mut<'_, Services> {
    world.resource_mut::<Services>()
}

pub fn console_commands() -> [ConsoleCommand; 4] {
    [
        ConsoleCommand::new(
            "services",
            "Сервисы платформы: бэкенд, язык, оверлей",
            |world, _| {
                let s = services(world);
                Ok(format!(
                    "бэкенд: {}, язык платформы: {}, оверлей: {}",
                    s.backend_name(),
                    s.language().unwrap_or_else(|| "—".to_owned()),
                    if s.overlay_active() {
                        "открыт"
                    } else {
                        "закрыт"
                    }
                ))
            },
        ),
        ConsoleCommand::new(
            "achievement",
            "Открыть достижение: achievement <id> [clear]",
            |world, args| {
                let [id, rest @ ..] = args else {
                    return Err("использование: achievement <id> [clear]".to_owned());
                };
                let mut s = services(world);
                let ok = if rest.first().is_some_and(|a| a == "clear") {
                    s.clear(id)
                } else {
                    s.unlock(id)
                };
                if !ok {
                    return Err(format!("«{id}»: платформа отказала (см. лог)"));
                }
                Ok(format!("«{id}»: {:?}", s.achieved(id)))
            },
        ),
        ConsoleCommand::new(
            "stat",
            "Статистика: stat <имя> [значение | +n]",
            |world, args| {
                let [name, rest @ ..] = args else {
                    return Err("использование: stat <имя> [значение | +n]".to_owned());
                };
                let mut s = services(world);
                if let Some(value) = rest.first() {
                    let ok = if let Some(delta) = value.strip_prefix('+') {
                        let delta = delta.parse().map_err(|_| format!("«{value}» — не число"))?;
                        s.add_stat(name, delta)
                    } else {
                        let value = value.parse().map_err(|_| format!("«{value}» — не число"))?;
                        s.set_stat(name, value)
                    };
                    if !ok {
                        return Err(format!("«{name}»: платформа отказала (см. лог)"));
                    }
                }
                Ok(format!("«{name}» = {:?}", s.stat(name)))
            },
        ),
        ConsoleCommand::new(
            "cloud",
            "Облачный слот: cloud list | read <имя> | write <имя> <текст> | delete <имя>",
            |world, args| {
                let mut s = services(world);
                match args {
                    [action] if action == "list" => Ok(format!("{:?}", s.cloud_list())),
                    [action, name] if action == "read" => Ok(s.cloud_read(name).map_or_else(
                        || format!("«{name}» нет"),
                        |b: Vec<u8>| String::from_utf8_lossy(&b).into_owned(),
                    )),
                    [action, name, text @ ..] if action == "write" => {
                        if s.cloud_write(name, text.join(" ").as_bytes()) {
                            Ok(format!("«{name}» записан"))
                        } else {
                            Err(format!("«{name}»: не записан (см. лог)"))
                        }
                    }
                    [action, name] if action == "delete" => {
                        s.cloud_delete(name);
                        Ok(format!("«{name}» удалён"))
                    }
                    _ => Err("использование: cloud list | read <имя> | write <имя> <текст> | delete <имя>".to_owned()),
                }
            },
        ),
    ]
}
