//! Root motion (АН-12): движение кости-корня из клипа становится движением сущности.
//!
//! ```ignore
//! player.set_root_motion(Some(RootMotion::new("mixamorig:Hips")));
//! ```
//!
//! Базовый слой за шаг снимает с корня горизонтальный сдвиг и поворот вокруг вертикали — по
//! каждому клипу, с его весом в смеси. Поэтому кроссфейд и blend space смешивают сами
//! смещения, а зацикливание не отбрасывает персонажа назад: шаг проходит клип по проходам,
//! как события. В позе корень остаётся там, где он в начале клипа; вертикальное покачивание
//! и наклоны остаются в позе. Вертикаль — ось Y сущности, переведённая в пространство
//! родителя корня (у glTF из Blender корень часто лежит под узлом с поворотом Z-up → Y-up).

use engine_assets::formats::{BoneCurve, BoneSample, BoneTrack};
use engine_ecs::prelude::*;
use engine_math::{Mat3, Quat, Vec3};

use crate::animation::{MAX_PASSES, Step};
use crate::{AnimationPlayer, GlobalTransform, SkeletonBones, Transform};
use engine_assets::Assets;
use engine_assets::formats::Skeleton;

/// Настройка root motion проигрывателя.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootMotion {
    /// Кость, чьё движение уходит в сущность (обычно таз или отдельный корень скелета).
    pub bone: String,
    /// Двигать сущность и по вертикали (прыжок из клипа). По умолчанию высоту держат пол
    /// и физика, а покачивание корня остаётся в позе.
    pub vertical: bool,
    /// Двигать `Transform` сущности. `false` — только посчитать
    /// ([`AnimationPlayer::root_delta`]): движение применяет игра — контроллер персонажа,
    /// физика (Б-18).
    pub apply: bool,
}

impl RootMotion {
    pub fn new(bone: impl Into<String>) -> Self {
        Self {
            bone: bone.into(),
            vertical: false,
            apply: true,
        }
    }

    #[must_use]
    pub fn with_vertical(mut self) -> Self {
        self.vertical = true;
        self
    }

    /// Только посчитать, `Transform` не трогать.
    #[must_use]
    pub fn manual(mut self) -> Self {
        self.apply = false;
        self
    }
}

/// Root motion у проигрывателя: настройка и то, что посчитано.
#[derive(Debug, Clone)]
pub(crate) struct RootState {
    pub(crate) settings: RootMotion,
    /// Индекс кости в скелете; `None` — скелет ещё не загружен или кости нет.
    pub(crate) bone: Option<u16>,
    /// Пространство родителя корня → пространство сущности (без сдвига).
    pub(crate) space: Mat3,
    /// Вертикаль сущности в пространстве родителя корня.
    pub(crate) up: Vec3,
    /// Движение за последний шаг в пространстве сущности: сдвиг и поворот.
    pub(crate) delta: (Vec3, Quat),
}

impl RootState {
    pub(crate) fn new(settings: RootMotion) -> Self {
        Self {
            settings,
            bone: None,
            space: Mat3::IDENTITY,
            up: Vec3::Y,
            delta: (Vec3::ZERO, Quat::IDENTITY),
        }
    }

    /// Как базовому слою снимать движение с корня. `None` — кость ещё не найдена.
    pub(crate) fn sampling(&self) -> Option<RootSampling> {
        Some(RootSampling {
            bone: usize::from(self.bone?),
            up: self.up,
            vertical: self.settings.vertical,
        })
    }

    /// Движение позы (пространство родителя корня) → пространство сущности.
    pub(crate) fn finish(&mut self, delta: RootDelta) {
        let axis = (self.space * self.up).normalize_or(Vec3::Y);
        self.delta = (
            self.space * delta.translation,
            Quat::from_axis_angle(axis, delta.yaw),
        );
    }
}

/// Движение корня за шаг в пространстве его родителя: сдвиг и поворот вокруг вертикали.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct RootDelta {
    pub(crate) translation: Vec3,
    pub(crate) yaw: f32,
}

/// Корень для базового слоя: кость, вертикаль в пространстве её родителя.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RootSampling {
    pub(crate) bone: usize,
    pub(crate) up: Vec3,
    pub(crate) vertical: bool,
}

