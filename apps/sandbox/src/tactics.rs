//! Сцена `tactics` (ИГ-16): проверка итерации 5 целиком, без правил игры.
//!
//! - Поле 10×8 клеток (наложения ИГ-06) и юниты-капсулы двух отрядов — в стиле «полосы» с
//!   обводкой (пакет `styles/saga.style.ron`, ИГ-02, ИГ-03).
//! - Камера `CameraRig` (ИГ-12) с границами поля.
//! - Выбор юнита лучом (ИГ-05) — контур и тинт (ИГ-07, `pick.rs`); вокруг выбранного —
//!   клетки на два шага, от него к клетке под курсором — линия пути; клик по клетке —
//!   юнит встаёт туда.
//! - Полосы здоровья над юнитами, панель действий и диалог — экраны `ui/*.screen.ron`
//!   (ИГ-09) на ключах строк ru/en (ИГ-10, `locale en`).
//! - «Атака» — клип выпада выбранного юнита; в его середине событие «hit» — искры удара
//!   (ИГ-08, ИГ-13), конец клипа — строка в логе (`ClipFinished`).
//! - `tactics save [слот]` / `tactics load [слот]` — положение юнитов в слот (ИГ-10).
//!
//! Юниты — капсулы, а не модели: сцена одна и та же на всех платформах, без локальных файлов.

use std::fmt::Write as _;

use engine::assets::formats::{AnimationClip, Curve, Keys, Material, Mesh};
use engine::camera::{CameraRig, RigBounds};
use engine::math::{IVec2, Plane, Vec2, Vec3};
use engine::prelude::*;
use engine::render::SurfaceStyle;
use engine::scene::{
    AnimationPlayer, ClipFinished, EffectOnEvent, OverlayShape, OverlayStyle, SurfaceOverlay,
};
use engine::ui::{Anchor, Edges, UiBar, UiClicked, UiWorldAnchor, Val};

use crate::pick::Selected;
use crate::scenes::SCENE;

/// Поле: клеток по X и по Z, сторона клетки.
const COLUMNS: i32 = 10;
const ROWS: i32 = 8;
const CELL: f32 = 1.0;
/// Сколько клеток вокруг выбранного подсвечивать.
const REACH: i32 = 2;
/// Формат слота положения: «юнит x z» по строке. Версия — у проекта (ИГ-10).
const SLOT_VERSION: u32 = 1;

pub(crate) fn active() -> bool {
    SCENE.get().as_ref() == "tactics"
}

/// Юнит на клетке. `id` — для слота сохранения.
#[derive(Component, Debug, Clone, Copy)]
pub(crate) struct Unit {
    pub id: u32,
    pub cell: IVec2,
}

/// Тело юнита: дочерняя капсула с проигрывателем — его клип двигает только тело.
#[derive(Component)]
pub(crate) struct Body;

#[derive(Component)]
pub(crate) struct ReachOverlay;

#[derive(Component)]
pub(crate) struct PathOverlay;

#[derive(Resource)]
pub(crate) struct Lunge(Handle<AnimationClip>);

/// Центр клетки в мире.
fn cell_center(cell: IVec2) -> Vec3 {
    #[allow(clippy::cast_precision_loss)]
    let (x, z) = (
        (cell.x as f32 - (COLUMNS - 1) as f32 * 0.5) * CELL,
        (cell.y as f32 - (ROWS - 1) as f32 * 0.5) * CELL,
    );
    Vec3::new(x, 0.0, z)
}

/// Клетка под точкой; `None` — вне поля.
#[allow(clippy::cast_precision_loss)] // клеток десяток
fn cell_at(point: Vec3) -> Option<IVec2> {
    #[allow(clippy::cast_possible_truncation)]
    let cell = IVec2::new(
        (point.x / CELL + (COLUMNS - 1) as f32 * 0.5).round() as i32,
        (point.z / CELL + (ROWS - 1) as f32 * 0.5).round() as i32,
    );
    (cell.x >= 0 && cell.x < COLUMNS && cell.y >= 0 && cell.y < ROWS).then_some(cell)
}

