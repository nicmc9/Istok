//! Инерциализация переходов (АН-09; D. Bollo, «Inertialization», GDC 2018, Gears of War).
//!
//! Кроссфейд весь переход считает оба клипа и смешивает их. Инерциализация в момент
//! перехода запоминает, насколько старая поза отличается от новой и с какой скоростью
//! старая двигалась, а дальше считает только новый клип и прибавляет к нему разницу,
//! которая затухает до нуля за время перехода. Кривая — многочлен пятой степени: в конце
//! разница, её скорость и ускорение нулевые, в начале скорость равна скорости старой позы.

use engine_math::{Quat, Vec3};

use crate::pose::Pose;

/// Затухание одного числа от `x0` до нуля за `duration` секунд с начальной скоростью `v0`.
#[derive(Debug, Clone, Copy, Default)]
struct Quintic {
    /// Коэффициенты при t⁵, t⁴, t³, t², t и свободный член.
    coefficients: [f32; 6],
    duration: f32,
}

impl Quintic {
    /// `x0 ≥ 0` — расстояние до цели; `v0` — скорость в ту же сторону.
    fn new(x0: f32, v0: f32, duration: f32) -> Self {
        if x0 <= 1e-6 || duration <= 0.0 {
            return Self::default();
        }
        // Скорость от цели не берём: кривая уходила бы ещё дальше, а затем возвращалась
        let v0 = v0.min(0.0);
        // Быстрое приближение к цели сокращает переход — иначе кривая проскочит ноль
        let t = if v0 < 0.0 {
            duration.min(-5.0 * x0 / v0)
        } else {
            duration
        };
        let a0 = ((-8.0 * v0 * t - 20.0 * x0) / (t * t)).max(0.0);
        let (t2, t3) = (t * t, t * t * t);
        let (t4, t5) = (t3 * t, t3 * t2);
        let a = -(a0 * t2 + 6.0 * v0 * t + 12.0 * x0) / (2.0 * t5);
        let b = (3.0 * a0 * t2 + 16.0 * v0 * t + 30.0 * x0) / (2.0 * t4);
        let c = -(3.0 * a0 * t2 + 12.0 * v0 * t + 20.0 * x0) / (2.0 * t3);
        Self {
            coefficients: [a, b, c, a0 * 0.5, v0, x0],
            duration: t,
        }
    }

    fn at(&self, time: f32) -> f32 {
        if time >= self.duration {
            return 0.0;
        }
        let t = time.max(0.0);
        // [Rust] fold — схема Горнера: ((a·t + b)·t + c)·t…
        self.coefficients.iter().fold(0.0, |sum, k| sum * t + k)
    }
}

/// Разница по вектору: направление и затухание длины.
#[derive(Debug, Clone, Copy, Default)]
struct VectorOffset {
    direction: Vec3,
    curve: Quintic,
}

impl VectorOffset {
    /// Старое значение `from` (и его скорость) против нового `to`.
    fn new(from: Vec3, velocity: Vec3, to: Vec3, duration: f32) -> Self {
        let offset = from - to;
        let length = offset.length();
        if length <= 1e-6 {
            return Self::default();
        }
        let direction = offset / length;
        // Скорость разницы к нулю: со знаком минус к направлению от новой позы к старой
        let curve = Quintic::new(length, velocity.dot(direction), duration);
        Self { direction, curve }
    }

    fn at(&self, time: f32) -> Vec3 {
        self.direction * self.curve.at(time)
    }

    fn is_zero(&self) -> bool {
        self.curve.duration == 0.0
    }
}

/// Разница по повороту: полная разница и затухание её угла.
#[derive(Debug, Clone, Copy, Default)]
struct RotationOffset {
    offset: Quat,
    angle: f32,
    curve: Quintic,
}

