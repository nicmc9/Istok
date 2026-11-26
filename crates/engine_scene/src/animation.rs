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

use engine_assets::formats::{AnimationClip, BoneCurve, BoneSample, BoneTransform, Skeleton};
use engine_assets::{Assets, Handle};
use engine_core::FixedTime;
use engine_ecs::prelude::*;
use engine_math::{Quat, Vec3};

use crate::Transform;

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
}

impl Playing {
    fn new(clip: Handle<AnimationClip>) -> Self {
        Self {
            clip,
            time: 0.0,
            bones: Vec::new(),
            cursors: Vec::new(),
            references: Vec::new(),
        }
    }

    /// Сопоставить дорожки заново на следующем шаге (сменился режим слоя).
    fn unbind(&mut self) {
        self.bones.clear();
        self.references.clear();
    }
}

/// Поза скелета: локальные трансформы костей отдельными массивами по индексу кости.
/// Буферы живут в проигрывателе и переиспользуются: в установившемся шаге аллокаций нет.
#[derive(Debug, Clone, Default)]
struct Pose {
    translations: Vec<Vec3>,
    rotations: Vec<Quat>,
    scales: Vec<Vec3>,
    /// Кость двигает хотя бы один клип. Остальные кости в `Transform` не пишутся.
    driven: Vec<bool>,
}

impl Pose {
    /// Поза из файла, ни одна кость не тронута.
    fn reset(&mut self, rest: &[BoneTransform]) {
        self.translations.clear();
        self.rotations.clear();
        self.scales.clear();
        self.translations.extend(rest.iter().map(|b| b.translation));
        self.rotations.extend(rest.iter().map(|b| b.rotation));
        self.scales.extend(rest.iter().map(|b| b.scale));
        self.driven.clear();
        self.driven.resize(rest.len(), false);
    }

    /// Нулевая разница для аддитивного слоя: сдвиг 0, поворот и масштаб единичные.
    fn reset_identity(&mut self, bones: usize) {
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
    fn accumulate(&mut self, layer: &Pose, weight: f32, mask: &[f32]) {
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
    fn start_from(&mut self, below: &Pose) {
        self.translations.clone_from(&below.translations);
        self.rotations.clone_from(&below.rotations);
        self.scales.clone_from(&below.scales);
        self.driven.clear();
        self.driven.resize(below.driven.len(), false);
    }

    /// Значение дорожки в кость. `weight < 1` — смешивание с тем, что уже в позе
    /// (поза из файла, нижний слой или предыдущий клип при переходе).
    fn write(&mut self, bone: usize, sample: BoneSample, weight: f32) {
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
    fn overlay(&mut self, layer: &Pose, weight: f32, mask: &[f32]) {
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

/// Как слой ложится на нижние.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LayerBlend {
    /// Заменяет нижние слои на костях маски (с весом слоя).
    #[default]
    Override,
    /// Прибавляет к нижним слоям разницу между клипом и опорной позой: дыхание, отдача,
    /// наклон поверх любой позы.
    Additive(AdditiveReference),
}

/// Относительно чего считается разница аддитивного клипа.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AdditiveReference {
    /// Первый кадр самого клипа (как по умолчанию в Unity и Unreal).
    #[default]
    FirstFrame,
    /// Поза скелета из файла.
    RestPose,
}

/// Шаг времени текущего клипа — для событий.
#[derive(Debug, Clone, Copy)]
struct Step {
    from: f32,
    to: f32,
    wrapped: bool,
}

/// Слой анимации: свой клип, свой переход, вес и маска костей.
///
/// Слой 0 — база, он двигает весь скелет. Слои выше считаются поверх результата нижних
/// и подмешиваются с весом `weight` × вес кости в маске (как override-слои в Unreal и Unity).
#[derive(Debug, Clone)]
pub struct AnimationLayer {
    current: Option<Playing>,
    /// Предыдущий клип во время перехода: доигрывает с убывающим весом.
    fading: Option<Playing>,
    fade_duration: f32,
    fade_elapsed: f32,
    mask: Option<BoneMask>,
    /// Вес каждой кости по маске; пусто — ещё не разрешена для скелета.
    mask_weights: Vec<f32>,
    blend: LayerBlend,
    /// Последний шаг текущего клипа; `None` — время не шло.
    step: Option<Step>,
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
            weight: 1.0,
            looping: true,
        }
    }
}

impl AnimationLayer {
    /// Сразу переключиться на клип.
    pub fn play(&mut self, clip: Handle<AnimationClip>) -> &mut Self {
        self.current = Some(Playing::new(clip));
        self.fading = None;
        self
    }

