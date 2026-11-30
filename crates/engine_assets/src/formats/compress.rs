//! Сжатие клипов (АН-17): лишние ключи удаляются, оставшиеся квантуются.
//!
//! - **Ключи.** Ключ лишний, если без него линейная интерполяция соседей проходит через
//!   все исходные ключи между ними в пределах допуска. Исходная дорожка тоже линейна между
//!   ключами, поэтому проверки в исходных ключах хватает: между ними ошибка не больше.
//! - **Допуск** задаётся ошибкой в пространстве скелета. Сдвиг кости смещает её и потомков
//!   на столько же; поворот смещает самого дальнего потомка на угол × расстояние до него
//!   (как «виртуальная вершина» в ACL). Поэтому у бедра допуск угла маленький, у пальца —
//!   большой.
//! - **Квантование.** Поворот — три меньших компоненты кватерниона по 15 бит и номер
//!   отброшенной (48 бит вместо 128). Сдвиг и масштаб — 16 бит на компоненту в пределах
//!   самой дорожки. Время ключей остаётся `f32`.
//!
//! Кубический сплайн не сжимается: у него касательные, и ключи glTF такого вида редки.

use engine_math::{Quat, Vec3};

use super::animation::{AnimationClip, BoneCurve, BoneSample, BoneTrack, Interpolation, Keys};
use super::skeleton::Skeleton;

/// Что двигает дорожка кости.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Translation,
    Rotation,
    Scale,
}

/// Сжатая дорожка: ключи после удаления лишних, значения квантованы.
#[derive(Debug, Clone)]
pub struct PackedCurve {
    pub channel: Channel,
    pub times: Vec<f32>,
    /// По 48 бит на ключ.
    values: Vec<[u16; 3]>,
    /// Пределы сдвига или масштаба дорожки: значение = `min + q · extent`
    /// (`extent` — размах дорожки, делённый на 65535).
    min: Vec3,
    extent: Vec3,
    step: bool,
}

impl PackedCurve {
    pub fn duration(&self) -> f32 {
        self.times.last().copied().unwrap_or(0.0)
    }

    pub(crate) fn bytes(&self) -> u64 {
        u64::try_from(self.times.len() * 4 + self.values.len() * 6 + 28).unwrap_or(u64::MAX)
    }

    pub fn key_count(&self) -> usize {
        self.times.len()
    }

    fn vector(&self, key: usize) -> Vec3 {
        let q = self.values[key];
        // `extent` уже поделён на 65535 при упаковке: здесь только умножение
        self.min + Vec3::new(f32::from(q[0]), f32::from(q[1]), f32::from(q[2])) * self.extent
    }

    fn rotation(&self, key: usize) -> Quat {
        unpack_rotation(self.values[key])
    }

    /// Значение в момент `time` с курсором ключа. Поворот между ключами — нормализованный
    /// lerp, как у несжатых дорожек костей.
    pub(crate) fn sample_with(&self, time: f32, cursor: &mut usize) -> Option<BoneSample> {
        let (index, t, _) = super::animation::locate(&self.times, time, cursor)?;
        let next = (index + 1).min(self.times.len() - 1);
        let t = if self.step { 0.0 } else { t };
        Some(match self.channel {
            Channel::Rotation => {
                let (a, b) = (self.rotation(index), self.rotation(next));
                // Упакованный кватернион — с положительной наибольшей компонентой, соседи
                // могут оказаться в разных полушариях: разворачиваем на короткую дугу
                let b = if a.dot(b) < 0.0 { -b } else { b };
                BoneSample::Rotation(a.lerp(b, t).normalize())
            }
            Channel::Translation => {
                BoneSample::Translation(self.vector(index).lerp(self.vector(next), t))
            }
            Channel::Scale => BoneSample::Scale(self.vector(index).lerp(self.vector(next), t)),
        })
    }
}

