//! Кадры режиссёра в консоли (ИГ-18): запомнить ракурс, снять, сравнить.
//!
//! - `shot.add <имя> [ширина высота]` — ракурс главной камеры становится кадром (с тем же
//!   именем — переписывается). Кадр — компонент `Shot`, он сохраняется в сцену командой `save`.
//! - `shot <имя> [файл.png]` — снять кадр без окна и интерфейса (по умолчанию
//!   `shots/<имя>.png`). Ответ приходит через пару кадров: строка в консоли и в логе.
//! - `shots` — список кадров. `shot.diff <a.png> <b.png> [разница.png]` — сравнить снимки.

use engine_console::{Console, ConsoleCommand, LineKind};
use engine_ecs::prelude::*;
use engine_render::ScreenshotReceiver;

/// Снимки, которые ждут кадра рендера: файл и ожидание.
#[derive(Resource, Default)]
pub(crate) struct PendingShots(Vec<(String, String, ScreenshotReceiver)>);

pub(crate) fn commands() -> Vec<ConsoleCommand> {
    vec![
        ConsoleCommand::new(
            "shots",
            "Кадры режиссёра сцены",
            |world, _| {
                let shots = engine_render::shots(world);
                if shots.is_empty() {
                    return Ok("Кадров нет. Запомнить ракурс камеры: shot.add <имя>".to_owned());
                }
                Ok(shots
                    .into_iter()
                    .map(|(name, _)| name)
                    .collect::<Vec<_>>()
                    .join(", "))
            },
        ),
        ConsoleCommand::new(
            "shot.add",
            "Запомнить ракурс главной камеры как кадр режиссёра",
            add,
        )
        .with_usage("shot.add <имя> [ширина высота]"),
        ConsoleCommand::new(
            "shot",
            "Снять кадр режиссёра в PNG без окна и интерфейса",
            take,
        )
        .with_usage("shot <имя> [файл.png]"),
        ConsoleCommand::new("shot.diff", "Сравнить два снимка PNG", diff)
            .with_usage("shot.diff <a.png> <b.png> [разница.png]"),
    ]
}

fn add(world: &mut World, args: &[String]) -> Result<String, String> {
    let name = args
        .first()
        .ok_or("нужно имя: shot.add <имя> [ширина высота]")?;
    let size = |index: usize, default: u32| -> Result<u32, String> {
        args.get(index).map_or(Ok(default), |text| {
            text.parse()
                .map_err(|_| format!("«{text}» — не размер в пикселях"))
        })
    };
    let (width, height) = (size(1, 1280)?, size(2, 720)?);
    engine_render::add_shot_from_camera(world, name, width, height)?;
    Ok(format!("Кадр «{name}» — ракурс камеры, {width}×{height}"))
}

fn take(world: &mut World, args: &[String]) -> Result<String, String> {
    let name = args.first().ok_or("нужно имя: shot <имя> [файл.png]")?;
    let path = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| format!("shots/{name}.png"));
    let receiver = engine_render::request_shot(world, name)?;
    world
        .resource_mut::<PendingShots>()
        .0
        .push((name.clone(), path.clone(), receiver));
    Ok(format!("Снимаю «{name}» → {path}"))
}

fn diff(_world: &mut World, args: &[String]) -> Result<String, String> {
    let [a, b, ..] = args else {
        return Err("нужно два файла: shot.diff <a.png> <b.png> [разница.png]".to_owned());
    };
    let report = diff_files(a, b, args.get(2).map(String::as_str), 8)?;
    Ok(report)
}

/// Сравнить два PNG, картинку разницы — в `out` (если задан). Текст отчёта для человека.
pub fn diff_files(a: &str, b: &str, out: Option<&str>, tolerance: u8) -> Result<String, String> {
    let diff = engine_render::diff_images(
        &engine_render::load_png(a)?,
        &engine_render::load_png(b)?,
        tolerance,
    )?;
    if let Some(out) = out {
        save(&diff.image, out)?;
    }
    Ok(format!(
        "Отличается {} из {} пикселей ({:.2}%), наибольшее отличие канала {}{}",
        diff.different,
        diff.total,
        diff.share() * 100.0,
        diff.max_delta,
        out.map(|out| format!("; разница — {out}"))
            .unwrap_or_default()
    ))
}

/// Сохранить PNG, создав папку.
pub fn save(shot: &engine_render::Screenshot, path: &str) -> Result<(), String> {
    if let Some(parent) = std::path::Path::new(path).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    engine_render::save_png(shot, path)
}

/// Готовые снимки — в файл; итог — в консоль и лог.
pub(crate) fn finish_shots(world: &mut World) {
    let pending = std::mem::take(&mut world.resource_mut::<PendingShots>().0);
    let mut still = Vec::new();
    for (name, path, receiver) in pending {
        let Some(result) = receiver.try_get() else {
            still.push((name, path, receiver));
            continue;
        };
        let (kind, text) = match result.and_then(|shot| save(&shot, &path)) {
            Ok(()) => (LineKind::Output, format!("Кадр «{name}» снят: {path}")),
            Err(error) => (LineKind::Error, format!("Кадр «{name}» не снят: {error}")),
        };
        tracing::info!("{text}");
        if let Some(mut console) = world.get_resource_mut::<Console>() {
            console.print(kind, text);
        }
    }
    world.resource_mut::<PendingShots>().0 = still;
}
