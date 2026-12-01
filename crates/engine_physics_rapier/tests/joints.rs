//! Суставы (Б-18): шарнир, петля с пределами и мотором, ползун, верёвка, пружина, сцепка;
//! порядок появления тел и пересоздание тела.

mod common;

use std::f32::consts::FRAC_PI_2;

use common::Sim;
use engine_ecs::prelude::*;
use engine_math::{Quat, Vec3};
use engine_physics::{Collider, Joint, RigidBody, Velocity};
use engine_scene::Transform;

fn anchor(sim: &mut Sim, at: Vec3) -> Entity {
    sim.world()
        .spawn((
            RigidBody::Fixed,
            Collider::ball(0.05),
            Transform::from_translation(at),
        ))
        .id()
}

fn weight(sim: &mut Sim, at: Vec3) -> Entity {
    sim.world()
        .spawn((
            RigidBody::Dynamic,
            Collider::ball(0.2),
            Transform::from_translation(at),
        ))
        .id()
}

fn rotation(sim: &mut Sim, entity: Entity) -> Quat {
    sim.world().get::<Transform>(entity).unwrap().rotation
}

#[test]
fn ball_joint_holds_pendulum() {
    let mut sim = Sim::new();
    let top = anchor(&mut sim, Vec3::new(0.0, 5.0, 0.0));
    // Груз сбоку на расстоянии 1 м: качается, но не падает
    let bob = weight(&mut sim, Vec3::new(1.0, 5.0, 0.0));
    sim.world()
        .entity_mut(bob)
        .insert(Joint::ball(top).with_anchors(Vec3::new(-1.0, 0.0, 0.0), Vec3::ZERO));
    for _ in 0..20 {
        sim.run(0.1);
        let distance = sim.position(bob).distance(Vec3::new(0.0, 5.0, 0.0));
        assert!((distance - 1.0).abs() < 0.02, "длина подвеса: {distance}");
    }
    assert!(
        sim.position(bob).y < 4.5,
        "качнулся вниз: {}",
        sim.position(bob)
    );
}

#[test]
fn joint_waits_for_target_and_survives_rebuild() {
    let mut sim = Sim::new();
    // Сустав раньше второго тела
    let bob = weight(&mut sim, Vec3::new(0.0, 4.0, 0.0));
    let top = sim.world().spawn_empty().id();
    sim.world()
        .entity_mut(bob)
        .insert(Joint::ball(top).with_anchors(Vec3::new(0.0, 1.0, 0.0), Vec3::ZERO));
    sim.run(0.3);
    assert!(sim.position(bob).y < 3.8, "без второго тела падает");
    // Появилось второе тело — груз повис
    sim.world().entity_mut(top).insert((
        RigidBody::Fixed,
        Collider::ball(0.05),
        Transform::from_xyz(0.0, 5.0, 0.0),
    ));
    sim.world().get_mut::<Transform>(bob).unwrap().translation = Vec3::new(0.0, 4.0, 0.0);
    sim.world().get_mut::<Velocity>(bob).unwrap().linear = Vec3::ZERO;
    sim.run(1.0);
    assert!(
        (sim.position(bob).y - 4.0).abs() < 0.02,
        "висит: {}",
        sim.position(bob)
    );
    // Пересоздание тела (новый масштаб) не рвёт сустав
    sim.world().get_mut::<Transform>(bob).unwrap().scale = Vec3::splat(0.5);
    sim.run(1.0);
    assert!(
        (sim.position(bob).y - 4.0).abs() < 0.02,
        "висит после пересоздания"
    );
    // Снятый сустав — падает
    sim.world().entity_mut(bob).remove::<Joint>();
    sim.run(0.5);
    assert!(sim.position(bob).y < 3.5, "без сустава падает");
}

#[test]
fn hinge_limits_and_motor() {
    let mut sim = Sim::new();
    let frame = anchor(&mut sim, Vec3::new(0.0, 3.0, 0.0));
    // Дверь: петля по вертикали на левом крае, тяжесть выключена
    sim.world().resource_mut::<engine_physics::Gravity>().0 = Vec3::ZERO;
    let door = sim
        .world()
        .spawn((
            RigidBody::Dynamic,
            Collider::cuboid(Vec3::new(0.5, 1.0, 0.05)),
            Transform::from_xyz(0.5, 3.0, 0.0),
            Joint::hinge(frame, Vec3::Y)
                .with_anchors(Vec3::new(-0.5, 0.0, 0.0), Vec3::ZERO)
                .with_limits(0.0, FRAC_PI_2)
                .with_motor(2.0, 100.0),
        ))
        .id();
    sim.run(3.0);
    let (axis, angle) = rotation(&mut sim, door).to_axis_angle();
    assert!(
        axis.y.abs() > 0.99 && (angle - FRAC_PI_2).abs() < 0.05,
        "мотор открыл до предела: ось {axis}, угол {angle}"
    );
    // Петля держит край на месте
    let edge = sim.position(door) + rotation(&mut sim, door) * Vec3::new(-0.5, 0.0, 0.0);
    assert!(
        edge.distance(Vec3::new(0.0, 3.0, 0.0)) < 0.02,
        "край на петле: {edge}"
    );

    // Мотор в обратную сторону — закрывает до 0
    sim.world().get_mut::<Joint>(door).unwrap().kind = engine_physics::JointKind::Hinge {
        axis: Vec3::Y,
        limits: Some([0.0, FRAC_PI_2]),
        motor: Some(engine_physics::Motor {
            speed: -2.0,
            max_force: 100.0,
        }),
    };
    sim.run(3.0);
    let angle = rotation(&mut sim, door).angle_between(Quat::IDENTITY);
    // Сустав пересоздан в открытом положении: его ноль — там, «закрыто» — ещё на 90° назад,
    // но предел 0 держит дверь на месте
    assert!(
        (angle - FRAC_PI_2).abs() < 0.05,
        "новый сустав считает открытое положение нулём: {angle}"
    );
}

