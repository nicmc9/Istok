//! Проигрыватель анимаций (АН-03): один клип — кости, свойства, кадры спрайта и события.
//!
//! ```ignore
//! player.crossfade(gltf.animations[1].clone(), 0.3); // плавный переход за 0.3 с
//! ```
//!
//! - Кости ([`SkeletonBones`] на сущности проигрывателя) — клип ищет их по имени, поэтому
//!   клип из одного файла играет на другой модели с тем же скелетом (АН-02).
//! - Свойства — поля компонентов этой же сущности, пишет `property::apply_properties`.
//! - Кадр спрайта — номер и UV у проигрывателя; в `Sprite` их переносит плагин 2D.
//! - События — сообщения [`AnimEvent`], когда время клипа проходит метку.
//!
//! Время идёт на фиксированном шаге логики — анимация детерминирована, как физика.
//! При переходе `crossfade` кости смешиваются, а свойства, кадр и события берутся только
//! у нового клипа.

use engine_assets::formats::{AnimationClip, BoneSample, Channel, Skeleton};
use engine_assets::{Assets, Handle};
use engine_core::FixedTime;
use engine_ecs::prelude::*;
use engine_math::{Vec2, Vec3};

use crate::BlendSpace;
use crate::inertia::Inertia;
use crate::pose::Pose;
use crate::root_motion::{RootMotion, RootSampling, RootState, turn_track};

use crate::{MorphWeights, Transform};

/// Кости развёрнутого скелета: индекс кости в [`Skeleton`] → сущность.
/// Добавляется на корень `SceneRoot` при развёртывании, если в файле есть скелет.
#[derive(Component, Debug, Clone)]
pub struct SkeletonBones {
    pub skeleton: Handle<Skeleton>,
    pub entities: Vec<Entity>,
}

/// Клип прошёл метку события. `entity` — сущность проигрывателя.
#[derive(Message, Debug, Clone, PartialEq)]
pub struct AnimEvent {
    pub entity: Entity,
    pub name: String,
}

/// Клип без зацикливания дошёл до конца (ИГ-13) — один раз: дальше время стоит на краю.
/// Пошаговой игре — ждать конец удара без таймеров. Обратный ход — дошёл до начала.
#[derive(Message, Debug, Clone, PartialEq)]
pub struct ClipFinished {
    pub entity: Entity,
    pub layer: usize,
    pub clip: Handle<AnimationClip>,
}

/// Шаг дошёл до края клипа без зацикливания (только что, а не стоял на нём).
pub(crate) fn reached_end(step: Step, duration: f32) -> bool {
    if step.looping || duration <= 0.0 {
        return false;
    }
    let to = step.from + step.delta;
    (step.delta > 0.0 && step.from < duration && to >= duration)
        || (step.delta < 0.0 && step.from > 0.0 && to <= 0.0)
}

#[derive(Debug, Clone)]
pub(crate) struct Playing {
    pub(crate) clip: Handle<AnimationClip>,
    pub(crate) time: f32,
    /// Кость для каждой дорожки костей клипа; `None` — в скелете нет такой кости.
    /// Пусто, пока клип и скелет не загрузились.
    bones: Vec<Option<u16>>,
    /// Курсор ключа для каждой дорожки костей: с него начинается поиск на следующем шаге.
    cursors: Vec<usize>,
    /// Опорное значение каждой дорожки для аддитивного слоя; пусто у обычного.
    references: Vec<BoneSample>,
    /// Кость-узел для каждой дорожки весов морфов и курсор её ключа.
    morph_bones: Vec<Option<u16>>,
    morph_cursors: Vec<usize>,
}

impl Playing {
    fn new(clip: Handle<AnimationClip>) -> Self {
        Self {
            clip,
            time: 0.0,
            bones: Vec::new(),
            cursors: Vec::new(),
            references: Vec::new(),
            morph_bones: Vec::new(),
            morph_cursors: Vec::new(),
        }
    }

    /// Сопоставить дорожки заново на следующем шаге (сменился режим слоя).
    fn unbind(&mut self) {
        self.bones.clear();
        self.references.clear();
        self.morph_bones.clear();
    }
}

/// Какие кости двигает слой: поддеревья скелета от названных костей.
///
/// ```ignore
/// BoneMask::subtree("mixamorig:Spine") // верх тела: позвоночник, руки, голова
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoneMask {
    roots: Vec<String>,
}

impl BoneMask {
    /// Кость и все её потомки.
    pub fn subtree(bone: impl Into<String>) -> Self {
        Self {
            roots: vec![bone.into()],
        }
    }

    /// Ещё одно поддерево.
    #[must_use]
    pub fn and_subtree(mut self, bone: impl Into<String>) -> Self {
        self.roots.push(bone.into());
        self
    }

    /// Вес каждой кости скелета: 1 — в маске, 0 — нет. Родитель в скелете раньше
    /// потомка, поэтому хватает одного прохода.
    fn resolve(&self, skeleton: &Skeleton, weights: &mut Vec<f32>) {
        weights.clear();
        for (bone, (name, parent)) in skeleton.names().iter().zip(skeleton.parents()).enumerate() {
            let inherited = parent.map_or(0.0, |p| weights[usize::from(p)]);
            let own = if self.roots.iter().any(|r| r == name) {
                1.0
            } else {
                0.0
            };
            debug_assert_eq!(weights.len(), bone);
            weights.push(f32::max(inherited, own));
        }
    }
}

/// Вид идущего перехода слоя.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerTransition {
    Crossfade,
    Inertialize,
}

/// Как слой ложится на нижние.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
pub enum LayerBlend {
    /// Заменяет нижние слои на костях маски (с весом слоя).
    #[default]
    Override,
    /// Прибавляет к нижним слоям разницу между клипом и опорной позой: дыхание, отдача,
    /// наклон поверх любой позы.
    Additive(AdditiveReference),
}

/// Относительно чего считается разница аддитивного клипа.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
pub enum AdditiveReference {
    /// Первый кадр самого клипа (как по умолчанию в Unity и Unreal).
    #[default]
    FirstFrame,
    /// Поза скелета из файла.
    RestPose,
}

/// Шаг времени клипа — для событий: откуда и сколько секунд клипа пройдено
/// (может быть больше длительности и отрицательным).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Step {
    pub(crate) from: f32,
    pub(crate) delta: f32,
    pub(crate) looping: bool,
}

/// Что играет слой: один клип или blend space.
#[derive(Debug, Clone)]
enum Motion {
    Clip(Playing),
    Space(SpacePlaying),
}

/// Blend space в проигрывании: у каждого клипа своё сопоставление костей и курсоры,
/// время общее — доля цикла.
#[derive(Debug, Clone)]
struct SpacePlaying {
    space: BlendSpace,
    position: Vec2,
    /// Доля цикла 0..1, общая для всех клипов: так шаги разных клипов совпадают по фазе.
    phase: f32,
    /// Перемотка в секундах — в долю цикла переводится на шаге, когда известна длительность.
    seek: Option<f32>,
    clips: Vec<Playing>,
    weights: Vec<f32>,
    /// Клип с наибольшим весом: его события, свойства и кадр спрайта.
    dominant: usize,
    /// Длительность цикла смеси на последнем шаге, секунды.
    cycle: f32,
}

impl SpacePlaying {
    fn new(space: BlendSpace) -> Self {
        let clips = space.clips().iter().cloned().map(Playing::new).collect();
        Self {
            space,
            position: Vec2::ZERO,
            phase: 0.0,
            seek: None,
            clips,
            weights: Vec::new(),
            dominant: 0,
            cycle: 0.0,
        }
    }
}

/// Результат шага движения: клип для событий, свойств и спрайта, время в нём, шаг.
struct Advanced<'a> {
    clip: &'a AnimationClip,
    time: f32,
    step: Step,
}

/// Как движение пишет кости в позу.
#[derive(Clone, Copy)]
struct Sampling<'s> {
    skeleton: Option<&'s Skeleton>,
    mask: &'s [f32],
    additive: Option<AdditiveReference>,
    /// Корень, с которого снимается движение (root motion); только у базового слоя.
    root: Option<RootSampling>,
}

impl Motion {
    fn handles(&self, clip: &Handle<AnimationClip>) -> bool {
        matches!(self, Self::Clip(playing) if playing.clip == *clip)
    }

    /// Ведущий клип и время в нём.
    fn lead(&self) -> Option<(&Handle<AnimationClip>, f32)> {
        let playing = match self {
            Self::Clip(playing) => playing,
            Self::Space(space) => space.clips.get(space.dominant)?,
        };
        Some((&playing.clip, playing.time))
    }

    fn seek(&mut self, time: f32) {
        match self {
            Self::Clip(playing) => playing.time = time.max(0.0),
            Self::Space(space) => space.seek = Some(time.max(0.0)),
        }
    }

    fn unbind(&mut self) {
        match self {
            Self::Clip(playing) => playing.unbind(),
            Self::Space(space) => space.clips.iter_mut().for_each(Playing::unbind),
        }
    }

    /// Время на `dt` и кости в позу с весом `weight` поверх того, что в ней уже есть.
    fn advance<'a>(
        &mut self,
        dt: f32,
        looping: bool,
        weight: f32,
        clips: &'a Assets<AnimationClip>,
        sampling: Sampling,
        pose: &mut Pose,
    ) -> Option<Advanced<'a>> {
        match self {
            Self::Clip(playing) => {
                let clip = clips.get_loaded(&playing.clip)?;
                let from = playing.time;
                let to = advance(from, dt, clip.duration, looping);
                playing.time = to;
                let step = Step {
                    from,
                    delta: dt,
                    looping,
                };
                if let Some(skeleton) = sampling.skeleton {
                    sample_bones(clip, playing, skeleton, weight, pose, sampling, step);
                }
                Some(Advanced {
                    clip,
                    time: to,
                    step,
                })
            }
            Self::Space(space) => space.advance(dt, looping, weight, clips, sampling, pose),
        }
    }
}

impl SpacePlaying {
    fn advance<'a>(
        &mut self,
        dt: f32,
        looping: bool,
        weight: f32,
        clips: &'a Assets<AnimationClip>,
        sampling: Sampling,
        pose: &mut Pose,
    ) -> Option<Advanced<'a>> {
        self.space.weights(self.position, &mut self.weights);
        // Клип, который ещё грузится, в смеси не участвует
        for (w, playing) in self.weights.iter_mut().zip(&self.clips) {
            if clips.get_loaded(&playing.clip).is_none() {
                *w = 0.0;
            }
        }
        let duration = |p: &Playing| clips.get_loaded(&p.clip).map_or(0.0, |c| c.duration);
        let total: f32 = self.weights.iter().sum();
        let cycle: f32 = self
            .weights
            .iter()
            .zip(&self.clips)
            .map(|(w, p)| w * duration(p))
            .sum::<f32>()
            / total.max(f32::EPSILON);
        if total <= 0.0 || cycle <= 0.0 {
            return None;
        }
        self.cycle = cycle;
        if let Some(seconds) = self.seek.take() {
            self.phase = (seconds / cycle).rem_euclid(1.0);
        }
        let from = self.phase;
        let phase = advance(from, dt / cycle, 1.0, looping);
        self.phase = phase;
        self.dominant = self
            .weights
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map_or(0, |(i, _)| i);

        // Взвешенное среднее клипов, поверх того, что в позе (вес `1 − weight`):
        // каждый следующий клип подмешивается с долей своего веса в набранной сумме
        let mut gathered = 1.0 - weight;
        for (w, playing) in self.weights.iter().zip(&mut self.clips) {
            let Some(clip) = clips.get_loaded(&playing.clip) else {
                continue;
            };
            playing.time = phase * clip.duration;
            let share = weight * w / total;
            if share <= 0.0 {
                continue;
            }
            gathered += share;
            if let Some(skeleton) = sampling.skeleton {
                let step = Step {
                    from: from * clip.duration,
                    delta: dt / cycle * clip.duration,
                    looping,
                };
                let share = share / gathered;
                sample_bones(clip, playing, skeleton, share, pose, sampling, step);
            }
        }
        let lead = &self.clips[self.dominant];
        let clip = clips.get_loaded(&lead.clip)?;
        Some(Advanced {
            clip,
            time: lead.time,
            // Доля цикла — общая у клипов смеси: события ведущего клипа берутся на том же
            // отрезке фазы, поэтому смена ведущего не повторяет и не пропускает метки
            step: Step {
                from: from * clip.duration,
                delta: dt / cycle * clip.duration,
                looping,
            },
        })
    }
}

