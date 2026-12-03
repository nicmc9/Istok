//! Кадры режиссёра (ИГ-18): снимок сцены с именованного ракурса — без окна, без интерфейса,
//! своим размером. Плюс сравнение двух снимков: число отличающихся пикселей и картинка разницы.
//!
//! Снимок рисуется отдельным проходом графа в свою текстуру, поэтому окно может быть свёрнуто
//! или перекрыто. Так «было / стало» снимается после каждой правки, а агент видит кадр, даже
//! когда человек работает в другом окне.

use engine_core::sync::reply::reply;
use engine_ecs::prelude::*;
use engine_math::{Mat4, Vec3};
use engine_platform::WindowSize;
use engine_scene::{Camera, FitAxis, GlobalTransform, Shot, Transform};

use crate::command::{Capture, RenderCommand, Screenshot};
use crate::frontend::{RenderFrontend, ScreenshotReceiver};
use crate::snapshot::CameraSnapshot;

/// Кадры сцены: имя и сущность, по имени.
pub fn shots(world: &mut World) -> Vec<(String, Entity)> {
    let mut query = world.query::<(Entity, &Shot)>();
    let mut shots: Vec<(String, Entity)> = query
        .iter(world)
        .map(|(entity, shot)| (shot.name.clone(), entity))
        .collect();
    shots.sort();
    shots
}

/// Запросить снимок кадра `name`. Ответ — через несколько кадров (`try_get()`).
pub fn request_shot(world: &mut World, name: &str) -> Result<ScreenshotReceiver, String> {
    let mut query = world.query::<(&Shot, &Transform, &GlobalTransform, Option<&ChildOf>)>();
    let (shot, matrix) = query
        .iter(world)
        .find(|(shot, ..)| shot.name == name)
        .map(|(shot, transform, global, parent)| {
            // Свежесозданный кадр без родителя: GlobalTransform посчитают только в конце
            // кадра — берём Transform, он уже верный
            let matrix = if parent.is_none() {
                transform.to_matrix()
            } else {
                global.0
            };
            (shot.clone(), matrix)
        })
        .ok_or_else(|| {
            let known: Vec<String> = shots(world).into_iter().map(|(name, _)| name).collect();
            format!("кадра «{name}» нет; есть: {}", known.join(", "))
        })?;
    let (near, far) = main_camera(world).map_or_else(
        || {
            let camera = Camera::default();
            (camera.near, camera.far)
        },
        |(_, camera)| (camera.near, camera.far),
    );
    let camera = CameraSnapshot {
        prev: matrix,
        curr: matrix,
        fov: shot.fov,
        fit: FitAxis::Shorter,
        projection: engine_scene::Projection::Perspective,
        near,
        far,
    };
    capture(
        world,
        camera,
        WindowSize {
            width: shot.width,
            height: shot.height,
        },
    )
}

/// Запомнить ракурс главной камеры как кадр `name` (кадр с тем же именем — переписать).
/// Размер — `width × height`. Возвращает сущность кадра.
pub fn add_shot_from_camera(
    world: &mut World,
    name: &str,
    width: u32,
    height: u32,
) -> Result<Entity, String> {
    let (matrix, camera) = main_camera(world).ok_or("в сцене нет камеры — нечего запоминать")?;
    let (scale, rotation, translation) = matrix.to_scale_rotation_translation();
    let transform = Transform {
        translation,
        rotation,
        scale: if scale.is_finite() { scale } else { Vec3::ONE },
    };
    let shot = Shot {
        name: name.to_owned(),
        fov: camera.fov,
        width,
        height,
    };
    let existing = shots(world)
        .into_iter()
        .find_map(|(shot_name, entity)| (shot_name == name).then_some(entity));
    let entity = match existing {
        Some(entity) => {
            world.entity_mut(entity).insert((shot, transform));
            entity
        }
        None => world
            .spawn((Name::new(format!("Кадр «{name}»")), shot, transform))
            .id(),
    };
    Ok(entity)
}

/// Главная камера (с наименьшим `order`, как у рендера): мировая матрица и параметры.
fn main_camera(world: &mut World) -> Option<(Mat4, Camera)> {
    let mut query = world.query::<(&Camera, &GlobalTransform)>();
    query
        .iter(world)
        .min_by_key(|(camera, _)| camera.order)
        .map(|(camera, global)| (global.0, *camera))
}