impl RotationOffset {
    /// `from` и `previous` — старый поворот сейчас и шагом раньше, `to` — новый.
    fn new(from: Quat, previous: Quat, to: Quat, dt: f32, duration: f32) -> Self {
        let (axis, angle) = shortest(from * to.inverse()).to_axis_angle();
        if angle <= 1e-6 || !axis.is_finite() {
            return Self::default();
        }
        // Угловая скорость старой позы, проекция на ось разницы
        let velocity = if dt > 0.0 {
            let (spin_axis, spin) = shortest(from * previous.inverse()).to_axis_angle();
            spin_axis.dot(axis) * spin / dt
        } else {
            0.0
        };
        Self {
            offset: shortest(from * to.inverse()),
            angle,
            curve: Quintic::new(angle, velocity, duration),
        }
    }

    /// Доля угла — нормализованным lerp от единичного поворота, без синусов: на концах
    /// значение точное, по пути отличие от поворота на долю угла не видно.
    fn at(&self, time: f32) -> Quat {
        let share = self.curve.at(time) / self.angle;
        Quat::IDENTITY.lerp(self.offset, share)
    }

    fn is_zero(&self) -> bool {
        self.curve.duration == 0.0
    }
}

/// Кватернион с неотрицательным `w`: поворот на угол до 180° вместо обхода «длинным путём».
fn shortest(q: Quat) -> Quat {
    if q.w < 0.0 { -q } else { q }
}

#[derive(Debug, Clone, Copy, Default)]
struct BoneOffset {
    bone: usize,
    translation: VectorOffset,
    rotation: RotationOffset,
    scale: VectorOffset,
}

/// Разница одного веса морфа (АН-15): кость-узел, форма, знак и затухание.
#[derive(Debug, Clone, Copy, Default)]
struct MorphOffset {
    bone: u16,
    count: usize,
    index: usize,
    sign: f32,
    curve: Quintic,
}

/// Затухающая разница поз после перехода. Прибавляется к позе нового движения каждый шаг.
/// Хранит только кости и веса, где разница есть: остальные не стоят ничего.
#[derive(Debug, Clone, Default)]
pub(crate) struct Inertia {
    bones: Vec<BoneOffset>,
    morphs: Vec<MorphOffset>,
    elapsed: f32,
    duration: f32,
}

/// Разницы весов морфов: у узлов обеих поз. Узел, который новое движение не двигает,
/// плавно уходит к нулю.
fn morph_offsets(
    from: &Pose,
    previous: &Pose,
    to: &Pose,
    dt: f32,
    duration: f32,
) -> Vec<MorphOffset> {
    let mut out = Vec::new();
    let bones = from
        .morphs
        .iter()
        .chain(to.morphs.iter())
        .map(|(bone, _)| bone);
    let mut seen: Vec<u16> = Vec::new();
    for bone in bones {
        if seen.contains(&bone) {
            continue;
        }
        seen.push(bone);
        let old = from.morphs.get(bone).unwrap_or(&[]);
        let new = to.morphs.get(bone).unwrap_or(&[]);
        let before = previous.morphs.get(bone).unwrap_or(&[]);
        let count = old.len().max(new.len());
        for index in 0..count {
            let at = |values: &[f32]| values.get(index).copied().unwrap_or(0.0);
            let offset = at(old) - at(new);
            if offset.abs() <= 1e-6 {
                continue;
            }
            let sign = offset.signum();
            let velocity = if dt > 0.0 {
                (at(old) - at(before)) / dt
            } else {
                0.0
            };
            out.push(MorphOffset {
                bone,
                count,
                index,
                sign,
                curve: Quintic::new(offset.abs(), velocity * sign, duration),
            });
        }
    }
    out
}

impl Inertia {
    /// `from` — старая поза в момент перехода, `previous` — она же шагом `dt` раньше,
    /// `to` — новая поза в момент перехода.
    pub(crate) fn new(from: &Pose, previous: &Pose, to: &Pose, dt: f32, duration: f32) -> Self {
        let count = from.translations.len().min(to.translations.len());
        let velocity = |now: Vec3, before: Vec3| {
            if dt > 0.0 {
                (now - before) / dt
            } else {
                Vec3::ZERO
            }
        };
        let bones = (0..count)
            .filter(|&b| from.driven[b] || to.driven[b])
            .map(|b| BoneOffset {
                bone: b,
                translation: VectorOffset::new(
                    from.translations[b],
                    velocity(from.translations[b], previous.translations[b]),
                    to.translations[b],
                    duration,
                ),
                rotation: RotationOffset::new(
                    from.rotations[b],
                    previous.rotations[b],
                    to.rotations[b],
                    dt,
                    duration,
                ),
                scale: VectorOffset::new(
                    from.scales[b],
                    velocity(from.scales[b], previous.scales[b]),
                    to.scales[b],
                    duration,
                ),
            })
            .filter(|o| !(o.translation.is_zero() && o.rotation.is_zero() && o.scale.is_zero()))
            .collect();
        Self {
            bones,
            morphs: morph_offsets(from, previous, to, dt, duration),
            elapsed: 0.0,
            duration,
        }
    }

