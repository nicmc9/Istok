//! Сцена `character` (АН-19): персонаж, собранный по шагам `docs/animation.md`.
//!
//! Лиса ходит клавишами: WASD или стрелки — идти (относительно камеры), Shift — бежать,
//! L — оглядеться. Граф `anim/fox_character.animgraph.ron` выбирает стойку, шаг или бег
//! по скорости; лапы встают на ступени (IK по лучам физики); со звуком слышны шаги.

use engine::math::{Quat, Vec3};
use engine::prelude::*;
use engine::scene::{AnimGraph, AnimationPlayer, Animator};

use crate::camera::OrbitCamera;
use crate::scenes::FitTo;

const FOX: &str = "models/khronos/Fox/Fox.glb";
const GRAPH: &str = "anim/fox_character.animgraph.ron";
/// Скорость лап в клипах, единиц скелета лисы в секунду (замерена по опорной лапе):
/// с такой скоростью персонаж должен ехать, чтобы лапы не скользили.
const WALK: f32 = 134.0;
const RUN: f32 = 266.0;
/// Разгон, единиц скелета в секунду за секунду.
const ACCELERATION: f32 = 400.0;

/// Персонаж под управлением игрока: куда хочет и с какой скоростью идёт.
#[derive(Component, Default)]
pub struct Character {
    /// Направление в мире (длина 0 или 1) и бег — из ввода.
    wish: Vec3,
    run: bool,
    /// Скорость, единиц скелета в секунду.
    speed: f32,
}

/// Шаг 2–5 руководства: модель, граф, IK — одной сущностью.
pub fn spawn(commands: &mut Commands, server: &AssetServer) {
    let mut ik = crate::scenes::fox_ik();
    // Взгляд на камеру здесь не нужен: оглядывается граф (триггер look)
    ik.set_weight("look", 0.0);
    commands.spawn((
        SceneRoot(server.load(FOX)),
        FitTo {
            height: 1.0,
            position: Vec3::ZERO,
        },
        Transform::default(),
        Character::default(),
        Animator::new(server.load::<AnimGraph>(GRAPH)),
        ik,
    ));
}

/// Лестница перед лисой: три ступени по 8 см и площадка наверху.
pub fn spawn_steps(commands: &mut Commands, demo: &crate::physics::PhysicsDemo) {
    for step in 1..=3_u8 {
        let height = 0.08 * f32::from(step);
        let z = -1.4 - 0.6 * f32::from(step);
        crate::physics::spawn_step(
            commands,
            demo,
            Vec3::new(0.0, height * 0.5, z),
            Vec3::new(0.8, height * 0.5, 0.3),
        );
    }
    crate::physics::spawn_step(
        commands,
        demo,
        Vec3::new(0.0, 0.12, -4.7),
        Vec3::new(0.8, 0.12, 1.2),
    );
}

/// Шаг 6 руководства: ввод → желание персонажа. Направление — относительно камеры.
pub fn read_input(
    input: Res<Input>,
    ui: Res<Ui>,
    cameras: Query<&OrbitCamera>,
    mut characters: Query<(&mut Character, &mut Animator)>,
) {
    let free = !ui.wants_keyboard();
    let held = |keys: [Key; 2]| free && keys.iter().any(|&k| input.key_down(k));
    let yaw = cameras.iter().next().map_or(0.0, |c| c.yaw);
    let turn = Quat::from_rotation_y(yaw);
    let (forward, right) = (turn * -Vec3::Z, turn * Vec3::X);
    let mut wish = Vec3::ZERO;
    if held([Key::W, Key::Up]) {
        wish += forward;
    }
    if held([Key::S, Key::Down]) {
        wish -= forward;
    }
    if held([Key::D, Key::Right]) {
        wish += right;
    }
    if held([Key::A, Key::Left]) {
        wish -= right;
    }
    for (mut character, mut animator) in &mut characters {
        character.wish = wish.normalize_or_zero();
        character.run = held([Key::ShiftLeft, Key::ShiftRight]);
        if free && input.key_pressed(Key::L) {
            animator.trigger("look");
        }
    }
}

/// Шаг логики: разгон, движение и поворот, высота по земле, скорость — в граф. Медленнее
/// шага клип играет медленнее: лапы не скользят и на разгоне. Высоту тела держит персонаж
/// (луч вниз), отдельные лапы доводит IK.
pub fn move_character(
    fixed: Res<FixedTime>,
    physics: Option<Res<engine::physics::Physics>>,
    mut characters: Query<(
        &mut Character,
        &mut Transform,
        &mut Animator,
        &mut AnimationPlayer,
    )>,
    mut cameras: Query<&mut OrbitCamera>,
) {
    let dt = fixed.step_secs();
    for (mut character, mut transform, mut animator, mut player) in &mut characters {
        let target = if character.wish == Vec3::ZERO {
            0.0
        } else if character.run {
            RUN
        } else {
            WALK
        };
        let change = (target - character.speed).clamp(-ACCELERATION * dt, ACCELERATION * dt);
        character.speed += change;
        if character.wish != Vec3::ZERO {
            // Лиса смотрит вдоль своей +Z
            let facing = Quat::from_rotation_y(character.wish.x.atan2(character.wish.z));
            transform.rotation = transform.rotation.slerp(facing, (dt * 8.0).min(1.0));
        }
        // Едем туда, куда смотрим; единицы скелета → метры через масштаб модели
        let step = transform.rotation * Vec3::Z * character.speed * transform.scale.x * dt;
        transform.translation += step;
        // Земля под персонажем: луч сверху вниз; на ступень тело поднимается плавно
        if let Some(physics) = physics.as_ref() {
            let origin = transform.translation + Vec3::Y * 0.5;
            if let Some(hit) = physics.raycast(origin, -Vec3::Y, 1.5) {
                let y = &mut transform.translation.y;
                *y += (hit.point.y - *y) * (dt * 10.0).min(1.0);
            }
        }
        animator.set_float("speed", character.speed);
        player.speed = if character.speed > 0.0 && character.speed < WALK {
            (character.speed / WALK).max(0.3)
        } else {
            1.0
        };
        for mut orbit in &mut cameras {
            orbit.target = transform.translation + Vec3::Y * 0.5;
        }
    }
}