/// 15 бит на компоненту в `[-1/√2, 1/√2]`. Шагов чётное число — ноль кодируется точно.
const RANGE: f32 = std::f32::consts::FRAC_1_SQRT_2;
const STEPS: f32 = 32766.0;

/// Кватернион → 48 бит: номер наибольшей компоненты (2 бита) и три остальные по 15 бит.
/// Наибольшая восстанавливается из единичной длины; знак — положительный (q и −q — один
/// поворот).
fn pack_rotation(q: Quat) -> [u16; 3] {
    let q = q.normalize();
    let parts = q.to_array();
    let (largest, _) = parts
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .unwrap_or((3, &1.0));
    let sign = if parts[largest] < 0.0 { -1.0 } else { 1.0 };
    let mut out = [0_u16; 3];
    let mut slot = 0;
    for (index, value) in parts.iter().enumerate() {
        if index == largest {
            continue;
        }
        let unit = ((value * sign) / RANGE).clamp(-1.0, 1.0) * 0.5 + 0.5;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let bits = (unit * STEPS).round() as u16;
        out[slot] = bits;
        slot += 1;
    }
    // Номер отброшенной компоненты — в старших битах первых двух слов
    #[allow(clippy::cast_possible_truncation)]
    let index = largest as u16;
    out[0] |= (index & 1) << 15;
    out[1] |= (index >> 1) << 15;
    out
}

/// Горячий путь выборки: без циклов и без нормализации — наибольшая компонента
/// восстанавливается из единичной длины, итоговый lerp нормализует сам.
fn unpack_rotation(bits: [u16; 3]) -> Quat {
    const SCALE: f32 = 2.0 * RANGE / STEPS;
    let decode = |b: u16| f32::from(b & 0x7FFF).mul_add(SCALE, -RANGE);
    let (a, b, c) = (decode(bits[0]), decode(bits[1]), decode(bits[2]));
    let big = (1.0 - a * a - b * b - c * c).max(0.0).sqrt();
    match (bits[0] >> 15) | ((bits[1] >> 15) << 1) {
        0 => Quat::from_xyzw(big, a, b, c),
        1 => Quat::from_xyzw(a, big, b, c),
        2 => Quat::from_xyzw(a, b, big, c),
        _ => Quat::from_xyzw(a, b, c, big),
    }
}

/// Угол между поворотами. Через `atan2` разностного поворота: `acos` скалярного
/// произведения у самой единицы в f32 теряет точность.
fn angle(a: Quat, b: Quat) -> f32 {
    let d = a.inverse() * b;
    2.0 * Vec3::new(d.x, d.y, d.z).length().atan2(d.w.abs())
}

/// Индексы ключей, которые нужно оставить. `error(i, j, k)` — ошибка исходного ключа `k`
/// при интерполяции между оставленными `i` и `j`.
fn keep_keys(
    count: usize,
    tolerance: f32,
    error: impl Fn(usize, usize, usize) -> f32,
) -> Vec<usize> {
    if count <= 2 {
        return (0..count).collect();
    }
    let mut kept = vec![0];
    let mut left = 0;
    for candidate in 1..count - 1 {
        // Можно ли дотянуться от `left` до следующего ключа без `candidate`
        let right = candidate + 1;
        let fits = (left + 1..right).all(|k| error(left, right, k) <= tolerance);
        if !fits {
            kept.push(candidate);
            left = candidate;
        }
    }
    kept.push(count - 1);
    kept
}

/// Доля пути ключа `k` между ключами `i` и `j`.
fn share(times: &[f32], i: usize, j: usize, k: usize) -> f32 {
    let span = times[j] - times[i];
    if span > 0.0 {
        (times[k] - times[i]) / span
    } else {
        0.0
    }
}

/// Ступенька или линейная; кубический сплайн не сжимается.
fn is_step(interpolation: Interpolation) -> Option<bool> {
    match interpolation {
        Interpolation::Step => Some(true),
        Interpolation::Linear => Some(false),
        Interpolation::CubicSpline => None,
    }
}

