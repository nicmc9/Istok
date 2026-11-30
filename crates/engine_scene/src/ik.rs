//! IK (АН-13): процедурная поправка позы после слоёв, до записи в кости.
//!
//! ```ignore
//! let ik = Ik::default()
//!     .with_pelvis("mixamorig:Hips")
//!     .with_goal(IkGoal::foot("left foot", "mixamorig:LeftUpLeg", "mixamorig:LeftLeg", "mixamorig:LeftFoot", "mixamorig:LeftToeBase"))
//!     .with_goal(IkGoal::look_at("look", "mixamorig:Head", Vec3::Z, 1.2));
//! commands.entity(character).insert(ik);
//! // каждый кадр: ik.set_target("look", camera_position);
//! ```
//!
//! Цели — в мировых координатах. Решатели работают с мировыми трансформами костей, которые
//! считаются из позы (FK), и возвращают результат в локальные повороты позы. Порядок: сначала
//! стопы (с опусканием таза), потом остальные цели по очереди — каждая видит результат
//! предыдущих (шея, затем голова). Землю под стопами заполняет физика (`engine_physics`) по
//! лучу, который IK оставляет у каждой стопы ([`IkKind::Foot::probe`]), — с отставанием на шаг.

use engine_assets::Assets;
use engine_assets::formats::Skeleton;
use engine_core::FixedTime;
use engine_ecs::prelude::*;
use engine_math::{Mat4, Quat, Vec3};

use crate::{AnimationPlayer, GlobalTransform, SkeletonBones, Transform};

/// Точка земли под стопой.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ground {
    pub point: Vec3,
    pub normal: Vec3,
}

/// Луч, по которому искать землю под стопой: из `origin` вниз на `length`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Probe {
    pub origin: Vec3,
    pub length: f32,
}

/// Что делает цель IK.
#[derive(Debug, Clone, PartialEq)]
pub enum IkKind {
    /// Цепочка из двух костей (плечо → локоть → кисть, бедро → колено → стопа): конец
    /// цепочки — в `target`. Сустав гнётся в той же плоскости, что в анимации.
    TwoBone {
        root: String,
        middle: String,
        tip: String,
        target: Vec3,
    },
    /// Ось `forward` кости (в её собственных координатах) смотрит на `target`, но не дальше
    /// `limit` радиан от анимации.
    LookAt {
        bone: String,
        forward: Vec3,
        target: Vec3,
        limit: f32,
    },
    /// Нога на земле: `hip` → `knee` → `ankle` — цепочка двух костей, `contact` — кость,
    /// которая касается земли (стопа или носок). Высота касания над землёй берётся из
    /// анимации: на ровном полу поза не меняется, на ступени нога встаёт на ступень.
    Foot {
        hip: String,
        knee: String,
        ankle: String,
        contact: String,
        /// Земля под стопой (заполняет физика или игра). `None` — стопа как в анимации.
        ground: Option<Ground>,
        /// Где искать землю на следующем шаге; пишет IK.
        probe: Option<Probe>,
    },
}

/// Цель IK с именем и весом.
#[derive(Debug, Clone, PartialEq)]
pub struct IkGoal {
    pub name: String,
    pub kind: IkKind,
    weight: f32,
    target_weight: f32,
    /// Скорость изменения веса в секунду.
    rate: f32,
    /// Кости цели в скелете, по порядку полей; пусто — не сопоставлена.
    bones: Vec<u16>,
}

impl IkGoal {
    fn new(name: impl Into<String>, kind: IkKind) -> Self {
        Self {
            name: name.into(),
            kind,
            weight: 1.0,
            target_weight: 1.0,
            rate: f32::INFINITY,
            bones: Vec::new(),
        }
    }

    pub fn two_bone(
        name: impl Into<String>,
        root: impl Into<String>,
        middle: impl Into<String>,
        tip: impl Into<String>,
    ) -> Self {
        Self::new(
            name,
            IkKind::TwoBone {
                root: root.into(),
                middle: middle.into(),
                tip: tip.into(),
                target: Vec3::ZERO,
            },
        )
        .with_weight(0.0)
    }

