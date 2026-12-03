//! Команда консоли `camera` (ИГ-12): камера sandbox — `CameraRig` движка (`engine::camera`).
//! - `camera <поворот> <наклон> [расстояние]` — угол в градусах;
//! - `camera ortho|persp [расстояние]` — проекция на лету (ИГ-04);
//! - `camera shake [сила]` — тряска;
//! - `camera fly <x> <y> <z> [расстояние] [секунды]` — перелёт к точке.
//!
//! Для скриншотов без окна: `console.exec=camera 90 -20 3`.

use engine::camera::CameraRig;
use engine::math::Vec3;
use engine::prelude::*;

fn number(v: &String) -> Result<f32, String> {
    v.parse::<f32>().map_err(|_| format!("«{v}» — не число"))
}

fn rigs(world: &mut World, mut edit: impl FnMut(&mut CameraRig)) -> usize {
    let mut rigs = world.query::<&mut CameraRig>();
    let mut count = 0;
    for mut rig in rigs.iter_mut(world) {
        edit(&mut rig);
        count += 1;
    }
    count
}

pub fn camera_command() -> ConsoleCommand {
    ConsoleCommand::new(
        "camera",
        "Камера: поворот и наклон (градусы), расстояние; ortho | persp; shake [сила]; fly x y z [расстояние] [секунды]",
        |world, args| match args.first().map(String::as_str) {
            Some(mode @ ("ortho" | "persp")) => {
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
                    rigs(world, |rig| rig.distance = distance);
                }
                Ok(format!(
                    "камера: {}",
                    if mode == "ortho" { "орто" } else { "перспектива" }
                ))
            }
            Some("shake") => {
                let amount = args.get(1).map_or(Ok(0.7), number)?;
                rigs(world, |rig| rig.shake(amount));
                Ok(format!("тряска {amount}"))
            }
            Some("fly") => {
                let [x, y, z] = [1, 2, 3].map(|i| args.get(i).map_or(Err("нужно: fly x y z".to_owned()), number));
                let target = Vec3::new(x?, y?, z?);
                let distance = args.get(4).map(number).transpose()?;
                let seconds = args.get(5).map_or(Ok(1.2), number)?;
                rigs(world, |rig| rig.fly_to(target, distance, seconds));
                Ok(format!("перелёт к {target} за {seconds} с"))
            }
            _ => {
                let (yaw, pitch, distance) = match args {
                    [yaw, pitch] => (number(yaw)?, number(pitch)?, None),
                    [yaw, pitch, distance] => {
                        (number(yaw)?, number(pitch)?, Some(number(distance)?))
                    }
                    _ => {
                        return Err(
                            "использование: camera <поворот> <наклон> [расстояние] | ortho | persp | shake | fly"
                                .to_owned(),
                        );
                    }
                };
                rigs(world, |rig| {
                    rig.yaw = yaw.to_radians();
                    rig.pitch = pitch.to_radians();
                    if let Some(distance) = distance {
                        rig.distance = distance;
                    }
                    // Угол из консоли — сразу, без догоняния (скриншоты)
                    rig.snap();
                });
                Ok(format!("камера: {yaw}°, {pitch}°"))
            }
        },
    )
    .with_usage("camera <yaw> <pitch> [distance] | ortho|persp [distance] | shake [amount] | fly x y z [distance] [seconds]")
}