#[test]
fn slider_moves_along_axis_only() {
    let mut sim = Sim::new();
    let rail = anchor(&mut sim, Vec3::new(0.0, 2.0, 0.0));
    // Наклонный ползун: падать может только вдоль оси, до предела 1 м
    let axis = Vec3::new(1.0, -1.0, 0.0).normalize();
    let block = sim
        .world()
        .spawn((
            RigidBody::Dynamic,
            Collider::cuboid(Vec3::splat(0.1)),
            Transform::from_xyz(0.0, 2.0, 0.0),
            Joint::slider(rail, axis).with_limits(-1.0, 1.0),
        ))
        .id();
    sim.run(2.0);
    let p = sim.position(block) - Vec3::new(0.0, 2.0, 0.0);
    assert!((p.dot(axis) - 1.0).abs() < 0.02, "съехал до предела: {p}");
    assert!(p.cross(axis).length() < 0.02, "только вдоль оси: {p}");
    assert!(
        rotation(&mut sim, block).angle_between(Quat::IDENTITY) < 0.02,
        "не крутится"
    );
}

#[test]
fn rope_limits_distance_only() {
    let mut sim = Sim::new();
    let top = anchor(&mut sim, Vec3::new(0.0, 5.0, 0.0));
    let bob = weight(&mut sim, Vec3::new(0.0, 4.5, 0.0));
    sim.world().entity_mut(bob).insert(Joint::rope(top, 2.0));
    sim.run(2.0);
    assert!(
        (sim.position(bob).y - 3.0).abs() < 0.05,
        "провис до длины верёвки: {}",
        sim.position(bob)
    );
    // Толчок вверх: верёвка не держит сжатие
    sim.world().get_mut::<Velocity>(bob).unwrap().linear = Vec3::Y * 4.0;
    sim.run(0.2);
    assert!(sim.position(bob).distance(Vec3::new(0.0, 5.0, 0.0)) < 1.9);
}

#[test]
fn spring_settles_at_stretch() {
    let mut sim = Sim::new();
    let top = anchor(&mut sim, Vec3::new(0.0, 5.0, 0.0));
    let bob = weight(&mut sim, Vec3::new(0.0, 4.0, 0.0));
    // Масса шара r=0.2 при плотности 1 — объём; растяжение = m·g / k
    let mass = 4.0 / 3.0 * std::f32::consts::PI * 0.2_f32.powi(3);
    sim.world()
        .entity_mut(bob)
        .insert(Joint::spring(top, 1.0, 10.0, 0.5));
    sim.run(10.0);
    let expected = 4.0 - mass * 9.81 / 10.0;
    assert!(
        (sim.position(bob).y - expected).abs() < 0.03,
        "пружина растянута весом: {} против {expected}",
        sim.position(bob).y
    );
}

#[test]
fn fixed_joint_keeps_relative_pose() {
    let mut sim = Sim::new();
    sim.ground();
    // Два куба, второй повёрнут на 45° и сцеплен с первым: падают как одно тело
    let a = sim
        .world()
        .spawn((
            RigidBody::Dynamic,
            Collider::cuboid(Vec3::splat(0.2)),
            Transform::from_xyz(0.0, 3.0, 0.0),
        ))
        .id();
    let turn = Quat::from_rotation_y(0.785);
    let b = sim
        .world()
        .spawn((
            RigidBody::Dynamic,
            Collider::cuboid(Vec3::splat(0.2)),
            Transform {
                rotation: turn,
                ..Transform::from_xyz(0.6, 3.0, 0.0)
            },
        ))
        .id();
    sim.world()
        .entity_mut(b)
        .insert(Joint::fixed(a).with_anchors(
            turn.inverse() * Vec3::new(-0.3, 0.0, 0.0),
            Vec3::new(0.3, 0.0, 0.0),
        ));
    sim.run(3.0);
    let offset = sim.position(b) - sim.position(a);
    let relative = rotation(&mut sim, a).inverse() * rotation(&mut sim, b);
    assert!(
        (offset.length() - 0.6).abs() < 0.02,
        "расстояние то же: {offset}"
    );
    assert!(
        relative.angle_between(turn) < 0.03,
        "поворот относительно первого тот же"
    );
}