/// Что играл слой до перехода инерциализацией.
#[derive(Debug, Clone)]
struct Transition {
    current: Option<Motion>,
    fading: Option<Motion>,
    /// Вес `current` в незаконченном кроссфейде.
    fade_weight: f32,
    duration: f32,
}

/// Движения слоя в позу: доигрывающее с весом 1, текущее — с весом перехода.
#[allow(clippy::too_many_arguments)] // разобранный слой: движения, вес, время и куда писать
fn sample_motions<'a>(
    current: Option<&mut Motion>,
    fading: Option<&mut Motion>,
    fade_weight: f32,
    dt: f32,
    looping: bool,
    clips: &'a Assets<AnimationClip>,
    sampling: Sampling,
    pose: &mut Pose,
) -> Option<Advanced<'a>> {
    if let Some(fading) = fading {
        fading.advance(dt, looping, 1.0, clips, sampling, pose);
    }
    current?.advance(dt, looping, fade_weight, clips, sampling, pose)
}

/// Слой анимации: свой клип или blend space, свой переход, вес и маска костей.
///
/// Слой 0 — база, он двигает весь скелет. Слои выше считаются поверх результата нижних
/// и подмешиваются с весом `weight` × вес кости в маске (как override-слои в Unreal и Unity).
#[derive(Debug, Clone)]
pub struct AnimationLayer {
    current: Option<Motion>,
    /// Предыдущее движение во время перехода: доигрывает с убывающим весом.
    fading: Option<Motion>,
    fade_duration: f32,
    fade_elapsed: f32,
    mask: Option<BoneMask>,
    /// Вес каждой кости по маске; пусто — ещё не разрешена для скелета.
    mask_weights: Vec<f32>,
    blend: LayerBlend,
    /// Ведущий клип и его последний шаг — для событий; `None` — время не шло.
    step: Option<(Handle<AnimationClip>, Step)>,
    /// Переход инерциализацией, который ждёт шага: позы считаются, когда известен скелет.
    transition: Option<Box<Transition>>,
    /// Затухающая разница после инерциализации.
    inertia: Option<Inertia>,
    /// Вес слоя: 0 — не влияет, 1 — заменяет нижние слои на костях маски.
    pub weight: f32,
    pub looping: bool,
}

impl Default for AnimationLayer {
    fn default() -> Self {
        Self {
            current: None,
            fading: None,
            fade_duration: 0.0,
            fade_elapsed: 0.0,
            mask: None,
            mask_weights: Vec::new(),
            blend: LayerBlend::Override,
            step: None,
            transition: None,
            inertia: None,
            weight: 1.0,
            looping: true,
        }
    }
}

impl AnimationLayer {
    /// Сразу переключиться на клип.
    pub fn play(&mut self, clip: Handle<AnimationClip>) -> &mut Self {
        self.start(Motion::Clip(Playing::new(clip)))
    }

    /// Плавно перейти на клип за `duration` секунд.
    pub fn crossfade(&mut self, clip: Handle<AnimationClip>, duration: f32) -> &mut Self {
        if self.current.as_ref().is_some_and(|m| m.handles(&clip)) {
            return self;
        }
        self.fade_to(Motion::Clip(Playing::new(clip)), duration)
    }

    /// Сразу переключиться на blend space. Точка в нём — [`Self::set_space_position`].
    pub fn play_space(&mut self, space: BlendSpace) -> &mut Self {
        self.start(Motion::Space(SpacePlaying::new(space)))
    }

    /// Плавно перейти на blend space за `duration` секунд.
    pub fn crossfade_space(&mut self, space: BlendSpace, duration: f32) -> &mut Self {
        self.fade_to(Motion::Space(SpacePlaying::new(space)), duration)
    }

    /// Перейти на клип инерциализацией за `duration` секунд: дальше считается только
    /// новый клип, а разница со старой позой затухает (дешевле кроссфейда, АН-09).
    pub fn inertialize(&mut self, clip: Handle<AnimationClip>, duration: f32) -> &mut Self {
        if self.current.as_ref().is_some_and(|m| m.handles(&clip)) {
            return self;
        }
        self.inertialize_to(Motion::Clip(Playing::new(clip)), duration)
    }

    /// Перейти на blend space инерциализацией за `duration` секунд.
    pub fn inertialize_space(&mut self, space: BlendSpace, duration: f32) -> &mut Self {
        self.inertialize_to(Motion::Space(SpacePlaying::new(space)), duration)
    }

    /// Перейти на клип, даже если он уже играет (вход в состояние графа начинает клип
    /// заново). `duration` 0 — сразу.
    pub(crate) fn enter_clip(
        &mut self,
        clip: Handle<AnimationClip>,
        duration: f32,
        crossfade: bool,
    ) {
        self.enter(Motion::Clip(Playing::new(clip)), duration, crossfade);
    }

    pub(crate) fn enter_space(&mut self, space: BlendSpace, duration: f32, crossfade: bool) {
        self.enter(Motion::Space(SpacePlaying::new(space)), duration, crossfade);
    }

    fn enter(&mut self, motion: Motion, duration: f32, crossfade: bool) {
        if duration <= 0.0 {
            self.start(motion);
        } else if crossfade {
            self.fade_to(motion, duration);
        } else {
            self.inertialize_to(motion, duration);
        }
    }

    /// Текущий blend space, если слой играет его.
    pub(crate) fn current_space(&self) -> Option<&BlendSpace> {
        match self.current.as_ref()? {
            Motion::Space(space) => Some(&space.space),
            Motion::Clip(_) => None,
        }
    }

    fn inertialize_to(&mut self, motion: Motion, duration: f32) -> &mut Self {
        let duration = duration.max(1e-3);
        if let Some(transition) = self.transition.as_mut() {
            // Два перехода до шага: старая поза — та, что была до первого
            transition.duration = duration;
            self.current = Some(motion);
            return self;
        }
        let fade_weight = if self.fading.is_some() {
            (self.fade_elapsed / self.fade_duration).min(1.0)
        } else {
            1.0
        };
        self.transition = Some(Box::new(Transition {
            current: self.current.replace(motion),
            fading: self.fading.take(),
            fade_weight,
            duration,
        }));
        self
    }

    /// Точка в blend space (у одномерного — `x`). Без blend space ничего не делает.
    pub fn set_space_position(&mut self, position: Vec2) -> &mut Self {
        if let Some(Motion::Space(space)) = self.current.as_mut() {
            space.position = position;
        }
        self
    }

    fn start(&mut self, motion: Motion) -> &mut Self {
        self.current = Some(motion);
        self.fading = None;
        self.transition = None;
        self.inertia = None;
        self
    }

    fn fade_to(&mut self, motion: Motion, duration: f32) -> &mut Self {
        // Разница от инерциализации продолжает затухать поверх кроссфейда
        self.transition = None;
        self.fading = self.current.take();
        self.current = Some(motion);
        self.fade_duration = duration.max(1e-3);
        self.fade_elapsed = 0.0;
        self
    }

    /// Поставить текущее движение на `time` секунд от начала. У blend space — секунды
    /// цикла смеси, в долю цикла они переводятся на ближайшем шаге.
    pub fn seek(&mut self, time: f32) -> &mut Self {
        if let Some(current) = self.current.as_mut() {
            current.seek(time);
        }
        self
    }

    /// Остановить слой: движения нет, кости он больше не двигает.
    pub fn stop(&mut self) -> &mut Self {
        self.current = None;
        self.fading = None;
        self.transition = None;
        self.inertia = None;
        self
    }

    /// Какие кости двигает слой. `None` — все. У базового слоя маска не действует.
    pub fn set_mask(&mut self, mask: Option<BoneMask>) -> &mut Self {
        self.mask = mask;
        self.mask_weights.clear();
        self
    }

    /// Заменять нижние слои или прибавлять к ним. У базового слоя не действует.
    pub fn set_blend(&mut self, blend: LayerBlend) -> &mut Self {
        if self.blend != blend {
            self.blend = blend;
            // Опорные значения дорожек зависят от режима
            self.current
                .iter_mut()
                .chain(&mut self.fading)
                .for_each(Motion::unbind);
        }
        self
    }

    pub fn blend(&self) -> LayerBlend {
        self.blend
    }

    pub fn set_weight(&mut self, weight: f32) -> &mut Self {
        self.weight = weight.clamp(0.0, 1.0);
        self
    }

    /// Текущий клип; у blend space — клип с наибольшим весом.
    pub fn current_clip(&self) -> Option<&Handle<AnimationClip>> {
        self.current.as_ref()?.lead().map(|(clip, _)| clip)
    }

    /// Время текущего клипа, секунды; у blend space — клипа с наибольшим весом.
    pub fn time(&self) -> f32 {
        self.current
            .as_ref()
            .and_then(Motion::lead)
            .map_or(0.0, |(_, time)| time)
    }

    /// Идущий переход и его доля (0..1) — для отладки (АН-18).
    pub fn transition(&self) -> Option<(LayerTransition, f32)> {
        if self.fading.is_some() {
            let progress = (self.fade_elapsed / self.fade_duration).min(1.0);
            return Some((LayerTransition::Crossfade, progress));
        }
        self.inertia
            .as_ref()
            .map(|inertia| (LayerTransition::Inertialize, inertia.progress()))
    }

    /// Играет ли слой blend space.
    pub fn is_space(&self) -> bool {
        self.current_space().is_some()
    }

    /// Длительность текущего движения: клипа или цикла blend space. `None` — клип
    /// ещё грузится или blend space ещё не делал шага.
    /// Сколько секунд до конца текущего движения (у зацикленного — до конца круга).
    /// `None` — ничего не играет или клип ещё грузится.
    pub fn remaining(&self, clips: &Assets<AnimationClip>) -> Option<f32> {
        let duration = self.motion_duration(clips)?;
        Some((duration - self.time()).max(0.0))
    }

    pub fn motion_duration(&self, clips: &Assets<AnimationClip>) -> Option<f32> {
        match self.current.as_ref()? {
            Motion::Clip(playing) => clips.get_loaded(&playing.clip).map(|c| c.duration),
            Motion::Space(space) => (space.cycle > 0.0).then_some(space.cycle),
        }
    }

    /// Слой что-то играет.
    pub(crate) fn is_playing(&self) -> bool {
        self.current.is_some()
    }

    fn additive(&self) -> Option<AdditiveReference> {
        match self.blend {
            LayerBlend::Override => None,
            LayerBlend::Additive(reference) => Some(reference),
        }
    }