    pub fn look_at(
        name: impl Into<String>,
        bone: impl Into<String>,
        forward: Vec3,
        limit: f32,
    ) -> Self {
        Self::new(
            name,
            IkKind::LookAt {
                bone: bone.into(),
                forward: forward.normalize_or(Vec3::Z),
                target: Vec3::ZERO,
                limit,
            },
        )
        .with_weight(0.0)
    }

    pub fn foot(
        name: impl Into<String>,
        hip: impl Into<String>,
        knee: impl Into<String>,
        ankle: impl Into<String>,
        contact: impl Into<String>,
    ) -> Self {
        Self::new(
            name,
            IkKind::Foot {
                hip: hip.into(),
                knee: knee.into(),
                ankle: ankle.into(),
                contact: contact.into(),
                ground: None,
                probe: None,
            },
        )
    }

    /// Начальный вес. Цели с точкой (`two_bone`, `look_at`) начинают с 0: цель ещё не задана.
    #[must_use]
    pub fn with_weight(mut self, weight: f32) -> Self {
        self.weight = weight.clamp(0.0, 1.0);
        self.target_weight = self.weight;
        self
    }

    pub fn weight(&self) -> f32 {
        self.weight
    }

    fn bone_names(&self) -> Vec<&str> {
        match &self.kind {
            IkKind::TwoBone {
                root, middle, tip, ..
            } => vec![root, middle, tip],
            IkKind::LookAt { bone, .. } => vec![bone],
            IkKind::Foot {
                hip,
                knee,
                ankle,
                contact,
                ..
            } => vec![hip, knee, ankle, contact],
        }
    }
}

/// Цели IK персонажа. На сущности с [`AnimationPlayer`] и скелетом.
#[derive(Component, Debug, Clone, Default)]
pub struct Ik {
    goals: Vec<IkGoal>,
    /// Кость, которая опускается, чтобы стопы достали нижнюю ступень (таз).
    pelvis: Option<String>,
    pelvis_bone: Option<u16>,
    /// Цели сопоставлены со скелетом.
    resolved: bool,
    /// Мировые трансформы костей — буфер, переиспользуется.
    world: Vec<Trs>,
}

impl Ik {
    #[must_use]
    pub fn with_goal(mut self, goal: IkGoal) -> Self {
        self.goals.push(goal);
        self.resolved = false;
        self
    }

    #[must_use]
    pub fn with_pelvis(mut self, bone: impl Into<String>) -> Self {
        self.pelvis = Some(bone.into());
        self.resolved = false;
        self
    }

    pub fn goals(&self) -> &[IkGoal] {
        &self.goals
    }

    pub fn goals_mut(&mut self) -> &mut [IkGoal] {
        &mut self.goals
    }

    pub fn goal_mut(&mut self, name: &str) -> Option<&mut IkGoal> {
        self.goals.iter_mut().find(|g| g.name == name)
    }

    /// Новая точка для `two_bone` и `look_at`, в мире.
    pub fn set_target(&mut self, name: &str, point: Vec3) -> &mut Self {
        if let Some(goal) = self.goal_mut(name) {
            match &mut goal.kind {
                IkKind::TwoBone { target, .. } | IkKind::LookAt { target, .. } => *target = point,
                IkKind::Foot { .. } => {}
            }
        }
        self
    }

    /// Вес цели сразу.
    pub fn set_weight(&mut self, name: &str, weight: f32) -> &mut Self {
        self.fade(name, weight, 0.0)
    }

    /// Вес цели плавно, за `duration` секунд.
    pub fn fade(&mut self, name: &str, weight: f32, duration: f32) -> &mut Self {
        if let Some(goal) = self.goal_mut(name) {
            goal.target_weight = weight.clamp(0.0, 1.0);
            goal.rate = if duration > 0.0 {
                (goal.target_weight - goal.weight).abs() / duration
            } else {
                f32::INFINITY
            };
        }
        self
    }

