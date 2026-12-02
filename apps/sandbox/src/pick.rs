//! Выбор в сцене `orcs` (ИГ-05): наведённый орк — тонкий светлый контур, выбранный кликом
//! или касанием — жёлтый; клик по земле — крестик в точке и строка в логе.

use engine::log::info;
use engine::prelude::*;
use engine::render::Outline;

const HOVER: Outline = Outline {
    width: 1.5,
    color: [0.85, 0.9, 1.0, 1.0],
};
const SELECTED: Outline = Outline {
    width: 3.0,
    color: [1.0, 0.8, 0.1, 1.0],
};

#[derive(Default)]
pub(crate) struct Selection {
    selected: Option<Entity>,
    /// Последняя точка на земле — крестик рисуется, пока не выбрали другое.
    ground: Option<Vec3>,
}

pub(crate) fn show_pick(
    mut commands: Commands,
    mut picked: MessageReader<Picked>,
    mut hover: MessageReader<HoverChanged>,
    names: Query<&Name>,
    mut debug: ResMut<DebugDraw>,
    mut state: Local<Selection>,
) {
    let is_ground = |entity: Entity| names.get(entity).is_ok_and(|n| n.as_str() == "Земля");
    for change in hover.read() {
        if let Some(previous) = change.previous
            && Some(previous) != state.selected
            && let Ok(mut entity) = commands.get_entity(previous)
        {
            entity.remove::<Outline>();
        }
        if let Some(current) = change.current
            && Some(current) != state.selected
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
            state.ground = Some(hit.point);
            continue;
        }
        info!("Выбор: {:?} в точке {:.2}", hit.entity, hit.point);
        if let Some(previous) = state.selected.replace(hit.entity)
            && previous != hit.entity
            && let Ok(mut entity) = commands.get_entity(previous)
        {
            entity.remove::<Outline>();
        }
        commands.entity(hit.entity).insert(SELECTED);
    }
    if let Some(point) = state.ground {
        let color = Color::rgb(1.0, 0.8, 0.1);
        debug.line(point - Vec3::X * 0.6, point + Vec3::X * 0.6, color);
        debug.line(point - Vec3::Z * 0.6, point + Vec3::Z * 0.6, color);
    }
}
