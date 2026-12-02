//! Луч (ИГ-05): выбор мышью и касанием, прицел, «куда кликнули на земле».
//!
//! Пересечения возвращают расстояние вдоль луча `t` (точка — [`Ray::at`]); направление
//! нормировано, поэтому `t` — метры. Луч из камеры строится обратной матрицей «проекция × вид»
//! и одинаково работает в перспективе и в орто.

use crate::{Aabb, Mat4, Plane, Vec2, Vec3};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ray {
    pub origin: Vec3,
    /// Единичный.
    pub direction: Vec3,
}

impl Ray {
    /// Луч из `origin` в сторону `direction` (нормируется).
    pub fn new(origin: Vec3, direction: Vec3) -> Self {
        Self {
            origin,
            direction: direction.normalize_or_zero(),
        }
    }

    /// Луч через точку экрана в NDC (x, y от −1 до 1, Y вверх): от ближней плоскости к дальней.
    /// `inverse_view_proj` — обратная к «проекция × вид» (глубина 0..1, как в wgpu).
    pub fn from_ndc(ndc: Vec2, inverse_view_proj: &Mat4) -> Self {
        let near = inverse_view_proj.project_point3(ndc.extend(0.0));
        let far = inverse_view_proj.project_point3(ndc.extend(1.0));
        Self::new(near, far - near)
    }

    /// Точка на расстоянии `t`.
    pub fn at(&self, t: f32) -> Vec3 {
        self.origin + self.direction * t
    }

    /// Тот же луч в другом пространстве (например, в локальном объекта: обратная мировая).
    /// Направление нормируется заново: `t` — в метрах нового пространства.
    #[must_use]
    pub fn transformed(&self, matrix: &Mat4) -> Self {
        Self::new(
            matrix.transform_point3(self.origin),
            matrix.transform_vector3(self.direction),
        )
    }

    /// Пересечение с плоскостью спереди луча. Параллельный луч — `None`.
    pub fn intersect_plane(&self, plane: &Plane) -> Option<f32> {
        let facing = plane.normal.dot(self.direction);
        if facing.abs() < 1e-8 {
            return None;
        }
        let t = -plane.distance(self.origin) / facing;
        (t >= 0.0).then_some(t)
    }

    /// Вход в AABB (метод «плит»). Начало внутри — 0.
    pub fn intersect_aabb(&self, aabb: &Aabb) -> Option<f32> {
        if aabb.is_empty() {
            return None;
        }
        // Деление на 0 даёт ±бесконечность — для «плит» это и нужно
        let inverse = self.direction.recip();
        let a = (aabb.min - self.origin) * inverse;
        let b = (aabb.max - self.origin) * inverse;
        // NaN (0 × ∞ на грани) отбрасывают min/max glam — берётся другая сторона
        let enter = a.min(b).max_element().max(0.0);
        let exit = a.max(b).min_element();
        (enter <= exit).then_some(enter)
    }

    /// Пересечение с треугольником, обе стороны (Мёллер — Трумбор).
    // Имена — как в статье алгоритма: так формулы сверяются строка в строку
    #[allow(clippy::many_single_char_names)]
    pub fn intersect_triangle(&self, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
        let edge1 = b - a;
        let edge2 = c - a;
        let p = self.direction.cross(edge2);
        let det = edge1.dot(p);
        if det.abs() < 1e-12 {
            return None;
        }
        let inverse = 1.0 / det;
        let s = self.origin - a;
        let u = s.dot(p) * inverse;
        if !(0.0..=1.0).contains(&u) {
            return None;
        }
        let q = s.cross(edge1);
        let v = self.direction.dot(q) * inverse;
        if v < 0.0 || u + v > 1.0 {
            return None;
        }
        let t = edge2.dot(q) * inverse;
        (t >= 0.0).then_some(t)
    }
}

