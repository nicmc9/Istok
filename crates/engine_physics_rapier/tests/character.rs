//! Контроллер персонажа (Б-18): ходьба, стены, ступени, склоны, падение, прыжок, толчок тел.

mod common;

use common::Sim;
use engine_ecs::prelude::*;
use engine_math::{Quat, Vec3};
use engine_physics::{CharacterController, CharacterState, Collider, RigidBody};
use engine_scene::Transform;

/// Капсула ростом 1.8 м, ноги в начале координат.
fn character(sim: &mut Sim, at: Vec3, controller: CharacterController) -> Entity {
    sim.world()
        .spawn((
            Collider::capsule(0.6, 0.3).with_offset(Vec3::Y * 0.9),
            Transform::from_translation(at),
            controller,
        ))
        .id()
}

fn wall(sim: &mut Sim, center: Vec3, half: Vec3) -> Entity {
    sim.world()
        .spawn((
            RigidBody::Fixed,
            Collider::cuboid(half),
            Transform::from_translation(center),
        ))
        .id()
}

fn walk(sim: &mut Sim, entity: Entity, velocity: Vec3) {
    sim.world()
        .get_mut::<CharacterController>(entity)
        .unwrap()
        .velocity = velocity;
}

fn state(sim: &mut Sim, entity: Entity) -> CharacterState {
    *sim.world().get::<CharacterState>(entity).unwrap()
}

#[test]
fn character_is_kinematic_body() {
    let mut sim = Sim::new();
    sim.ground();
    let hero = character(&mut sim, Vec3::ZERO, CharacterController::default());
    sim.run(0.05);
    assert_eq!(
        *sim.world().get::<RigidBody>(hero).unwrap(),
        RigidBody::Kinematic,
        "контроллер сам ставит кинематическое тело"
    );
}

#[test]
fn falls_to_ground_and_walks() {
    let mut sim = Sim::new();
    sim.ground();
    let hero = character(
        &mut sim,
        Vec3::new(0.0, 2.0, 0.0),
        CharacterController::default(),
    );
    sim.run(0.2);
    assert!(!state(&mut sim, hero).grounded, "в воздухе");
    assert!(state(&mut sim, hero).vertical_speed < -1.0, "падает");
    sim.run(1.5);
    let landed = sim.position(hero);
    assert!(landed.y.abs() < 0.03, "стоит на земле: {landed}");
    assert!(state(&mut sim, hero).grounded);
    assert!(state(&mut sim, hero).vertical_speed.abs() < 1e-3);

    walk(&mut sim, hero, Vec3::new(2.0, 0.0, 0.0));
    sim.run(1.0);
    let p = sim.position(hero);
    assert!((p.x - 2.0).abs() < 0.1, "2 м/с за секунду: {p}");
    assert!(p.y.abs() < 0.03, "не проваливается и не подпрыгивает: {p}");
    assert!((state(&mut sim, hero).velocity.x - 2.0).abs() < 0.05);
}

#[test]
fn wall_stops_and_slides() {
    let mut sim = Sim::new();
    sim.ground();
    // Стена поперёк X на x = 1
    wall(&mut sim, Vec3::new(1.2, 1.0, 0.0), Vec3::new(0.2, 1.0, 5.0));
    let hero = character(&mut sim, Vec3::ZERO, CharacterController::default());
    sim.run(0.1);
    // По диагонали в стену: вдоль X упирается, вдоль Z скользит
    walk(&mut sim, hero, Vec3::new(2.0, 0.0, 2.0));
    sim.run(1.0);
    let p = sim.position(hero);
    assert!(p.x < 1.0 - 0.29 && p.x > 0.6, "упёрся в стену: {p}");
    assert!(p.z > 1.5, "скользит вдоль стены: {p}");
}

#[test]
fn steps_up_low_step_only() {
    let mut sim = Sim::new();
    sim.ground();
    // Ступень 20 см впереди по X
    wall(&mut sim, Vec3::new(3.0, 0.1, 0.0), Vec3::new(1.5, 0.1, 2.0));
    let stepper = character(
        &mut sim,
        Vec3::new(0.0, 0.0, -1.0),
        CharacterController {
            step_height: 0.3,
            ..CharacterController::default()
        },
    );
    let short = character(
        &mut sim,
        Vec3::new(0.0, 0.0, 1.0),
        CharacterController {
            step_height: 0.1,
            ..CharacterController::default()
        },
    );
    sim.run(0.1);
    walk(&mut sim, stepper, Vec3::X * 2.0);
    walk(&mut sim, short, Vec3::X * 2.0);
    sim.run(2.0);
    let up = sim.position(stepper);
    assert!(
        up.x > 2.5 && (up.y - 0.2).abs() < 0.05,
        "зашёл на ступень: {up}"
    );
    let blocked = sim.position(short);
    assert!(
        blocked.x < 1.5 && blocked.y < 0.05,
        "ступень выше шага: {blocked}"
    );
}

