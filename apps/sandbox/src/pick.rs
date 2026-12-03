//! Выбор в сцене `orcs` (ИГ-05, ИГ-07): наведённый орк — тонкий светлый контур, выбранный
//! кликом, касанием или командой `select` — жёлтый контур и тёплый тинт; `hit` — вспышка
//! «получил удар». Клик по земле — крестик в точке и строка в логе.

use engine::log::info;
use engine::prelude::*;
use engine::render::{Highlight, Outline};

const HOVER: Outline = Outline {
    width: 1.5,
    color: [0.85, 0.9, 1.0, 1.0],
};
const SELECTED: Outline = Outline {
    width: 3.0,
    color: [1.0, 0.8, 0.1, 1.0],
};

const SELECTED_TINT: Highlight = Highlight {
    tint: [1.0, 0.85, 0.4, 0.3],
    glow: [1.0, 1.0, 1.0, 0.0],
    flash: [1.0, 1.0, 1.0, 0.0],
    flash_duration: 0.0,
    flash_left: 0.0,
};

/// Выбранный объект: у него жёлтый контур и тинт.
#[derive(Component)]
pub(crate) struct Selected;

#[derive(Default)]
pub(crate) struct Ground {
    /// Последняя точка на земле — крестик рисуется, пока не выбрали другое.
    point: Option<Vec3>,
}

pub(crate) fn show_pick(
    mut commands: Commands,
    mut picked: MessageReader<Picked>,
    mut hover: MessageReader<HoverChanged>,
    names: Query<&Name>,
    selected: Query<Entity, With<Selected>>,
    mut debug: ResMut<DebugDraw>,
    mut ground: Local<Ground>,
) {
    let is_ground = |entity: Entity| names.get(entity).is_ok_and(|n| n.as_str() == "Земля");
    let is_selected = |entity: Entity| selected.contains(entity);
    for change in hover.read() {
        if let Some(previous) = change.previous
            && !is_selected(previous)
            && let Ok(mut entity) = commands.get_entity(previous)
        {
            entity.remove::<Outline>();
        }
        if let Some(current) = change.current
            && !is_selected(current)
            && !is_ground(current)
        {
            commands.entity(current).insert(HOVER);
        }
    }
    for pick in picked.read() {
        let Some(hit) = pick.hit else {
            info!("Выбор: мимо");
            continue;
        };
        if is_ground(hit.entity) {
            info!("Выбор: земля в точке {:.2}", hit.point);
            ground.point = Some(hit.point);
            continue;
        }
        info!("Выбор: {:?} в точке {:.2}", hit.entity, hit.point);
        select(&mut commands, &selected, hit.entity);
    }
    if let Some(point) = ground.point {
        let color = Color::rgb(1.0, 0.8, 0.1);
        debug.line(point - Vec3::X * 0.6, point + Vec3::X * 0.6, color);
        debug.line(point - Vec3::Z * 0.6, point + Vec3::Z * 0.6, color);
    }
}

fn select(commands: &mut Commands, selected: &Query<Entity, With<Selected>>, entity: Entity) {
    for previous in selected {
        if previous != entity
            && let Ok(mut old) = commands.get_entity(previous)
        {
            old.remove::<(Selected, Outline, Highlight)>();
        }
    }
    commands
        .entity(entity)
        .insert((Selected, SELECTED, SELECTED_TINT));
}

/// `select [n]` — выбрать n-го орка (по умолчанию первого); `hit` — вспышка у выбранного.
pub(crate) fn console_commands() -> [ConsoleCommand; 2] {
    [
        ConsoleCommand::new(
            "select",
            "Выбрать n-го объекта, который можно выбрать (сцена orcs): select [n]",
            |world, args| {
                let index = match args.first() {
                    Some(n) => n
                        .parse::<usize>()
                        .map_err(|_| format!("«{n}» — не число"))?,
                    None => 0,
                };
                let mut candidates =
                    world.query_filtered::<(Entity, Option<&Name>), With<Pickable>>();
                // Модели и юниты, но не земля
                let mut all: Vec<Entity> = candidates
                    .iter(world)
                    .filter(|(_, name)| name.is_none_or(|n| n.as_str() != "Земля"))
                    .map(|(entity, _)| entity)
                    .collect();
                all.sort();
                let entity = *all
                    .get(index)
                    .ok_or_else(|| format!("выбирать нечего или n ≥ {}", all.len()))?;
                let mut selected = world.query_filtered::<Entity, With<Selected>>();
                let previous: Vec<Entity> = selected.iter(world).collect();
                for old in previous {
                    world
                        .entity_mut(old)
                        .remove::<(Selected, Outline, Highlight)>();
                }
                world
                    .entity_mut(entity)
                    .insert((Selected, SELECTED, SELECTED_TINT));
                Ok(format!("выбран {entity:?}"))
            },
        ),
        ConsoleCommand::new(
            "hit",
            "Вспышка «получил удар» у выбранного: hit [яркость] [секунды]",
            |world, args| {
                let number = |i: usize, default: f32| {
                    args.get(i).map_or(Ok(default), |v| {
                        v.parse::<f32>().map_err(|_| format!("«{v}» — не число"))
                    })
                };
                let (brightness, seconds) = (number(0, 4.0)?, number(1, 0.35)?);
                let mut selected = world.query_filtered::<&mut Highlight, With<Selected>>();
                let mut count = 0;
                for mut highlight in selected.iter_mut(world) {
                    highlight.flash([1.0, 0.25, 0.15], brightness, seconds);
                    count += 1;
                }
                if count == 0 {
                    return Err("никто не выбран (select или клик)".to_owned());
                }
                Ok(format!("вспышка у {count}"))
            },
        ),
    ]
}