impl Plane {
    /// Плоскость через точку с нормалью (нормируется).
    pub fn from_point_normal(point: Vec3, normal: Vec3) -> Self {
        let normal = normal.normalize_or_zero();
        Self {
            normal,
            d: -normal.dot(point),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Vec3, camera};

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn plane_hit_and_miss() {
        let ground = Plane::from_point_normal(Vec3::ZERO, Vec3::Y);
        let down = Ray::new(Vec3::new(1.0, 5.0, 2.0), Vec3::new(0.0, -1.0, 0.0));
        let t = down.intersect_plane(&ground).unwrap();
        assert!(close(t, 5.0));
        assert!(down.at(t).abs_diff_eq(Vec3::new(1.0, 0.0, 2.0), 1e-5));
        let up = Ray::new(Vec3::new(0.0, 5.0, 0.0), Vec3::Y);
        assert_eq!(up.intersect_plane(&ground), None, "плоскость позади");
        let along = Ray::new(Vec3::new(0.0, 5.0, 0.0), Vec3::X);
        assert_eq!(along.intersect_plane(&ground), None, "параллельно");
    }

    #[test]
    fn aabb_hit_inside_and_axis_parallel() {
        let unit = Aabb {
            min: Vec3::splat(-1.0),
            max: Vec3::splat(1.0),
        };
        let ray = Ray::new(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z);
        assert!(close(ray.intersect_aabb(&unit).unwrap(), 4.0));
        let inside = Ray::new(Vec3::ZERO, Vec3::X);
        assert_eq!(inside.intersect_aabb(&unit), Some(0.0));
        // Параллельно грани, мимо
        let miss = Ray::new(Vec3::new(0.0, 2.0, 5.0), -Vec3::Z);
        assert_eq!(miss.intersect_aabb(&unit), None);
        // Вдоль самой грани — касание считается попаданием
        let edge = Ray::new(Vec3::new(0.0, 1.0, 5.0), -Vec3::Z);
        assert!(edge.intersect_aabb(&unit).is_some());
        let behind = Ray::new(Vec3::new(0.0, 0.0, 5.0), Vec3::Z);
        assert_eq!(behind.intersect_aabb(&unit), None);
        assert_eq!(ray.intersect_aabb(&Aabb::EMPTY), None);
    }

    #[test]
    fn triangle_both_sides_and_edges() {
        let (a, b, c) = (Vec3::ZERO, Vec3::X, Vec3::Y);
        let front = Ray::new(Vec3::new(0.25, 0.25, 1.0), -Vec3::Z);
        assert!(close(front.intersect_triangle(a, b, c).unwrap(), 1.0));
        let back = Ray::new(Vec3::new(0.25, 0.25, -2.0), Vec3::Z);
        assert!(close(back.intersect_triangle(a, b, c).unwrap(), 2.0));
        let outside = Ray::new(Vec3::new(0.8, 0.8, 1.0), -Vec3::Z);
        assert_eq!(outside.intersect_triangle(a, b, c), None);
    }

    #[test]
    fn ray_from_screen_center_perspective_and_ortho() {
        let view = camera::look_at(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO, Vec3::Y);
        for proj in [
            camera::perspective(1.0, 1.5, 0.1, 100.0),
            camera::orthographic(-5.0, 5.0, -3.0, 3.0, 0.1, 100.0),
        ] {
            let inverse = (proj * view).inverse();
            let ray = Ray::from_ndc(Vec2::ZERO, &inverse);
            assert!(ray.direction.abs_diff_eq(-Vec3::Z, 1e-4), "{ray:?}");
            assert!(close(ray.origin.z, 9.9));
            // Точка, спроецированная на экран, лежит на луче через этот же пиксель
            let point = Vec3::new(1.0, -0.5, 2.0);
            let ndc = (proj * view).project_point3(point);
            let through = Ray::from_ndc(ndc.truncate(), &inverse);
            let t = (point - through.origin).dot(through.direction);
            assert!(through.at(t).abs_diff_eq(point, 1e-3));
        }
        // В орто лучи параллельны
        let inverse = (camera::orthographic(-5.0, 5.0, -3.0, 3.0, 0.1, 100.0) * view).inverse();
        let side = Ray::from_ndc(Vec2::new(0.9, -0.9), &inverse);
        assert!(side.direction.abs_diff_eq(-Vec3::Z, 1e-4));
        assert!(close(side.origin.x, 4.5));
    }

    #[test]
    fn transformed_ray_keeps_hit_point() {
        let world = Mat4::from_scale_rotation_translation(
            Vec3::splat(2.0),
            crate::Quat::from_rotation_y(0.7),
            Vec3::new(3.0, 0.0, -1.0),
        );
        let unit = Aabb {
            min: Vec3::splat(-0.5),
            max: Vec3::splat(0.5),
        };
        let ray = Ray::new(Vec3::new(3.0, 0.2, 10.0), -Vec3::Z);
        let local = ray.transformed(&world.inverse());
        let t = local.intersect_aabb(&unit).unwrap();
        let hit = world.transform_point3(local.at(t));
        // Точка входа лежит на исходном луче
        let along = (hit - ray.origin).dot(ray.direction);
        assert!(ray.at(along).abs_diff_eq(hit, 1e-4));
    }
}
