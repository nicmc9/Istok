//! Ретаргетинг (АН-14): клип одного скелета → клип другого скелета с другими пропорциями
//! и именами костей. Связь — описание гуманоида ([`Humanoid`]): какие кости скелета —
//! таз, бедро, кисть.
//!
//! ```ignore
//! let clip = retarget(&orc_clip, (&orc_skeleton, &Humanoid::mixamo()), (&man, &cesium_man), 30.0)?;
//! let clip = clips.add(clip); // играет как любой клип: слои, граф, события
//! ```
//!
//! Клип пересчитывается один раз, а не каждый кадр. На каждом шаге сетки (`rate` в секунду):
//! поза источника → повороты его костей в пространстве персонажа → их поворот от позы покоя
//! переносится на те же кости цели. Позы покоя могут различаться (руки вниз или в стороны):
//! направление каждой кости цели в покое один раз выравнивается к направлению кости источника,
//! поэтому кость цели смотрит туда же, куда кость источника, в каждом кадре. Таз ещё и
//! сдвигается — с масштабом по высоте таза. Кости между сопоставленными (ключица Mixamo)
//! не теряют движения: перенос идёт в пространстве персонажа, а не по локальным поворотам.

use engine_assets::formats::{AnimationClip, BoneCurve, BoneSample, BoneTrack, Keys, Skeleton};
use engine_math::{Mat3, Quat, Vec3};

use crate::ik::Trs;

/// Кость гуманоида — общее имя для разных скелетов (как в Unity Humanoid и `SkeletonProfile` Godot).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HumanBone {
    Hips,
    Spine,
    Chest,
    UpperChest,
    Neck,
    Head,
    LeftShoulder,
    LeftUpperArm,
    LeftLowerArm,
    LeftHand,
    RightShoulder,
    RightUpperArm,
    RightLowerArm,
    RightHand,
    LeftUpperLeg,
    LeftLowerLeg,
    LeftFoot,
    LeftToes,
    RightUpperLeg,
    RightLowerLeg,
    RightFoot,
    RightToes,
}

/// Цепочки гуманоида от корня к концу: по ним ищется следующая кость для направления.
const CHAINS: [&[HumanBone]; 5] = {
    #[allow(clippy::enum_glob_use)] // перечисляются кости гуманоида
    use HumanBone::*;
    [
        &[Hips, Spine, Chest, UpperChest, Neck, Head],
        &[LeftShoulder, LeftUpperArm, LeftLowerArm, LeftHand],
        &[RightShoulder, RightUpperArm, RightLowerArm, RightHand],
        &[LeftUpperLeg, LeftLowerLeg, LeftFoot, LeftToes],
        &[RightUpperLeg, RightLowerLeg, RightFoot, RightToes],
    ]
};

/// Какие кости скелета — кости гуманоида. Обязательны таз, голова и оба бедра: по ним
/// строятся «верх» и «вправо» персонажа.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Humanoid {
    bones: Vec<(HumanBone, String)>,
}

impl Humanoid {
    pub fn new(bones: impl IntoIterator<Item = (HumanBone, impl Into<String>)>) -> Self {
        Self {
            bones: bones.into_iter().map(|(b, n)| (b, n.into())).collect(),
        }
    }

    /// Скелет Mixamo (`mixamorig:Hips` …).
    pub fn mixamo() -> Self {
        #[allow(clippy::enum_glob_use)] // перечисляются кости гуманоида
        use HumanBone::*;
        let names = [
            (Hips, "Hips"),
            (Spine, "Spine"),
            (Chest, "Spine1"),
            (UpperChest, "Spine2"),
            (Neck, "Neck"),
            (Head, "Head"),
            (LeftShoulder, "LeftShoulder"),
            (LeftUpperArm, "LeftArm"),
            (LeftLowerArm, "LeftForeArm"),
            (LeftHand, "LeftHand"),
            (RightShoulder, "RightShoulder"),
            (RightUpperArm, "RightArm"),
            (RightLowerArm, "RightForeArm"),
            (RightHand, "RightHand"),
            (LeftUpperLeg, "LeftUpLeg"),
            (LeftLowerLeg, "LeftLeg"),
            (LeftFoot, "LeftFoot"),
            (LeftToes, "LeftToeBase"),
            (RightUpperLeg, "RightUpLeg"),
            (RightLowerLeg, "RightLeg"),
            (RightFoot, "RightFoot"),
            (RightToes, "RightToeBase"),
        ];
        Self::new(names.map(|(b, n)| (b, format!("mixamorig:{n}"))))
    }