    /// Имена костей → индексы. Не найдено — предупреждение, цель выключается.
    fn resolve(&mut self, skeleton: &Skeleton) {
        self.pelvis_bone = self.pelvis.as_deref().and_then(|name| skeleton.bone(name));
        for goal in &mut self.goals {
            let names = goal.bone_names();
            let bones: Option<Vec<u16>> = names.iter().map(|n| skeleton.bone(n)).collect();
            let chained = |b: &[u16]| {
                skeleton.parents()[usize::from(b[1])] == Some(b[0])
                    && skeleton.parents()[usize::from(b[2])] == Some(b[1])
            };
            goal.bones = match bones {
                Some(b) if b.len() < 3 || chained(&b) => b,
                Some(_) => {
                    tracing::warn!(
                        "IK «{}»: кости не идут цепочкой родитель → потомок",
                        goal.name
                    );
                    Vec::new()
                }
                None => {
                    tracing::warn!(
                        "IK «{}»: каких-то костей {names:?} нет в скелете",
                        goal.name
                    );
                    Vec::new()
                }
            };
        }
        self.resolved = true;
    }
}

/// Трансформ без матрицы: сдвиг, поворот, масштаб.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Trs {
    pub(crate) translation: Vec3,
    pub(crate) rotation: Quat,
    pub(crate) scale: Vec3,
}

impl Trs {
    pub(crate) const IDENTITY: Self = Self {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: Vec3::ONE,
    };

    fn from_mat4(m: Mat4) -> Self {
        let (scale, rotation, translation) = m.to_scale_rotation_translation();
        Self {
            translation,
            rotation,
            scale,
        }
    }

    /// `self` — родитель, `local` — в его координатах.
    pub(crate) fn then(&self, local: Trs) -> Trs {
        Trs {
            translation: self.translation + self.rotation * (self.scale * local.translation),
            rotation: self.rotation * local.rotation,
            scale: self.scale * local.scale,
        }
    }

    /// Вектор из мира — в координаты этого трансформа.
    pub(crate) fn vector_to_local(&self, v: Vec3) -> Vec3 {
        (self.rotation.inverse() * v) / self.scale
    }
}

/// Мировые трансформы костей позы, начиная с кости `from` (раньше — уже посчитаны).
/// Родитель в скелете раньше потомка, поэтому все потомки изменённой кости — дальше неё.
/// `roots` — мир родителя каждой корневой кости.
fn forward(
    skeleton: &Skeleton,
    pose: &crate::pose::Pose,
    roots: &[(u16, Trs)],
    out: &mut Vec<Trs>,
    from: usize,
) {
    out.truncate(from);
    for (bone, parent) in skeleton.parents().iter().enumerate().skip(out.len()) {
        let local = Trs {
            translation: pose.translations[bone],
            rotation: pose.rotations[bone],
            scale: pose.scales[bone],
        };
        let parent = match parent {
            Some(p) => out[usize::from(*p)],
            None => roots
                .iter()
                .find(|(b, _)| usize::from(*b) == bone)
                .map_or(Trs::IDENTITY, |(_, t)| *t),
        };
        out.push(parent.then(local));
    }
}

/// Мир родителя кости `bone` (кости-родителя или корневого узла).
fn parent_world(skeleton: &Skeleton, world: &[Trs], roots: &[(u16, Trs)], bone: usize) -> Trs {
    match skeleton.parents()[bone] {
        Some(p) => world[usize::from(p)],
        None => roots
            .iter()
            .find(|(b, _)| usize::from(*b) == bone)
            .map_or(Trs::IDENTITY, |(_, t)| *t),
    }
}

/// Повернуть кость на `rotation` в мире: локальный поворот `P⁻¹ · R · P · local`.
fn rotate_in_world(pose: &mut crate::pose::Pose, bone: usize, parent: Quat, rotation: Quat) {
    let local = pose.rotations[bone];
    pose.rotations[bone] = (parent.inverse() * rotation * parent * local).normalize();
    pose.driven[bone] = true;
}