/// Ключи сдвига или масштаба, которые остаются при допуске `tolerance`.
fn reduce_vectors(keys: &Keys<Vec3>, tolerance: f32) -> Option<Vec<usize>> {
    let step = is_step(keys.interpolation)?;
    let (times, values) = (&keys.times, &keys.values);
    if values.len() < times.len() || times.is_empty() {
        return None;
    }
    Some(keep_keys(times.len(), tolerance, |i, j, k| {
        let guess = if step {
            values[i]
        } else {
            values[i].lerp(values[j], share(times, i, j, k))
        };
        guess.distance(values[k])
    }))
}

/// Ключи поворота, которые остаются, и значения в одном полушарии с соседями.
fn reduce_rotations(keys: &Keys<Quat>, tolerance: f32) -> Option<(Vec<usize>, Vec<Quat>)> {
    let step = is_step(keys.interpolation)?;
    let times = &keys.times;
    if keys.values.len() < times.len() || times.is_empty() {
        return None;
    }
    // Соседние ключи — в одном полушарии: интерполяция идёт короткой дугой
    let mut values = keys.values.clone();
    for k in 1..values.len() {
        if values[k].dot(values[k - 1]) < 0.0 {
            values[k] = -values[k];
        }
    }
    let kept = keep_keys(times.len(), tolerance, |i, j, k| {
        let guess = if step {
            values[i]
        } else {
            values[i].lerp(values[j], share(times, i, j, k)).normalize()
        };
        angle(guess, values[k])
    });
    Some((kept, values))
}

fn pack_vectors(channel: Channel, keys: &Keys<Vec3>, kept: &[usize]) -> PackedCurve {
    let values = &keys.values;
    let min = kept.iter().map(|&k| values[k]).fold(Vec3::MAX, Vec3::min);
    let max = kept.iter().map(|&k| values[k]).fold(Vec3::MIN, Vec3::max);
    let extent = max - min;
    let quantize = |v: Vec3| {
        let unit = Vec3::select(extent.cmpgt(Vec3::ZERO), (v - min) / extent, Vec3::ZERO);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        unit.to_array()
            .map(|c| (c.clamp(0.0, 1.0) * 65535.0).round() as u16)
    };
    PackedCurve {
        channel,
        times: kept.iter().map(|&k| keys.times[k]).collect(),
        values: kept.iter().map(|&k| quantize(values[k])).collect(),
        min,
        extent: extent / 65535.0,
        step: keys.interpolation == Interpolation::Step,
    }
}

/// Упакованный кватернион всегда с положительной наибольшей компонентой: соседей,
/// которые после этого разошлись по полушариям, выборка развернёт сама.
fn pack_rotations(keys: &Keys<Quat>, kept: &[usize], values: &[Quat]) -> PackedCurve {
    PackedCurve {
        channel: Channel::Rotation,
        times: kept.iter().map(|&k| keys.times[k]).collect(),
        values: kept.iter().map(|&k| pack_rotation(values[k])).collect(),
        min: Vec3::ZERO,
        extent: Vec3::ZERO,
        step: keys.interpolation == Interpolation::Step,
    }
}

/// Только оставленные ключи, без квантования.
fn subset<T: super::animation::Animatable>(
    keys: &Keys<T>,
    kept: &[usize],
    values: &[T],
) -> Keys<T> {
    Keys::new(
        kept.iter().map(|&k| keys.times[k]).collect(),
        kept.iter().map(|&k| values[k]).collect(),
        keys.interpolation,
    )
}

