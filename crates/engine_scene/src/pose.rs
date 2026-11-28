//! Поза скелета (АН-04): локальные трансформы костей массивами по индексу кости.

use engine_assets::formats::{BoneSample, BoneTransform};
use engine_math::{Quat, Vec3};

use crate::root_motion::RootDelta;

/// Поза скелета: локальные трансформы костей отдельными массивами по индексу кости.
/// Буферы живут в проигрывателе и переиспользуются: в установившемся шаге аллокаций нет.
#[derive(Debug, Clone, Default)]
pub(crate) struct Pose {
    pub(crate) translations: Vec<Vec3>,
    pub(crate) rotations: Vec<Quat>,
    pub(crate) scales: Vec<Vec3>,
    /// Кость двигает хотя бы один клип. Остальные кости в `Transform` не пишутся.
    pub(crate) driven: Vec<bool>,
    /// Движение, снятое с корня за шаг (root motion), смешанное, как кости.
    pub(crate) root: RootDelta,
}

impl Pose {
    /// Поза из файла, ни одна кость не тронута.
    pub(crate) fn reset(&mut self, rest: &[BoneTransform]) {
        self.translations.clear();
        self.rotations.clear();
        self.scales.clear();
        self.translations.extend(rest.iter().map(|b| b.translation));
        self.rotations.extend(rest.iter().map(|b| b.rotation));
        self.scales.extend(rest.iter().map(|b| b.scale));
        self.driven.clear();
        self.driven.resize(rest.len(), false);
        self.root = RootDelta::default();
    }

    /// Нулевая разница для аддитивного слоя: сдвиг 0, поворот и масштаб единичные.
    pub(crate) fn reset_identity(&mut self, bones: usize) {
        self.translations.clear();
        self.rotations.clear();
        self.scales.clear();
        self.translations.resize(bones, Vec3::ZERO);
        self.rotations.resize(bones, Quat::IDENTITY);
        self.scales.resize(bones, Vec3::ONE);
        self.driven.clear();
        self.driven.resize(bones, false);
    }

    /// Прибавляет разницу аддитивного слоя к костям, которые он двигает: поворот — справа,
    /// в пространстве кости; сдвиг — сложением; масштаб — умножением. Вес тянет разницу
    /// от нулевой к полной.
    pub(crate) fn accumulate(&mut self, layer: &Pose, weight: f32, mask: &[f32]) {
        for (bone, _) in layer.driven.iter().enumerate().filter(|(_, d)| **d) {
            let w = weight * mask.get(bone).copied().unwrap_or(1.0);
            if w <= 0.0 {
                continue;
            }
            self.translations[bone] += layer.translations[bone] * w;
            let rotation = Quat::IDENTITY.lerp(layer.rotations[bone], w);
            self.rotations[bone] = (self.rotations[bone] * rotation).normalize();
            self.scales[bone] *= Vec3::ONE.lerp(layer.scales[bone], w);
            self.driven[bone] = true;
        }
    }

    /// Копия значений другой позы, ни одна кость не тронута: слой считается поверх
    /// результата нижних слоёв.
    pub(crate) fn start_from(&mut self, below: &Pose) {
        self.translations.clone_from(&below.translations);
        self.rotations.clone_from(&below.rotations);
        self.scales.clone_from(&below.scales);
        self.driven.clear();
        self.driven.resize(below.driven.len(), false);
    }

    /// Значение дорожки в кость. `weight < 1` — смешивание с тем, что уже в позе
    /// (поза из файла, нижний слой или предыдущий клип при переходе).
    pub(crate) fn write(&mut self, bone: usize, sample: BoneSample, weight: f32) {
        match sample {
            BoneSample::Translation(v) => {
                let t = &mut self.translations[bone];
                *t = t.lerp(v, weight);
            }
            BoneSample::Rotation(q) => {
                let r = &mut self.rotations[bone];
                *r = r.lerp(q, weight);
            }
            BoneSample::Scale(v) => {
                let s = &mut self.scales[bone];
                *s = s.lerp(v, weight);
            }
        }
        self.driven[bone] = true;
    }

    /// Подмешивает кости, которые двигает слой, с весом слоя × вес кости в маске.
    pub(crate) fn overlay(&mut self, layer: &Pose, weight: f32, mask: &[f32]) {
        for (bone, _) in layer.driven.iter().enumerate().filter(|(_, d)| **d) {
            let w = weight * mask.get(bone).copied().unwrap_or(1.0);
            if w <= 0.0 {
                continue;
            }
            self.translations[bone] = self.translations[bone].lerp(layer.translations[bone], w);
            self.rotations[bone] = self.rotations[bone].lerp(layer.rotations[bone], w);
            self.scales[bone] = self.scales[bone].lerp(layer.scales[bone], w);
            self.driven[bone] = true;
        }
    }
}
