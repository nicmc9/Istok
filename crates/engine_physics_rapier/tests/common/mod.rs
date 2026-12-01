//! Общее для тестов физики: приложение с настоящими системами фасада и бэкендом rapier.
// Каждый файл тестов — свой крейт и берёт не все помощники
#![allow(dead_code)]

use engine_core::{App, CVarSource, CVars, FixedTime};
use engine_ecs::prelude::*;
use engine_math::Vec3;
use engine_physics::{Collider, CollisionEvent, RigidBody};
use engine_physics_rapier::RapierPhysicsPlugin;
use engine_platform::Instant;
use engine_scene::Transform;

/// События столкновений, накопленные за все кадры теста.
#[derive(Resource, Default)]
pub struct Collisions(pub Vec<CollisionEvent>);

fn collect(mut reader: MessageReader<CollisionEvent>, mut all: ResMut<Collisions>) {
    all.0.extend(reader.read().copied());
}

pub struct Sim {
    pub app: App,
    now: Instant,
}

impl Sim {
    pub fn new() -> Self {
        let mut app = App::new();
        // Плагин читает CVar при добавлении: без этого мир не создаётся
        app.world_mut()
            .resource_mut::<CVars>()
            .set("physics.enabled", "true", CVarSource::LaunchArguments)
            .unwrap();
        app.add_plugin(RapierPhysicsPlugin)
            .init_resource::<Collisions>()
            .add_systems(engine_core::Stage::Update, collect);
        let now = Instant::now();
        app.update_at(now); // первый кадр: запуск, шагов нет
        Self { app, now }
    }

    /// Продвинуть время на `seconds` кадрами по одному шагу.
    pub fn run(&mut self, seconds: f32) {
        let step = self.app.world().resource::<FixedTime>().step();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // секунды теста
        let steps = (seconds / step.as_secs_f32()).ceil() as u32;
        for _ in 0..steps {
            self.now += step;
            self.app.update_at(self.now);
        }
    }

    pub fn world(&mut self) -> &mut World {
        self.app.world_mut()
    }

    pub fn ground(&mut self) -> Entity {
        self.world()
            .spawn((
                RigidBody::Fixed,
                Collider::cuboid(Vec3::new(10.0, 0.5, 10.0)),
                Transform::from_xyz(0.0, -0.5, 0.0),
            ))
            .id()
    }

    pub fn ball(&mut self, height: f32) -> Entity {
        self.world()
            .spawn((
                RigidBody::Dynamic,
                Collider::ball(0.5),
                Transform::from_xyz(0.0, height, 0.0),
            ))
            .id()
    }

    pub fn position(&mut self, entity: Entity) -> Vec3 {
        self.world().get::<Transform>(entity).unwrap().translation
    }
}