    /// Время слоя на `dt`, его движения — в `pose`. Возвращает ведущий клип и время в нём.
    fn advance<'a>(
        &mut self,
        dt: f32,
        clips: &'a Assets<AnimationClip>,
        skeleton: Option<&Skeleton>,
        root: Option<RootSampling>,
        pose: &mut Pose,
    ) -> Option<(&'a AnimationClip, f32)> {
        let looping = self.looping;
        let sampling = Sampling {
            skeleton,
            mask: &self.mask_weights,
            additive: self.additive(),
            root,
        };
        self.step = None;
        if let Some(transition) = self.transition.take()
            && skeleton.is_some()
        {
            // Старая поза сейчас и шагом раньше, новая — сейчас. Копии позы — только
            // в кадре перехода
            let (mut from, mut previous, mut to) = (pose.clone(), pose.clone(), pose.clone());
            let Transition {
                mut current,
                mut fading,
                fade_weight: weight,
                duration,
            } = *transition;
            sample_motions(
                current.as_mut(),
                fading.as_mut(),
                weight,
                0.0,
                looping,
                clips,
                sampling,
                &mut from,
            );
            sample_motions(
                current.as_mut(),
                fading.as_mut(),
                weight,
                -dt,
                looping,
                clips,
                sampling,
                &mut previous,
            );
            if let Some(inertia) = &self.inertia {
                inertia.apply(&mut from, 0.0);
                inertia.apply(&mut previous, -dt);
            }
            sample_motions(
                self.current.as_mut(),
                None,
                1.0,
                0.0,
                looping,
                clips,
                sampling,
                &mut to,
            );
            self.inertia = Some(Inertia::new(&from, &previous, &to, dt, duration));
        }
        // Переход: вес нового движения растёт от 0 до 1
        let mut weight = 1.0;
        if self.fading.is_some() {
            self.fade_elapsed += dt;
            weight = (self.fade_elapsed / self.fade_duration).min(1.0);
            if weight >= 1.0 {
                self.fading = None;
            }
        }
        if let Some(fading) = self.fading.as_mut() {
            fading.advance(dt, looping, 1.0, clips, sampling, pose);
        }
        let advanced = self
            .current
            .as_mut()
            .and_then(|current| current.advance(dt, looping, weight, clips, sampling, pose));
        if let Some(inertia) = self.inertia.as_mut() {
            if inertia.advance(dt) {
                inertia.apply(pose, 0.0);
            } else {
                self.inertia = None;
            }
        }
        let current = self.current.as_mut()?;
        let advanced = advanced?;
        if dt != 0.0
            && let Some((clip, _)) = current.lead()
        {
            self.step = Some((clip.clone(), advanced.step));
        }
        Some((advanced.clip, advanced.time))
    }
}

/// Проигрыватель клипов на сущности: слои от базового вверх. Кости — если на ней есть
/// [`SkeletonBones`] (корень развёрнутой сцены glTF). В сцену не пишется: это состояние
/// проигрывания.
///
/// ```ignore
/// let mut player = AnimationPlayer::new(run);
/// player.layer_mut(1).play(attack).set_mask(Some(BoneMask::subtree("mixamorig:Spine")));
/// ```
///
/// `play`, `crossfade` и `seek` самого проигрывателя работают с базовым слоем.
/// Свойства и кадр спрайта берутся из базового слоя, события — из всех слоёв с весом.
#[derive(Component, Debug, Clone)]
pub struct AnimationPlayer {
    layers: Vec<AnimationLayer>,
    /// Кадр спрайта текущего клипа: номер и UV. `None`, пока кадр не выбран.
    sprite: Option<(usize, [f32; 4])>,
    pub(crate) pose: Pose,
    /// Позы слоёв выше базового, по одной на слой.
    layer_poses: Vec<Pose>,
    /// Root motion (АН-12): движение корня из базового слоя → движение сущности.
    pub(crate) root: Option<RootState>,
    /// LOD (АН-16): считать ли позу на этом шаге.
    pub(crate) lod: crate::lod::Lod,
    pub speed: f32,
    pub paused: bool,
}

impl Default for AnimationPlayer {
    fn default() -> Self {
        Self {
            layers: vec![AnimationLayer::default()],
            sprite: None,
            pose: Pose::default(),
            layer_poses: Vec::new(),
            root: None,
            lod: crate::lod::Lod::default(),
            speed: 1.0,
            paused: false,
        }
    }
}

impl AnimationPlayer {
    /// Проигрыватель, который сразу играет клип.
    pub fn new(clip: Handle<AnimationClip>) -> Self {
        let mut player = Self::default();
        player.play(clip);
        player
    }

    /// Базовый слой сразу переключается на клип.
    pub fn play(&mut self, clip: Handle<AnimationClip>) -> &mut Self {
        self.layers[0].play(clip);
        self.sprite = None;
        self
    }

    /// Поставить клип базового слоя на `time` секунд от начала.
    pub fn seek(&mut self, time: f32) {
        self.layers[0].seek(time);
    }

    /// Базовый слой плавно переходит на клип за `duration` секунд.
    pub fn crossfade(&mut self, clip: Handle<AnimationClip>, duration: f32) -> &mut Self {
        self.layers[0].crossfade(clip, duration);
        self
    }

    /// Базовый слой переходит на клип инерциализацией за `duration` секунд (АН-09).
    pub fn inertialize(&mut self, clip: Handle<AnimationClip>, duration: f32) -> &mut Self {
        self.layers[0].inertialize(clip, duration);
        self
    }

    pub fn current_clip(&self) -> Option<&Handle<AnimationClip>> {
        self.layers[0].current_clip()
    }

    /// Время клипа базового слоя, секунды.
    pub fn time(&self) -> f32 {
        self.layers[0].time()
    }

    /// Сколько слоёв.
    pub fn layer_count(&self) -> usize {
        self.layers.len()
    }

    /// LOD на последнем шаге (АН-16): раз в сколько шагов поза, видим ли камерой.
    pub fn lod(&self) -> (u8, bool) {
        (self.lod.interval, self.lod.visible)
    }

    /// Слой `index`; 0 — базовый.
    pub fn layer(&self, index: usize) -> Option<&AnimationLayer> {
        self.layers.get(index)
    }

    /// Слой `index`; недостающие слои до него создаются пустыми.
    pub fn layer_mut(&mut self, index: usize) -> &mut AnimationLayer {
        if index >= self.layers.len() {
            self.layers.resize_with(index + 1, AnimationLayer::default);
        }
        &mut self.layers[index]
    }

    /// Номер и UV кадра спрайта, когда у клипа есть кадры и проигрыватель уже выбрал один.
    pub fn sprite_frame(&self) -> Option<(usize, [f32; 4])> {
        self.sprite
    }

    /// Движение кости-корня из клипов базового слоя уходит в `Transform` сущности (АН-12).
    /// `None` — выключено, корень двигается в позе.
    pub fn set_root_motion(&mut self, root: Option<RootMotion>) -> &mut Self {
        self.root = root.map(RootState::new);
        self
    }

    pub fn root_motion(&self) -> Option<&RootMotion> {
        self.root.as_ref().map(|r| &r.settings)
    }

    /// Движение корня за последний шаг логики в пространстве сущности: сдвиг (в её
    /// единицах, до масштаба и поворота сущности) и поворот. Для `RootMotion::manual` —
    /// применить самому.
    pub fn root_delta(&self) -> Option<(Vec3, engine_math::Quat)> {
        self.root.as_ref().map(|r| r.delta)
    }

    /// Клип и время базового слоя — для дорожек свойств.
    pub(crate) fn base(&self) -> Option<(&Handle<AnimationClip>, f32)> {
        self.layers[0].current.as_ref()?.lead()
    }

    /// Шаг одного проигрывателя: время, поза, кадр спрайта. Не трогает другие сущности,
    /// поэтому проигрыватели считаются параллельно.
    fn advance(&mut self, step: f32, clips: &Assets<AnimationClip>, skeleton: Option<&Skeleton>) {
        let dt = if self.paused { 0.0 } else { step * self.speed };
        if let Some(skeleton) = skeleton {
            self.pose.reset(skeleton.rest_pose());
        }
        let (base, upper) = self
            .layers
            .split_first_mut()
            .expect("базовый слой есть всегда");
        let root = self.root.as_ref().and_then(RootState::sampling);
        let advanced = base.advance(dt, clips, skeleton, root, &mut self.pose);
        if let Some((clip, time)) = advanced
            && let Some(track) = &clip.sprite
        {
            self.sprite = track.frame_at(time);
        }
        if let Some(state) = self.root.as_mut() {
            state.finish(self.pose.root);
        }
        self.layer_poses.resize_with(upper.len(), Pose::default);
        for (layer, layer_pose) in upper.iter_mut().zip(&mut self.layer_poses) {
            let Some(skeleton) = skeleton.filter(|_| layer.weight > 0.0) else {
                // Невидимый слой: время идёт, позу не считаем
                let mut unused = Pose::default();
                layer.advance(dt, clips, None, None, &mut unused);
                continue;
            };
            if layer.mask_weights.len() != skeleton.len() {
                match &layer.mask {
                    Some(mask) => mask.resolve(skeleton, &mut layer.mask_weights),
                    None => layer.mask_weights = vec![1.0; skeleton.len()],
                }
            }
            if layer.additive().is_some() {
                layer_pose.reset_identity(skeleton.len());
                layer.advance(dt, clips, Some(skeleton), None, layer_pose);
                self.pose
                    .accumulate(layer_pose, layer.weight, &layer.mask_weights);
            } else {
                layer_pose.start_from(&self.pose);
                layer.advance(dt, clips, Some(skeleton), None, layer_pose);
                self.pose
                    .overlay(layer_pose, layer.weight, &layer.mask_weights);
            }
        }
    }
}

/// Шаг логики: время и позы всех проигрывателей, параллельно.
pub(crate) fn sample_poses(
    fixed: Res<FixedTime>,
    clips: Res<Assets<AnimationClip>>,
    skeletons: Res<Assets<Skeleton>>,
    mut players: Query<(&mut AnimationPlayer, Option<&SkeletonBones>)>,
) {
    let _zone = tracing::trace_span!("sample_poses").entered();
    let step = crate::lod::animation_step(&fixed);
    // [Rust] par_iter_mut делит проигрыватели на пачки по потокам пула ECS. Замыкание
    // получает только свой проигрыватель и общие ресурсы на чтение — гонок нет
    players.par_iter_mut().for_each(|(mut player, bones)| {
        let skeleton = bones.and_then(|b| skeletons.get_loaded(&b.skeleton));
        let lod = player.lod;
        let player = &mut *player;
        if skeleton.is_none() || lod.due {
            // Поза — за весь накопленный отрезок: время, события и root motion не теряются
            player.advance(lod.pending + step, &clips, skeleton);
            player.lod.pending = 0.0;
            player.lod.done = if skeleton.is_some() {
                crate::lod::Done::Pose
            } else {
                crate::lod::Done::Time
            };
        } else if !lod.visible {
            // Кости никто не видит: идёт только время (события, свойства, кадр спрайта)
            player.advance(lod.pending + step, &clips, None);
            player.lod.pending = 0.0;
            player.lod.done = crate::lod::Done::Time;
        } else {
            // Далёкий: время копится до шага с позой
            player.lod.pending += step;
            player.lod.done = crate::lod::Done::Waiting;
        }
        if !player.lod.posed()
            && let Some(root) = player.root.as_mut()
        {
            root.delta = (Vec3::ZERO, engine_math::Quat::IDENTITY);
        }
    });
}