    pub fn name(&self, bone: HumanBone) -> Option<&str> {
        self.bones
            .iter()
            .find(|(b, _)| *b == bone)
            .map(|(_, n)| n.as_str())
    }

    /// Кость гуманоида → индекс в скелете.
    fn index(&self, skeleton: &Skeleton, bone: HumanBone) -> Option<usize> {
        self.name(bone)
            .and_then(|n| skeleton.bone(n))
            .map(usize::from)
    }
}

/// Почему клип не пересчитан.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RetargetError {
    #[error("ретаргетинг: в скелете {0} нет кости {1:?}")]
    MissingBone(&'static str, HumanBone),
}

/// Скелет с описанием: позы покоя в пространстве персонажа и его оси.
struct Rig<'a> {
    skeleton: &'a Skeleton,
    humanoid: &'a Humanoid,
    rest: Vec<Trs>,
    /// Пространство персонажа → оси «вправо, вверх, вперёд».
    basis: Quat,
    hips: usize,
}

impl<'a> Rig<'a> {
    fn new(
        skeleton: &'a Skeleton,
        humanoid: &'a Humanoid,
        which: &'static str,
    ) -> Result<Self, RetargetError> {
        let need = |bone| {
            humanoid
                .index(skeleton, bone)
                .ok_or(RetargetError::MissingBone(which, bone))
        };
        let hips = need(HumanBone::Hips)?;
        let head = need(HumanBone::Head)?;
        let (left, right) = (
            need(HumanBone::LeftUpperLeg)?,
            need(HumanBone::RightUpperLeg)?,
        );
        let locals: Vec<Trs> = skeleton.rest_pose().iter().map(trs).collect();
        let rest = model_space(skeleton, &locals);
        let up = (rest[head].translation - rest[hips].translation).normalize_or(Vec3::Y);
        let side = rest[left].translation - rest[right].translation;
        let side = (side - up * side.dot(up)).normalize_or(Vec3::X);
        let forward = side.cross(up);
        let basis = Quat::from_mat3(&Mat3::from_cols(side, up, forward));
        Ok(Self {
            skeleton,
            humanoid,
            rest,
            basis,
            hips,
        })
    }

    /// Высота таза над полом скелета в покое (вдоль «верха»).
    fn hips_height(&self) -> f32 {
        let up = self.basis * Vec3::Y;
        self.rest[self.hips].translation.dot(up).abs().max(1e-4)
    }
}

fn trs(b: &engine_assets::formats::BoneTransform) -> Trs {
    Trs {
        translation: b.translation,
        rotation: b.rotation,
        scale: b.scale,
    }
}

/// Позы костей в пространстве скелета (родитель раньше потомка).
fn model_space(skeleton: &Skeleton, locals: &[Trs]) -> Vec<Trs> {
    let mut out: Vec<Trs> = Vec::with_capacity(locals.len());
    for (bone, parent) in skeleton.parents().iter().enumerate() {
        let parent = parent.map_or(Trs::IDENTITY, |p| out[usize::from(p)]);
        out.push(parent.then(locals[bone]));
    }
    out
}

/// Поза клипа в момент `time`: поза покоя, поверх — дорожки, которые нашли кость.
fn sample_pose(
    clip: &AnimationClip,
    skeleton: &Skeleton,
    bones: &[Option<u16>],
    time: f32,
) -> Vec<Trs> {
    let mut locals: Vec<Trs> = skeleton.rest_pose().iter().map(trs).collect();
    for (track, bone) in clip.bones.iter().zip(bones) {
        let Some(bone) = bone.map(usize::from) else {
            continue;
        };
        match track.sample(time) {
            Some(BoneSample::Translation(v)) => locals[bone].translation = v,
            Some(BoneSample::Rotation(q)) => locals[bone].rotation = q,
            Some(BoneSample::Scale(v)) => locals[bone].scale = v,
            None => {}
        }
    }
    locals
}

/// Пара костей: в источнике и в цели, и поправка позы покоя цели к источнику.
struct Pair {
    source: usize,
    target: usize,
    /// Поворот в пространстве цели: направление кости цели в покое → направление кости
    /// источника в покое.
    align: Quat,
}

