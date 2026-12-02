//! Декали (L-02). Декаль не симулируется: её `Transform` и есть коробка (масштаб — полный
//! размер). Локальные XY — плоскость текстуры, Z — толщина проекции. Частицы — `particles.rs`.

use engine_assets::Handle;
use engine_assets::formats::Image;
use engine_ecs::prelude::*;

use crate::Transform;

/// Проекция текстуры на то, что уже нарисовано. Коробка — `Transform`:
/// масштаб по X и Y — размер пятна, по Z — насколько глубоко оно садится в поверхность.
#[derive(Component, Debug, Clone, Reflect)]
#[reflect(Component)]
#[require(Transform)]
pub struct Decal {
    pub image: Handle<Image>,
    /// Линейный цвет, альфа — непрозрачность.
    pub color: [f32; 4],
}

impl Decal {
    pub fn new(image: Handle<Image>) -> Self {
        Self {
            image,
            color: [1.0, 1.0, 1.0, 1.0],
        }
    }
}

#[cfg(test)]
mod tests {
    use engine_math::Vec3;

    #[test]
    fn floor_decal_is_flat() {
        use crate::Transform;

        let place = Vec3::new(0.55, 0.0, 0.15);
        let matrix = Transform::from_translation(place)
            .looking_at(place + Vec3::NEG_Y, Vec3::Z)
            .with_scale(Vec3::new(1.1, 1.1, 0.3))
            .to_matrix();
        let up = matrix.z_axis.truncate();
        assert!(
            up.x.abs() < 0.05 && (up.y - 0.3).abs() < 0.05 && up.z.abs() < 0.05,
            "локальный +Z должен смотреть вверх, получилось {up:?}"
        );
    }
}