impl RootSampling {
    /// Угол поворота вокруг вертикали (twist в разложении swing-twist).
    fn yaw(&self, q: Quat) -> f32 {
        2.0 * f32::atan2(Vec3::new(q.x, q.y, q.z).dot(self.up), q.w)
    }

    /// Часть сдвига, которая уходит в сущность.
    fn extracted(&self, v: Vec3) -> Vec3 {
        if self.vertical {
            v
        } else {
            v - self.up * v.dot(self.up)
        }
    }

    /// Значение дорожки корня без снятого движения; само движение за шаг подмешивается в
    /// `out` с весом клипа — сдвиг дорожкой сдвига, поворот дорожкой поворота, как кости
    /// в позу. `turn` — дорожка поворота того же корня: сдвиг считается в его повороте на
    /// начало отрезка, иначе дуга из клипа повернулась бы дважды (сущностью и сдвигом).
    #[allow(clippy::too_many_arguments)] // дорожка, её поворот, значение, шаг и куда смешивать
    pub(crate) fn extract(
        &self,
        track: &BoneTrack,
        turn: Option<&BoneTrack>,
        sample: BoneSample,
        duration: f32,
        step: Step,
        weight: f32,
        out: &mut RootDelta,
    ) -> BoneSample {
        let mut delta = RootDelta::default();
        match sample {
            BoneSample::Translation(v) => {
                let at = |t| match track.sample(t) {
                    Some(BoneSample::Translation(v)) => v,
                    _ => Vec3::ZERO,
                };
                let yaw_at = |t| match turn.and_then(|r| r.sample(t)) {
                    Some(BoneSample::Rotation(q)) => self.yaw(q),
                    _ => 0.0,
                };
                let reference_yaw = yaw_at(0.0);
                segments(duration, step, |a, b| {
                    let moved = self.extracted(at(b)) - self.extracted(at(a));
                    let facing = Quat::from_axis_angle(self.up, reference_yaw - yaw_at(a));
                    delta.translation += facing * moved;
                });
                out.translation = out.translation.lerp(delta.translation, weight);
                BoneSample::Translation(v - self.extracted(v) + self.extracted(at(0.0)))
            }
            BoneSample::Rotation(q) => {
                let yaw_at = |t| match track.sample(t) {
                    Some(BoneSample::Rotation(q)) => self.yaw(q),
                    _ => 0.0,
                };
                // Отрезок дробится на части не длиннее 1/8 клипа: разница углов между
                // концами берётся по кратчайшей дуге и для целого прохода была бы неверной
                segments(duration, step, |a, b| {
                    let parts = ((b - a).abs() / (duration / 8.0)).ceil().max(1.0);
                    let mut from = yaw_at(a);
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    for i in 1..=parts as u32 {
                        #[allow(clippy::cast_precision_loss)]
                        let to = yaw_at(a + (b - a) * i as f32 / parts);
                        delta.yaw += shortest(to - from);
                        from = to;
                    }
                });
                out.yaw += (delta.yaw - out.yaw) * weight;
                let kept = Quat::from_axis_angle(self.up, yaw_at(0.0) - self.yaw(q)) * q;
                BoneSample::Rotation(kept.normalize())
            }
            BoneSample::Scale(_) => sample,
        }
    }
}

/// Дорожка поворота кости `bone` среди дорожек клипа.
pub(crate) fn turn_track<'c>(
    tracks: &'c [BoneTrack],
    bones: &[Option<u16>],
    bone: usize,
) -> Option<&'c BoneTrack> {
    tracks
        .iter()
        .zip(bones)
        .find(|(t, b)| {
            b.map(usize::from) == Some(bone) && matches!(t.curve, BoneCurve::Rotation(_))
        })
        .map(|(t, _)| t)
}

/// Угол в `(−π, π]`.
fn shortest(angle: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    (angle + PI).rem_euclid(TAU) - PI
}

