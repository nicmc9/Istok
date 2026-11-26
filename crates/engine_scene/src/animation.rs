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

use engine_assets::formats::{AnimationClip, BoneSample, Skeleton};
use engine_assets::{Assets, Handle};
use engine_core::FixedTime;
use engine_ecs::prelude::*;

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
}

impl Playing {
    fn new(clip: Handle<AnimationClip>) -> Self {
        Self {
            clip,
            time: 0.0,
            bones: Vec::new(),
        }
    }
}

/// Проигрыватель клипов на сущности. Кости — если на ней есть [`SkeletonBones`]
/// (корень развёрнутой сцены glTF). В сцену не пишется: это состояние проигрывания.
#[derive(Component, Debug, Clone)]
pub struct AnimationPlayer {
    pub(crate) current: Option<Playing>,
    /// Предыдущий клип во время перехода: доигрывает с убывающим весом.
    fading: Option<(Playing, f32)>,
    fade_duration: f32,
    fade_elapsed: f32,
    /// Кадр спрайта текущего клипа: номер и UV. `None`, пока кадр не выбран.
    sprite: Option<(usize, [f32; 4])>,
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
        self.fading = self.current.take().map(|playing| (playing, 1.0));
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
}

pub(crate) fn animate(
    fixed: Res<FixedTime>,
    clips: Res<Assets<AnimationClip>>,
    skeletons: Res<Assets<Skeleton>>,
    mut players: Query<(Entity, &mut AnimationPlayer, Option<&SkeletonBones>)>,
    mut transforms: Query<&mut Transform>,
    mut events: MessageWriter<AnimEvent>,
) {
    let _zone = tracing::trace_span!("animate").entered();
    for (entity, mut player, bones) in &mut players {
        let dt = if player.paused {
            0.0
        } else {
            fixed.step_secs() * player.speed
        };
        let looping = player.looping;
        let skeleton = bones.and_then(|b| skeletons.get_loaded(&b.skeleton).map(|s| (b, s)));

        // Переход: вес нового клипа растёт от 0 до 1
        let mut weight = 1.0;
        if player.fading.is_some() {
            player.fade_elapsed += dt;
            weight = (player.fade_elapsed / player.fade_duration).min(1.0);
            if weight >= 1.0 {
                player.fading = None;
            }
        }
        // [Rust] `as_mut()` — меняем значение внутри Option, не вынимая его
        if let Some((fading, _)) = player.fading.as_mut()
            && let Some(clip) = clips.get_loaded(&fading.clip)
        {
            fading.time = advance(fading.time, dt, clip.duration, looping).0;
            if let Some((bones, skeleton)) = skeleton {
                apply_bones(clip, fading, skeleton, 1.0, bones, &mut transforms);
            }
        }
        // [Rust] Разбираем `Mut<AnimationPlayer>` на поля: иначе нельзя одновременно
        // держать `current` и менять `sprite`
        let player = &mut *player;
        let Some(current) = player.current.as_mut() else {
            continue;
        };
        let Some(clip) = clips.get_loaded(&current.clip) else {
            continue;
        };
        let from = current.time;
        let (time, wrapped) = advance(from, dt, clip.duration, looping);
        current.time = time;
        if let Some((bones, skeleton)) = skeleton {
            apply_bones(clip, current, skeleton, weight, bones, &mut transforms);
        }
        if let Some(track) = &clip.sprite {
            player.sprite = track.frame_at(time);
        }
        if dt > 0.0 {
            send_events(clip, from, time, wrapped, entity, &mut events);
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
    from: f32,
    to: f32,
    wrapped: bool,
    entity: Entity,
    out: &mut MessageWriter<AnimEvent>,
) {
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

/// Записывает дорожки костей в трансформы. `weight < 1` — смешивание с текущим значением
/// (его уже записал предыдущий клип).
fn apply_bones(
    clip: &AnimationClip,
    playing: &mut Playing,
    skeleton: &Skeleton,
    weight: f32,
    bones: &SkeletonBones,
    transforms: &mut Query<&mut Transform>,
) {
    // Пусто — ещё не сопоставлен; другая длина — клип перезагрузился с другими дорожками
    if playing.bones.len() != clip.bones.len() {
        playing.bones = bind(clip, skeleton);
    }
    for (track, bone) in clip.bones.iter().zip(&playing.bones) {
        let Some(&entity) = bone.and_then(|b| bones.entities.get(usize::from(b))) else {
            continue;
        };
        let (Ok(mut transform), Some(sample)) =
            (transforms.get_mut(entity), track.sample(playing.time))
        else {
            continue;
        };
        match sample {
            BoneSample::Translation(v) => {
                transform.translation = transform.translation.lerp(v, weight);
            }
            BoneSample::Rotation(q) => transform.rotation = transform.rotation.slerp(q, weight),
            BoneSample::Scale(v) => transform.scale = transform.scale.lerp(v, weight),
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