/// Аналитическое решение двух костей (как у D. Holden): повороты корня и среднего сустава
/// в мире, чтобы конец пришёл в `target`. Длины костей не меняются: недостижимая цель —
/// цепочка вытягивается к ней.
fn two_bone(a: Vec3, b: Vec3, c: Vec3, target: Vec3, bend: Vec3) -> (Quat, Quat) {
    const EPS: f32 = 1e-4;
    let (l1, l2) = (a.distance(b), b.distance(c));
    if l1 < EPS || l2 < EPS {
        return (Quat::IDENTITY, Quat::IDENTITY);
    }
    let reach = a
        .distance(target)
        .clamp((l1 - l2).abs() + EPS, l1 + l2 - EPS);
    let angle = |u: Vec3, v: Vec3| u.normalize().dot(v.normalize()).clamp(-1.0, 1.0).acos();
    let ac_ab_0 = angle(c - a, b - a);
    let ba_bc_0 = angle(a - b, c - b);
    let ac_ab_1 = ((l2 * l2 - l1 * l1 - reach * reach) / (-2.0 * l1 * reach))
        .clamp(-1.0, 1.0)
        .acos();
    let ba_bc_1 = ((reach * reach - l1 * l1 - l2 * l2) / (-2.0 * l1 * l2))
        .clamp(-1.0, 1.0)
        .acos();
    // Плоскость сгиба — как в анимации; прямая нога — по подсказке `bend`
    let mut axis0 = (c - a).cross(b - a);
    if axis0.length_squared() < EPS * EPS {
        axis0 = (c - a).cross(bend);
    }
    let axis0 = axis0.normalize_or(Vec3::X);
    let r0 = Quat::from_axis_angle(axis0, ac_ab_1 - ac_ab_0);
    let r1 = Quat::from_axis_angle(axis0, ba_bc_1 - ba_bc_0);
    // Повернуть всю цепочку от направления на конец к направлению на цель
    let c_after = a + r0 * (b - a) + r0 * r1 * (c - b);
    let r2 = Quat::from_rotation_arc(
        (c_after - a).normalize_or(Vec3::Y),
        (target - a).normalize_or(Vec3::Y),
    );
    (r2 * r0, r1)
}

/// Шаг логики: веса, затем стопы, затем остальные цели — в позу проигрывателя.
#[allow(clippy::type_complexity)] // запрос ECS: проигрыватель, IK, скелет и трансформы
pub(crate) fn solve_ik(
    fixed: Res<FixedTime>,
    skeletons: Res<Assets<Skeleton>>,
    mut characters: Query<(
        &mut AnimationPlayer,
        &mut Ik,
        &SkeletonBones,
        &Transform,
        &GlobalTransform,
        Option<&ChildOf>,
    )>,
    parents: Query<&ChildOf>,
    globals: Query<&GlobalTransform>,
) {
    let _zone = tracing::trace_span!("solve_ik").entered();
    let dt = crate::lod::animation_step(&fixed);
    characters.par_iter_mut().for_each(
        |(mut player, mut ik, bones, transform, global, entity_parent)| {
            let Some(skeleton) = skeletons.get_loaded(&bones.skeleton) else {
                return;
            };
            // Позу на этом шаге не считали (LOD): поправка легла бы второй раз
            if player.pose.driven.len() != skeleton.len() || !player.lod.posed() {
                return;
            }
            // Мир сущности сейчас (после root motion) и мир родителей корневых костей
            // относительно неё — по матрицам прошлого кадра: они неподвижны относительно сущности
            let above = entity_parent
                .and_then(|c| globals.get(c.parent()).ok())
                .map_or(Mat4::IDENTITY, |g| g.0);
            let now = above * transform.to_matrix();
            let to_entity = global.0.inverse();
            let mut roots = [(0_u16, Trs::IDENTITY); 4];
            let mut count = 0;
            for (bone, parent) in skeleton.parents().iter().enumerate() {
                if parent.is_some() || count == roots.len() {
                    continue;
                }
                let Some(entity) = bones.entities.get(bone) else {
                    continue;
                };
                let relative = parents
                    .get(*entity)
                    .ok()
                    .and_then(|c| globals.get(c.parent()).ok())
                    .map_or(Mat4::IDENTITY, |g| to_entity * g.0);
                roots[count] = (
                    u16::try_from(bone).unwrap_or(0),
                    Trs::from_mat4(now * relative),
                );
                count += 1;
            }
            let ik = &mut *ik;
            if !ik.resolved {
                ik.resolve(skeleton);
            }
            for goal in &mut ik.goals {
                let step = goal.rate * dt;
                let left = goal.target_weight - goal.weight;
                goal.weight += left.clamp(-step, step);
            }
            let floor = now.w_axis.y;
            solve(ik, skeleton, &mut player.pose, &roots[..count], floor);
        },
    );
}

