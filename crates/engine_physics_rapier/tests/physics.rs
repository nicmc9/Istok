//! Физика через App: настоящие системы фасада, бэкенд rapier, фиксированный шаг.

mod common;

use common::{Collisions, Sim};
use engine_math::Vec3;
use engine_physics::{
    Collider, CollisionEvent, CollisionGroups, Impulse, Physics, RayFilter, RigidBody, Velocity,
};
use engine_scene::Transform;

#[test]
fn ball_falls_and_rests_on_ground() {
    let mut sim = Sim::new();
    let ground = sim.ground();
    let ball = sim.ball(3.0);
    sim.run(0.3);
    let falling = sim.position(ball).y;
    assert!(falling < 3.0 && falling > 0.5, "падает: {falling}");
    sim.run(3.0);
    let rest = sim.position(ball).y;
    assert!(
        (rest - 0.5).abs() < 0.02,
        "лежит на земле (центр на радиусе): {rest}"
    );

    let collisions = &sim.world().resource::<Collisions>().0;
    assert!(
        collisions
            .iter()
            .any(|e| matches!(e, CollisionEvent::Started { .. })
                && [e.entities().0, e.entities().1].contains(&ball)
                && [e.entities().0, e.entities().1].contains(&ground)),
        "событие касания шара и земли: {collisions:?}"
    );
}

#[test]
fn raycast_hits_ball_and_reports_normal() {
    let mut sim = Sim::new();
    sim.ground();
    let ball = sim.ball(2.0);
    sim.world().resource_mut::<engine_physics::Gravity>().0 = Vec3::ZERO;
    sim.run(0.05);
    let physics = sim.world().resource::<Physics>();
    let hit = physics
        .raycast(Vec3::new(-5.0, 2.0, 0.0), Vec3::X * 3.0, 100.0)
        .expect("луч попадает в шар");
    assert_eq!(hit.entity, ball);
    assert!((hit.distance - 4.5).abs() < 1e-3, "{}", hit.distance);
    assert!((hit.normal - Vec3::NEG_X).length() < 1e-3);
    // Тот же луч, исключая шар, — мимо (земля ниже)
    assert!(
        physics
            .raycast_excluding(Vec3::new(-5.0, 2.0, 0.0), Vec3::X, 100.0, ball)
            .is_none()
    );
}

#[test]
fn code_changes_reach_physics() {
    let mut sim = Sim::new();
    sim.ground();
    let ball = sim.ball(0.5);
    sim.run(0.1);

    // Телепорт: новый Transform из кода
    sim.world().get_mut::<Transform>(ball).unwrap().translation = Vec3::new(4.0, 5.0, 0.0);
    sim.run(0.05);
    let p = sim.position(ball);
    assert!((p.x - 4.0).abs() < 1e-3 && p.y > 4.5, "телепорт: {p}");

    // Скорость из кода
    sim.world().get_mut::<Velocity>(ball).unwrap().linear = Vec3::new(0.0, 0.0, 3.0);
    sim.run(0.1);
    assert!(
        sim.position(ball).z > 0.2,
        "скорость: {}",
        sim.position(ball)
    );

    // Толчок: применяется один раз и обнуляется
    sim.world().entity_mut(ball).insert(Impulse {
        linear: Vec3::new(-2.0, 0.0, 0.0),
        angular: Vec3::ZERO,
    });
    sim.run(0.05);
    assert_eq!(
        *sim.world().get::<Impulse>(ball).unwrap(),
        Impulse::default()
    );
    assert!(sim.world().get::<Velocity>(ball).unwrap().linear.x < 0.0);

    // Удаление сущности убирает тело
    sim.world().despawn(ball);
    sim.run(0.05);
    assert_eq!(sim.world().resource::<Physics>().body_count(), 1);
}

