//! Сцена `character` (АН-19): персонаж, собранный по шагам `docs/animation.md`.
//!
//! Лиса ходит клавишами: WASD или стрелки — идти (относительно камеры), Shift — бежать,
//! L — оглядеться; на телефоне — экранный стик и кнопки (действия `move`, `run`, `look`). Граф `anim/fox_character.animgraph.ron` выбирает стойку, шаг или бег
//! по скорости; лапы встают на ступени (IK по лучам физики); со звуком слышны шаги.
//!
//! Тело лисы — капсула с контроллером персонажа (Б-18): лестница, пологий склон (крутой —
//! нет), ящик толкается, цепь раскачивается, дверь на петле открывается. Без физики
//! (`physics.enabled=false`) лиса ходит по ровному полу сквозь всё.

use std::f32::consts::FRAC_PI_2;

use engine::math::{Quat, Vec2, Vec3};
use engine::physics::{CharacterController, CharacterState, Joint, PhysicsSystems};
use engine::prelude::*;
use engine::scene::{AnimGraph, AnimationPlayer, AnimationSystems, Animator};

use crate::physics::{PhysicsDemo, spawn_box, spawn_step};
use crate::scenes::FitTo;
use engine::camera::CameraRig;

const FOX: &str = "models/khronos/Fox/Fox.glb";
const GRAPH: &str = "anim/fox_character.animgraph.ron";
/// Скорость лап в клипах, единиц скелета лисы в секунду (замерена по опорной лапе):
/// с такой скоростью персонаж должен ехать, чтобы лапы не скользили.
const WALK: f32 = 134.0;
const RUN: f32 = 266.0;
/// Разгон, единиц скелета в секунду за секунду.
const ACCELERATION: f32 = 400.0;
/// Капсула лисы, м: радиус и рост. Начало координат лисы — в лапах.
const BODY_RADIUS: f32 = 0.25;
const BODY_HEIGHT: f32 = 0.8;

/// Персонаж под управлением игрока: куда хочет и с какой скоростью идёт.
#[derive(Component, Default)]
pub struct Character {
    /// Направление в мире (длина 0 или 1) и бег — из ввода.
    wish: Vec3,
    run: bool,
    /// Скорость, единиц скелета в секунду.
    speed: f32,
    /// Направление и бег от команды `walk` вместо клавиш (проверка без окна).
    scripted: Option<(Vec3, bool)>,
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
    spawn_touch_controls(commands);
}

/// Полоса препятствий: лестница перед лисой (три ступени по 8 см и площадка), справа
/// пологий склон 15°, слева крутой 50°, ящик, цепь и дверь на петле.
pub fn spawn_course(commands: &mut Commands, demo: &PhysicsDemo) {
    for step in 1..=3_u8 {
        let height = 0.08 * f32::from(step);
        let z = -1.4 - 0.6 * f32::from(step);
        spawn_step(
            commands,
            demo,
            Vec3::new(0.0, height * 0.5, z),
            Vec3::new(0.8, height * 0.5, 0.3),
        );
    }
    spawn_step(
        commands,
        demo,
        Vec3::new(0.0, 0.12, -4.7),
        Vec3::new(0.8, 0.12, 1.2),
    );
    // Склоны поднимаются к −Z: нижний край на полу у z = −1.5. Крутой — короткий: верх ниже
    // роста лисы, под ним не пройти
    for (x, degrees, length) in [(2.2_f32, 15.0_f32, 1.6_f32), (-2.2, 50.0, 0.4)] {
        let angle = degrees.to_radians();
        let thickness = 0.04;
        spawn_box(
            commands,
            demo,
            RigidBody::Fixed,
            Vec3::new(
                x,
                length * angle.sin() - thickness,
                -1.5 - length * angle.cos(),
            ),
            Vec3::new(0.6, thickness, length),
            Quat::from_rotation_x(angle),
        );
    }
    // Ящик справа впереди: лиса толкает его грудью
    spawn_box(
        commands,
        demo,
        RigidBody::Dynamic,
        Vec3::new(1.2, 0.2, 1.2),
        Vec3::splat(0.2),
        Quat::IDENTITY,
    );
    spawn_chain(commands, demo, Vec3::new(-1.4, 1.5, 1.2), 6);
    spawn_door(commands, demo, Vec3::new(1.6, 0.0, 2.6));
}

