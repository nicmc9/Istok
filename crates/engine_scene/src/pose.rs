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
    /// Веса морфов узлов, которые двигает клип (АН-15).
    pub(crate) morphs: Morphs,
}

/// Веса морфов в позе: отрезок весов на каждую кость-узел с мешем, которую двигает клип.
/// Отрезок появляется при первой записи за шаг, начиная с нулей. Буферы переиспользуются.
#[derive(Debug, Clone, Default)]
pub(crate) struct Morphs {
    /// Кость и её отрезок в `weights`.
    slots: Vec<(u16, std::ops::Range<usize>)>,
    weights: Vec<f32>,
}

impl Morphs {
    pub(crate) fn clear(&mut self) {
        self.slots.clear();
        self.weights.clear();
    }

    /// Веса кости `bone` на `count` форм; нет — новый отрезок из нулей.
    pub(crate) fn slot(&mut self, bone: u16, count: usize) -> &mut [f32] {
        let range = if let Some((_, range)) = self.slots.iter().find(|(b, _)| *b == bone) {
            range.clone()
        } else {
            let range = self.weights.len()..self.weights.len() + count;
            self.weights.resize(range.end, 0.0);
            self.slots.push((bone, range.clone()));
            range
        };
        &mut self.weights[range]
    }

    pub(crate) fn get(&self, bone: u16) -> Option<&[f32]> {
        self.slots
            .iter()
            .find(|(b, _)| *b == bone)
            .map(|(_, range)| &self.weights[range.clone()])
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (u16, &[f32])> {
        self.slots
            .iter()
            .map(|(bone, range)| (*bone, &self.weights[range.clone()]))
    }

    /// Копия другой позы без новых выделений, когда ёмкости хватает.
    fn copy_from(&mut self, other: &Self) {
        self.slots.clone_from(&other.slots);
        self.weights.clone_from(&other.weights);
    }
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
        self.morphs.clear();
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
        // Аддитивные слои веса морфов не трогают
        self.morphs.clear();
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
        self.morphs.copy_from(&below.morphs);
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
        // Веса морфов слоя — так же, с весом слоя и маски
        for (bone, values) in layer.morphs.iter() {
            let w = weight * mask.get(usize::from(bone)).copied().unwrap_or(1.0);
            if w <= 0.0 {
                continue;
            }
            for (slot, value) in self.morphs.slot(bone, values.len()).iter_mut().zip(values) {
                *slot += (value - *slot) * w;
            }
        }
    }
}