fn flat(point: Vec3) -> Vec2 {
    Vec2::new(point.x, point.z)
}

/// Поле, юниты, клип выпада. Камеру и свет ставит `scenes::setup`.
pub(crate) fn spawn(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<Material>,
    clips: &mut Assets<AnimationClip>,
    server: &AssetServer,
) -> (Vec3, f32) {
    // Земля — `Pickable` с именем «Земля»: клик по ней обрабатывает `pick.rs` (точка) и мы
    let ground = materials.add(Material {
        base_color: [0.42, 0.45, 0.36, 1.0],
        roughness: 0.9,
        ..Material::default()
    });
    commands.spawn((
        Mesh3d {
            mesh: meshes.add(Mesh::plane(16.0)),
            materials: vec![Some(ground)],
        },
        Transform::default(),
        Pickable::default(),
        Name::new("Земля"),
    ));

    // Сетка — тонкие рамки всех клеток
    let mut grid = SurfaceOverlay::default();
    for z in 0..ROWS {
        for x in 0..COLUMNS {
            grid.shapes.push(OverlayShape::cell(
                flat(cell_center(IVec2::new(x, z))),
                CELL * 0.96,
                OverlayStyle::fill([1.0, 1.0, 1.0, 0.03]).with_border([1.0, 1.0, 1.0, 0.25], 0.03),
            ));
        }
    }
    commands.spawn((grid, Transform::default()));
    commands.spawn((
        SurfaceOverlay::default(),
        Transform::default(),
        ReachOverlay,
    ));
    commands.spawn((SurfaceOverlay::default(), Transform::default(), PathOverlay));

    // Выпад: тело вперёд и назад за 0.6 с, удар — на вершине
    let lunge = clips.add(
        AnimationClip::new("lunge")
            .with_property(
                "Transform",
                "translation",
                Curve::Vec3(Keys::linear(
                    vec![0.0, 0.25, 0.6],
                    vec![
                        Vec3::Y * BODY_LIFT,
                        Vec3::new(0.0, BODY_LIFT, -0.45),
                        Vec3::Y * BODY_LIFT,
                    ],
                )),
            )
            .with_event(0.25, "hit"),
    );
    commands.insert_resource(Lunge(lunge));

    spawn_units(commands, meshes, materials, server);
    (Vec3::ZERO, 11.0)
}

/// Два отряда капсул: корень на клетке, тело — дочерняя капсула с проигрывателем.
fn spawn_units(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<Material>,
    server: &AssetServer,
) {
    let capsule = meshes.add(Mesh::capsule(0.28, 0.6, 20, 10));
    let teams = [
        materials.add(Material {
            base_color: [0.25, 0.45, 0.95, 1.0],
            roughness: 0.6,
            ..Material::default()
        }),
        materials.add(Material {
            base_color: [0.9, 0.3, 0.22, 1.0],
            roughness: 0.6,
            ..Material::default()
        }),
    ];
    let hit = server.load("fx/hit.particles.ron");
    let places = [
        (0, IVec2::new(1, 2)),
        (0, IVec2::new(2, 4)),
        (0, IVec2::new(1, 6)),
        (1, IVec2::new(7, 1)),
        (1, IVec2::new(8, 3)),
        (1, IVec2::new(7, 5)),
    ];
    for (id, (team, cell)) in (0u32..).zip(places) {
        // Отряды смотрят друг на друга: выпад — вдоль локального −Z
        let facing = if team == 0 { -90f32 } else { 90f32 };
        let root = commands
            .spawn((
                Unit { id, cell },
                Transform {
                    translation: cell_center(cell),
                    rotation: Quat::from_rotation_y(facing.to_radians()),
                    ..Transform::default()
                },
                Pickable::default(),
                Name::new(format!("юнит {id}")),
            ))
            .id();
        commands.spawn((
            Body,
            Mesh3d {
                mesh: capsule.clone(),
                materials: vec![Some(teams[team].clone())],
            },
            Transform::from_translation(Vec3::Y * BODY_LIFT),
            AnimationPlayer::default(),
            EffectOnEvent {
                event: "hit".to_owned(),
                effect: hit.clone(),
                bone: String::new(),
            },
            ChildOf(root),
        ));
        spawn_health_bar(
            commands,
            root,
            1.0 - f32::from(u8::try_from(id % 3).unwrap_or(0)) * 0.25,
        );
    }
}