/// Кость скелета: чей проигрыватель её двигает и её индекс в позе. Ставит
/// `link_bones`, когда на сущности появляется [`SkeletonBones`].
#[derive(Component, Debug, Clone, Copy)]
pub(crate) struct BoneOf {
    player: Entity,
    index: u16,
}

/// Помечает кости новых скелетов: так позы пишутся параллельно по костям, без `unsafe`.
pub(crate) fn link_bones(
    mut commands: Commands,
    skeletons: Query<(Entity, &SkeletonBones), Changed<SkeletonBones>>,
) {
    for (player, bones) in &skeletons {
        for (index, &bone) in bones.entities.iter().enumerate() {
            let Ok(index) = u16::try_from(index) else {
                break;
            };
            commands.entity(bone).try_insert(BoneOf { player, index });
        }
    }
}

/// Позы — в `Transform` костей, по одной записи на кость, параллельно.
pub(crate) fn write_poses(
    players: Query<&AnimationPlayer>,
    mut bones: Query<(&BoneOf, &mut Transform, Option<&mut MorphWeights>)>,
) {
    let _zone = tracing::trace_span!("write_poses").entered();
    // [Rust] Каждая кость меняет только свой `Transform`; проигрыватели — только чтение
    bones
        .par_iter_mut()
        .for_each(|(bone, mut transform, morphs)| {
            let Ok(player) = players.get(bone.player) else {
                return;
            };
            // Позу не считали (LOD) — кости остаются как были
            if !player.lod.posed() {
                return;
            }
            let pose = &player.pose;
            let index = usize::from(bone.index);
            if pose.driven.get(index).copied().unwrap_or(false) {
                transform.translation = pose.translations[index];
                transform.rotation = pose.rotations[index];
                transform.scale = pose.scales[index];
            }
            // Веса морфов узла, если клип их двигает (АН-15)
            if let (Some(mut morphs), Some(weights)) = (morphs, pose.morphs.get(bone.index)) {
                if morphs.0.len() < weights.len() {
                    morphs.0.resize(weights.len(), 0.0);
                }
                morphs.0[..weights.len()].copy_from_slice(weights);
            }
        });
}

/// События текущих клипов всех слоёв с весом — сообщениями.
pub(crate) fn send_anim_events(
    clips: Res<Assets<AnimationClip>>,
    players: Query<(Entity, &AnimationPlayer)>,
    mut events: MessageWriter<AnimEvent>,
    mut finished: MessageWriter<ClipFinished>,
) {
    for (entity, player) in players.iter().filter(|(_, p)| p.lod.advanced()) {
        // Конец клипа — у любого слоя, и с нулевым весом: игра может ждать именно его
        for (layer, (clip, step)) in player
            .layers
            .iter()
            .enumerate()
            .filter_map(|(i, l)| l.step.as_ref().map(|s| (i, s)))
        {
            if let Some(data) = clips.get_loaded(clip)
                && reached_end(*step, data.duration)
            {
                finished.write(ClipFinished {
                    entity,
                    layer,
                    clip: clip.clone(),
                });
            }
        }
        for layer in player.layers.iter().filter(|l| l.weight > 0.0) {
            if let Some((clip, step)) = &layer.step
                && let Some(clip) = clips.get_loaded(clip)
                && !clip.events.is_empty()
            {
                send_events(clip, *step, entity, &mut events);
            }
        }
    }
}

/// Новое время клипа: по кругу или с остановкой на краях.
pub(crate) fn advance(time: f32, dt: f32, duration: f32, looping: bool) -> f32 {
    let next = time + dt;
    if duration <= 0.0 {
        0.0
    } else if looping {
        next.rem_euclid(duration)
    } else {
        next.clamp(0.0, duration)
    }
}

/// Больше проходов клипа за шаг не разбираем: столько бывает только при ошибочной скорости.
pub(crate) const MAX_PASSES: u32 = 64;

/// События, которые прошёл шаг, по порядку. Зацикленный клип — по проходам: хвост
/// `[from, конец]`, целые проходы, начало `[0, to)`; поэтому шаг длиннее клипа ничего не
/// теряет, а метка на стыке звучит один раз. Клип без зацикливания отдаёт метку ровно в конце
/// один раз — на шаге, который до него дошёл. Обратный ход — то же зеркально.
fn for_each_event(clip: &AnimationClip, step: Step, mut emit: impl FnMut(&str)) {
    let duration = clip.duration;
    if step.delta == 0.0 || duration <= 0.0 || clip.events.is_empty() {
        return;
    }
    if step.delta > 0.0 {
        passes(
            duration,
            step.from,
            step.delta,
            step.looping,
            |lo, hi, closed| {
                for event in &clip.events {
                    if event.time >= lo && (event.time < hi || (closed && event.time <= hi)) {
                        emit(&event.name);
                    }
                }
            },
        );
    } else {
        // Время от конца клипа: метка `t` становится `duration − t`
        let mut from = duration - step.from;
        if step.looping && from >= duration {
            // Стоим на нуле: метку на стыке отдал шаг, который сюда пришёл
            from -= duration;
        }
        passes(
            duration,
            from,
            -step.delta,
            step.looping,
            |lo, hi, closed| {
                for event in clip.events.iter().rev() {
                    let time = duration - event.time;
                    if time >= lo && (time < hi || (closed && time <= hi)) {
                        emit(&event.name);
                    }
                }
            },
        );
    }
}

/// Отрезки вперёд по времени клипа: `visit(от, до, включая конец)`.
fn passes(
    duration: f32,
    from: f32,
    delta: f32,
    looping: bool,
    mut visit: impl FnMut(f32, f32, bool),
) {
    if !looping {
        let to = (from + delta).min(duration);
        visit(from, to, to >= duration && from < duration);
        return;
    }
    let (mut lo, mut left) = (from, delta);
    for _ in 0..MAX_PASSES {
        let hi = lo + left;
        if hi < duration {
            visit(lo, hi, false);
            return;
        }
        visit(lo, duration, true);
        left = hi - duration;
        lo = 0.0;
        if left <= 0.0 {
            return;
        }
    }
}

/// События одного слоя — сообщениями.
fn send_events(
    clip: &AnimationClip,
    step: Step,
    entity: Entity,
    out: &mut MessageWriter<AnimEvent>,
) {
    for_each_event(clip, step, |name| {
        out.write(AnimEvent {
            entity,
            name: name.to_owned(),
        });
    });
}

/// Кость скелета для каждой дорожки костей клипа. Считается один раз на клип.
fn bind(clip: &AnimationClip, skeleton: &Skeleton) -> Vec<Option<u16>> {
    let bones: Vec<_> = clip
        .bones
        .iter()
        .map(|track| skeleton.bone(&track.bone))
        .collect();
    let missing = bones.iter().filter(|b| b.is_none()).count();
    if missing > 0 {
        tracing::debug!(
            "Клип «{}»: у {missing} дорожек из {} нет кости в скелете",
            clip.name,
            bones.len()
        );
    }
    bones
}

/// Дорожки костей клипа — в позу. Кости с весом 0 в маске слоя пропускаются: их значение
/// всё равно не попадёт в итог. Пустая маска — все кости. `additive` — в позу идёт
/// разница с опорным значением дорожки. С корня (`root`) снимается движение за `step`.
fn sample_bones(
    clip: &AnimationClip,
    playing: &mut Playing,
    skeleton: &Skeleton,
    weight: f32,
    pose: &mut Pose,
    sampling: Sampling,
    step: Step,
) {
    let Sampling {
        mask,
        additive,
        root,
        ..
    } = sampling;
    // Пусто — ещё не сопоставлен; другая длина — клип перезагрузился с другими дорожками
    let tracks = clip.bones.len();
    let references = if additive.is_some() { tracks } else { 0 };
    if playing.bones.len() != tracks || playing.references.len() != references {
        playing.bones = bind(clip, skeleton);
        playing.cursors = vec![0; tracks];
        playing.references = additive.map_or_else(Vec::new, |reference| {
            references_of(clip, &playing.bones, skeleton, reference)
        });
    }
    let tracks = clip
        .bones
        .iter()
        .zip(&playing.bones)
        .zip(&mut playing.cursors);
    for (index, ((track, bone), cursor)) in tracks.enumerate() {
        let Some(bone) = bone.map(usize::from).filter(|&b| b < pose.driven.len()) else {
            continue;
        };
        if mask.get(bone).is_some_and(|&w| w <= 0.0) {
            continue;
        }
        if let Some(mut sample) = track.sample_with(playing.time, cursor) {
            if let Some(root) = root.filter(|r| r.bone == bone) {
                let turn = turn_track(&clip.bones, &playing.bones, bone);
                let duration = clip.duration;
                sample = root.extract(track, turn, sample, duration, step, weight, &mut pose.root);
            }
            let sample = match playing.references.get(index) {
                Some(&reference) => difference(sample, reference),
                None => sample,
            };
            pose.write(bone, sample, weight);
        }
    }
    sample_morphs(clip, playing, skeleton, weight, pose, sampling);
}

/// Дорожки весов морфов клипа — в позу (АН-15). Аддитивные слои веса не трогают.
fn sample_morphs(
    clip: &AnimationClip,
    playing: &mut Playing,
    skeleton: &Skeleton,
    weight: f32,
    pose: &mut Pose,
    sampling: Sampling,
) {
    if clip.morphs.is_empty() || sampling.additive.is_some() {
        return;
    }
    if playing.morph_bones.len() != clip.morphs.len() {
        playing.morph_bones = clip.morphs.iter().map(|t| skeleton.bone(&t.node)).collect();
        playing.morph_cursors = vec![0; clip.morphs.len()];
    }
    let tracks = clip
        .morphs
        .iter()
        .zip(&playing.morph_bones)
        .zip(&mut playing.morph_cursors);
    for ((track, bone), cursor) in tracks {
        let Some(bone) = *bone else {
            continue;
        };
        if sampling
            .mask
            .get(usize::from(bone))
            .is_some_and(|&w| w <= 0.0)
        {
            continue;
        }
        let slot = pose.morphs.slot(bone, track.targets);
        track.sample_into(playing.time, cursor, weight, slot);
    }
}

/// Опорное значение каждой дорожки: её первый кадр или поза кости из файла.
fn references_of(
    clip: &AnimationClip,
    bones: &[Option<u16>],
    skeleton: &Skeleton,
    reference: AdditiveReference,
) -> Vec<BoneSample> {
    clip.bones
        .iter()
        .zip(bones)
        .map(|(track, bone)| {
            let rest = bone
                .and_then(|b| skeleton.rest_pose().get(usize::from(b)).copied())
                .unwrap_or_default();
            let from_rest = match track.curve.channel() {
                Channel::Translation => BoneSample::Translation(rest.translation),
                Channel::Rotation => BoneSample::Rotation(rest.rotation),
                Channel::Scale => BoneSample::Scale(rest.scale),
            };
            match reference {
                AdditiveReference::FirstFrame => track.sample(0.0).unwrap_or(from_rest),
                AdditiveReference::RestPose => from_rest,
            }
        })
        .collect()
}

