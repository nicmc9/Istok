//! Проигрыватель анимаций (R2-05, R2-07): клипы двигают кости скелета (АН-02).
//!
//! ```ignore
//! player.crossfade(gltf.animations[1].clone(), 0.3); // плавный переход за 0.3 с
//! ```
//!
//! Клип ищет кости по имени, поэтому клип из одного файла играет на другой модели
//! с тем же скелетом. Время идёт на фиксированном шаге логики — анимация детерминирована,
//! как физика.

use engine_assets::formats::{AnimationClip, Sample, Skeleton};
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

#[derive(Debug, Clone)]
struct Playing {
    clip: Handle<AnimationClip>,
    time: f32,
    /// Кость для каждого канала клипа; `None` — в скелете нет такой кости.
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

/// Проигрыватель на корне сцены. Требует `SkeletonBones` (появляется после развёртывания).
#[derive(Component, Debug, Clone)]
pub struct AnimationPlayer {
    current: Option<Playing>,
    /// Предыдущий клип во время перехода: доигрывает с убывающим весом.
    fading: Option<(Playing, f32)>,
    fade_duration: f32,
    fade_elapsed: f32,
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
            speed: 1.0,
            paused: false,
            looping: true,
        }
    }
}

impl AnimationPlayer {
    /// Сразу переключиться на клип.
    pub fn play(&mut self, clip: Handle<AnimationClip>) -> &mut Self {
        self.current = Some(Playing::new(clip));
        self.fading = None;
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
}

pub(crate) fn animate(
    fixed: Res<FixedTime>,
    clips: Res<Assets<AnimationClip>>,
    skeletons: Res<Assets<Skeleton>>,
    mut players: Query<(&mut AnimationPlayer, &SkeletonBones)>,
    mut transforms: Query<&mut Transform>,
) {
    let _zone = tracing::trace_span!("animate").entered();
    for (mut player, bones) in &mut players {
        let Some(skeleton) = skeletons.get_loaded(&bones.skeleton) else {
            continue;
        };
        if player.paused {
            continue;
        }
        let dt = fixed.step_secs() * player.speed;
        let looping = player.looping;

        // Переход: вес нового клипа растёт от 0 до 1
        let mut weight = 1.0;
        if player.fading.is_some() {
            player.fade_elapsed += dt;
            weight = (player.fade_elapsed / player.fade_duration).min(1.0);
            if weight >= 1.0 {
                player.fading = None;
            }
        }
        // [Rust] `as_mut()` + `map` — меняем время внутри Option, не вынимая значение
        if let Some((fading, _)) = player.fading.as_mut()
            && let Some(clip) = clips.get_loaded(&fading.clip)
        {
            fading.time = advance(fading.time, dt, clip.duration, looping);
            apply(clip, fading, skeleton, 1.0, bones, &mut transforms);
        }
        if let Some(current) = player.current.as_mut()
            && let Some(clip) = clips.get_loaded(&current.clip)
        {
            current.time = advance(current.time, dt, clip.duration, looping);
            apply(clip, current, skeleton, weight, bones, &mut transforms);
        }
    }
}

pub(crate) fn advance(time: f32, dt: f32, duration: f32, looping: bool) -> f32 {
    let next = time + dt;
    if duration <= 0.0 {
        0.0
    } else if looping {
        next.rem_euclid(duration)
    } else {
        next.min(duration)
    }
}

/// Кость скелета для каждого канала клипа. Считается один раз на клип.
fn bind(clip: &AnimationClip, skeleton: &Skeleton) -> Vec<Option<u16>> {
    let bones: Vec<_> = clip
        .channels
        .iter()
        .map(|c| skeleton.bone(&c.bone))
        .collect();
    let missing = bones.iter().filter(|b| b.is_none()).count();
    if missing > 0 {
        tracing::debug!(
            "Клип «{}»: у {missing} каналов из {} нет кости в скелете",
            clip.name,
            bones.len()
        );
    }
    bones
}

/// Записывает значения каналов в трансформы костей. `weight < 1` — смешивание
/// с текущим значением (его уже записал предыдущий клип).
fn apply(
    clip: &AnimationClip,
    playing: &mut Playing,
    skeleton: &Skeleton,
    weight: f32,
    bones: &SkeletonBones,
    transforms: &mut Query<&mut Transform>,
) {
    // Пусто — ещё не сопоставлен; другая длина — клип перезагрузился с другими каналами
    if playing.bones.len() != clip.channels.len() {
        playing.bones = bind(clip, skeleton);
    }
    for (channel, bone) in clip.channels.iter().zip(&playing.bones) {
        let Some(&entity) = bone.and_then(|b| bones.entities.get(usize::from(b))) else {
            continue;
        };
        let (Ok(mut transform), Some(sample)) =
            (transforms.get_mut(entity), channel.sample(playing.time))
        else {
            continue;
        };
        match sample {
            Sample::Translation(v) => transform.translation = transform.translation.lerp(v, weight),
            Sample::Rotation(q) => transform.rotation = transform.rotation.slerp(q, weight),
            Sample::Scale(v) => transform.scale = transform.scale.lerp(v, weight),
        }
    }
}

#[cfg(test)]
mod tests {
    use engine_assets::formats::{
        AnimationClip, BoneTransform, Channel, Gltf, Interpolation, Keyframes, Skeleton,
    };
    use engine_assets::{AssetPlugin, AssetServer, Assets};
    use engine_core::{App, CVarSource, CVars, Duration, FixedTime, Instant};
    use engine_ecs::prelude::*;
    use engine_math::Vec3;