/// Сжатая дорожка: лишние ключи удалены; с `quantize` значения ещё и упакованы.
/// `tolerance` — допуск сдвига и допуск угла (и доли масштаба).
fn compress_curve(curve: &BoneCurve, tolerance: (f32, f32), quantize: bool) -> Option<BoneCurve> {
    let (move_tolerance, turn_tolerance) = tolerance;
    Some(match curve {
        BoneCurve::Translation(keys) => {
            let kept = reduce_vectors(keys, move_tolerance)?;
            if quantize {
                BoneCurve::Packed(pack_vectors(Channel::Translation, keys, &kept))
            } else {
                BoneCurve::Translation(subset(keys, &kept, &keys.values))
            }
        }
        // Масштаб растягивает кость: допуск — как у поворота, доля длины
        BoneCurve::Scale(keys) => {
            let kept = reduce_vectors(keys, turn_tolerance)?;
            if quantize {
                BoneCurve::Packed(pack_vectors(Channel::Scale, keys, &kept))
            } else {
                BoneCurve::Scale(subset(keys, &kept, &keys.values))
            }
        }
        BoneCurve::Rotation(keys) => {
            let (kept, values) = reduce_rotations(keys, turn_tolerance)?;
            if quantize {
                BoneCurve::Packed(pack_rotations(keys, &kept, &values))
            } else {
                BoneCurve::Rotation(subset(keys, &kept, &values))
            }
        }
        BoneCurve::Packed(_) => return None,
    })
}

/// Расстояние от каждой кости до самого дальнего потомка в позе покоя (в пространстве
/// скелета). У концевой кости — длина её самой (до родителя): иначе допуск угла бесконечен.
fn reaches(skeleton: &Skeleton) -> Vec<f32> {
    let parents = skeleton.parents();
    let rest = skeleton.rest_pose();
    let mut positions: Vec<Vec3> = Vec::with_capacity(rest.len());
    let mut frames: Vec<(Vec3, Quat, Vec3)> = Vec::with_capacity(rest.len());
    for (bone, parent) in parents.iter().enumerate() {
        let local = rest[bone];
        let (position, rotation, scale) = match parent {
            Some(p) => {
                let (pp, pr, ps) = frames[usize::from(*p)];
                (
                    pp + pr * (ps * local.translation),
                    pr * local.rotation,
                    ps * local.scale,
                )
            }
            None => (local.translation, local.rotation, local.scale),
        };
        frames.push((position, rotation, scale));
        positions.push(position);
    }
    let mut reach = vec![0.0_f32; parents.len()];
    // Потомки позже родителей: идём с конца, каждый поднимает предков
    for bone in (0..parents.len()).rev() {
        let mut ancestor = parents[bone];
        while let Some(a) = ancestor {
            let a = usize::from(a);
            reach[a] = reach[a].max(positions[a].distance(positions[bone]));
            ancestor = parents[a];
        }
    }
    for bone in 0..parents.len() {
        if reach[bone] <= 0.0 {
            reach[bone] =
                parents[bone].map_or(0.0, |p| positions[usize::from(p)].distance(positions[bone]));
        }
    }
    reach
}

/// Высота скелета в позе покоя — для допуска «доля роста».
pub fn skeleton_height(skeleton: &Skeleton) -> f32 {
    reaches(skeleton).iter().copied().fold(0.0, f32::max)
}