#[test]
fn kinematic_platform_pushes_ball() {
    let mut sim = Sim::new();
    sim.ground();
    let platform = sim
        .world()
        .spawn((
            RigidBody::Kinematic,
            Collider::cuboid(Vec3::new(0.2, 1.0, 1.0)),
            Transform::from_xyz(-2.0, 1.0, 0.0),
        ))
        .id();
    let ball = sim.ball(0.5);
    // Платформа едет вправо, шар стоит на пути
    for _ in 0..90 {
        sim.world()
            .get_mut::<Transform>(platform)
            .unwrap()
            .translation
            .x += 0.05;
        sim.run(1.0 / 60.0);
    }
    assert!(
        sim.position(ball).x > 1.5,
        "шар вытолкнут: {}",
        sim.position(ball)
    );
}

#[test]
fn collision_groups_filter_bodies_and_rays() {
    const WORLD: u32 = 1;
    const GHOST: u32 = 2;
    const PROPS: u32 = 4;
    let mut sim = Sim::new();
    let ground = sim.ground();
    sim.world()
        .entity_mut(ground)
        .insert(CollisionGroups::new(WORLD, u32::MAX));
    // Призрак не сталкивается с миром: проваливается сквозь землю
    let ghost = sim.ball(1.0);
    sim.world()
        .entity_mut(ghost)
        .insert(CollisionGroups::new(GHOST, !WORLD));
    // Тело без групп — во всех группах: лучу «только мир» шар нужно вывести из мира явно
    let ball = sim.ball(1.0);
    sim.world()
        .get_mut::<Transform>(ball)
        .unwrap()
        .translation
        .x = 3.0;
    sim.world()
        .entity_mut(ball)
        .insert(CollisionGroups::new(PROPS, u32::MAX));
    sim.run(2.0);
    assert!(
        sim.position(ghost).y < -2.0,
        "призрак провалился: {}",
        sim.position(ghost)
    );
    assert!(
        (sim.position(ball).y - 0.5).abs() < 0.02,
        "обычный шар лежит"
    );

    // Луч только по миру не видит шар над землёй, обычный — видит
    sim.world().resource_mut::<engine_physics::Gravity>().0 = Vec3::ZERO;
    sim.world().get_mut::<Transform>(ball).unwrap().translation = Vec3::new(3.0, 2.0, 0.0);
    sim.run(0.05);
    let physics = sim.world().resource::<Physics>();
    let down = |filter: &RayFilter| {
        physics
            .raycast_filtered(Vec3::new(3.0, 5.0, 0.0), -Vec3::Y, 10.0, filter)
            .map(|hit| hit.entity)
    };
    assert_eq!(down(&RayFilter::default()), Some(ball));
    assert_eq!(down(&RayFilter::groups(WORLD)), Some(ground));

    // Снятые группы: призрак снова сталкивается со всеми
    sim.world().entity_mut(ghost).remove::<CollisionGroups>();
    sim.world().get_mut::<Transform>(ghost).unwrap().translation = Vec3::new(-3.0, 1.0, 0.0);
    sim.world().resource_mut::<engine_physics::Gravity>().0 = Vec3::new(0.0, -9.81, 0.0);
    sim.world().get_mut::<Velocity>(ghost).unwrap().linear = Vec3::ZERO;
    sim.run(2.0);
    assert!(
        (sim.position(ghost).y - 0.5).abs() < 0.02,
        "призрак лежит: {}",
        sim.position(ghost)
    );
}

#[test]
fn collider_offset_moves_shape() {
    let mut sim = Sim::new();
    sim.ground();
    // Шар над началом координат тела: тело ложится на 1 м ниже центра шара
    let ball = sim
        .world()
        .spawn((
            RigidBody::Dynamic,
            Collider::ball(0.5).with_offset(Vec3::Y),
            Transform::from_xyz(0.0, 3.0, 0.0),
        ))
        .id();
    sim.run(3.0);
    assert!(
        (sim.position(ball).y + 0.5).abs() < 0.03,
        "{}",
        sim.position(ball)
    );
}