    /// Плавно перейти на клип за `duration` секунд.
    pub fn crossfade(&mut self, clip: Handle<AnimationClip>, duration: f32) -> &mut Self {
        if self.current.as_ref().is_some_and(|c| c.clip == clip) {
            return self;
        }
        self.fading = self.current.take();
        self.current = Some(Playing::new(clip));
        self.fade_duration = duration.max(1e-3);
        self.fade_elapsed = 0.0;
        self
    }

    /// Поставить текущий клип на `time` секунд от начала.
    pub fn seek(&mut self, time: f32) -> &mut Self {
        if let Some(current) = self.current.as_mut() {
            current.time = time.max(0.0);
        }
        self
    }

    /// Остановить слой: клипа нет, кости он больше не двигает.
    pub fn stop(&mut self) -> &mut Self {
        self.current = None;
        self.fading = None;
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
                .for_each(Playing::unbind);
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

    pub fn current_clip(&self) -> Option<&Handle<AnimationClip>> {
        self.current.as_ref().map(|c| &c.clip)
    }

    /// Время текущего клипа, секунды.
    pub fn time(&self) -> f32 {
        self.current.as_ref().map_or(0.0, |c| c.time)
    }

    fn additive(&self) -> Option<AdditiveReference> {
        match self.blend {
            LayerBlend::Override => None,
            LayerBlend::Additive(reference) => Some(reference),
        }
    }

    /// Время слоя на `dt`, его клипы — в `pose`. Возвращает текущий клип и время в нём.
    fn advance<'a>(
        &mut self,
        dt: f32,
        clips: &'a Assets<AnimationClip>,
        skeleton: Option<&Skeleton>,
        pose: &mut Pose,
    ) -> Option<(&'a AnimationClip, f32)> {
        let looping = self.looping;
        let additive = self.additive();
        self.step = None;
        // Переход: вес нового клипа растёт от 0 до 1
        let mut weight = 1.0;
        if self.fading.is_some() {
            self.fade_elapsed += dt;
            weight = (self.fade_elapsed / self.fade_duration).min(1.0);
            if weight >= 1.0 {
                self.fading = None;
            }
        }
        if let Some(fading) = self.fading.as_mut()
            && let Some(clip) = clips.get_loaded(&fading.clip)
        {
            fading.time = advance(fading.time, dt, clip.duration, looping).0;
            if let Some(skeleton) = skeleton {
                sample_bones(
                    clip,
                    fading,
                    skeleton,
                    1.0,
                    pose,
                    &self.mask_weights,
                    additive,
                );
            }
        }
        let current = self.current.as_mut()?;
        let clip = clips.get_loaded(&current.clip)?;
        let from = current.time;
        let (to, wrapped) = advance(from, dt, clip.duration, looping);
        current.time = to;
        if let Some(skeleton) = skeleton {
            sample_bones(
                clip,
                current,
                skeleton,
                weight,
                pose,
                &self.mask_weights,
                additive,
            );
        }
        if dt > 0.0 {
            self.step = Some(Step { from, to, wrapped });
        }
        Some((clip, to))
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
    pose: Pose,
    /// Позы слоёв выше базового, по одной на слой.
    layer_poses: Vec<Pose>,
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

    pub fn current_clip(&self) -> Option<&Handle<AnimationClip>> {
        self.layers[0].current_clip()
    }

    /// Время клипа базового слоя, секунды.
    pub fn time(&self) -> f32 {
        self.layers[0].time()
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

    /// Клип и время базового слоя — для дорожек свойств.
    pub(crate) fn base(&self) -> Option<(&Handle<AnimationClip>, f32)> {
        let current = self.layers[0].current.as_ref()?;
        Some((&current.clip, current.time))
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
        if let Some((clip, time)) = base.advance(dt, clips, skeleton, &mut self.pose)
            && let Some(track) = &clip.sprite
        {
            self.sprite = track.frame_at(time);
        }
        self.layer_poses.resize_with(upper.len(), Pose::default);
        for (layer, layer_pose) in upper.iter_mut().zip(&mut self.layer_poses) {
            let Some(skeleton) = skeleton.filter(|_| layer.weight > 0.0) else {
                // Невидимый слой: время идёт, позу не считаем
                let mut unused = Pose::default();
                layer.advance(dt, clips, None, &mut unused);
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
                layer.advance(dt, clips, Some(skeleton), layer_pose);
                self.pose
                    .accumulate(layer_pose, layer.weight, &layer.mask_weights);
            } else {
                layer_pose.start_from(&self.pose);
                layer.advance(dt, clips, Some(skeleton), layer_pose);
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
    let step = fixed.step_secs();
    // [Rust] par_iter_mut делит проигрыватели на пачки по потокам пула ECS. Замыкание
    // получает только свой проигрыватель и общие ресурсы на чтение — гонок нет
    players.par_iter_mut().for_each(|(mut player, bones)| {
        let skeleton = bones.and_then(|b| skeletons.get_loaded(&b.skeleton));
        player.advance(step, &clips, skeleton);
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
    mut bones: Query<(&BoneOf, &mut Transform)>,
) {
    let _zone = tracing::trace_span!("write_poses").entered();
    // [Rust] Каждая кость меняет только свой `Transform`; проигрыватели — только чтение
    bones.par_iter_mut().for_each(|(bone, mut transform)| {
        let Ok(player) = players.get(bone.player) else {
            return;
        };
        let pose = &player.pose;
        let index = usize::from(bone.index);
        if pose.driven.get(index).copied().unwrap_or(false) {
            transform.translation = pose.translations[index];
            transform.rotation = pose.rotations[index];
            transform.scale = pose.scales[index];
        }
    });
}

/// События текущих клипов всех слоёв с весом — сообщениями.
pub(crate) fn send_anim_events(
    clips: Res<Assets<AnimationClip>>,
    players: Query<(Entity, &AnimationPlayer)>,
    mut events: MessageWriter<AnimEvent>,
) {
    for (entity, player) in &players {
        for layer in player.layers.iter().filter(|l| l.weight > 0.0) {
            if let (Some(step), Some(current)) = (layer.step, &layer.current)
                && let Some(clip) = clips.get_loaded(&current.clip)
                && !clip.events.is_empty()
            {
                send_events(clip, step, entity, &mut events);
            }
        }
    }
}

/// Новое время клипа и признак, что клип зациклился на этом шаге.
pub(crate) fn advance(time: f32, dt: f32, duration: f32, looping: bool) -> (f32, bool) {
    let next = time + dt;
    if duration <= 0.0 {
        (0.0, false)
    } else if looping {
        (next.rem_euclid(duration), next >= duration)
    } else {
        (next.min(duration), false)
    }
}

/// События с временем в `[from, to)`; после зацикливания — `[from, конец]` и `[0, to)`.
/// Клип без зацикливания на последнем шаге отдаёт и метку ровно в конце.
/// Шаг длиннее клипа, смешивание и обратный ход — АН-11.
fn send_events(
    clip: &AnimationClip,
    step: Step,
    entity: Entity,
    out: &mut MessageWriter<AnimEvent>,
) {
    let Step { from, to, wrapped } = step;
    let mut send = |range: &dyn Fn(f32) -> bool| {
        for event in clip.events.iter().filter(|e| range(e.time)) {
            out.write(AnimEvent {
                entity,
                name: event.name.clone(),
            });
        }
    };
    if wrapped {
        // Сначала хвост этого прохода, потом начало следующего
        send(&|time| time >= from);
        send(&|time| time < to);
    } else {
        let reached_end = to >= clip.duration && from < clip.duration;
        send(&|time| (time >= from && time < to) || (reached_end && time >= to));
    }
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
/// разница с опорным значением дорожки.
fn sample_bones(
    clip: &AnimationClip,
    playing: &mut Playing,
    skeleton: &Skeleton,
    weight: f32,
    pose: &mut Pose,
    mask: &[f32],
    additive: Option<AdditiveReference>,
) {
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
        if let Some(sample) = track.sample_with(playing.time, cursor) {
            let sample = match playing.references.get(index) {
                Some(&reference) => difference(sample, reference),
                None => sample,
            };
            pose.write(bone, sample, weight);
        }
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
            let from_rest = match track.curve {
                BoneCurve::Translation(_) => BoneSample::Translation(rest.translation),
                BoneCurve::Rotation(_) => BoneSample::Rotation(rest.rotation),
                BoneCurve::Scale(_) => BoneSample::Scale(rest.scale),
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
    use crate::{ScenePlugin, SceneRoot, SceneSpawned, Transform};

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
    fn run_steps(app: &mut App, steps: u32) {
        app.world_mut()
            .insert_resource(FixedTime::new(Duration::from_secs_f64(0.5), 4));
        let start = Instant::now();
        app.update_at(start);
        for step in 1..=steps {
            app.update_at(start + Duration::from_secs_f64(0.5) * step);
        }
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