/// Разница значения с опорным, в пространстве кости (как в ozz-animation): поворот
/// `ref⁻¹ · q`, сдвиг `t − ref`, масштаб `s / ref`.
fn difference(sample: BoneSample, reference: BoneSample) -> BoneSample {
    match (sample, reference) {
        (BoneSample::Translation(v), BoneSample::Translation(r)) => BoneSample::Translation(v - r),
        (BoneSample::Rotation(q), BoneSample::Rotation(r)) => {
            BoneSample::Rotation((r.inverse() * q).normalize())
        }
        (BoneSample::Scale(s), BoneSample::Scale(r)) => {
            // Нулевой масштаб в опорной позе — разницы нет
            let r = Vec3::select(r.cmpeq(Vec3::ZERO), Vec3::ONE, r);
            BoneSample::Scale(s / r)
        }
        _ => sample,
    }
}

#[cfg(test)]
mod tests {
    use engine_assets::formats::{
        AnimationClip, BoneCurve, BoneTrack, BoneTransform, Gltf, Keys, Skeleton, SpriteTrack,
    };
    use engine_assets::{AssetPlugin, AssetServer, Assets, Handle};
    use engine_core::{App, CVarSource, CVars, Duration, FixedTime, Instant};
    use engine_ecs::prelude::*;
    use engine_math::Vec3;

    use super::{
        AdditiveReference, AnimEvent, AnimationPlayer, BoneMask, LayerBlend, SkeletonBones,
    };
    use crate::BlendSpace;
    use crate::{ScenePlugin, SceneRoot, SceneSpawned, Transform};
    use engine_math::{Quat, Vec2};

    fn app() -> App {
        let mut app = App::new();
        app.world_mut()
            .resource_mut::<CVars>()
            .set("assets.root", "../../assets", CVarSource::LaunchArguments)
            .unwrap();
        app.add_plugin(engine_net::NetPlugin)
            .add_plugin(AssetPlugin)
            .add_plugin(ScenePlugin);
        app
    }

    /// Кадры с шагом логики 0.5 с: первый кадр без шага, дальше по одному шагу.
    /// Виртуальные часы тестов: время кадров не зависит от того, сколько тест шёл на деле.
    #[derive(Resource)]
    struct Clock(Instant);

    /// `steps` шагов логики по 0.5 с. Первый вызов ставит шаг и делает кадр без шага,
    /// следующие продолжают с того же виртуального времени.
    fn run_steps(app: &mut App, steps: u32) {
        let step = Duration::from_secs_f64(0.5);
        let mut now = if let Some(clock) = app.world().get_resource::<Clock>() {
            clock.0
        } else {
            app.world_mut().insert_resource(FixedTime::new(step, 4));
            let start = Instant::now();
            app.update_at(start);
            start
        };
        for _ in 0..steps {
            now += step;
            app.update_at(now);
        }
        app.world_mut().insert_resource(Clock(now));
    }

    fn add_clip(app: &mut App, clip: AnimationClip) -> Handle<AnimationClip> {
        app.world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(clip)
    }

    fn skeleton(names: &[&str]) -> Skeleton {
        Skeleton::new(
            names
                .iter()
                .map(|n| ((*n).to_owned(), None, BoneTransform::default())),
        )
    }

    /// Клип двигает кость «arm» к X = 10 за секунду; кости «tail» нет ни в одном скелете.
    fn arm_clip() -> AnimationClip {
        AnimationClip::new("wave")
            .with_bone(BoneTrack {
                bone: "arm".to_owned(),
                curve: BoneCurve::Translation(Keys::linear(
                    vec![0.0, 1.0],
                    vec![Vec3::ZERO, Vec3::X * 10.0],
                )),
            })
            .with_bone(BoneTrack {
                bone: "tail".to_owned(),
                curve: BoneCurve::Translation(Keys::step(vec![0.0], vec![Vec3::Y])),
            })
    }

    /// Персонаж: кости-сущности в порядке скелета. Возвращает сущность кости `bone`.
    fn spawn(app: &mut App, names: &[&str], bone: &str, clip: &Handle<AnimationClip>) -> Entity {
        let world = app.world_mut();
        let skeleton = world
            .resource_mut::<Assets<Skeleton>>()
            .add(skeleton(names));
        let entities: Vec<Entity> = names
            .iter()
            .map(|_| world.spawn(Transform::default()).id())
            .collect();
        world.spawn((
            SkeletonBones {
                skeleton,
                entities: entities.clone(),
            },
            AnimationPlayer::new(clip.clone()),
        ));
        entities[names.iter().position(|n| *n == bone).unwrap()]
    }

    #[test]
    fn clip_plays_on_another_skeleton_by_bone_names() {
        let mut app = app();
        let clip = add_clip(&mut app, arm_clip());
        // Второй скелет: те же имена в другом порядке, плюс своя кость
        let first = spawn(&mut app, &["root", "arm"], "arm", &clip);
        let second = spawn(&mut app, &["spine", "arm", "root"], "arm", &clip);
        let other = spawn(&mut app, &["spine", "arm", "root"], "spine", &clip);
        run_steps(&mut app, 1);

        let x = |e: Entity| app.world().get::<Transform>(e).unwrap().translation.x;
        assert!((x(first) - 5.0).abs() < 1e-3, "{}", x(first));
        assert!((x(second) - 5.0).abs() < 1e-3, "{}", x(second));
        assert!(x(other).abs() < 1e-6, "чужая кость не двигается");
    }

    /// Клип ставит все названные кости на X = `x`.
    fn pose_clip(bones: &[&str], x: f32) -> AnimationClip {
        bones.iter().fold(AnimationClip::new("pose"), |clip, bone| {
            clip.with_bone(BoneTrack {
                bone: (*bone).to_owned(),
                curve: BoneCurve::Translation(Keys::step(vec![0.0, 1.0], vec![Vec3::X * x; 2])),
            })
        })
    }