/// Цепь из `links` звеньев на шарнирах, подвешенная в точке `top`.
fn spawn_chain(commands: &mut Commands, demo: &PhysicsDemo, top: Vec3, links: u8) {
    // Звено 14 см, шарниры на 2 см дальше его краёв: между звеньями видны зазоры
    const HALF: Vec3 = Vec3::new(0.05, 0.07, 0.05);
    const PIN: f32 = 0.09;
    let mut above = spawn_box(
        commands,
        demo,
        RigidBody::Fixed,
        top,
        Vec3::splat(0.05),
        Quat::IDENTITY,
    );
    let mut above_anchor = Vec3::ZERO;
    for i in 0..links {
        let center = top - Vec3::Y * (PIN * (2.0 * f32::from(i) + 1.0));
        let link = spawn_box(
            commands,
            demo,
            RigidBody::Dynamic,
            center,
            HALF,
            Quat::IDENTITY,
        );
        commands
            .entity(link)
            .insert(Joint::ball(above).with_anchors(Vec3::Y * PIN, above_anchor));
        above = link;
        above_anchor = -Vec3::Y * PIN;
    }
}

/// Дверь шириной 1 м на петле у столба `post` (на полу): открывается в обе стороны на 90°.
fn spawn_door(commands: &mut Commands, demo: &PhysicsDemo, post: Vec3) {
    let height = 0.9;
    let frame = spawn_box(
        commands,
        demo,
        RigidBody::Fixed,
        post + Vec3::Y * height * 0.5,
        Vec3::new(0.04, height * 0.5, 0.04),
        Quat::IDENTITY,
    );
    let door = spawn_box(
        commands,
        demo,
        RigidBody::Dynamic,
        post + Vec3::new(-0.55, height * 0.5 + 0.02, 0.0),
        Vec3::new(0.5, height * 0.5 - 0.02, 0.025),
        Quat::IDENTITY,
    );
    commands.entity(door).insert((
        Joint::hinge(frame, Vec3::Y)
            .with_anchors(Vec3::new(0.55, 0.0, 0.0), Vec3::new(0.0, 0.02, 0.0))
            .with_limits(-FRAC_PI_2, FRAC_PI_2),
        // Без затухания дверь качалась бы долго после толчка
        engine::physics::Damping {
            linear: 0.5,
            angular: 2.0,
        },
    ));
}

/// Лиса вписана в рост (`FitTo` снят), а тела ещё нет.
type BodyWanted = (With<Character>, Without<Collider>, Without<FitTo>);

/// Тело лисы — когда модель вписана в рост (`FitTo` снят): капсула задаётся в единицах модели,
/// а их размер в метрах известен только после вписывания.
pub fn attach_body(
    mut commands: Commands,
    physics: Option<Res<engine::physics::Physics>>,
    characters: Query<(Entity, &Transform), BodyWanted>,
) {
    if physics.is_none() {
        return;
    }
    for (entity, transform) in &characters {
        let units = 1.0 / transform.scale.y;
        let half_height = (BODY_HEIGHT * 0.5 - BODY_RADIUS) * units;
        commands.entity(entity).insert((
            Collider::capsule(half_height, BODY_RADIUS * units)
                .with_offset(Vec3::Y * BODY_HEIGHT * 0.5 * units),
            CharacterController {
                // Ступени лестницы — 8 см
                step_height: 0.12,
                snap_to_ground: 0.15,
                // Лиса лёгкая: ящик и дверь поддаются, но не отлетают
                push_mass: 15.0,
                ..CharacterController::default()
            },
        ));
    }
}

/// Действия лисы: клавиатура и экранное управление (Б-04) питают одни и те же имена.
pub fn bind_actions(mut actions: ResMut<Actions>) {
    actions
        .bind("move", Binding::wasd())
        .bind("move", Binding::arrows())
        .bind("run", Key::ShiftLeft)
        .bind("run", Key::ShiftRight)
        .bind("look", Key::L)
        // Геймпад (Б-27): левый стик или крестовина — идти, правый бампер — бег, Y — оглядеться
        .bind("move", Binding::Stick(Stick::Left))
        .bind("move", Binding::DPad)
        .bind("run", GamepadButton::RightBumper)
        .bind("look", GamepadButton::North);
}

/// Экранное управление лисой: стик слева, «бег» и «оглядеться» справа. Видно на телефонах
/// (или с `--cvar input.touch_controls=on`).
pub fn spawn_touch_controls(commands: &mut Commands) {
    commands.spawn(TouchStick::new(
        "move",
        Corner::BottomLeft,
        Vec2::new(110.0, 110.0),
        64.0,
    ));
    commands.spawn(TouchButton::new(
        "run",
        Corner::BottomRight,
        Vec2::new(90.0, 100.0),
        42.0,
        "Бег",
    ));
    commands.spawn(TouchButton::new(
        "look",
        Corner::BottomRight,
        Vec2::new(90.0, 210.0),
        36.0,
        "Огляд",
    ));
}