fn capture(
    world: &mut World,
    camera: CameraSnapshot,
    size: WindowSize,
) -> Result<ScreenshotReceiver, String> {
    let Some(frontend) = world.get_non_send::<RenderFrontend>() else {
        return Err("рендера нет: приложение без RenderPlugin".to_owned());
    };
    let (tx, rx) = reply();
    frontend.send(RenderCommand::Capture(Capture {
        camera: Some(camera),
        size,
        reply: tx,
    }));
    Ok(rx)
}

/// Разница двух снимков одного размера.
#[derive(Debug, Clone)]
pub struct ImageDiff {
    /// Пикселей, у которых хотя бы один канал отличается больше допуска.
    pub different: usize,
    pub total: usize,
    /// Наибольшее отличие канала, 0–255.
    pub max_delta: u8,
    /// Картинка разницы: первый снимок блёклым серым, отличающиеся пиксели — красным
    /// (ярче — сильнее отличие).
    pub image: Screenshot,
}

impl ImageDiff {
    /// Доля отличающихся пикселей, 0–1.
    #[allow(clippy::cast_precision_loss)] // доля для человека, точность не важна
    pub fn share(&self) -> f64 {
        self.different as f64 / self.total.max(1) as f64
    }
}

/// Сравнить снимки. Пиксель «другой», если какой-то канал отличается больше `tolerance`
/// (тест картинок берёт 8 — сглаживание краёв и точность драйвера).
pub fn diff_images(a: &Screenshot, b: &Screenshot, tolerance: u8) -> Result<ImageDiff, String> {
    if (a.width, a.height) != (b.width, b.height) {
        return Err(format!(
            "размеры снимков разные: {}×{} и {}×{}",
            a.width, a.height, b.width, b.height
        ));
    }
    let mut different = 0;
    let mut max_delta = 0u8;
    let mut data = Vec::with_capacity(a.data.len());
    for (pa, pb) in a
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.data.as_chunks::<4>().0)
    {
        let delta = pa
            .iter()
            .zip(pb)
            .map(|(x, y)| x.abs_diff(*y))
            .max()
            .unwrap_or(0);
        max_delta = max_delta.max(delta);
        if delta > tolerance {
            different += 1;
            // Красный от 128 (едва) до 255 (сильно)
            data.extend_from_slice(&[128 + delta / 2, 0, 0, 255]);
        } else {
            // Серый по яркости первого снимка, приглушённый: видно, где что, но не мешает
            let luma = (u16::from(pa[0]) * 3 + u16::from(pa[1]) * 6 + u16::from(pa[2])) / 10;
            let gray = u8::try_from(luma / 3 + 40).unwrap_or(u8::MAX);
            data.extend_from_slice(&[gray, gray, gray, 255]);
        }
    }
    Ok(ImageDiff {
        different,
        total: (a.width as usize) * (a.height as usize),
        max_delta,
        image: Screenshot {
            width: a.width,
            height: a.height,
            data,
        },
    })
}

/// Читает PNG в снимок (RGBA). Только native.
pub fn load_png(path: &str) -> Result<Screenshot, String> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        Err("на Web чтение файлов не поддерживается".to_owned())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let image = image::open(path)
            .map_err(|error| format!("{path}: {error}"))?
            .to_rgba8();
        Ok(Screenshot {
            width: image.width(),
            height: image.height(),
            data: image.into_raw(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, height: u32, rgba: [u8; 4]) -> Screenshot {
        Screenshot {
            width,
            height,
            data: rgba.repeat((width * height) as usize),
        }
    }

    #[test]
    fn diff_counts_pixels_over_tolerance() {
        let a = image(4, 2, [100, 100, 100, 255]);
        let mut b = a.clone();
        b.data[0] = 105; // в допуске
        b.data[4] = 150; // второй пиксель — другой
        let diff = diff_images(&a, &b, 8).unwrap();
        assert_eq!((diff.different, diff.total, diff.max_delta), (1, 8, 50));
        assert!((diff.share() - 0.125).abs() < 1e-9);
        // Отличающийся пиксель — красный, остальные — серые
        assert_eq!(&diff.image.data[4..8], &[153, 0, 0, 255]);
        assert_eq!(diff.image.data[0], diff.image.data[1]);
    }

    #[test]
    fn diff_needs_same_size() {
        let a = image(4, 2, [0, 0, 0, 255]);
        let b = image(2, 4, [0, 0, 0, 255]);
        assert!(diff_images(&a, &b, 8).is_err());
        assert_eq!(diff_images(&a, &a, 0).unwrap().different, 0);
    }
}