/// Отрезки времени клипа, которые прошёл шаг, в порядке хода: `visit(от, до)`. Зацикленный
/// клип — по проходам: хвост, целые проходы, начало; обратный ход — от конца к началу.
fn segments(duration: f32, step: Step, mut visit: impl FnMut(f32, f32)) {
    if duration <= 0.0 || step.delta == 0.0 {
        return;
    }
    if !step.looping {
        visit(step.from, (step.from + step.delta).clamp(0.0, duration));
        return;
    }
    let forward = step.delta > 0.0;
    let (start, end) = if forward {
        (0.0, duration)
    } else {
        (duration, 0.0)
    };
    let (mut at, mut left) = (step.from, step.delta.abs());
    for _ in 0..MAX_PASSES {
        let room = if forward { duration - at } else { at };
        if left < room {
            visit(at, if forward { at + left } else { at - left });
            return;
        }
        visit(at, end);
        left -= room;
        at = start;
        if left <= 0.0 {
            return;
        }
    }
}

/// Перед выборкой поз: кость корня по имени и пространство её родителя относительно
/// сущности (по мировым матрицам прошлого кадра — предки корня обычно неподвижны).
pub(crate) fn prepare_root_motion(
    skeletons: Res<Assets<Skeleton>>,
    mut players: Query<(&mut AnimationPlayer, &SkeletonBones, &GlobalTransform)>,
    parents: Query<&ChildOf>,
    globals: Query<&GlobalTransform>,
) {
    for (mut player, bones, global) in &mut players {
        let Some(root) = player.root.as_mut() else {
            continue;
        };
        if root.bone.is_none() {
            let Some(skeleton) = skeletons.get_loaded(&bones.skeleton) else {
                continue;
            };
            root.bone = skeleton.bone(&root.settings.bone);
            if root.bone.is_none() {
                tracing::warn!("Root motion: в скелете нет кости «{}»", root.settings.bone);
                // Не искать каждый шаг: настройка сброшена
                player.root = None;
                continue;
            }
        }
        let Some(entity) = root.bone.and_then(|b| bones.entities.get(usize::from(b))) else {
            continue;
        };
        let parent = parents
            .get(*entity)
            .ok()
            .and_then(|c| globals.get(c.parent()).ok());
        let Some(parent) = parent else {
            continue;
        };
        let space = Mat3::from_mat4(global.0.inverse() * parent.0);
        if space.determinant().abs() > f32::EPSILON {
            root.space = space;
            root.up = (space.inverse() * Vec3::Y).normalize_or(Vec3::Y);
        }
    }
}

/// После выборки поз: движение корня — в `Transform` сущности. Сдвиг — в её повороте и
/// масштабе на начало шага, затем поворот.
pub(crate) fn apply_root_motion(mut players: Query<(&AnimationPlayer, &mut Transform)>) {
    for (player, mut transform) in &mut players {
        let Some(root) = player.root.as_ref().filter(|r| r.settings.apply) else {
            continue;
        };
        let (moved, turned) = root.delta;
        if moved == Vec3::ZERO && turned == Quat::IDENTITY {
            continue;
        }
        let offset = transform.rotation * (transform.scale * moved);
        transform.translation += offset;
        transform.rotation = (transform.rotation * turned).normalize();
    }
}

#[cfg(test)]
mod tests {
    use engine_assets::formats::{
        AnimationClip, BoneCurve, BoneTrack, BoneTransform, Keys, Skeleton,
    };
    use engine_assets::{AssetPlugin, Assets, Handle};
    use engine_core::{App, Duration, FixedTime, Instant};
    use engine_ecs::prelude::*;
    use engine_math::{Quat, Vec3};

    use super::RootMotion;
    use crate::{AnimationPlayer, ScenePlugin, SkeletonBones, Transform};

    fn app() -> App {
        let mut app = App::new();
        app.add_plugin(engine_net::NetPlugin)
            .add_plugin(AssetPlugin)
            .add_plugin(ScenePlugin);
        app
    }

    #[derive(Resource)]
    struct Clock(Instant);

    /// Шаги логики по 0.5 с на виртуальных часах.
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

    fn clip(app: &mut App, tracks: Vec<BoneCurve>) -> Handle<AnimationClip> {
        let clip = tracks
            .into_iter()
            .fold(AnimationClip::new("c"), |clip, curve| {
                clip.with_bone(BoneTrack {
                    bone: "hips".to_owned(),
                    curve,
                })
            });
        app.world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(clip)
    }

