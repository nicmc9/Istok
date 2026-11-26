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

use engine_assets::formats::{AnimationClip, BoneSample, BoneTransform, Skeleton};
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
}

impl Playing {
    fn new(clip: Handle<AnimationClip>) -> Self {
        Self {
            clip,
            time: 0.0,
            bones: Vec::new(),
            cursors: Vec::new(),
        }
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

    /// Значение дорожки в кость. `weight < 1` — смешивание с тем, что уже в позе
    /// (поза из файла или предыдущий клип при переходе).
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
}

/// Шаг времени текущего клипа — для событий.
#[derive(Debug, Clone, Copy)]
struct Step {
    from: f32,
    to: f32,
    wrapped: bool,
}

/// Проигрыватель клипов на сущности. Кости — если на ней есть [`SkeletonBones`]
/// (корень развёрнутой сцены glTF). В сцену не пишется: это состояние проигрывания.
#[derive(Component, Debug, Clone)]
pub struct AnimationPlayer {
    pub(crate) current: Option<Playing>,
    /// Предыдущий клип во время перехода: доигрывает с убывающим весом.
    fading: Option<Playing>,
    fade_duration: f32,
    fade_elapsed: f32,
    /// Кадр спрайта текущего клипа: номер и UV. `None`, пока кадр не выбран.
    sprite: Option<(usize, [f32; 4])>,
    pose: Pose,
    /// Последний шаг текущего клипа; `None` — время не шло.
    step: Option<Step>,
    pub speed: f32,
    pub paused: bool,
    pub looping: bool,
}

impl Default for AnimationPlayer {
    fn default() -> Self {
        Self {
            current: None,
            fading: None,
            fade_duration: 0.0,
            fade_elapsed: 0.0,
            sprite: None,
            pose: Pose::default(),
            step: None,
            speed: 1.0,
            paused: false,
            looping: true,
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

    /// Сразу переключиться на клип.
    pub fn play(&mut self, clip: Handle<AnimationClip>) -> &mut Self {
        self.current = Some(Playing::new(clip));
        self.fading = None;
        self.sprite = None;
        self
    }

    /// Поставить текущий клип на `time` секунд от начала. Дальше время идёт как обычно.
    pub fn seek(&mut self, time: f32) {
        if let Some(current) = self.current.as_mut() {
            current.time = time.max(0.0);
        }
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

    pub fn current_clip(&self) -> Option<&Handle<AnimationClip>> {
        self.current.as_ref().map(|c| &c.clip)
    }

    /// Время текущего клипа, секунды.
    pub fn time(&self) -> f32 {
        self.current.as_ref().map_or(0.0, |c| c.time)
    }

    /// Номер и UV кадра спрайта, когда у клипа есть кадры и проигрыватель уже выбрал один.
    pub fn sprite_frame(&self) -> Option<(usize, [f32; 4])> {
        self.sprite
    }

    /// Шаг одного проигрывателя: время, поза, кадр спрайта. Не трогает другие сущности,
    /// поэтому проигрыватели считаются параллельно.
    fn advance(&mut self, step: f32, clips: &Assets<AnimationClip>, skeleton: Option<&Skeleton>) {
        let dt = if self.paused { 0.0 } else { step * self.speed };
        let looping = self.looping;
        self.step = None;
        if let Some(skeleton) = skeleton {
            self.pose.reset(skeleton.rest_pose());
        }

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
                sample_bones(clip, fading, skeleton, 1.0, &mut self.pose);
            }
        }
        let Some(current) = self.current.as_mut() else {
            return;
        };
        let Some(clip) = clips.get_loaded(&current.clip) else {
            return;
        };
        let from = current.time;
        let (to, wrapped) = advance(from, dt, clip.duration, looping);
        current.time = to;
        if let Some(skeleton) = skeleton {
            sample_bones(clip, current, skeleton, weight, &mut self.pose);
        }
        if let Some(track) = &clip.sprite {
            self.sprite = track.frame_at(to);
        }
        if dt > 0.0 {
            self.step = Some(Step { from, to, wrapped });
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

/// События текущих клипов — сообщениями.
pub(crate) fn send_anim_events(
    clips: Res<Assets<AnimationClip>>,
    players: Query<(Entity, &AnimationPlayer)>,
    mut events: MessageWriter<AnimEvent>,
) {
    for (entity, player) in &players {
        if let (Some(step), Some(current)) = (player.step, &player.current)
            && let Some(clip) = clips.get_loaded(&current.clip)
            && !clip.events.is_empty()
        {
            send_events(clip, step, entity, &mut events);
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

/// Дорожки костей клипа — в позу.
fn sample_bones(
    clip: &AnimationClip,
    playing: &mut Playing,
    skeleton: &Skeleton,
    weight: f32,
    pose: &mut Pose,
) {
    // Пусто — ещё не сопоставлен; другая длина — клип перезагрузился с другими дорожками
    if playing.bones.len() != clip.bones.len() {
        playing.bones = bind(clip, skeleton);
        playing.cursors = vec![0; clip.bones.len()];
    }
    let tracks = clip
        .bones
        .iter()
        .zip(&playing.bones)
        .zip(&mut playing.cursors);
    for ((track, bone), cursor) in tracks {
        let Some(bone) = bone.map(usize::from).filter(|&b| b < pose.driven.len()) else {
            continue;
        };
        if let Some(sample) = track.sample_with(playing.time, cursor) {
            pose.write(bone, sample, weight);
        }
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

    use super::{AnimEvent, AnimationPlayer, SkeletonBones};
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
