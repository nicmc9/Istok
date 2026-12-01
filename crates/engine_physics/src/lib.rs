//! Физика (R2-09): фасад. Бэкенд подключается отдельным крейтом (`engine_physics_rapier`).
//!
//! - Тело — сущность с [`RigidBody`], [`Collider`] и `Transform`. Дополнительно: [`Velocity`]
//!   (читать и задавать скорость), [`Impulse`] (толчок), [`Damping`], [`Ccd`].
//! - Шаг — в `FixedUpdate`, с частотой логики (`sim.hz`); рендер интерполирует между шагами.
//! - Код меняет тело через компоненты: новый `Transform` — телепорт (у кинематических —
//!   движение к цели), новая `Velocity` — скорость, новый масштаб — пересоздание формы.
//! - Столкновения — сообщения [`CollisionEvent`], лучи — [`Physics::raycast`]; кто с кем
//!   сталкивается и кого видит луч — [`CollisionGroups`], [`RayFilter`].
//! - Суставы — [`Joint`]: петля, ползун, шарнир, сцепка, верёвка, пружина.
//! - Персонаж под управлением игры — [`CharacterController`] (кинематическое тело).
//! - Системы — в наборе [`PhysicsSystems`] стадии `FixedUpdate`, после анимации
//!   (`AnimationSystems`): root motion шага успевает в контроллер персонажа.
//! - Земля под стопами для IK (`engine_scene::Ik`, цели `foot`) — лучом после шага.
//! - CVar: `physics.enabled` — создать мир (по умолчанию нет), `physics.debug` — коллайдеры
//!   линиями, `physics.paused` — остановить симуляцию.

mod backend;
mod character;
mod components;
mod debug;
mod feet;
mod joint;
mod sync;

use engine_core::{App, CVar, CVarFlags, Plugin, Stage};
use engine_ecs::prelude::*;

pub use backend::{BodyDesc, CharacterMove, Physics, PhysicsBackend, RayFilter, RayHit};
pub use character::{CharacterController, CharacterState};
pub use components::{
    Ccd, Collider, ColliderShape, CollisionEvent, CollisionGroups, Damping, Gravity, Impulse, Pose,
    RigidBody, Velocity,
};
pub use joint::{Joint, JointKind, Motor};

/// Набор систем шага физики (`FixedUpdate`). Игра, которая двигает тела или персонажей,
/// ставит свои системы `.before(PhysicsSystems)`, а читающие итог шага — `.after(...)`.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct PhysicsSystems;

pub static PHYSICS_ENABLED: CVar<bool> = CVar::new(
    "physics.enabled",
    false,
    "Создать мир физики. Выкл — бэкенд не запускается",
)
.with_flags(CVarFlags::STARTUP);
pub static PHYSICS_DEBUG: CVar<bool> =
    CVar::new("physics.debug", false, "Рисовать коллайдеры линиями");
pub static PHYSICS_PAUSED: CVar<bool> =
    CVar::new("physics.paused", false, "Остановить симуляцию физики");

/// Системы физики. Не подключается сам по себе: его добавляет плагин бэкенда, положив
/// ресурс [`Physics`] со своей реализацией.
#[derive(Debug, Default)]
pub struct PhysicsPlugin;

impl Plugin for PhysicsPlugin {
    fn build(&self, app: &mut App) {
        assert!(
            app.world().contains_resource::<Physics>(),
            "PhysicsPlugin требует бэкенд: добавьте плагин бэкенда (например, RapierPhysicsPlugin)"
        );
        app.register_type::<RigidBody>()
            .register_type::<Collider>()
            .register_type::<Velocity>()
            .register_type::<Damping>()
            .register_type::<Ccd>()
            .register_type::<CollisionGroups>()
            .register_type::<Joint>()
            .register_type::<CharacterController>()
            .register_cvar(&PHYSICS_DEBUG)
            .register_cvar(&PHYSICS_PAUSED)
            .init_resource::<Gravity>()
            .add_message::<CollisionEvent>()
            .add_systems(
                Stage::FixedUpdate,
                (
                    sync::sync_bodies,
                    joint::sync_joints,
                    character::move_characters,
                    sync::push_changes,
                    sync::step,
                    sync::pull_results,
                    feet::ground_feet,
                )
                    .chain()
                    .in_set(PhysicsSystems)
                    .after(engine_scene::AnimationSystems),
            )
            .add_systems(Stage::PostUpdate, debug::draw_colliders);
    }
}