/// Капсула стоит на земле: низ на `-0.6/2 - 0.28`.
const BODY_LIFT: f32 = 0.58;

fn spawn_health_bar(commands: &mut Commands, target: Entity, value: f32) {
    commands.spawn((
        UiNode {
            width: Val::Px(56.0),
            height: Val::Px(8.0),
            anchor: Anchor::Bottom,
            padding: Edges::all(1.5),
            ..UiNode::default()
        },
        UiPanel::color([0.05, 0.05, 0.06, 0.85]),
        UiBar {
            value,
            fill: [0.85, 0.2, 0.18, 1.0],
            vertical: false,
        },
        UiWorldAnchor {
            target,
            offset: Vec3::Y * 1.5,
        },
    ));
}

/// Камера: стиль полос с обводкой, вид сверху наискосок, точка взгляда — в пределах поля.
pub(crate) fn dress_camera(
    mut commands: Commands,
    server: Res<AssetServer>,
    mut cameras: Query<(Entity, &mut CameraRig), Added<CameraRig>>,
) {
    if !active() {
        return;
    }
    for (entity, mut rig) in &mut cameras {
        rig.pitch = -0.85;
        rig.yaw = 0.0;
        rig.min_distance = 5.0;
        rig.max_distance = 22.0;
        #[allow(clippy::cast_precision_loss)] // клеток десяток
        let half = Vec3::new(COLUMNS as f32 * 0.5, 0.0, ROWS as f32 * 0.5) * CELL;
        rig.bounds = Some(RigBounds {
            min: -half,
            max: half,
        });
        rig.snap();
        commands
            .entity(entity)
            .insert(SurfaceStyle(server.load("styles/saga.style.ron")));
    }
}