/// Мировые трансформы костей с ленивым пересчётом: после правки позы помечается первая
/// изменённая кость, пересчёт — перед следующим чтением и только с неё.
struct World<'a> {
    skeleton: &'a Skeleton,
    roots: &'a [(u16, Trs)],
    bones: &'a mut Vec<Trs>,
    stale: usize,
}

impl World<'_> {
    fn changed(&mut self, bone: usize) {
        self.stale = self.stale.min(bone);
    }

    fn fresh(&mut self, pose: &crate::pose::Pose) -> &[Trs] {
        if self.stale != usize::MAX {
            forward(self.skeleton, pose, self.roots, self.bones, self.stale);
            self.stale = usize::MAX;
        }
        self.bones
    }
}

/// Все цели одного персонажа. `floor` — высота пола персонажа (начало его сущности).
fn solve(
    ik: &mut Ik,
    skeleton: &Skeleton,
    pose: &mut crate::pose::Pose,
    roots: &[(u16, Trs)],
    floor: f32,
) {
    let Ik {
        goals,
        pelvis_bone,
        world,
        ..
    } = ik;
    let mut world = World {
        skeleton,
        roots,
        bones: world,
        stale: 0,
    };
    solve_feet(goals, *pelvis_bone, &mut world, pose, floor);
    solve_others(goals, &mut world, pose);
}

/// Стопы: высота земли под каждой относительно пола персонажа; таз опускается к самой
/// низкой, чтобы нога достала. Заодно — лучи для физики на следующий шаг.
fn solve_feet(
    goals: &mut [IkGoal],
    pelvis: Option<u16>,
    world: &mut World,
    pose: &mut crate::pose::Pose,
    floor: f32,
) {
    let mut lowest = 0.0_f32;
    // Стопа (индекс цели) и куда встать её третьей кости
    let mut ankles = [(0_usize, Vec3::ZERO); 8];
    let mut feet = 0;
    let bones = world.fresh(pose);
    for (index, goal) in goals.iter_mut().enumerate() {
        let IkKind::Foot { ground, probe, .. } = &mut goal.kind else {
            continue;
        };
        let [hip, knee, ankle, contact] = goal.bones[..] else {
            continue;
        };
        let [hip, knee, ankle, contact] = [hip, knee, ankle, contact].map(usize::from);
        let reach = bones[hip].translation.distance(bones[knee].translation)
            + bones[knee].translation.distance(bones[ankle].translation);
        *probe = Some(Probe {
            origin: bones[contact].translation + Vec3::Y * reach,
            length: reach * 2.0,
        });
        let Some(ground) = ground.filter(|_| goal.weight > 0.0) else {
            continue;
        };
        let offset = (ground.point.y - floor).clamp(-reach * 0.5, reach * 0.5) * goal.weight;
        lowest = lowest.min(offset);
        if feet < ankles.len() {
            ankles[feet] = (index, bones[ankle].translation + Vec3::Y * offset);
            feet += 1;
        }
    }
    if feet == 0 {
        return;
    }
    if let Some(pelvis) = pelvis.map(usize::from)
        && lowest < 0.0
    {
        let parent = parent_world(world.skeleton, world.bones, world.roots, pelvis);
        pose.translations[pelvis] += parent.vector_to_local(Vec3::Y * lowest);
        pose.driven[pelvis] = true;
        world.changed(pelvis);
    }
    for &(index, target) in &ankles[..feet] {
        let chain = [0, 1, 2].map(|i| usize::from(goals[index].bones[i]));
        world.fresh(pose);
        solve_chain(
            world.skeleton,
            pose,
            world.roots,
            world.bones,
            chain,
            target,
        );
        world.changed(chain[0]);
    }
}