/// Кости гуманоида, которые есть в обоих скелетах, с поправкой покоя.
fn pairs(source: &Rig, target: &Rig, to_target: Quat) -> Vec<Pair> {
    let mut out = Vec::new();
    for chain in CHAINS {
        let both = |b: HumanBone| {
            Some((
                source.humanoid.index(source.skeleton, b)?,
                target.humanoid.index(target.skeleton, b)?,
            ))
        };
        let present: Vec<(usize, usize)> = chain.iter().filter_map(|b| both(*b)).collect();
        for (i, &(s, t)) in present.iter().enumerate() {
            // Направление — на следующую общую кость цепочки; у последней поправки нет
            let align = present
                .get(i + 1)
                .map_or(Quat::IDENTITY, |&(s_next, t_next)| {
                    let from = target.rest[t_next].translation - target.rest[t].translation;
                    let to =
                        to_target * (source.rest[s_next].translation - source.rest[s].translation);
                    Quat::from_rotation_arc(from.normalize_or(Vec3::Y), to.normalize_or(Vec3::Y))
                });
            out.push(Pair {
                source: s,
                target: t,
                align,
            });
        }
    }
    // Родитель раньше потомка — как в скелете цели
    out.sort_by_key(|p| p.target);
    out
}

/// Клип для скелета цели. `rate` — частота сетки ключей, в секунду.
pub fn retarget(
    clip: &AnimationClip,
    source: (&Skeleton, &Humanoid),
    target: (&Skeleton, &Humanoid),
    rate: f32,
) -> Result<AnimationClip, RetargetError> {
    let source = Rig::new(source.0, source.1, "источника")?;
    let target = Rig::new(target.0, target.1, "цели")?;
    // Пространство персонажа источника → цели: совместить оси «вправо, вверх, вперёд»
    let to_target = target.basis * source.basis.inverse();
    let scale = target.hips_height() / source.hips_height();
    let pairs = pairs(&source, &target, to_target);
    let bones: Vec<Option<u16>> = clip
        .bones
        .iter()
        .map(|t| source.skeleton.bone(&t.bone))
        .collect();

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let steps = (clip.duration * rate.max(1.0)).ceil().max(1.0) as u32;
    let mut times = Vec::with_capacity(steps as usize + 1);
    let mut rotations: Vec<Vec<Quat>> = vec![Vec::with_capacity(times.capacity()); pairs.len()];
    let mut hips = Vec::with_capacity(times.capacity());
    let target_rest_locals: Vec<Trs> = target.skeleton.rest_pose().iter().map(trs).collect();
    for step in 0..=steps {
        #[allow(clippy::cast_precision_loss)]
        let time = clip.duration * step as f32 / steps as f32;
        times.push(time);
        let posed = model_space(
            source.skeleton,
            &sample_pose(clip, source.skeleton, &bones, time),
        );
        // Цель: поза покоя, сопоставленные кости — поворот от покоя, как у источника
        let mut locals = target_rest_locals.clone();
        let mut world: Vec<Trs> = Vec::with_capacity(locals.len());
        let mut next = pairs.iter().peekable();
        for (bone, parent) in target.skeleton.parents().iter().enumerate() {
            let parent_world = parent.map_or(Trs::IDENTITY, |p| world[usize::from(p)]);
            if let Some(pair) = next.next_if(|p| p.target == bone) {
                let delta =
                    posed[pair.source].rotation * source.rest[pair.source].rotation.inverse();
                let delta = to_target * delta * to_target.inverse();
                let rotation = delta * pair.align * target.rest[bone].rotation;
                locals[bone].rotation = (parent_world.rotation.inverse() * rotation).normalize();
                if bone == target.hips {
                    let moved = to_target
                        * (posed[source.hips].translation - source.rest[source.hips].translation)
                        * scale;
                    let position = target.rest[bone].translation + moved;
                    locals[bone].translation =
                        parent_world.vector_to_local(position - parent_world.translation);
                }
            }
            world.push(parent_world.then(locals[bone]));
        }
        for (keys, pair) in rotations.iter_mut().zip(&pairs) {
            let mut q = locals[pair.target].rotation;
            // Соседние ключи в одном полушарии: линейная интерполяция идёт короткой дугой
            if keys.last().is_some_and(|p: &Quat| p.dot(q) < 0.0) {
                q = -q;
            }
            keys.push(q);
        }
        hips.push(locals[target.hips].translation);
    }

    let names = target.skeleton.names();
    let mut out = AnimationClip::new(format!("{} (ретаргетинг)", clip.name));
    for (pair, keys) in pairs.iter().zip(rotations) {
        out = out.with_bone(BoneTrack {
            bone: names[pair.target].clone(),
            curve: BoneCurve::Rotation(Keys::linear(times.clone(), keys)),
        });
    }
    out = out.with_bone(BoneTrack {
        bone: names[target.hips].clone(),
        curve: BoneCurve::Translation(Keys::linear(times, hips)),
    });
    out.events.clone_from(&clip.events);
    out.duration = clip.duration;
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::items_after_statements)] // `use HumanBone::*` рядом с местом, где перечисляются кости
mod tests {
    use engine_assets::formats::{
        AnimationClip, BoneCurve, BoneTrack, BoneTransform, Gltf, Keys, Skeleton,
    };
    use engine_assets::{AssetPlugin, AssetServer, Assets};
    use engine_core::{App, CVarSource, CVars};
    use engine_math::{Quat, Vec3};