/// Клетки на `REACH` шагов вокруг выбранного и линия пути до клетки под курсором; клик по
/// клетке — юнит встаёт туда.
#[allow(clippy::too_many_arguments)] // система ECS: параметры — запрашиваемые данные
pub(crate) fn show_reach_and_path(
    input: Res<Input>,
    window: Res<Window>,
    picking: Picking,
    mut picked: MessageReader<Picked>,
    names: Query<&Name>,
    mut units: Query<(&mut Unit, &mut Transform), With<Selected>>,
    mut reach: Query<&mut SurfaceOverlay, (With<ReachOverlay>, Without<PathOverlay>)>,
    mut path: Query<&mut SurfaceOverlay, (With<PathOverlay>, Without<ReachOverlay>)>,
) {
    if !active() {
        return;
    }
    let (Ok(mut reach), Ok(mut path)) = (reach.single_mut(), path.single_mut()) else {
        return;
    };
    // Подсветку и линию пересобираем на месте: массивы те же (ИГ-06)
    reach.shapes.clear();
    path.shapes.clear();
    let Ok((mut unit, mut transform)) = units.single_mut() else {
        picked.clear();
        return;
    };
    // Клик по земле — встать на клетку
    for pick in picked.read() {
        let Some(hit) = pick.hit else {
            continue;
        };
        if names.get(hit.entity).is_ok_and(|n| n.as_str() == "Земля")
            && let Some(cell) = cell_at(hit.point)
        {
            unit.cell = cell;
            transform.translation = cell_center(cell);
        }
    }
    let style = OverlayStyle::fill([0.3, 0.75, 1.0, 0.28])
        .with_border([0.6, 0.9, 1.0, 0.8], 0.04)
        .with_pulse(0.8);
    for dz in -REACH..=REACH {
        for dx in -REACH..=REACH {
            let cell = unit.cell + IVec2::new(dx, dz);
            let inside = cell.x >= 0 && cell.x < COLUMNS && cell.y >= 0 && cell.y < ROWS;
            if inside && (dx, dz) != (0, 0) && dx.abs() + dz.abs() <= REACH {
                reach.shapes.push(OverlayShape::cell(
                    flat(cell_center(cell)),
                    CELL * 0.9,
                    style,
                ));
            }
        }
    }
    // Клетка под курсором — лучом на плоскость земли
    #[allow(clippy::cast_precision_loss)]
    let viewport = Vec2::new(window.size.width as f32, window.size.height as f32);
    let target = input
        .cursor()
        .filter(|_| input.pointer_free())
        .and_then(|pixel| picking.camera_ray(pixel, viewport))
        .and_then(|ray| {
            let ground = Plane::from_point_normal(Vec3::ZERO, Vec3::Y);
            ray.intersect_plane(&ground).map(|t| ray.at(t))
        })
        .and_then(cell_at);
    if let Some(target) = target.filter(|t| *t != unit.cell) {
        // Путь «сначала по X, потом по Z» — без правил, только показать линию
        let from = cell_center(unit.cell);
        let corner = cell_center(IVec2::new(target.x, unit.cell.y));
        let to = cell_center(target);
        let mut points = vec![flat(from)];
        if corner != from && corner != to {
            points.push(flat(corner));
        }
        points.push(flat(to));
        path.shapes.push(OverlayShape::path(
            points,
            0.14,
            OverlayStyle::fill([1.0, 0.85, 0.25, 0.85]).with_border([1.0, 1.0, 0.8, 1.0], 0.03),
        ));
        path.shapes.push(OverlayShape::cell(
            flat(to),
            CELL * 0.9,
            OverlayStyle::fill([1.0, 0.85, 0.25, 0.2]).with_border([1.0, 0.9, 0.4, 1.0], 0.06),
        ));
    }
}

/// «Атака» на панели — выпад выбранного юнита; конец клипа — в лог.
pub(crate) fn attack(
    mut clicked: MessageReader<UiClicked>,
    mut finished: MessageReader<ClipFinished>,
    lunge: Option<Res<Lunge>>,
    selected: Query<&Children, With<Selected>>,
    mut bodies: Query<&mut AnimationPlayer, With<Body>>,
) {
    let Some(lunge) = lunge else {
        return;
    };
    for click in clicked.read() {
        if !click.is("attack") {
            continue;
        }
        for children in &selected {
            for &child in children {
                if let Ok(mut player) = bodies.get_mut(child) {
                    let layer = player.layer_mut(0);
                    layer.looping = false;
                    layer.play(lunge.0.clone());
                }
            }
        }
    }
    for done in finished.read() {
        engine::log::info!("Тактика: удар закончился ({:?})", done.entity);
    }
}

/// `tactics save [слот]` / `tactics load [слот]` — положение юнитов в слот (ИГ-10).
pub(crate) fn console_command() -> ConsoleCommand {
    ConsoleCommand::new(
        "tactics",
        "Сцена tactics: положение юнитов в слот — save|load [слот]; attack — удар выбранного",
        |world, args| {
            let (action, slot) = match args {
                [action] => (action.as_str(), "tactics"),
                [action, slot] => (action.as_str(), slot.as_str()),
                _ => return Err("использование: tactics save|load [слот]".to_owned()),
            };
            if action == "attack" {
                return attack_command(world);
            }
            let saves = world.resource::<Saves>().clone();
            match action {
                "save" => {
                    let mut units = world.query::<&Unit>();
                    let text = units.iter(world).fold(String::new(), |mut text, u| {
                        let _ = writeln!(text, "{} {} {}", u.id, u.cell.x, u.cell.y);
                        text
                    });
                    let task = saves.write(slot, SLOT_VERSION, text.into_bytes());
                    world
                        .resource_mut::<PendingLoad>()
                        .0
                        .push(Pending::Write(slot.to_owned(), task));
                }
                "load" => {
                    let task = saves.read(slot);
                    world
                        .resource_mut::<PendingLoad>()
                        .0
                        .push(Pending::Read(slot.to_owned(), task));
                }
                other => return Err(format!("«{other}»: save или load")),
            }
            finish(world);
            Ok(String::new())
        },
    )
}