#[test]
fn steep_slope_is_not_climbed() {
    let mut sim = Sim::new();
    sim.ground();
    // Плоскости под 30° и 60°: наклон вокруг Z, подъём вдоль +X
    for (z, angle) in [(-2.0_f32, 30.0_f32), (2.0, 60.0)] {
        sim.world().spawn((
            RigidBody::Fixed,
            Collider::cuboid(Vec3::new(3.0, 0.05, 1.0)),
            Transform {
                rotation: Quat::from_rotation_z(angle.to_radians()),
                ..Transform::from_xyz(4.0, 0.0, z)
            },
        ));
    }
    let gentle = character(
        &mut sim,
        Vec3::new(0.0, 0.0, -2.0),
        CharacterController::default(),
    );
    let steep = character(
        &mut sim,
        Vec3::new(0.0, 0.0, 2.0),
        CharacterController::default(),
    );
    sim.run(0.1);
    walk(&mut sim, gentle, Vec3::X * 2.0);
    walk(&mut sim, steep, Vec3::X * 2.0);
    sim.run(4.0);
    assert!(
        sim.position(gentle).y > 0.5,
        "пологий склон — вверх: {}",
        sim.position(gentle)
    );
    assert!(
        sim.position(steep).y < 0.3,
        "крутой склон — нет: {}",
        sim.position(steep)
    );
}

#[test]
fn jump_rises_and_lands() {
    let mut sim = Sim::new();
    sim.ground();
    let hero = character(&mut sim, Vec3::ZERO, CharacterController::default());
    sim.run(0.1);
    sim.world()
        .get_mut::<CharacterController>(hero)
        .unwrap()
        .jump(5.0);
    sim.run(0.25);
    let air = sim.position(hero).y;
    assert!(air > 0.6, "взлетел: {air}");
    assert!(!state(&mut sim, hero).grounded);
    sim.run(1.5);
    assert!(sim.position(hero).y.abs() < 0.03, "приземлился");
    assert!(state(&mut sim, hero).grounded);
}

#[test]
fn ceiling_stops_jump() {
    let mut sim = Sim::new();
    sim.ground();
    wall(&mut sim, Vec3::new(0.0, 2.3, 0.0), Vec3::new(2.0, 0.1, 2.0));
    let hero = character(&mut sim, Vec3::ZERO, CharacterController::default());
    sim.run(0.1);
    sim.world()
        .get_mut::<CharacterController>(hero)
        .unwrap()
        .jump(8.0);
    sim.run(0.1);
    assert!(sim.position(hero).y < 0.45, "голова под потолком");
    assert!(
        state(&mut sim, hero).vertical_speed <= 0.0,
        "о потолок скорость вверх гаснет: {}",
        state(&mut sim, hero).vertical_speed
    );
}

#[test]
fn translate_adds_one_shot_motion() {
    let mut sim = Sim::new();
    sim.ground();
    let hero = character(&mut sim, Vec3::ZERO, CharacterController::default());
    sim.run(0.1);
    // Как root motion: сдвиг на шаг, без скорости
    sim.world()
        .get_mut::<CharacterController>(hero)
        .unwrap()
        .translate(Vec3::new(0.0, 0.0, 0.3));
    sim.run(0.5);
    let p = sim.position(hero);
    assert!((p.z - 0.3).abs() < 0.01, "сдвинут один раз: {p}");
}

#[test]
fn pushes_dynamic_box() {
    let mut sim = Sim::new();
    sim.ground();
    let crate_ = sim
        .world()
        .spawn((
            RigidBody::Dynamic,
            Collider::cuboid(Vec3::splat(0.3)),
            Transform::from_xyz(1.5, 0.3, 0.0),
        ))
        .id();
    let hero = character(&mut sim, Vec3::ZERO, CharacterController::default());
    sim.run(0.2);
    walk(&mut sim, hero, Vec3::X * 2.0);
    sim.run(2.0);
    assert!(
        sim.position(crate_).x > 2.5,
        "ящик толкнули: {}",
        sim.position(crate_)
    );
}

#[test]
fn flying_without_gravity() {
    let mut sim = Sim::new();
    sim.ground();
    let hero = character(
        &mut sim,
        Vec3::new(0.0, 2.0, 0.0),
        CharacterController {
            gravity: false,
            snap_to_ground: 0.0,
            ..CharacterController::default()
        },
    );
    sim.run(1.0);
    assert!(
        (sim.position(hero).y - 2.0).abs() < 1e-3,
        "висит: {}",
        sim.position(hero)
    );
    walk(&mut sim, hero, Vec3::Y);
    sim.run(1.0);
    assert!(
        (sim.position(hero).y - 3.0).abs() < 0.05,
        "поднимается скоростью"
    );
}