    use super::{HumanBone, Humanoid, model_space, retarget, sample_pose};

    /// Гуманоид из таза, головы, бёдер и левой руки. `arm` — направление плеча в покое.
    fn rig(prefix: &str, arm: Vec3, length: f32) -> (Skeleton, Humanoid) {
        let bone = |t: Vec3| BoneTransform {
            translation: t,
            ..BoneTransform::default()
        };
        let names = ["hips", "head", "leg_l", "leg_r", "arm", "forearm", "hand"]
            .map(|n| format!("{prefix}{n}"));
        let skeleton = Skeleton::new([
            (names[0].clone(), None, bone(Vec3::Y)),
            (names[1].clone(), Some(0), bone(Vec3::Y * 0.6)),
            (names[2].clone(), Some(0), bone(Vec3::X * 0.1)),
            (names[3].clone(), Some(0), bone(-Vec3::X * 0.1)),
            (names[4].clone(), Some(0), bone(Vec3::new(0.2, 0.4, 0.0))),
            (names[5].clone(), Some(4), bone(arm.normalize() * length)),
            (names[6].clone(), Some(5), bone(arm.normalize() * length)),
        ]);
        #[allow(clippy::enum_glob_use)] // перечисляются кости гуманоида
        use HumanBone::*;
        let humanoid = Humanoid::new(
            [
                Hips,
                Head,
                LeftUpperLeg,
                RightUpperLeg,
                LeftUpperArm,
                LeftLowerArm,
                LeftHand,
            ]
            .into_iter()
            .zip(names),
        );
        (skeleton, humanoid)
    }

    /// Направление кости `bone` → `tip` в пространстве скелета для позы клипа.
    fn direction(
        clip: &AnimationClip,
        skeleton: &Skeleton,
        bone: &str,
        tip: &str,
        time: f32,
    ) -> Vec3 {
        let bones: Vec<_> = clip.bones.iter().map(|t| skeleton.bone(&t.bone)).collect();
        let world = model_space(skeleton, &sample_pose(clip, skeleton, &bones, time));
        let index = |n: &str| usize::from(skeleton.bone(n).unwrap());
        (world[index(tip)].translation - world[index(bone)].translation).normalize()
    }

    #[test]
    fn arm_follows_source_despite_other_rest_pose() {
        // Источник в покое — руки в стороны, цель — вниз под 45° и короче
        let (source, source_map) = rig("src_", Vec3::X, 0.3);
        let (target, target_map) = rig("dst_", Vec3::new(1.0, -1.0, 0.0), 0.2);
        let swing = [0.0_f32, 1.0, 1.5].map(|a| Quat::from_rotation_z(-a));
        let clip = AnimationClip::new("swing").with_bone(BoneTrack {
            bone: "src_arm".to_owned(),
            curve: BoneCurve::Rotation(Keys::linear(vec![0.0, 0.5, 1.0], swing.to_vec())),
        });
        let result = retarget(&clip, (&source, &source_map), (&target, &target_map), 10.0).unwrap();
        for time in [0.0, 0.3, 0.5, 1.0] {
            let from = direction(&clip, &source, "src_arm", "src_forearm", time);
            let to = direction(&result, &target, "dst_arm", "dst_forearm", time);
            assert!(from.angle_between(to) < 0.01, "{time}: {from:?} → {to:?}");
        }
    }

    #[test]
    fn missing_required_bone_is_an_error() {
        let (source, map) = rig("a_", Vec3::X, 0.3);
        let clip = AnimationClip::new("c");
        let empty = Humanoid::default();
        let error = retarget(&clip, (&source, &map), (&source, &empty), 10.0).unwrap_err();
        assert!(error.to_string().contains("цели"), "{error}");
    }

