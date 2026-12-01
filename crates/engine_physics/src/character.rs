//! Контроллер персонажа (Б-18): персонаж, которым управляет игра, а не силы.
//!
//! Персонаж — кинематическое тело с коллайдером (обычно капсула, `Collider::with_offset`
//! поднимает её над ногами) и [`CharacterController`]. Игра задаёт желаемую скорость или
//! сдвиг, контроллер на шаге физики двигает тело формой коллайдера: скользит вдоль стен, не
//! заходит на слишком крутые склоны и съезжает с них, шагает на ступени, прилипает к земле
//! на спусках, падает под действием тяжести, толкает динамические тела. Итог шага —
//! [`CharacterState`].
//!
//! Порядок шага: анимация (root motion) → игра → физика. Система игры, которая задаёт
//! движение, ставится `.after(AnimationSystems).before(PhysicsSystems)`.

use std::f32::consts::FRAC_PI_4;

use engine_core::FixedTime;
use engine_ecs::prelude::*;
use engine_math::Vec3;
use engine_scene::Transform;

use crate::PHYSICS_PAUSED;
use crate::components::{BodyState, Gravity, RigidBody};

/// Управляемый персонаж. Длины — в метрах мира, углы — в радианах.
///
/// ```ignore
/// commands.spawn((
///     Transform::from_xyz(0.0, 0.0, 0.0),
///     // Капсула ростом 1.8 м, ноги в начале координат
///     Collider::capsule(0.6, 0.3).with_offset(Vec3::Y * 0.9),
///     CharacterController { step_height: 0.3, ..default() },
/// ));
/// // Каждый шаг логики:
/// controller.velocity = wish * 4.0;
/// if jump_pressed && state.grounded { controller.jump(5.0); }
/// ```
#[derive(Component, Debug, Clone, PartialEq, Reflect)]
#[reflect(Component, Default)]
#[require(RigidBody = RigidBody::Kinematic, CharacterState)]
pub struct CharacterController {
    /// Желаемая скорость, м/с. Держится, пока игра её не сменит. С `gravity` вертикаль
    /// складывается с падением.
    pub velocity: Vec3,
    /// Падать под действием `Gravity`. Выключить — полёт, лестницы, плавание.
    pub gravity: bool,
    /// Самый крутой склон, на который можно зайти.
    pub max_slope: f32,
    /// Склон круче этого — съезжает вниз.
    pub slide_slope: f32,
    /// Ступень выше этого не перешагнуть. 0 — без шагания (дешевле).
    pub step_height: f32,
    /// Сколько ровного места нужно на ступени, чтобы на неё шагнуть.
    pub step_width: f32,
    /// На спуске держаться земли, если она не дальше этого. 0 — не держаться
    /// (персонаж будет подпрыгивать на неровностях спуска).
    pub snap_to_ground: f32,
    /// Зазор между формой и препятствиями: устойчивость расчёта. Мал, но не 0.
    pub offset: f32,
    /// Толкать динамические тела, в которые упёрся, как тело такой массы, кг. 0 — не толкать.
    pub push_mass: f32,
    /// Разовый сдвиг на ближайший шаг: root motion, отдача. Обнуляется после шага
    /// (см. [`Self::translate`]).
    #[reflect(ignore)]
    pub translation: Vec3,
    /// Прыжок на ближайшем шаге: вертикальная скорость, м/с. Снимается после шага
    /// (см. [`Self::jump`]).
    #[reflect(ignore)]
    pub jump: Option<f32>,
}

impl Default for CharacterController {
    fn default() -> Self {
        Self {
            velocity: Vec3::ZERO,
            gravity: true,
            max_slope: FRAC_PI_4,
            slide_slope: FRAC_PI_4,
            step_height: 0.0,
            step_width: 0.1,
            snap_to_ground: 0.2,
            offset: 0.01,
            push_mass: 80.0,
            translation: Vec3::ZERO,
            jump: None,
        }
    }
}

impl CharacterController {
    /// Сдвинуть на ближайшем шаге на `delta` метров (вдобавок к скорости). Несколько вызовов
    /// до шага складываются. Для root motion: `player.root_delta()` в ручном режиме.
    pub fn translate(&mut self, delta: Vec3) {
        self.translation += delta;
    }

    /// Прыгнуть: вертикальная скорость `speed` м/с на ближайшем шаге. Обычно — только когда
    /// `CharacterState::grounded`.
    pub fn jump(&mut self, speed: f32) {
        self.jump = Some(speed);
    }
}

/// Что получилось на последнем шаге. Пишет физика.
#[derive(Component, Debug, Clone, Copy, Default, PartialEq)]
pub struct CharacterState {
    /// Стоит на земле.
    pub grounded: bool,
    /// Фактическая скорость за шаг, м/с: упёрся в стену — горизонталь меньше желаемой.
    pub velocity: Vec3,
    /// Скорость падения (отрицательная) или подъёма прыжком, м/с.
    pub vertical_speed: f32,
}

/// Шаг персонажей: после создания тел, до переноса изменений в бэкенд — новая поза
/// персонажа уходит кинематическому телу как цель того же шага.
pub(crate) fn move_characters(
    mut physics: ResMut<crate::Physics>,
    gravity: Res<Gravity>,
    fixed: Res<FixedTime>,
    mut characters: Query<
        (
            Entity,
            &mut CharacterController,
            &mut CharacterState,
            &mut Transform,
        ),
        With<BodyState>,
    >,
) {
    if PHYSICS_PAUSED.get() {
        return;
    }
    let dt = fixed.step_secs();
    let backend = physics.backend_mut();
    for (entity, mut controller, mut state, mut transform) in &mut characters {
        let mut vertical = 0.0;
        if controller.gravity {
            vertical = match controller.jump.take() {
                Some(speed) => speed + gravity.0.y * dt,
                // На земле тяжесть не тянет вниз: к земле на спусках прижимает
                // `snap_to_ground`, а сдвиг в пол на каждом шаге rapier иногда гасит целиком
                None if state.grounded => 0.0,
                None => state.vertical_speed + gravity.0.y * dt,
            };
        } else {
            controller.jump = None;
        }
        let movement = controller.velocity * dt
            + std::mem::take(&mut controller.translation)
            + Vec3::Y * vertical * dt;
        let pose = crate::Pose::from(&*transform);
        let Some(result) = backend.move_character(entity, &controller, pose, movement, dt) else {
            continue;
        };
        if result.translation != Vec3::ZERO {
            transform.translation += result.translation;
        }
        // Встал на землю или упёрся головой — вертикальная скорость гаснет
        if (result.grounded && vertical <= 0.0) || (vertical > 0.0 && result.translation.y <= 0.0) {
            vertical = 0.0;
        }
        *state = CharacterState {
            grounded: result.grounded,
            velocity: result.translation / dt,
            vertical_speed: vertical,
        };
    }
}