/// Сжатый клип: ошибка позиции любой кости в пространстве скелета — около `max_error`
/// на звено цепочки (ошибки звеньев складываются в худшем случае). `quantize` — ещё и
/// упаковать значения: память меньше вдвое, выборка дороже. Свойства, кадры спрайта,
/// события и морфы не меняются.
pub fn compress(
    clip: &AnimationClip,
    skeleton: &Skeleton,
    max_error: f32,
    quantize: bool,
) -> AnimationClip {
    let reach = reaches(skeleton);
    let mut out = clip.clone();
    out.bones = clip
        .bones
        .iter()
        .map(|track| {
            let bone_reach = skeleton
                .bone(&track.bone)
                .map_or(1.0, |b| reach[usize::from(b)].max(max_error));
            let tolerance = (max_error * 0.5, max_error * 0.5 / bone_reach);
            let packed = compress_curve(&track.curve, tolerance, quantize);
            BoneTrack {
                bone: track.bone.clone(),
                curve: packed.unwrap_or_else(|| track.curve.clone()),
            }
        })
        .collect();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::BoneTransform;

    #[test]
    fn rotation_packs_into_48_bits_closely() {
        for (axis, angle) in [
            (Vec3::Y, 0.3),
            (Vec3::new(1.0, 2.0, -0.5).normalize(), 2.9),
            (Vec3::X, -1.2),
            (Vec3::Z, 3.1),
        ] {
            let q = Quat::from_axis_angle(axis, angle);
            let back = unpack_rotation(pack_rotation(q));
            assert!(super::angle(q, back) < 2e-4, "{q:?} → {back:?}");
            assert!(super::angle(-q, back) < 2e-4, "знак кватерниона не важен");
        }
    }

    #[test]
    fn straight_line_keeps_only_ends() {
        let times: Vec<f32> = (0..=10_u8).map(|i| f32::from(i) * 0.1).collect();
        let line = Keys::linear(times.clone(), times.iter().map(|&t| Vec3::X * t).collect());
        assert_eq!(
            reduce_vectors(&line, 1e-3).unwrap(),
            [0, 10],
            "прямая — два ключа"
        );
        // Ломаная — излом остаётся; упакованная выборка в изломе точна
        let bent = Keys::linear(
            times.clone(),
            times
                .iter()
                .map(|&t| Vec3::X * t + Vec3::Y * (t - 0.5).abs())
                .collect(),
        );
        let kept = reduce_vectors(&bent, 1e-3).unwrap();
        assert_eq!(kept, [0, 5, 10]);
        let packed = pack_vectors(Channel::Translation, &bent, &kept);
        let mut cursor = 0;
        let Some(BoneSample::Translation(v)) = packed.sample_with(0.5, &mut cursor) else {
            panic!("сдвиг");
        };
        assert!((v - Vec3::X * 0.5).length() < 1e-4, "{v:?}");
    }

    #[test]
    fn reach_is_distance_to_farthest_descendant() {
        let bone = |t: Vec3| BoneTransform {
            translation: t,
            ..BoneTransform::default()
        };
        // hips → knee (0.5 вниз) → foot (ещё 0.5); hips → spine (0.3 вверх)
        let skeleton = Skeleton::new([
            ("hips".to_owned(), None, bone(Vec3::Y)),
            ("knee".to_owned(), Some(0), bone(-Vec3::Y * 0.5)),
            ("foot".to_owned(), Some(1), bone(-Vec3::Y * 0.5)),
            ("spine".to_owned(), Some(0), bone(Vec3::Y * 0.3)),
        ]);
        let reach = reaches(&skeleton);
        assert!((reach[0] - 1.0).abs() < 1e-5, "таз → стопа");
        assert!((reach[1] - 0.5).abs() < 1e-5);
        assert!((reach[2] - 0.5).abs() < 1e-5, "концевая — своя длина");
        assert!((skeleton_height(&skeleton) - 1.0).abs() < 1e-5);
    }

    /// Позиции всех костей в пространстве скелета для клипа в момент `time`.
    fn positions(clip: &AnimationClip, skeleton: &Skeleton, time: f32) -> Vec<Vec3> {
        let mut locals: Vec<(Vec3, Quat, Vec3)> = skeleton
            .rest_pose()
            .iter()
            .map(|b| (b.translation, b.rotation, b.scale))
            .collect();
        for track in &clip.bones {
            let Some(bone) = skeleton.bone(&track.bone).map(usize::from) else {
                continue;
            };
            match track.sample(time) {
                Some(BoneSample::Translation(v)) => locals[bone].0 = v,
                Some(BoneSample::Rotation(q)) => locals[bone].1 = q,
                Some(BoneSample::Scale(v)) => locals[bone].2 = v,
                None => {}
            }
        }
        let mut world: Vec<(Vec3, Quat, Vec3)> = Vec::new();
        for (bone, parent) in skeleton.parents().iter().enumerate() {
            let (t, r, s) = locals[bone];
            world.push(match parent {
                Some(p) => {
                    let (pt, pr, ps) = world[usize::from(*p)];
                    (pt + pr * (ps * t), pr * r, ps * s)
                }
                None => (t, r, s),
            });
        }
        world.into_iter().map(|(t, _, _)| t).collect()
    }

    /// Клипы лисы: память меньше в разы, позиции костей в пределах допуска.
    #[test]
    #[allow(clippy::cast_precision_loss)] // отношение размеров клипов — для печати
    fn fox_clips_shrink_within_error() {
        use crate::formats::{Gltf, Skeleton};
        use crate::{AssetPlugin, AssetServer, Assets};
        use engine_core::{App, CVarSource, CVars};

        let mut app = App::new();
        {
            let mut cvars = app.world_mut().resource_mut::<CVars>();
            cvars
                .set("assets.root", "../../assets", CVarSource::LaunchArguments)
                .unwrap();
        }
        app.add_plugin(engine_net::NetPlugin)
            .add_plugin(AssetPlugin);
        // Исходные клипы: без сжатия при загрузке
        crate::ASSETS_CLIP_ERROR.set(0.0);
        app.update();
        let gltf = app
            .world()
            .resource::<AssetServer>()
            .load::<Gltf>("models/khronos/Fox/Fox.glb");
        for _ in 0..2000 {
            app.update();
            let server = app.world().resource::<AssetServer>();
            if matches!(
                server.is_loaded_with_dependencies(gltf.untyped_id()),
                Ok(true)
            ) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        crate::ASSETS_CLIP_ERROR.reset();
        let world = app.world();
        let gltf = world.resource::<Assets<Gltf>>().get_loaded(&gltf).unwrap();
        let skeleton: &Skeleton = world
            .resource::<Assets<Skeleton>>()
            .get_loaded(gltf.skeleton.as_ref().unwrap())
            .unwrap();
        let max_error = 0.001 * skeleton_height(skeleton);
        let (mut total_before, mut total_after) = (0, 0);
        for handle in &gltf.animations {
            let raw = world
                .resource::<Assets<AnimationClip>>()
                .get_loaded(handle)
                .unwrap();
            assert!(
                raw.bones
                    .iter()
                    .all(|t| !matches!(t.curve, BoneCurve::Packed(_))),
                "загружен без сжатия"
            );
            let packed = compress(raw, skeleton, max_error, false);
            let quantized = compress(raw, skeleton, max_error, true);
            let before = crate::Asset::memory_size(raw);
            let mut sizes = Vec::new();
            for (kind, clip) in [("ключи", &packed), ("квантование", &quantized)] {
                let after = crate::Asset::memory_size(clip);
                let mut worst = 0.0_f32;
                for step in 0..=60_u8 {
                    let time = raw.duration * f32::from(step) / 60.0;
                    let a = positions(raw, skeleton, time);
                    let b = positions(clip, skeleton, time);
                    worst = a
                        .iter()
                        .zip(&b)
                        .map(|(x, y)| x.distance(*y))
                        .fold(worst, f32::max);
                }
                eprintln!(
                    "{} ({kind}): {before} → {after} байт ({:.1}×), ошибка {worst:.4} при допуске {max_error:.4}",
                    raw.name,
                    before as f64 / after as f64
                );
                assert!(after < before, "{} ({kind}): {before} → {after}", raw.name);
                // Ошибки звеньев цепочки складываются; на лисе — в пределах нескольких допусков
                assert!(
                    worst <= max_error * 4.0,
                    "{} ({kind}): ошибка {worst}",
                    raw.name
                );
                sizes.push(after);
            }
            assert!(sizes[1] < sizes[0], "квантованный меньше: {sizes:?}");
            total_before += before;
            total_after += sizes[0];
        }
        // Плотная съёмка (Survey) сжимается в разы, разреженные клипы (Walk) — меньше
        assert!(
            total_after * 2 < total_before,
            "{total_before} → {total_after}"
        );
    }
}