    /// Ключи на 0, 0.5 и 1 с — шаги теста попадают ровно на них.
    fn moves(points: [Vec3; 3]) -> BoneCurve {
        BoneCurve::Translation(Keys::linear(vec![0.0, 0.5, 1.0], points.to_vec()))
    }

    fn turns(degrees: [f32; 3]) -> BoneCurve {
        let q = degrees.map(|d| Quat::from_rotation_y(d.to_radians()));
        BoneCurve::Rotation(Keys::linear(vec![0.0, 0.5, 1.0], q.to_vec()))
    }

    /// Персонаж: сущность с проигрывателем → (узел `armature`) → кость `hips`.
    fn spawn(app: &mut App, clip: Handle<AnimationClip>, armature: Quat) -> (Entity, Entity) {
        let world = app.world_mut();
        let skeleton = Skeleton::new([("hips".to_owned(), None, BoneTransform::default())]);
        let skeleton = world.resource_mut::<Assets<Skeleton>>().add(skeleton);
        let player = world.spawn(Transform::default()).id();
        let parent = world
            .spawn((
                Transform {
                    rotation: armature,
                    ..Transform::default()
                },
                ChildOf(player),
            ))
            .id();
        let hips = world.spawn((Transform::default(), ChildOf(parent))).id();
        let mut animation = AnimationPlayer::new(clip);
        animation.set_root_motion(Some(RootMotion::new("hips")));
        world.entity_mut(player).insert((
            SkeletonBones {
                skeleton,
                entities: vec![hips],
            },
            animation,
        ));
        (player, hips)
    }

    fn transform(app: &App, entity: Entity) -> Transform {
        *app.world().get::<Transform>(entity).unwrap()
    }

    fn close(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 1e-4
    }

    #[test]
    fn walk_moves_entity_through_loop_and_keeps_bob() {
        let mut app = app();
        // Вперёд на 2 за цикл, таз качается вверх на полцикла
        let walk = clip(
            &mut app,
            vec![moves([
                Vec3::Y,
                Vec3::new(0.0, 1.2, 1.0),
                Vec3::new(0.0, 1.0, 2.0),
            ])],
        );
        let (player, hips) = spawn(&mut app, walk, Quat::IDENTITY);
        run_steps(&mut app, 1);
        assert!(
            close(transform(&app, player).translation, Vec3::Z),
            "{:?}",
            transform(&app, player)
        );
        assert!(
            close(transform(&app, hips).translation, Vec3::new(0.0, 1.2, 0.0)),
            "таз на месте, покачивание осталось: {:?}",
            transform(&app, hips)
        );
        // Ещё два шага — через зацикливание, назад не отбрасывает
        run_steps(&mut app, 2);
        assert!(close(transform(&app, player).translation, Vec3::Z * 3.0));
    }

    #[test]
    fn turn_rotates_entity_and_not_the_bone() {
        let mut app = app();
        let turn = clip(&mut app, vec![turns([0.0, 45.0, 90.0])]);
        let (player, hips) = spawn(&mut app, turn, Quat::IDENTITY);
        run_steps(&mut app, 3);
        let expected = Quat::from_rotation_y(135_f32.to_radians());
        assert!(transform(&app, player).rotation.dot(expected).abs() > 0.9999);
        assert!(transform(&app, hips).rotation.dot(Quat::IDENTITY).abs() > 0.9999);
    }

    /// Корень под узлом с поворотом Z-up → Y-up: вертикаль клипа — его Z.
    #[test]
    fn root_under_rotated_armature() {
        let mut app = app();
        // В пространстве арматуры: вперёд по +Y, покачивание по Z
        let walk = clip(
            &mut app,
            vec![moves([
                Vec3::Z,
                Vec3::new(0.0, 1.0, 1.5),
                Vec3::new(0.0, 2.0, 1.0),
            ])],
        );
        let armature = Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
        let (player, hips) = spawn(&mut app, walk, armature);
        run_steps(&mut app, 1);
        // +Y арматуры — это −Z сущности
        assert!(
            close(transform(&app, player).translation, -Vec3::Z),
            "{:?}",
            transform(&app, player)
        );
        assert!(close(
            transform(&app, hips).translation,
            Vec3::new(0.0, 0.0, 1.5)
        ));
    }