    /// Доля пройденного перехода, 0..1.
    pub(crate) fn progress(&self) -> f32 {
        if self.duration > 0.0 {
            (self.elapsed / self.duration).min(1.0)
        } else {
            1.0
        }
    }

    /// Время затухания на `dt`. `false` — разница затухла, инерцию можно убрать.
    pub(crate) fn advance(&mut self, dt: f32) -> bool {
        self.elapsed += dt;
        self.elapsed < self.duration
    }

    /// Прибавить разницу к позе: на момент `elapsed + shift` секунд после перехода.
    pub(crate) fn apply(&self, pose: &mut Pose, shift: f32) {
        let time = self.elapsed + shift;
        for offset in &self.bones {
            let bone = offset.bone;
            if bone >= pose.driven.len() {
                continue;
            }
            if !offset.translation.is_zero() {
                pose.translations[bone] += offset.translation.at(time);
            }
            if !offset.rotation.is_zero() {
                pose.rotations[bone] = offset.rotation.at(time) * pose.rotations[bone];
            }
            if !offset.scale.is_zero() {
                pose.scales[bone] += offset.scale.at(time);
            }
            pose.driven[bone] = true;
        }
        for offset in &self.morphs {
            let slot = pose.morphs.slot(offset.bone, offset.count);
            if let Some(weight) = slot.get_mut(offset.index) {
                *weight += offset.sign * offset.curve.at(time);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quintic_starts_at_offset_and_ends_flat() {
        let curve = Quintic::new(2.0, -1.0, 1.0);
        assert!((curve.at(0.0) - 2.0).abs() < 1e-6, "начало — вся разница");
        assert_eq!(curve.at(1.0), 0.0, "к концу перехода затухла");
        // Скорость в начале — заданная, в конце — нулевая
        let h = 1e-3;
        let start = (curve.at(h) - curve.at(0.0)) / h;
        assert!((start + 1.0).abs() < 1e-2, "{start}");
        let end = (curve.at(1.0 - h) - curve.at(1.0 - 2.0 * h)) / h;
        assert!(end.abs() < 1e-2, "{end}");
        // По пути не уходит за ноль
        let lowest = (0..=100)
            .map(|i| curve.at(f32::from(u8::try_from(i).unwrap()) / 100.0))
            .fold(f32::MAX, f32::min);
        assert!(lowest >= -1e-4, "{lowest}");
    }

    #[test]
    fn fast_approach_shortens_transition() {
        // Старая поза уже летит к новой: дойдёт раньше, чем за секунду, без перелёта
        let curve = Quintic::new(1.0, -20.0, 1.0);
        assert!(curve.duration < 1.0);
        assert!(curve.at(curve.duration * 0.5) >= 0.0);
    }

    #[test]
    fn rotation_offset_takes_short_way() {
        let from = Quat::from_rotation_y(0.3);
        let to = Quat::from_rotation_y(-0.2);
        let offset = RotationOffset::new(-from, -from, to, 0.0, 1.0);
        let start = offset.at(0.0) * to;
        assert!(
            offset.at(1.0).dot(Quat::IDENTITY).abs() > 0.99999,
            "в конце — без разницы"
        );
        assert!(start.dot(from).abs() > 0.9999);
        assert!(
            (offset.curve.at(0.0) - 0.5).abs() < 1e-4,
            "0.5 рад, а не 2π − 0.5"
        );
    }
}