    #[test]
    fn upper_layer_overrides_masked_bones() {
        let mut app = app();
        // hips → spine → arm, hips → leg
        let bones = ["hips", "spine", "arm", "leg"];
        let parents = [None, Some(0), Some(1), Some(0)];
        let skeleton = Skeleton::new(
            bones
                .iter()
                .zip(parents)
                .map(|(n, p)| ((*n).to_owned(), p, BoneTransform::default())),
        );
        let run = add_clip(&mut app, pose_clip(&bones, 1.0));
        let attack = add_clip(&mut app, pose_clip(&bones, 10.0));
        let world = app.world_mut();
        let skeleton = world.resource_mut::<Assets<Skeleton>>().add(skeleton);
        let entities: Vec<Entity> = bones
            .iter()
            .map(|_| world.spawn(Transform::default()).id())
            .collect();
        let mut player = AnimationPlayer::new(run);
        player
            .layer_mut(1)
            .play(attack)
            .set_mask(Some(BoneMask::subtree("spine")));
        let player = world
            .spawn((
                SkeletonBones {
                    skeleton,
                    entities: entities.clone(),
                },
                player,
            ))
            .id();
        run_steps(&mut app, 1);
        let x = |app: &App, bone: usize| {
            app.world()
                .get::<Transform>(entities[bone])
                .unwrap()
                .translation
                .x
        };
        assert_eq!(
            [x(&app, 0), x(&app, 1), x(&app, 2), x(&app, 3)],
            [1.0, 10.0, 10.0, 1.0],
            "верх тела — атака, таз и ноги — бег"
        );

        // Половинный вес слоя: верх тела посередине
        let mut players = app.world_mut().query::<&mut AnimationPlayer>();
        let world = app.world_mut();
        players
            .get_mut(world, player)
            .unwrap()
            .layer_mut(1)
            .set_weight(0.5);
        run_steps(&mut app, 1);
        assert!((x(&app, 2) - 5.5).abs() < 1e-4, "{}", x(&app, 2));
        assert!((x(&app, 3) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn additive_layer_adds_difference_to_walk() {
        use engine_math::Quat;
        let mut app = app();
        let walk_rotation = Quat::from_rotation_y(0.7);
        let walk = AnimationClip::new("walk")
            .with_bone(BoneTrack {
                bone: "arm".to_owned(),
                curve: BoneCurve::Rotation(Keys::step(vec![0.0, 1.0], vec![walk_rotation; 2])),
            })
            .with_bone(BoneTrack {
                bone: "arm".to_owned(),
                curve: BoneCurve::Translation(Keys::step(vec![0.0, 1.0], vec![Vec3::X; 2])),
            })
            .with_bone(BoneTrack {
                bone: "leg".to_owned(),
                curve: BoneCurve::Translation(Keys::step(vec![0.0, 1.0], vec![Vec3::Z; 2])),
            });
        // Аддитив: опорный кадр — наклон 0.2 по Z, через 0.5 с — ещё 0.5 по X; сдвиг +1 по Y
        let reference = Quat::from_rotation_z(0.2);
        let lean = Quat::from_rotation_x(0.5);
        let breathe = AnimationClip::new("breathe")
            .with_bone(BoneTrack {
                bone: "arm".to_owned(),
                curve: BoneCurve::Rotation(Keys::step(
                    vec![0.0, 0.5, 1.0],
                    vec![reference, reference * lean, reference],
                )),
            })
            .with_bone(BoneTrack {
                bone: "arm".to_owned(),
                curve: BoneCurve::Translation(Keys::step(
                    vec![0.0, 0.5, 1.0],
                    vec![Vec3::Y * 4.0, Vec3::Y * 5.0, Vec3::Y * 4.0],
                )),
            });
        let walk = add_clip(&mut app, walk);
        let breathe = add_clip(&mut app, breathe);
        let arm = spawn(&mut app, &["arm", "leg"], "arm", &walk);
        let leg = {
            let world = app.world_mut();
            let bones = world.query::<&SkeletonBones>().single(world).unwrap();
            bones.entities[1]
        };
        let world = app.world_mut();
        let mut players = world.query::<&mut AnimationPlayer>();
        players
            .single_mut(world)
            .unwrap()
            .layer_mut(1)
            .play(breathe)
            .set_blend(LayerBlend::Additive(AdditiveReference::FirstFrame));

        // Шаг 0.5 с: аддитив на втором ключе — разница `lean` и +1 по Y
        run_steps(&mut app, 1);
        let get = |app: &App, e: Entity| *app.world().get::<Transform>(e).unwrap();
        let arm_pose = get(&app, arm);
        assert!(
            arm_pose.rotation.dot(walk_rotation * lean).abs() > 0.9999,
            "поворот ходьбы × разница"
        );
        assert!(
            (arm_pose.translation - (Vec3::X + Vec3::Y)).length() < 1e-5,
            "сдвиг ходьбы + разница"
        );
        assert_eq!(
            get(&app, leg).translation,
            Vec3::Z,
            "кость без аддитива — как в ходьбе"
        );

        // Половинный вес: половина разницы
        let world = app.world_mut();
        players
            .single_mut(world)
            .unwrap()
            .layer_mut(1)
            .set_weight(0.5)
            .seek(0.0);
        run_steps(&mut app, 1);
        let half = Quat::IDENTITY.slerp(lean, 0.5);
        let arm_pose = get(&app, arm);
        assert!(arm_pose.rotation.dot(walk_rotation * half).abs() > 0.9999);
        assert!((arm_pose.translation - (Vec3::X + Vec3::Y * 0.5)).length() < 1e-5);
    }

    #[test]
    fn rest_pose_reference_uses_skeleton() {
        use super::{BoneSample, references_of};
        let rest = BoneTransform {
            translation: Vec3::Y,
            ..BoneTransform::default()
        };
        let skeleton = Skeleton::new([("arm".to_owned(), None, rest)]);
        let clip = AnimationClip::new("c").with_bone(BoneTrack {
            bone: "arm".to_owned(),
            curve: BoneCurve::Translation(Keys::step(vec![0.0], vec![Vec3::X])),
        });
        let rest_ref = references_of(&clip, &[Some(0)], &skeleton, AdditiveReference::RestPose);
        let first = references_of(&clip, &[Some(0)], &skeleton, AdditiveReference::FirstFrame);
        assert_eq!(rest_ref, [BoneSample::Translation(Vec3::Y)]);
        assert_eq!(first, [BoneSample::Translation(Vec3::X)]);
    }

    #[test]
    fn inertialization_decays_offset_to_new_clip() {
        let mut app = app();
        let hold = |x: f32| {
            AnimationClip::new("hold").with_bone(BoneTrack {
                bone: "arm".to_owned(),
                curve: BoneCurve::Translation(Keys::step(vec![0.0, 1.0], vec![Vec3::X * x; 2])),
            })
        };
        let left = add_clip(&mut app, hold(0.0));
        let right = add_clip(&mut app, hold(10.0));
        let arm = spawn(&mut app, &["root", "arm"], "arm", &left);
        run_steps(&mut app, 1);
        let x = |app: &App| app.world().get::<Transform>(arm).unwrap().translation.x;
        assert!(x(&app).abs() < 1e-5);

        let world = app.world_mut();
        let mut players = world.query::<&mut AnimationPlayer>();
        players.single_mut(world).unwrap().inertialize(right, 1.0);
        // Разница 10 без скорости: многочлен пятой степени в середине — ровно половина
        run_steps(&mut app, 1);
        assert!((x(&app) - 5.0).abs() < 1e-3, "середина: {}", x(&app));
        let world = app.world_mut();
        let player = players.single(world).unwrap();
        assert!(
            player.layer(0).unwrap().fading.is_none(),
            "старый клип не считается"
        );
        run_steps(&mut app, 1);
        assert!(
            (x(&app) - 10.0).abs() < 1e-5,
            "переход закончен: {}",
            x(&app)
        );
    }

    /// Лиса, Walk → Run за 0.4 с: инерциализация без рывка, как кроссфейд, и в конце
    /// поза чистого бега.
    #[test]
    fn fox_inertialization_is_as_smooth_as_crossfade() {
        let (walk, run) = (1, 2);
        // Наибольший поворот ноги за шаг на отрезке 1.5 с; переход — на 0.5 с
        let largest_turn = |transition: Option<bool>| {
            let (mut app, root, bones, animations, skeleton) = fox();
            app.world_mut()
                .entity_mut(root)
                .insert(AnimationPlayer::new(animations[walk].clone()));
            app.world_mut()
                .insert_resource(FixedTime::new(Duration::from_secs_f64(1.0 / 60.0), 4));
            let leg = bones.entities[usize::from(skeleton.bone("b_LeftLeg01_015").unwrap())];
            let start = Instant::now();
            app.update_at(start);
            let (mut previous, mut largest, mut last) = (None, 0.0_f32, Quat::IDENTITY);
            for step in 1..=90_u32 {
                if step == 30 {
                    let mut players = app.world_mut().query::<&mut AnimationPlayer>();
                    let world = app.world_mut();
                    let mut player = players.get_mut(world, root).unwrap();
                    let clip = animations[run].clone();
                    match transition {
                        Some(true) => player.inertialize(clip, 0.4),
                        Some(false) => player.crossfade(clip, 0.4),
                        None => player.play(clip),
                    };
                }
                app.update_at(start + Duration::from_secs_f64(f64::from(step) / 60.0));
                let rotation = app.world().get::<Transform>(leg).unwrap().rotation;
                if let Some(previous) = previous {
                    largest = largest.max(rotation.angle_between(previous));
                }
                previous = Some(rotation);
                last = rotation;
            }
            (largest, last)
        };
        let (cut, run_pose) = largest_turn(None);
        let (crossfade, _) = largest_turn(Some(false));
        let (inertial, inertial_pose) = largest_turn(Some(true));
        assert!(
            inertial <= crossfade * 1.1 && inertial < cut,
            "инерциализация {inertial:.4}, кроссфейд {crossfade:.4}, мгновенная смена {cut:.4} рад за шаг"
        );
        assert!(
            inertial_pose.dot(run_pose).abs() > 0.9999,
            "после перехода — чистый бег"
        );
    }

    #[test]
    fn crossfade_blends_poses() {
        let mut app = app();
        let hold = |x: f32| {
            AnimationClip::new("hold").with_bone(BoneTrack {
                bone: "arm".to_owned(),
                curve: BoneCurve::Translation(Keys::step(vec![0.0, 1.0], vec![Vec3::X * x; 2])),
            })
        };
        let left = add_clip(&mut app, hold(0.0));
        let right = add_clip(&mut app, hold(10.0));
        let arm = spawn(&mut app, &["root", "arm"], "arm", &left);
        app.world_mut()
            .insert_resource(FixedTime::new(Duration::from_secs_f64(0.5), 4));
        let at = |seconds: f64| Instant::now() + Duration::from_secs_f64(seconds);
        let start = at(0.0);
        let x = |app: &App| app.world().get::<Transform>(arm).unwrap().translation.x;
        app.update_at(start);
        app.update_at(start + Duration::from_secs_f64(0.5));
        assert!(x(&app).abs() < 1e-3);

        let world = app.world_mut();
        let mut players = world.query::<&mut AnimationPlayer>();
        players.single_mut(world).unwrap().crossfade(right, 1.0);
        // Переход 1 с, шаг 0.5 с: на первом шаге вес нового клипа 0.5, на втором — 1
        app.update_at(start + Duration::from_secs_f64(1.0));
        assert!(
            (x(&app) - 5.0).abs() < 1e-3,
            "середина перехода: {}",
            x(&app)
        );
        app.update_at(start + Duration::from_secs_f64(1.5));
        let x = x(&app);
        assert!((x - 10.0).abs() < 1e-3, "переход закончен: {x}");
    }

    #[test]
    fn sprite_frame_follows_clip_time() {
        let mut app = app();
        let clip = add_clip(
            &mut app,
            AnimationClip::new("frames").with_sprite(SpriteTrack::grid(2, 2, 0.25)),
        );
        let entity = app.world_mut().spawn(AnimationPlayer::new(clip)).id();
        run_steps(&mut app, 1);
        let player = app.world().get::<AnimationPlayer>(entity).unwrap();
        assert_eq!(player.sprite_frame(), Some((2, [0.0, 0.5, 0.5, 1.0])));
    }

    #[test]
    fn events_fire_once_per_pass_including_wrap() {
        let mut app = app();
        // Клип 1.2 с, шаг 0.5: время 0 → 0.5 → 1.0 → 0.3 (зацикливание)
        let clip = add_clip(
            &mut app,
            AnimationClip::new("steps")
                .with_event(0.0, "start")
                .with_event(0.7, "left")
                .with_event(1.2, "end"),
        );
        app.world_mut().spawn(AnimationPlayer::new(clip));
        let mut cursor = app
            .world()
            .resource::<bevy_ecs::message::Messages<AnimEvent>>()
            .get_cursor();
        let mut seen = Vec::new();
        app.world_mut()
            .insert_resource(FixedTime::new(Duration::from_secs_f64(0.5), 4));
        let start = Instant::now();
        app.update_at(start);
        for step in 1..=3 {
            app.update_at(start + Duration::from_secs_f64(0.5) * step);
            let messages = app
                .world()
                .resource::<bevy_ecs::message::Messages<AnimEvent>>();
            seen.extend(cursor.read(messages).map(|e| e.name.clone()));
        }
        // На зацикливании — конец этого прохода и начало следующего
        assert_eq!(seen, ["start", "left", "end", "start"], "{seen:?}");
    }

    /// События шага по именам.
    fn events_of(clip: &AnimationClip, from: f32, delta: f32, looping: bool) -> Vec<String> {
        let mut out = Vec::new();
        let step = super::Step {
            from,
            delta,
            looping,
        };
        super::for_each_event(clip, step, |name| out.push(name.to_owned()));
        out
    }

    fn feet() -> AnimationClip {
        AnimationClip::new("feet")
            .with_event(0.25, "left")
            .with_event(0.75, "right")
            .with_event(1.0, "end")
    }

    /// ИГ-13: клип без зацикливания — одно сообщение «доиграл» на шаге, дошедшем до конца;
    /// оставшееся время уменьшается; зацикленный — ни одного.
    #[test]
    fn clip_finished_once_without_looping() {
        #[derive(Resource, Default)]
        struct Finished(Vec<usize>);
        let mut app = app();
        app.init_resource::<Finished>().add_systems(
            engine_core::Stage::Update,
            |mut log: ResMut<Finished>, mut read: MessageReader<super::ClipFinished>| {
                log.0.extend(read.read().map(|f| f.layer));
            },
        );
        // Клип 1 с, шаг 0.5 с
        let clip = add_clip(&mut app, arm_clip());
        spawn(&mut app, &["arm"], "arm", &clip);
        let entity = {
            let world = app.world_mut();
            world
                .query::<(Entity, &AnimationPlayer)>()
                .single(world)
                .unwrap()
                .0
        };
        app.world_mut()
            .get_mut::<AnimationPlayer>(entity)
            .unwrap()
            .layer_mut(0)
            .looping = false;
        run_steps(&mut app, 1);
        let remaining = |app: &App| {
            let player = app.world().get::<AnimationPlayer>(entity).unwrap();
            let clips = app.world().resource::<Assets<AnimationClip>>();
            player.layer(0).unwrap().remaining(clips).unwrap()
        };
        assert!((remaining(&app) - 0.5).abs() < 1e-4, "{}", remaining(&app));
        assert_eq!(app.world().resource::<Finished>().0, [0_usize; 0]);
        run_steps(&mut app, 1);
        assert_eq!(app.world().resource::<Finished>().0, [0], "дошёл до конца");
        assert!(remaining(&app) < 1e-4);
        run_steps(&mut app, 4);
        assert_eq!(
            app.world().resource::<Finished>().0,
            [0],
            "стоит на краю — тишина"
        );

        // Тот же клип по кругу — конца нет
        app.world_mut().resource_mut::<Finished>().0.clear();
        {
            let mut player = app.world_mut().get_mut::<AnimationPlayer>(entity).unwrap();
            let layer = player.layer_mut(0);
            layer.looping = true;
            layer.play(clip.clone());
        }
        run_steps(&mut app, 6);
        assert_eq!(app.world().resource::<Finished>().0, [0_usize; 0]);
    }

    #[test]
    fn reached_end_edges() {
        let step = |from, delta, looping| super::Step {
            from,
            delta,
            looping,
        };
        assert!(super::reached_end(step(0.5, 0.6, false), 1.0));
        assert!(
            super::reached_end(step(0.5, 0.5, false), 1.0),
            "ровно в конец"
        );
        assert!(!super::reached_end(step(1.0, 0.5, false), 1.0), "уже стоял");
        assert!(!super::reached_end(step(0.5, 0.6, true), 1.0), "по кругу");
        assert!(
            super::reached_end(step(0.3, -0.5, false), 1.0),
            "назад — до начала"
        );
    }

    #[test]
    fn step_longer_than_clip_loses_nothing() {
        // 0.5 → 3.1: хвост, два целых прохода, начало
        assert_eq!(
            events_of(&feet(), 0.5, 2.6, true),
            [
                "right", "end", "left", "right", "end", "left", "right", "end"
            ]
        );
        // Без зацикливания — до конца и один раз
        assert_eq!(events_of(&feet(), 0.5, 2.6, false), ["right", "end"]);
        assert!(
            events_of(&feet(), 1.0, 0.5, false).is_empty(),
            "уже в конце"
        );
    }

    /// Много мелких шагов разной длины дают столько же событий, сколько один большой.
    #[test]
    fn small_steps_add_up_to_one_big_step() {
        let clip = feet();
        let (mut time, mut many) = (0.0_f32, Vec::new());
        for i in 0..400_u16 {
            let dt = 0.013 + f32::from(i % 7) * 0.031;
            let step = super::Step {
                from: time,
                delta: dt,
                looping: true,
            };
            super::for_each_event(&clip, step, |name| many.push(name.to_owned()));
            time = super::advance(time, dt, clip.duration, true);
        }
        let total: f32 = (0..400_u16).map(|i| 0.013 + f32::from(i % 7) * 0.031).sum();
        let one = events_of(&clip, 0.0, total, true);
        assert_eq!(many, one);
        // Проверка счёта: «left» — каждый проход, начатый до конца отрезка
        let passes = one.iter().filter(|n| *n == "left").count();
        let expected = (0_u16..1000)
            .take_while(|&k| 0.25 + f32::from(k) < total)
            .count();
        assert_eq!(passes, expected, "{total}");
    }

    #[test]
    fn reverse_play_mirrors_events() {
        // 0.5 назад на 0.6: через 0.25 и стык, 0.75 не пройдена
        assert_eq!(events_of(&feet(), 0.5, -0.6, true), ["left", "end"]);
        // От нуля назад: проход назад начинается с конца клипа — его метка, как метка
        // на нуле у прохода вперёд
        assert_eq!(events_of(&feet(), 0.0, -0.2, true), ["end"]);
        assert_eq!(events_of(&feet(), 0.9, -2.0, false), ["right", "left"]);
    }

    /// Blend space: у клипов метка шага в одной фазе, ведущий клип меняется посреди
    /// цикла — шаг звучит ровно один раз за цикл.
    #[test]
    fn blend_space_events_once_per_cycle_while_leader_changes() {
        let mut app = app();
        let slow = add_clip(
            &mut app,
            AnimationClip::new("slow")
                .with_event(1.0, "step")
                .with_event(2.0, "end"),
        );
        let fast = add_clip(
            &mut app,
            AnimationClip::new("fast")
                .with_event(0.5, "step")
                .with_event(1.0, "end"),
        );
        let mut player = AnimationPlayer::default();
        player
            .layer_mut(0)
            .play_space(BlendSpace::line([(0.0, slow), (1.0, fast)]));
        let entity = app.world_mut().spawn(player).id();
        let mut cursor = app
            .world()
            .resource::<bevy_ecs::message::Messages<AnimEvent>>()
            .get_cursor();
        let (mut steps, mut ends) = (0, 0);
        // Ожидание считаем сами: цикл смеси — среднее длительностей по весам (2 с и 1 с)
        let (mut phase, mut expected_steps, mut expected_ends) = (0.0_f32, 0, 0);
        run_steps(&mut app, 0);
        for i in 0..40_u16 {
            // Точка ходит туда-обратно: ведущий клип меняется каждые несколько шагов
            let x = if (i / 3) % 2 == 0 { 0.2 } else { 0.8 };
            app.world_mut()
                .get_mut::<AnimationPlayer>(entity)
                .unwrap()
                .layer_mut(0)
                .set_space_position(Vec2::X * x);
            run_steps(&mut app, 1);
            let messages = app
                .world()
                .resource::<bevy_ecs::message::Messages<AnimEvent>>();
            for event in cursor.read(messages) {
                match event.name.as_str() {
                    "step" => steps += 1,
                    "end" => ends += 1,
                    _ => {}
                }
            }
            let cycle = (1.0 - x) * 2.0 + x * 1.0;
            let next = phase + 0.5 / cycle;
            expected_steps += usize::from(phase < 0.5 && next >= 0.5) + usize::from(next >= 1.5);
            expected_ends += usize::from(next >= 1.0);
            phase = next.rem_euclid(1.0);
        }
        assert!(
            expected_steps > 10,
            "тест прошёл много циклов: {expected_steps}"
        );
        assert_eq!((steps, ends), (expected_steps, expected_ends));
    }

    /// Клип держит веса морфов узла «face».
    fn morph_clip(app: &mut App, weights: [f32; 2]) -> Handle<AnimationClip> {
        use engine_assets::formats::{Interpolation, MorphTrack};
        let mut values = weights.to_vec();
        values.extend(weights);
        add_clip(
            app,
            AnimationClip::new("face").with_morph(MorphTrack {
                node: "face".to_owned(),
                targets: 2,
                times: vec![0.0, 1.0],
                values,
                interpolation: Interpolation::Step,
            }),
        )
    }

    /// Узел «face» с весами морфов и проигрыватель. Возвращает проигрыватель и узел.
    fn face(app: &mut App, clip: &Handle<AnimationClip>) -> (Entity, Entity) {
        let node = spawn(app, &["face"], "face", clip);
        app.world_mut()
            .entity_mut(node)
            .insert(crate::MorphWeights(vec![0.0, 0.0]));
        let world = app.world_mut();
        let player = world
            .query_filtered::<Entity, With<AnimationPlayer>>()
            .single(world)
            .unwrap();
        (player, node)
    }

    fn player_mut(app: &mut App, player: Entity) -> bevy_ecs::world::Mut<'_, AnimationPlayer> {
        app.world_mut().get_mut::<AnimationPlayer>(player).unwrap()
    }

    fn morphs(app: &App, node: Entity) -> Vec<f32> {
        app.world()
            .get::<crate::MorphWeights>(node)
            .unwrap()
            .0
            .clone()
    }

    fn close(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-4)
    }

    #[test]
    fn morph_weights_blend_like_bones() {
        let mut app = app();
        let smile = morph_clip(&mut app, [1.0, 0.0]);
        let frown = morph_clip(&mut app, [0.0, 1.0]);
        let (player, node) = face(&mut app, &smile);
        run_steps(&mut app, 1);
        assert!(
            close(&morphs(&app, node), &[1.0, 0.0]),
            "{:?}",
            morphs(&app, node)
        );

        // Кроссфейд 1 с, шаг 0.5 с: на середине — поровну
        player_mut(&mut app, player).crossfade(frown.clone(), 1.0);
        run_steps(&mut app, 1);
        assert!(
            close(&morphs(&app, node), &[0.5, 0.5]),
            "{:?}",
            morphs(&app, node)
        );
        run_steps(&mut app, 1);
        assert!(close(&morphs(&app, node), &[0.0, 1.0]));

        // Верхний слой с весом 0.5 поверх
        player_mut(&mut app, player)
            .layer_mut(1)
            .play(smile.clone())
            .set_weight(0.5);
        run_steps(&mut app, 1);
        assert!(
            close(&morphs(&app, node), &[0.5, 0.5]),
            "{:?}",
            morphs(&app, node)
        );
        player_mut(&mut app, player).layer_mut(1).stop();

        // Инерциализация: старый клип не считается, разница затухает — в середине половина
        player_mut(&mut app, player).inertialize(smile, 1.0);
        run_steps(&mut app, 1);
        assert!(
            close(&morphs(&app, node), &[0.5, 0.5]),
            "{:?}",
            morphs(&app, node)
        );
        run_steps(&mut app, 1);
        assert!(
            close(&morphs(&app, node), &[1.0, 0.0]),
            "{:?}",
            morphs(&app, node)
        );
    }

    /// Куб из glTF: веса морфов на узле меша идут по дорожке клипа.
    #[test]
    fn morph_cube_follows_clip() {
        let mut app = app();
        app.update();
        let gltf = app
            .world()
            .resource::<AssetServer>()
            .load::<Gltf>("models/khronos/AnimatedMorphCube/AnimatedMorphCube.glb");
        let root = app.world_mut().spawn(SceneRoot(gltf.clone())).id();
        for _ in 0..2000 {
            app.update();
            let world = app.world_mut();
            if world.query::<&SceneSpawned>().iter(world).next().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let clip = app
            .world()
            .resource::<Assets<Gltf>>()
            .get_loaded(&gltf)
            .unwrap()
            .animations[0]
            .clone();
        app.world_mut()
            .entity_mut(root)
            .insert(AnimationPlayer::new(clip.clone()));
        let world = app.world_mut();
        let node = world
            .query_filtered::<Entity, With<crate::MorphWeights>>()
            .single(world)
            .unwrap();
        assert_eq!(morphs(&app, node), [0.0, 0.0], "веса меша по умолчанию");
        let mut seen = Vec::new();
        for _ in 0..4 {
            run_steps(&mut app, 1);
            let player = app.world().get::<AnimationPlayer>(root).unwrap();
            let time = player.time();
            let clips = app.world().resource::<Assets<AnimationClip>>();
            let mut expected = [0.0_f32; 2];
            let mut cursor = 0;
            clips.get_loaded(&clip).unwrap().morphs[0].sample_into(
                time,
                &mut cursor,
                1.0,
                &mut expected,
            );
            assert!(
                close(&morphs(&app, node), &expected),
                "{time}: {:?} ≠ {expected:?}",
                morphs(&app, node)
            );
            seen.push(morphs(&app, node));
        }
        assert!(
            seen.windows(2).any(|w| w[0] != w[1]),
            "веса меняются: {seen:?}"
        );
    }

    /// Камера в начале координат смотрит вдоль −Z; персонаж с клипом «arm» в точке `at`.
    /// Возвращает проигрыватель и кость.
    fn lod_scene(app: &mut App, at: Vec3, clip: &Handle<AnimationClip>) -> (Entity, Entity) {
        if app.world().get_resource::<Clock>().is_none() {
            app.world_mut()
                .spawn((crate::Camera::default(), Transform::default()));
        }
        let arm = spawn(app, &["arm"], "arm", clip);
        let world = app.world_mut();
        let player = world
            .query_filtered::<Entity, (With<AnimationPlayer>, Without<Transform>)>()
            .iter(world)
            .next()
            .unwrap();
        world
            .entity_mut(player)
            .insert(Transform::from_translation(at));
        (player, arm)
    }

    /// Клип 4 с: кость «arm» по X от 0 до 40 — значение X равно времени × 10.
    fn slow_arm(app: &mut App) -> Handle<AnimationClip> {
        add_clip(
            app,
            AnimationClip::new("slow")
                .with_bone(BoneTrack {
                    bone: "arm".to_owned(),
                    curve: BoneCurve::Translation(Keys::linear(
                        vec![0.0, 4.0],
                        vec![Vec3::ZERO, Vec3::X * 40.0],
                    )),
                })
                .with_event(1.0, "tick"),
        )
    }

    /// Далёкий видимый персонаж: поза раз в 8 шагов, и тогда — ровно по клипу на всё время.
    #[test]
    fn far_character_poses_every_eighth_step_without_losing_time() {
        let mut app = app();
        let clip = slow_arm(&mut app);
        let (player, arm) = lod_scene(&mut app, Vec3::new(0.0, 0.0, -100.0), &clip);
        // Шаг 0.5 с — но клип длиннее 8 шагов не нужен: смотрим 8 шагов подряд
        run_steps(&mut app, 1);
        let x = |app: &App| app.world().get::<Transform>(arm).unwrap().translation.x;
        let mut poses = 0;
        // В любых 8 шагах подряд — ровно одна поза. На какой из них — зависит от номера
        // сущности (шаги толпы разнесены), а номера сдвигаются, когда в мире прибавляется
        // ресурсов (в bevy 0.20 ресурс — тоже сущность). Считаем по LOD, а не по сдвигу кости:
        // клип 4 с — ровно 8 шагов, и поза через круг может прийтись на ту же точку
        for _ in 0..8 {
            run_steps(&mut app, 1);
            let lod = app.world().get::<AnimationPlayer>(player).unwrap().lod;
            assert_eq!(lod.interval, 8);
            if lod.posed() {
                poses += 1;
                let time = app.world().get::<AnimationPlayer>(player).unwrap().time();
                assert!(
                    (x(&app) - time * 10.0).abs() < 1e-3,
                    "поза по клипу на {time} с: {}",
                    x(&app)
                );
            }
        }
        assert_eq!(poses, 1, "за 8 шагов — одна поза");
    }

    /// Персонаж за спиной камеры: кости стоят, время и события идут как без LOD.
    #[test]
    fn hidden_character_only_advances_time() {
        let mut app = app();
        let clip = slow_arm(&mut app);
        let (player, arm) = lod_scene(&mut app, Vec3::new(0.0, 0.0, 30.0), &clip);
        let mut cursor = app
            .world()
            .resource::<bevy_ecs::message::Messages<AnimEvent>>()
            .get_cursor();
        run_steps(&mut app, 1);
        let start = app.world().get::<Transform>(arm).unwrap().translation;
        let mut ticks = 0;
        for _ in 0..6 {
            run_steps(&mut app, 1);
            let messages = app
                .world()
                .resource::<bevy_ecs::message::Messages<AnimEvent>>();
            ticks += cursor.read(messages).count();
        }
        let player_state = app.world().get::<AnimationPlayer>(player).unwrap();
        assert!(!player_state.lod.visible);
        assert_eq!(
            app.world().get::<Transform>(arm).unwrap().translation,
            start,
            "кости не трогали"
        );
        assert!(
            (player_state.time() - 3.5).abs() < 1e-4,
            "время шло: {}",
            player_state.time()
        );
        assert_eq!(ticks, 1, "событие в 1.0 с — один раз");
    }

    /// Бюджет поз на шаг: из трёх ближних за шаг считается один.
    #[test]
    fn budget_limits_poses_per_step() {
        let mut app = app();
        let clip = slow_arm(&mut app);
        let players: Vec<Entity> = [-5.0, -6.0, -7.0]
            .into_iter()
            .map(|z| lod_scene(&mut app, Vec3::new(0.0, 0.0, z), &clip).0)
            .collect();
        crate::lod::ANIM_LOD_BUDGET.set(1);
        run_steps(&mut app, 3);
        let posed: Vec<bool> = players
            .iter()
            .map(|&p| app.world().get::<AnimationPlayer>(p).unwrap().lod.posed())
            .collect();
        crate::lod::ANIM_LOD_BUDGET.reset();
        assert_eq!(posed, [true, false, false], "считается ближний");
    }

    /// Развёрнутая лиса: приложение, корень, кости, клипы (Survey, Walk, Run), скелет.
    fn fox() -> (
        App,
        Entity,
        SkeletonBones,
        Vec<Handle<AnimationClip>>,
        Skeleton,
    ) {
        let mut app = app();
        app.update();
        let gltf = app
            .world()
            .resource::<AssetServer>()
            .load::<Gltf>("models/khronos/Fox/Fox.glb");
        app.world_mut().spawn(SceneRoot(gltf.clone()));
        for _ in 0..2000 {
            app.update();
            let world = app.world_mut();
            if world.query::<&SceneSpawned>().iter(world).next().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let animations = app
            .world()
            .resource::<Assets<Gltf>>()
            .get_loaded(&gltf)
            .unwrap()
            .animations
            .clone();
        let world = app.world_mut();
        let (root, bones) = world
            .query::<(Entity, &SkeletonBones)>()
            .single(world)
            .map(|(e, b)| (e, b.clone()))
            .unwrap();
        let skeleton = world
            .resource::<Assets<Skeleton>>()
            .get_loaded(&bones.skeleton)
            .unwrap()
            .clone();
        (app, root, bones, animations, skeleton)
    }

    #[test]
    fn space_clips_share_cycle_phase() {
        let mut app = app();
        let track = |end: f32| BoneTrack {
            bone: "arm".to_owned(),
            curve: BoneCurve::Translation(Keys::linear(
                vec![0.0, end],
                vec![Vec3::ZERO, Vec3::X * end * end],
            )),
        };
        // Медленный цикл 2 с (X до 4), быстрый 1 с (X до 1)
        let slow = add_clip(&mut app, AnimationClip::new("slow").with_bone(track(2.0)));
        let fast = add_clip(&mut app, AnimationClip::new("fast").with_bone(track(1.0)));
        let arm = spawn(&mut app, &["arm"], "arm", &slow);
        let world = app.world_mut();
        let mut players = world.query::<&mut AnimationPlayer>();
        players
            .single_mut(world)
            .unwrap()
            .layer_mut(0)
            .play_space(BlendSpace::line([(0.0, slow), (1.0, fast)]))
            .set_space_position(Vec2::X * 0.5);
        // Цикл смеси 1.5 с; за шаг 0.5 с — треть цикла у обоих: медленный на 0.667 с (X 1.333),
        // быстрый на 0.333 с (X 0.333); поровну — 0.833
        run_steps(&mut app, 1);
        let x = app.world().get::<Transform>(arm).unwrap().translation.x;
        assert!((x - 2.5 / 3.0).abs() < 1e-4, "{x}");
    }

    /// Плавный разгон: параметр за 4 с идёт от Walk к Run, нога за шаг логики
    /// поворачивается не больше, чем в самих клипах.
    #[test]
    fn fox_accelerates_without_jumps() {
        let largest_turn = |speed: Box<dyn Fn(f32) -> f32>| {
            let (mut app, root, bones, animations, skeleton) = fox();
            let space =
                BlendSpace::line([(0.0, animations[1].clone()), (1.0, animations[2].clone())]);
            let mut player = AnimationPlayer::default();
            player.layer_mut(0).play_space(space);
            app.world_mut().entity_mut(root).insert(player);
            app.world_mut()
                .insert_resource(FixedTime::new(Duration::from_secs_f64(1.0 / 60.0), 4));
            let leg = bones.entities[usize::from(skeleton.bone("b_LeftLeg01_015").unwrap())];
            let start = Instant::now();
            app.update_at(start);
            let mut previous = None;
            let mut largest = 0.0_f32;
            for step in 1..=240_u32 {
                let t = f32::from(u16::try_from(step).unwrap()) / 60.0;
                let mut players = app.world_mut().query::<&mut AnimationPlayer>();
                let world = app.world_mut();
                players
                    .get_mut(world, root)
                    .unwrap()
                    .layer_mut(0)
                    .set_space_position(Vec2::X * speed(t));
                app.update_at(start + Duration::from_secs_f64(f64::from(step) / 60.0));
                let rotation = app.world().get::<Transform>(leg).unwrap().rotation;
                if let Some(previous) = previous {
                    largest = largest.max(rotation.angle_between(previous));
                }
                previous = Some(rotation);
            }
            largest
        };
        let walk = largest_turn(Box::new(|_| 0.0));
        let run = largest_turn(Box::new(|_| 1.0));
        let ramp = largest_turn(Box::new(|t| (t / 4.0).min(1.0)));
        assert!(
            ramp <= walk.max(run) * 1.05,
            "разгон {ramp:.4}, ходьба {walk:.4}, бег {run:.4} рад за шаг"
        );
    }

    /// Лиса: база Run, слой Survey с маской верха тела. Ноги как в чистом беге,
    /// голова как в чистом Survey.
    #[test]
    fn fox_runs_with_legs_and_surveys_with_head() {
        let pose = |layered: bool, base: usize| {
            let mut app = app();
            app.update();
            let gltf = app
                .world()
                .resource::<AssetServer>()
                .load::<Gltf>("models/khronos/Fox/Fox.glb");
            app.world_mut().spawn(SceneRoot(gltf.clone()));
            for _ in 0..2000 {
                app.update();
                let world = app.world_mut();
                if world.query::<&SceneSpawned>().iter(world).next().is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let animations = app
                .world()
                .resource::<Assets<Gltf>>()
                .get_loaded(&gltf)
                .unwrap()
                .animations
                .clone();
            let world = app.world_mut();
            let (root, bones) = world
                .query::<(Entity, &SkeletonBones)>()
                .single(world)
                .map(|(e, b)| (e, b.clone()))
                .unwrap();
            let mut player = AnimationPlayer::new(animations[base].clone());
            if layered {
                player
                    .layer_mut(1)
                    .play(animations[0].clone())
                    .set_mask(Some(BoneMask::subtree("b_Spine01_02")));
            }
            world.entity_mut(root).insert(player);
            run_steps(&mut app, 2);
            let skeleton = app
                .world()
                .resource::<Assets<Skeleton>>()
                .get_loaded(&bones.skeleton)
                .unwrap()
                .clone();
            let rotation = |name: &str| {
                let entity = bones.entities[usize::from(skeleton.bone(name).unwrap())];
                app.world().get::<Transform>(entity).unwrap().rotation
            };
            (rotation("b_LeftLeg01_015"), rotation("b_Head_05"))
        };
        let (run, survey) = (2, 0);
        let (layered_leg, layered_head) = pose(true, run);
        let (run_leg, run_head) = pose(false, run);
        let (_, survey_head) = pose(false, survey);
        assert!(layered_leg.dot(run_leg).abs() > 0.9999, "нога — как в беге");
        assert!(
            layered_head.dot(survey_head).abs() > 0.9999,
            "голова — как в Survey"
        );
        assert!(
            run_head.dot(survey_head).abs() < 0.9999,
            "клипы и правда разные"
        );
    }

    #[test]
    fn orc_skeleton_covers_its_clip() {
        let mut app = app();
        app.update();
        let gltf = app
            .world()
            .resource::<AssetServer>()
            .load::<Gltf>("models/orc/orc.glb");
        app.world_mut().spawn(SceneRoot(gltf.clone()));
        for _ in 0..2000 {
            app.update();
            let world = app.world_mut();
            if world.query::<&SceneSpawned>().iter(world).next().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let world = app.world_mut();
        let bones = world
            .query::<&SkeletonBones>()
            .single(world)
            .unwrap()
            .clone();
        let gltf = world.resource::<Assets<Gltf>>().get_loaded(&gltf).unwrap();
        let skeleton = world
            .resource::<Assets<Skeleton>>()
            .get_loaded(&bones.skeleton)
            .unwrap();
        let clip = world
            .resource::<Assets<AnimationClip>>()
            .get_loaded(&gltf.animations[0])
            .unwrap();

        assert_eq!(skeleton.len(), 69, "суставы skin");
        assert_eq!(bones.entities.len(), 69);
        assert!(
            skeleton
                .parents()
                .iter()
                .enumerate()
                .all(|(i, p)| p.is_none_or(|p| usize::from(p) < i)),
            "родитель раньше потомка"
        );
        assert_eq!(
            skeleton.parents().iter().filter(|p| p.is_none()).count(),
            1,
            "один корень"
        );
        assert!(clip.bones.iter().all(|t| skeleton.bone(&t.bone).is_some()));
    }
}