    #[test]
    fn manual_mode_only_reports() {
        let mut app = app();
        let walk = clip(&mut app, vec![moves([Vec3::ZERO, Vec3::Z, Vec3::Z * 2.0])]);
        let (player, _) = spawn(&mut app, walk, Quat::IDENTITY);
        app.world_mut()
            .get_mut::<AnimationPlayer>(player)
            .unwrap()
            .set_root_motion(Some(RootMotion::new("hips").manual()));
        run_steps(&mut app, 1);
        assert_eq!(transform(&app, player).translation, Vec3::ZERO);
        let (moved, _) = app
            .world()
            .get::<AnimationPlayer>(player)
            .unwrap()
            .root_delta()
            .unwrap();
        assert!(close(moved, Vec3::Z), "{moved:?}");
    }

    #[test]
    fn crossfade_blends_root_speed() {
        let mut app = app();
        let slow = clip(&mut app, vec![moves([Vec3::ZERO, Vec3::Z, Vec3::Z * 2.0])]);
        let fast = clip(
            &mut app,
            vec![moves([Vec3::ZERO, Vec3::Z * 2.0, Vec3::Z * 4.0])],
        );
        let (player, _) = spawn(&mut app, slow, Quat::IDENTITY);
        run_steps(&mut app, 1);
        app.world_mut()
            .get_mut::<AnimationPlayer>(player)
            .unwrap()
            .crossfade(fast, 1.0);
        // Вес нового клипа 0.5: шаг 1 и шаг 2 пополам
        run_steps(&mut app, 1);
        assert!(
            close(transform(&app, player).translation, Vec3::Z * 2.5),
            "{:?}",
            transform(&app, player)
        );
    }

    /// Дуга: корень поворачивает и идёт по своей кривой. Сущность приходит туда же, куда
    /// корень в клипе, и смотрит так же.
    #[test]
    fn arc_follows_clip_path() {
        let mut app = app();
        let end = Vec3::new(1.0, 0.0, 1.0);
        let arc = clip(
            &mut app,
            vec![
                moves([Vec3::ZERO, Vec3::new(0.3, 0.0, 0.7), end]),
                turns([0.0, 45.0, 90.0]),
            ],
        );
        let (player, _) = spawn(&mut app, arc, Quat::IDENTITY);
        app.world_mut()
            .get_mut::<AnimationPlayer>(player)
            .unwrap()
            .layer_mut(0)
            .looping = false;
        run_steps(&mut app, 2);
        let t = transform(&app, player);
        assert!(close(t.translation, end), "{t:?}");
        assert!(
            t.rotation
                .dot(Quat::from_rotation_y(90_f32.to_radians()))
                .abs()
                > 0.9999
        );
    }

    /// Blend space из клипов разной длины: у каждого свой отрезок времени на ту же долю
    /// цикла. Медленный — 2 с на 2 м, быстрый — 1 с на 2 м: за треть цикла оба проходят 2/3 м.
    #[test]
    fn blend_space_moves_by_phase() {
        let mut app = app();
        let line = |end: f32| {
            BoneCurve::Translation(Keys::linear(
                vec![0.0, end],
                vec![Vec3::ZERO, Vec3::Z * 2.0],
            ))
        };
        let slow = clip(&mut app, vec![line(2.0)]);
        let fast = clip(&mut app, vec![line(1.0)]);
        let (player, _) = spawn(&mut app, slow.clone(), Quat::IDENTITY);
        app.world_mut()
            .get_mut::<AnimationPlayer>(player)
            .unwrap()
            .layer_mut(0)
            .play_space(crate::BlendSpace::line([(0.0, slow), (1.0, fast)]))
            .set_space_position(engine_math::Vec2::X * 0.5);
        // Цикл смеси 1.5 с, шаг 0.5 с — треть цикла
        run_steps(&mut app, 1);
        let z = transform(&app, player).translation.z;
        assert!((z - 2.0 / 3.0).abs() < 1e-4, "{z}");
    }
}