/// Шаг 6 руководства: действия → желание персонажа. Направление — относительно камеры.
pub fn read_input(
    actions: Res<Actions>,
    ui: Res<Ui>,
    cameras: Query<&CameraRig>,
    mut characters: Query<(&mut Character, &mut Animator)>,
) {
    // Фокус в консоли или окне — клавиши для текста, не для лисы
    let free = !ui.wants_keyboard();
    let stick = if free {
        actions.axis("move")
    } else {
        Vec2::ZERO
    };
    let yaw = cameras.iter().next().map_or(0.0, CameraRig::current_yaw);
    let turn = Quat::from_rotation_y(yaw);
    let (forward, right) = (turn * -Vec3::Z, turn * Vec3::X);
    let wish = (right * stick.x + forward * stick.y).normalize_or_zero();
    for (mut character, mut animator) in &mut characters {
        (character.wish, character.run) = character
            .scripted
            .unwrap_or((wish, free && actions.down("run")));
        if free && actions.pressed("look") {
            animator.trigger("look");
        }
    }
}

type MovedCharacter<'a> = (
    &'a mut Character,
    &'a mut Transform,
    &'a mut Animator,
    &'a mut AnimationPlayer,
    Option<(&'a mut CharacterController, &'a CharacterState)>,
);

/// Шаг логики: разгон, поворот, скорость — контроллеру персонажа (с физикой) или прямо
/// в `Transform` (без неё), скорость — в граф. Медленнее шага клип играет медленнее: лапы
/// не скользят и на разгоне. Упёрлась в стену или толкает ящик — граф и клип получают
/// фактическую скорость, контроллер — желаемую (толчок не слабеет). Высоту тела держит
/// контроллер, отдельные лапы доводит IK.
///
/// Идёт после анимации и до физики: контроллер сдвинет лису на этом же шаге.
pub fn move_character(fixed: Res<FixedTime>, mut characters: Query<MovedCharacter>) {
    let dt = fixed.step_secs();
    for (mut character, mut transform, mut animator, mut player, body) in &mut characters {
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
        // Единицы скелета → метры через масштаб модели
        let meters = transform.scale.x;
        let forward = transform.rotation * Vec3::Z;
        // Скорость для анимации: у стены или с ящиком — фактическая, лапы не скользят
        let shown = if let Some((mut controller, state)) = body {
            controller.velocity = forward * character.speed * meters;
            let actual = Vec3::new(state.velocity.x, 0.0, state.velocity.z).length() / meters;
            character.speed.min(actual)
        } else {
            transform.translation += forward * character.speed * meters * dt;
            character.speed
        };
        animator.set_float("speed", shown);
        player.speed = if shown > 0.0 && shown < WALK {
            (shown / WALK).max(0.3)
        } else {
            1.0
        };
    }
}

/// Камера следует за лисой (ИГ-12): сглаживание — у `CameraRig`. Ставится один раз —
/// перелёт (`camera fly`) следование снимает, и оно не возвращается само.
pub fn follow_camera(
    characters: Query<Entity, Added<Character>>,
    mut cameras: Query<&mut CameraRig>,
) {
    let Some(fox) = characters.iter().next() else {
        return;
    };
    for mut rig in &mut cameras {
        rig.follow = Some(fox);
        rig.follow_offset = Vec3::Y * 0.5;
    }
}

/// Порядок систем лисы в шаге логики: анимация → ввод в контроллер → физика → камера.
pub fn add_systems(app: &mut App) {
    app.add_systems(
        Stage::FixedUpdate,
        (move_character
            .after(AnimationSystems)
            .before(PhysicsSystems),),
    )
    .add_systems(
        Stage::Update,
        follow_camera.before(engine::camera::CameraSystems),
    )
    .add_systems(Stage::Startup, bind_actions)
    .add_systems(Stage::Update, attach_body);
}

/// Команда консоли `walk <x> <z> [run]` — лиса идёт в направлении мира (x, z), `walk` без
/// аргументов — снова клавиши. Для проверки сцены без окна: `console.exec=walk 0 -1`.
pub fn walk_command() -> ConsoleCommand {
    ConsoleCommand::new(
        "walk",
        "Лиса в сцене character идёт в направлении (x, z); без аргументов — клавиши",
        |world, args| {
            let scripted = match args {
                [] => None,
                [x, z, rest @ ..] => {
                    let number =
                        |v: &String| v.parse::<f32>().map_err(|_| format!("«{v}» — не число"));
                    let direction = Vec3::new(number(x)?, 0.0, number(z)?).normalize_or_zero();
                    Some((direction, rest.first().is_some_and(|r| r == "run")))
                }
                _ => return Err("использование: walk [x z [run]]".to_owned()),
            };
            let mut characters = world.query::<&mut Character>();
            let mut count = 0;
            for mut character in characters.iter_mut(world) {
                character.scripted = scripted;
                count += 1;
            }
            if count == 0 {
                return Err("лисы нет (она только в сцене character)".to_owned());
            }
            Ok(match scripted {
                Some((d, run)) => format!(
                    "лиса идёт: ({:.2}, {:.2}){}",
                    d.x,
                    d.z,
                    if run { ", бегом" } else { "" }
                ),
                None => "лиса слушает клавиши".to_owned(),
            })
        },
    )
    .with_usage("walk [x z [run]]")
}
