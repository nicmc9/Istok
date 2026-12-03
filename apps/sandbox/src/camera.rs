//! Орбитальная камера:
//! - мышь: левая кнопка — вращение, колесо — зум;
//! - тачпад: два пальца — вращение, щипок — зум;
//! - сенсорный экран: палец — вращение, щипок — зум;
//! - клавиши Q/E — зум.
//!
//! Орто-камера (ИГ-04, `camera ortho`): зум меняет размер вида так, что кадр тот же, что у
//! перспективы на этом расстоянии, а сама камера отходит далеко назад — ничто не режется
//! ближней плоскостью.

use engine::math::{Quat, Vec3};
use engine::prelude::*;

#[derive(Component, Reflect)]
#[reflect(Component)]
pub struct OrbitCamera {
    pub target: Vec3,
    pub distance: f32,
    pub yaw: f32,
    pub pitch: f32,
}

impl OrbitCamera {
    pub fn new(target: Vec3, distance: f32) -> Self {
        Self {
            target,
            distance,
            yaw: 0.35,
            pitch: -0.25,
        }
    }
}

/// Насколько орто-камера отходит назад: сцена целиком перед ближней плоскостью.
const ORTHO_BACK: f32 = 300.0;

pub fn orbit_camera(
    input: Res<Input>,
    ui: Res<Ui>,
    time: Res<Time>,
    mut cameras: Query<(&mut OrbitCamera, &mut Transform, Option<&mut Camera>)>,
) {
    const ROTATE: f32 = 0.006;
    // Мышь над отладочным интерфейсом — камеру не трогаем
    let pointer_free = !ui.wants_pointer();
    for (mut orbit, mut transform, camera) in &mut cameras {
        let mut rotate = engine::math::Vec2::ZERO;
        if pointer_free && input.button_down(MouseButton::Left) {
            rotate += input.cursor_delta();
        }
        if let Some(drag) = input.drag_delta().filter(|_| pointer_free) {
            rotate += drag;
        }
        if pointer_free {
            // Два пальца по тачпаду: «тянем» сцену за пальцами
            rotate -= input.trackpad_scroll();
        }
        orbit.yaw -= rotate.x * ROTATE;
        orbit.pitch = (orbit.pitch - rotate.y * ROTATE).clamp(-1.5, 1.5);

        let mut zoom = if pointer_free {
            input.scroll() * 0.1
        } else {
            0.0
        };
        if let Some(pinch) = input.pinch_delta() {
            zoom += pinch * 0.005;
        }
        if pointer_free {
            zoom += input.trackpad_pinch();
        }
        // Пока печатают в консоли или поле ввода — клавиши не наши
        let keys_free = !ui.wants_keyboard();
        if keys_free && input.key_down(Key::Q) {
            zoom += time.delta_secs();
        }
        if keys_free && input.key_down(Key::E) {
            zoom -= time.delta_secs();
        }
        orbit.distance = (orbit.distance * (1.0 - zoom)).clamp(0.3, 200.0);

        let rotation = Quat::from_rotation_y(orbit.yaw) * Quat::from_rotation_x(orbit.pitch);
        let mut back = orbit.distance;
        if let Some(mut camera) = camera
            && let engine::scene::Projection::Orthographic { size } = camera.projection
        {
            // Тот же кадр, что у перспективы на этом расстоянии
            let wanted = 2.0 * orbit.distance * (camera.fov * 0.5).tan();
            if (wanted - size).abs() > 1e-4 {
                camera.projection = engine::scene::Projection::Orthographic { size: wanted };
            }
            back = orbit.distance + ORTHO_BACK;
        }
        transform.translation = orbit.target + rotation * Vec3::new(0.0, 0.0, back);
        transform.rotation = rotation;
    }
}

/// Команда консоли `camera <yaw> <pitch> [distance]` — угол орбитальной камеры в градусах.
/// Для скриншотов без окна: `console.exec=camera 90 -20 3`.
pub fn camera_command() -> ConsoleCommand {
    ConsoleCommand::new(
        "camera",
        "Орбитальная камера: поворот и наклон в градусах, расстояние в метрах; ortho | persp — проекция",
        |world, args| {
            let number = |v: &String| v.parse::<f32>().map_err(|_| format!("«{v}» — не число"));
            // Перспектива ↔ орто на лету (ИГ-04); размер вида — по расстоянию орбиты
            if let Some(mode) = args.first().filter(|a| *a == "ortho" || *a == "persp") {
                let mut cameras = world.query::<&mut Camera>();
                for mut camera in cameras.iter_mut(world) {
                    camera.projection = if mode == "ortho" {
                        engine::scene::Projection::Orthographic { size: 10.0 }
                    } else {
                        engine::scene::Projection::Perspective
                    };
                }
                if let Some(distance) = args.get(1) {
                    let distance = number(distance)?;
                    let mut orbits = world.query::<&mut OrbitCamera>();
                    for mut orbit in orbits.iter_mut(world) {
                        orbit.distance = distance;
                    }
                }
                return Ok(format!("камера: {}", if mode == "ortho" { "орто" } else { "перспектива" }));
            }
            let (yaw, pitch, distance) = match args {
                [yaw, pitch] => (number(yaw)?, number(pitch)?, None),
                [yaw, pitch, distance] => (number(yaw)?, number(pitch)?, Some(number(distance)?)),
                _ => return Err("использование: camera <поворот> <наклон> [расстояние]".to_owned()),
            };
            let mut cameras = world.query::<&mut OrbitCamera>();
            for mut orbit in cameras.iter_mut(world) {
                orbit.yaw = yaw.to_radians();
                orbit.pitch = pitch.to_radians();
                if let Some(distance) = distance {
                    orbit.distance = distance;
                }
            }
            Ok(format!("камера: {yaw}°, {pitch}°"))
        },
    )
    .with_usage("camera <yaw> <pitch> [distance] | camera ortho|persp [distance]")
}