/// Цели, кроме стоп, по порядку: каждая видит результат предыдущих.
fn solve_others(goals: &[IkGoal], world: &mut World, pose: &mut crate::pose::Pose) {
    for goal in goals {
        if goal.weight <= 0.0 || goal.bones.is_empty() {
            continue;
        }
        world.fresh(pose);
        match &goal.kind {
            IkKind::TwoBone { target, .. } => {
                let chain = [0, 1, 2].map(|i| usize::from(goal.bones[i]));
                let tip = world.bones[chain[2]].translation;
                let target = tip.lerp(*target, goal.weight);
                solve_chain(
                    world.skeleton,
                    pose,
                    world.roots,
                    world.bones,
                    chain,
                    target,
                );
                world.changed(chain[0]);
            }
            IkKind::LookAt {
                forward: axis,
                target,
                limit,
                ..
            } => {
                let bone = usize::from(goal.bones[0]);
                let current = world.bones[bone];
                let from = (current.rotation * *axis).normalize_or(Vec3::Z);
                let to = (*target - current.translation).normalize_or(from);
                let (turn_axis, angle) = Quat::from_rotation_arc(from, to).to_axis_angle();
                let turn = Quat::from_axis_angle(turn_axis, angle.min(*limit) * goal.weight);
                let parent = parent_world(world.skeleton, world.bones, world.roots, bone);
                rotate_in_world(pose, bone, parent.rotation, turn);
                world.changed(bone);
            }
            IkKind::Foot { .. } => {}
        }
    }
}

/// Цепочка `[корень, сустав, конец]` — конец в `target`.
fn solve_chain(
    skeleton: &Skeleton,
    pose: &mut crate::pose::Pose,
    roots: &[(u16, Trs)],
    world: &[Trs],
    [root, middle, tip]: [usize; 3],
    target: Vec3,
) {
    let (a, b, c) = (world[root], world[middle], world[tip]);
    // Подсказка для прямой ноги: вперёд по корню
    let bend = a.rotation * Vec3::Z;
    let (turn_root, turn_middle) =
        two_bone(a.translation, b.translation, c.translation, target, bend);
    let parent = parent_world(skeleton, world, roots, root);
    rotate_in_world(pose, root, parent.rotation, turn_root);
    // Сустав: поворот в мире до поворота корня — его родитель тогда `a`
    rotate_in_world(pose, middle, a.rotation, turn_middle);
    // Конец цепочки держит мировой поворот из анимации: стопа не наклоняется с голенью
    let middle_now = turn_root * turn_middle * b.rotation;
    pose.rotations[tip] = (middle_now.inverse() * c.rotation).normalize();
    pose.driven[tip] = true;
}

#[cfg(test)]
mod tests {
    use engine_assets::formats::{BoneTransform, Skeleton};
    use engine_assets::{AssetPlugin, Assets};
    use engine_core::{App, Duration, FixedTime, Instant};
    use engine_ecs::prelude::*;
    use engine_math::{Quat, Vec3};

    use super::{Ground, Ik, IkGoal, IkKind, two_bone};
    use crate::{AnimationPlayer, GlobalTransform, ScenePlugin, SkeletonBones, Transform};

