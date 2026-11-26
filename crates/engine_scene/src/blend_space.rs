//! Blend space (АН-08): клипы в точках пространства параметров — скорость, направление.
//! Параметр между точками смешивает соседние клипы.
//!
//! ```ignore
//! // Скорость 0 — стоит, 1.5 — идёт, 4 — бежит
//! let locomotion = BlendSpace::line([(0.0, idle), (1.5, walk), (4.0, run)]);
//! player.layer_mut(0).crossfade_space(locomotion, 0.3).set_space_position(Vec2::X * speed);
//! ```

use engine_assets::Handle;
use engine_assets::formats::AnimationClip;
use engine_math::Vec2;

/// Клипы в точках плоскости параметров. У одномерного все точки на оси X.
#[derive(Debug, Clone, PartialEq)]
pub struct BlendSpace {
    points: Vec<Vec2>,
    clips: Vec<Handle<AnimationClip>>,
}

impl BlendSpace {
    /// Одномерный: клип на каждом значении параметра (например, скорости).
    pub fn line(points: impl IntoIterator<Item = (f32, Handle<AnimationClip>)>) -> Self {
        Self::plane(
            points
                .into_iter()
                .map(|(x, clip)| (Vec2::new(x, 0.0), clip)),
        )
    }

    /// Двумерный: клип в точке плоскости (например, скорость вбок и вперёд).
    pub fn plane(points: impl IntoIterator<Item = (Vec2, Handle<AnimationClip>)>) -> Self {
        let (points, clips) = points.into_iter().unzip();
        Self { points, clips }
    }

    pub fn clips(&self) -> &[Handle<AnimationClip>] {
        &self.clips
    }

    pub fn points(&self) -> &[Vec2] {
        &self.points
    }

    /// Вес каждого клипа в точке `p`, в сумме 1 (gradient band interpolation, Johansen 2009;
    /// так считает Freeform-пространство Unity). В точке клипа его вес 1, между точками веса
    /// меняются плавно, за краями держится крайний клип. Для точек на одной прямой — обычная
    /// линейная интерполяция между соседями.
    pub(crate) fn weights(&self, p: Vec2, out: &mut Vec<f32>) {
        gradient_band(&self.points, p, out);
    }
}

/// Gradient band: вес точки `i` — наименьшая по соседям `j` доля пути от `i` к `j`,
/// которую `p` ещё не прошла; затем нормализация.
fn gradient_band(points: &[Vec2], p: Vec2, out: &mut Vec<f32>) {
    out.clear();
    for (i, &pi) in points.iter().enumerate() {
        let mut weight = 1.0_f32;
        for (j, &pj) in points.iter().enumerate() {
            let edge = pj - pi;
            let length = edge.length_squared();
            if i == j || length <= f32::EPSILON {
                continue;
            }
            weight = weight.min(1.0 - (p - pi).dot(edge) / length);
        }
        out.push(weight.max(0.0));
    }
    let sum: f32 = out.iter().sum();
    if sum > 0.0 {
        for w in out.iter_mut() {
            *w /= sum;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space(points: &[(f32, f32)]) -> Vec<Vec2> {
        points.iter().map(|&(x, y)| Vec2::new(x, y)).collect()
    }

    fn weights(points: &[Vec2], x: f32, y: f32) -> Vec<f32> {
        let mut out = Vec::new();
        gradient_band(points, Vec2::new(x, y), &mut out);
        out
    }

    fn close(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5)
    }

    #[test]
    fn line_interpolates_neighbours_and_clamps() {
        let line = space(&[(0.0, 0.0), (1.5, 0.0), (4.0, 0.0)]);
        assert!(close(
            &weights(&line, 1.0, 0.0),
            &[1.0 / 3.0, 2.0 / 3.0, 0.0]
        ));
        assert!(close(&weights(&line, 2.75, 0.0), &[0.0, 0.5, 0.5]));
        assert!(
            close(&weights(&line, 1.5, 0.0), &[0.0, 1.0, 0.0]),
            "на точке — один клип"
        );
        assert!(
            close(&weights(&line, -3.0, 0.0), &[1.0, 0.0, 0.0]),
            "левее — первый"
        );
        assert!(
            close(&weights(&line, 9.0, 0.0), &[0.0, 0.0, 1.0]),
            "правее — последний"
        );
    }

    #[test]
    fn plane_is_exact_at_points_and_sums_to_one() {
        // Стоит в центре, идёт вперёд, назад, влево, вправо
        let points = [(0.0, 0.0), (0.0, 1.0), (0.0, -1.0), (-1.0, 0.0), (1.0, 0.0)];
        let plane = space(&points);
        for (i, &(x, y)) in points.iter().enumerate() {
            let w = weights(&plane, x, y);
            assert!((w[i] - 1.0).abs() < 1e-5, "точка {i}: {w:?}");
        }
        for (x, y) in [(0.3, 0.4), (-0.7, 0.2), (0.5, -0.5), (2.0, 2.0)] {
            let w = weights(&plane, x, y);
            assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-5, "{w:?}");
            assert!(w.iter().all(|&w| w >= 0.0));
        }
        // Между «вперёд» и «вправо» — только они и центр
        let w = weights(&plane, 0.5, 0.5);
        assert!(w[2] < 1e-5 && w[3] < 1e-5, "{w:?}");
    }
}