    fn load(app: &mut App, path: &str) -> (Skeleton, Vec<AnimationClip>) {
        let gltf = app.world().resource::<AssetServer>().load::<Gltf>(path);
        for _ in 0..3000 {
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
        let world = app.world();
        let gltf = world.resource::<Assets<Gltf>>().get_loaded(&gltf).unwrap();
        let skeleton = world
            .resource::<Assets<Skeleton>>()
            .get_loaded(gltf.skeleton.as_ref().unwrap())
            .unwrap()
            .clone();
        let clips = world.resource::<Assets<AnimationClip>>();
        let clips = gltf
            .animations
            .iter()
            .map(|c| clips.get_loaded(c).unwrap().clone())
            .collect();
        (skeleton, clips)
    }

    /// `CesiumMan`: свои имена костей, нет ключиц, кисть — последняя кость руки.
    fn cesium_man() -> Humanoid {
        #[allow(clippy::enum_glob_use)] // перечисляются кости гуманоида
        use HumanBone::*;
        Humanoid::new([
            (Hips, "Skeleton_torso_joint_1"),
            (Spine, "Skeleton_torso_joint_2"),
            (Chest, "torso_joint_3"),
            (Neck, "Skeleton_neck_joint_1"),
            (Head, "Skeleton_neck_joint_2"),
            (LeftUpperArm, "Skeleton_arm_joint_L__4_"),
            (LeftLowerArm, "Skeleton_arm_joint_L__3_"),
            (LeftHand, "Skeleton_arm_joint_L__2_"),
            (RightUpperArm, "Skeleton_arm_joint_R"),
            (RightLowerArm, "Skeleton_arm_joint_R__2_"),
            (RightHand, "Skeleton_arm_joint_R__3_"),
            (LeftUpperLeg, "leg_joint_L_1"),
            (LeftLowerLeg, "leg_joint_L_2"),
            (LeftFoot, "leg_joint_L_3"),
            (LeftToes, "leg_joint_L_5"),
            (RightUpperLeg, "leg_joint_R_1"),
            (RightLowerLeg, "leg_joint_R_2"),
            (RightFoot, "leg_joint_R_3"),
            (RightToes, "leg_joint_R_5"),
        ])
    }

    /// Клип орка на `CesiumMan`: в любой момент бёдра, голени, плечи, предплечья и спина
    /// `CesiumMan` смотрят туда же, куда у орка.
    #[test]
    fn orc_clip_plays_on_cesium_man() {
        let mut app = App::new();
        app.world_mut()
            .resource_mut::<CVars>()
            .set("assets.root", "../../assets", CVarSource::LaunchArguments)
            .unwrap();
        app.add_plugin(engine_net::NetPlugin)
            .add_plugin(AssetPlugin);
        app.update();
        let (orc, orc_clips) = load(&mut app, "models/orc/orc.glb");
        let (man, _) = load(&mut app, "models/khronos/CesiumMan/CesiumMan.glb");
        let (orc_map, man_map) = (Humanoid::mixamo(), cesium_man());
        let clip = &orc_clips[0];
        let result = retarget(clip, (&orc, &orc_map), (&man, &man_map), 30.0).unwrap();
        // Пространство скелета CesiumMan — Z-up (glTF поворачивает его узлом выше): сравниваем
        // после того же совмещения осей персонажа, что делает ретаргетинг
        let to_target = super::Rig::new(&man, &man_map, "цели").unwrap().basis
            * super::Rig::new(&orc, &orc_map, "источника")
                .unwrap()
                .basis
                .inverse();
        #[allow(clippy::enum_glob_use)] // перечисляются кости гуманоида
        use HumanBone::*;
        let checks = [
            (LeftUpperLeg, LeftLowerLeg),
            (RightLowerLeg, RightFoot),
            (LeftUpperArm, LeftLowerArm),
            (RightLowerArm, RightHand),
            (Spine, Chest),
        ];
        let mut largest = 0.0_f32;
        for step in 0..=20_u16 {
            // Сетка ключей — 30 в секунду; проверяем на ключах
            let time = (clip.duration * f32::from(step) / 20.0 * 30.0).round() / 30.0;
            let time = time.min(clip.duration);
            for (bone, tip) in checks {
                let name = |m: &Humanoid, b| m.name(b).unwrap().to_owned();
                let from = to_target
                    * direction(
                        clip,
                        &orc,
                        &name(&orc_map, bone),
                        &name(&orc_map, tip),
                        time,
                    );
                let to = direction(
                    &result,
                    &man,
                    &name(&man_map, bone),
                    &name(&man_map, tip),
                    time,
                );
                largest = largest.max(from.angle_between(to));
            }
        }
        assert!(
            largest.to_degrees() < 1.0,
            "наибольшее расхождение {:.2}°",
            largest.to_degrees()
        );
        assert!(
            result.bones.iter().all(|t| man.bone(&t.bone).is_some()),
            "дорожки — кости CesiumMan"
        );
    }
}