    #[test]
    fn two_bone_reaches_target_and_stretches_to_far_one() {
        let (a, b, c) = (
            Vec3::ZERO,
            Vec3::new(0.0, -1.0, 0.1),
            Vec3::new(0.0, -2.0, 0.0),
        );
        let end = |target: Vec3| {
            let (root, middle) = two_bone(a, b, c, target, Vec3::Z);
            let knee = a + root * (b - a);
            (knee, knee + root * middle * (c - b))
        };
        let target = Vec3::new(0.2, -1.5, 0.3);
        let (knee, tip) = end(target);
        assert!(tip.distance(target) < 1e-3, "{tip:?}");
        assert!(
            (knee.distance(a) - a.distance(b)).abs() < 1e-4,
            "длина бедра та же"
        );
        // Далёкая цель: нога вытянута в её сторону
        let far = Vec3::new(0.0, -10.0, 0.0);
        let (_, tip) = end(far);
        let length = a.distance(b) + b.distance(c);
        assert!(
            (tip.length() - length).abs() < 1e-2 && tip.normalize().dot(-Vec3::Y) > 0.999,
            "{tip:?}"
        );
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugin(engine_net::NetPlugin)
            .add_plugin(AssetPlugin)
            .add_plugin(ScenePlugin);
        app
    }

    #[derive(Resource)]
    struct Clock(Instant);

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

    /// Две ноги под тазом: бедро (1.05 над полом) → колено → лодыжка → носок на полу.
    /// Скелет: 0 таз, 1–4 левая нога, 5–8 правая. Возвращает сущность и кости.
    fn legs(app: &mut App, ik: Ik) -> (Entity, Vec<Entity>) {
        let leg = |side: f32, offset: u16| {
            [
                (Vec3::new(side * 0.2, 0.0, 0.0), Some(0)),
                (Vec3::new(0.0, -0.5, 0.05), Some(offset)),
                (Vec3::new(0.0, -0.5, -0.05), Some(offset + 1)),
                (Vec3::new(0.0, -0.05, 0.1), Some(offset + 2)),
            ]
        };
        let mut bones = vec![("pelvis".to_owned(), None, Vec3::Y * 1.05)];
        for (side, name, offset) in [(1.0, "l", 1), (-1.0, "r", 5)] {
            for (i, (t, p)) in leg(side, offset).into_iter().enumerate() {
                bones.push((format!("{name}{i}"), p, t));
            }
        }
        let world = app.world_mut();
        let skeleton = Skeleton::new(bones.iter().map(|(n, p, t)| {
            let rest = BoneTransform {
                translation: *t,
                ..BoneTransform::default()
            };
            (n.clone(), *p, rest)
        }));
        let parents: Vec<Option<u16>> = skeleton.parents().to_vec();
        let skeleton = world.resource_mut::<Assets<Skeleton>>().add(skeleton);
        let player = world.spawn(Transform::default()).id();
        let mut entities: Vec<Entity> = Vec::new();
        for (i, parent) in parents.iter().enumerate() {
            let parent = parent.map_or(player, |p| entities[usize::from(p)]);
            let transform = Transform::from_translation(bones[i].2);
            entities.push(world.spawn((transform, ChildOf(parent))).id());
        }
        world.entity_mut(player).insert((
            SkeletonBones {
                skeleton,
                entities: entities.clone(),
            },
            AnimationPlayer::default(),
            ik,
        ));
        (player, entities)
    }

    fn feet() -> Ik {
        Ik::default()
            .with_pelvis("pelvis")
            .with_goal(IkGoal::foot("left", "l0", "l1", "l2", "l3"))
            .with_goal(IkGoal::foot("right", "r0", "r1", "r2", "r3"))
    }

    fn set_ground(app: &mut App, player: Entity, name: &str, height: f32) {
        let mut ik = app.world_mut().get_mut::<Ik>(player).unwrap();
        if let Some(IkKind::Foot { ground, .. }) = ik.goal_mut(name).map(|g| &mut g.kind) {
            *ground = Some(Ground {
                point: Vec3::Y * height,
                normal: Vec3::Y,
            });
        }
    }