    use super::{AnimationPlayer, SkeletonBones};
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

    fn skeleton(names: &[&str]) -> Skeleton {
        Skeleton::new(
            names
                .iter()
                .map(|n| ((*n).to_owned(), None, BoneTransform::default())),
        )
    }

    /// Клип двигает кость «arm» к X = 10 за секунду.
    fn arm_clip() -> AnimationClip {
        AnimationClip {
            name: "wave".to_owned(),
            duration: 1.0,
            channels: vec![
                Channel {
                    bone: "arm".to_owned(),
                    times: vec![0.0, 1.0],
                    keyframes: Keyframes::Translation(vec![Vec3::ZERO, Vec3::X * 10.0]),
                    interpolation: Interpolation::Linear,
                },
                Channel {
                    bone: "tail".to_owned(),
                    times: vec![0.0],
                    keyframes: Keyframes::Translation(vec![Vec3::Y]),
                    interpolation: Interpolation::Step,
                },
            ],
        }
    }

    /// Персонаж: кости-сущности в порядке скелета. Возвращает сущность кости `bone`.
    fn spawn(
        app: &mut App,
        names: &[&str],
        bone: &str,
        clip: &engine_assets::Handle<AnimationClip>,
    ) -> Entity {
        let world = app.world_mut();
        let skeleton = world
            .resource_mut::<Assets<Skeleton>>()
            .add(skeleton(names));
        let entities: Vec<Entity> = names
            .iter()
            .map(|_| world.spawn(Transform::default()).id())
            .collect();
        let mut player = AnimationPlayer::default();
        player.play(clip.clone());
        world.spawn((
            SkeletonBones {
                skeleton,
                entities: entities.clone(),
            },
            player,
        ));
        entities[names.iter().position(|n| *n == bone).unwrap()]
    }

    #[test]
    fn clip_plays_on_another_skeleton_by_bone_names() {
        let mut app = app();
        let clip = app
            .world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(arm_clip());
        // Второй скелет: те же имена в другом порядке, плюс своя кость. «tail» нет ни у кого
        let first = spawn(&mut app, &["root", "arm"], "arm", &clip);
        let second = spawn(&mut app, &["spine", "arm", "root"], "arm", &clip);
        let other = spawn(&mut app, &["spine", "arm", "root"], "spine", &clip);

        app.world_mut()
            .insert_resource(FixedTime::new(Duration::from_secs_f64(0.5), 4));
        let start = Instant::now();
        app.update_at(start);
        app.update_at(start + Duration::from_secs_f64(0.5));

        let x = |e: Entity| app.world().get::<Transform>(e).unwrap().translation.x;
        assert!((x(first) - 5.0).abs() < 1e-3, "{}", x(first));
        assert!((x(second) - 5.0).abs() < 1e-3, "{}", x(second));
        assert!(x(other).abs() < 1e-6, "чужая кость не двигается");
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
        assert!(
            clip.channels
                .iter()
                .all(|c| skeleton.bone(&c.bone).is_some())
        );
    }
}