/// `tactics attack` — то же, что «Атака» на панели (для проверки без мыши).
fn attack_command(world: &mut World) -> Result<String, String> {
    let lunge = world
        .get_resource::<Lunge>()
        .map(|l| l.0.clone())
        .ok_or("не сцена tactics")?;
    let mut selected = world.query_filtered::<&Children, With<Selected>>();
    let bodies: Vec<Entity> = selected
        .iter(world)
        .flat_map(|children| children.iter().copied().collect::<Vec<_>>())
        .collect();
    let mut count = 0;
    for body in bodies {
        if let Some(mut player) = world.get_mut::<AnimationPlayer>(body) {
            let layer = player.layer_mut(0);
            layer.looping = false;
            layer.play(lunge.clone());
            count += 1;
        }
    }
    if count == 0 {
        return Err("никто не выбран: select <n> или клик".to_owned());
    }
    Ok("удар".to_owned())
}

enum Pending {
    Write(String, SaveTask<()>),
    Read(String, SaveTask<Option<engine::save::SaveData>>),
}

/// Слоты в работе: на Web IndexedDB отвечает через кадр.
#[derive(Resource, Default)]
pub(crate) struct PendingLoad(Vec<Pending>);

/// Готовые операции: запись — в лог, чтение — юниты на свои клетки.
pub(crate) fn finish(world: &mut World) {
    let pending = std::mem::take(&mut world.resource_mut::<PendingLoad>().0);
    let mut waiting = Vec::new();
    for item in pending {
        match item {
            Pending::Write(slot, task) => match task.try_take() {
                Some(result) => engine::log::info!("Тактика: слот «{slot}»: {result:?}"),
                None => waiting.push(Pending::Write(slot, task)),
            },
            Pending::Read(slot, task) => match task.try_take() {
                Some(Ok(Some(save))) if save.version == SLOT_VERSION => {
                    let text = String::from_utf8_lossy(&save.bytes).into_owned();
                    let mut units = world.query::<(&mut Unit, &mut Transform)>();
                    for line in text.lines() {
                        let numbers: Vec<i32> = line
                            .split_whitespace()
                            .filter_map(|n| n.parse().ok())
                            .collect();
                        let [id, x, z] = numbers[..] else {
                            continue;
                        };
                        for (mut unit, mut transform) in units.iter_mut(world) {
                            if i64::from(unit.id) == i64::from(id) {
                                unit.cell = IVec2::new(x, z);
                                transform.translation = cell_center(unit.cell);
                            }
                        }
                    }
                    engine::log::info!("Тактика: положение из слота «{slot}»");
                }
                Some(other) => engine::log::warn!("Тактика: слот «{slot}»: {other:?}"),
                None => waiting.push(Pending::Read(slot, task)),
            },
        }
    }
    world.resource_mut::<PendingLoad>().0.extend(waiting);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_and_points_round_trip() {
        for z in 0..ROWS {
            for x in 0..COLUMNS {
                let cell = IVec2::new(x, z);
                assert_eq!(
                    cell_at(cell_center(cell) + Vec3::new(0.3, 0.0, -0.3)),
                    Some(cell)
                );
            }
        }
        assert_eq!(cell_at(Vec3::new(100.0, 0.0, 0.0)), None);
    }
}