    fn at(app: &App, entity: Entity) -> Vec3 {
        app.world()
            .get::<GlobalTransform>(entity)
            .unwrap()
            .translation()
    }

    #[test]
    fn foot_steps_onto_ledge() {
        let mut app = app();
        let (player, bones) = legs(&mut app, feet());
        run_steps(&mut app, 1);
        assert!(at(&app, bones[4]).y.abs() < 1e-4, "носок на полу без земли");
        let ik = app.world().get::<Ik>(player).unwrap();
        assert!(
            matches!(ik.goals()[0].kind, IkKind::Foot { probe: Some(_), .. }),
            "луч для физики оставлен"
        );
        // Левая — на ступени 0.3, правая — на полу
        set_ground(&mut app, player, "left", 0.3);
        set_ground(&mut app, player, "right", 0.0);
        run_steps(&mut app, 1);
        assert!(
            (at(&app, bones[3]).y - 0.35).abs() < 1e-3,
            "лодыжка {:?}",
            at(&app, bones[3])
        );
        assert!(
            (at(&app, bones[4]).y - 0.3).abs() < 0.03,
            "носок {:?}",
            at(&app, bones[4])
        );
        assert!(
            (at(&app, bones[0]).y - 1.05).abs() < 1e-4,
            "таз не опускается: ниже пола никого"
        );
        assert!(
            (at(&app, bones[7]).y - 0.05).abs() < 1e-3,
            "правая лодыжка на месте"
        );
    }

    #[test]
    fn pelvis_lowers_to_reach_the_lowest_foot() {
        let mut app = app();
        let (player, bones) = legs(&mut app, feet());
        run_steps(&mut app, 1);
        set_ground(&mut app, player, "left", 0.0);
        set_ground(&mut app, player, "right", -0.2);
        run_steps(&mut app, 1);
        assert!(
            (at(&app, bones[0]).y - 0.85).abs() < 1e-3,
            "таз {:?}",
            at(&app, bones[0])
        );
        assert!(
            (at(&app, bones[7]).y - 0.05 + 0.2).abs() < 1e-3,
            "правая лодыжка в яме"
        );
        assert!(
            (at(&app, bones[3]).y - 0.05).abs() < 1e-3,
            "левая лодыжка на полу"
        );
    }

    #[test]
    fn look_at_turns_bone_within_limit() {
        let mut app = app();
        let look = |limit: f32| {
            Ik::default()
                .with_goal(IkGoal::look_at("look", "pelvis", Vec3::Z, limit).with_weight(1.0))
        };
        for (limit, expected) in [(3.0, 90_f32), (0.5, 0.5_f32.to_degrees())] {
            let mut app2 = self::app();
            let (player, bones) = legs(&mut app2, look(limit));
            app2.world_mut()
                .get_mut::<Ik>(player)
                .unwrap()
                .set_target("look", Vec3::new(5.0, 1.05, 0.0));
            run_steps(&mut app2, 1);
            let rotation = app2
                .world()
                .get::<GlobalTransform>(bones[0])
                .unwrap()
                .0
                .to_scale_rotation_translation()
                .1;
            let angle = (rotation * Vec3::Z).angle_between(Vec3::Z).to_degrees();
            assert!((angle - expected).abs() < 0.1, "предел {limit}: {angle}°");
            assert!((rotation * Vec3::Z).x > 0.0, "в сторону цели");
        }
        let _ = &mut app;
    }

    #[test]
    fn zero_weight_keeps_animation() {
        let mut app = app();
        let (player, bones) = legs(&mut app, feet());
        run_steps(&mut app, 1);
        app.world_mut()
            .get_mut::<Ik>(player)
            .unwrap()
            .set_weight("left", 0.0);
        set_ground(&mut app, player, "left", 0.3);
        run_steps(&mut app, 1);
        assert!((at(&app, bones[3]).y - 0.05).abs() < 1e-4);
        let _ = Quat::IDENTITY;
    }
}
