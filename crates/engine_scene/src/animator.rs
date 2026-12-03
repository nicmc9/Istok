//! Animator (АН-10): параметры игры → машины состояний графа → команды слоям
//! [`AnimationPlayer`].
//!
//! ```ignore
//! commands.spawn((SceneRoot(server.load("fox.glb")), Animator::new(server.load("anim/fox.animgraph.ron"))));
//!
//! fn control(mut q: Query<(&mut Animator, &Velocity)>) {
//!     for (mut anim, velocity) in &mut q {
//!         anim.set_float("speed", velocity.linear.length());
//!     }
//! }
//! ```
//!
//! Шаг логики: время в состоянии, переходы (из любого состояния, затем из текущего, от
//! внешней машины к вложенной; срабатывает первый подходящий), затем точка blend space из
//! параметров. Сами позы считает проигрыватель, как без графа. Перезагруженный граф
//! подхватывается на ходу: состояния находятся по именам, параметры сохраняют значения.

use engine_assets::formats::AnimationClip;
use engine_assets::{AssetEvent, Assets, Handle};
use engine_core::FixedTime;
use engine_ecs::prelude::*;
use engine_math::Vec2;

use crate::anim_graph::{
    AnimGraph, Check, Layer, Machine, Motion, ParamValue, State, TransitionBlend,
};
use crate::{AnimationLayer, AnimationPlayer, Ik};

/// Переход на изменённое движение после перезагрузки графа, секунды.
const RELOAD_BLEND: f32 = 0.2;

/// Проигрывает граф анимаций ([`AnimGraph`]) через [`AnimationPlayer`] этой же сущности
/// (проигрыватель добавляется сам). Слой графа `i` — слой проигрывателя `i`; слои выше
/// графа остаются коду. В сцену не пишется: это состояние проигрывания.
#[derive(Component, Debug, Clone)]
#[require(AnimationPlayer)]
pub struct Animator {
    graph: Handle<AnimGraph>,
    /// Параметры: сначала — в порядке графа (условия ссылаются на индексы), дальше —
    /// заданные кодом, которых в графе нет.
    params: Vec<(String, ParamValue)>,
    layers: Vec<LayerRun>,
    /// Граф сопоставлен с проигрывателем. Сбрасывается при перезагрузке графа.
    bound: bool,
    /// Входы и выходы состояний за шаг (ИГ-13): шаг идёт параллельно для всех аниматоров,
    /// сообщения отправляет отдельная система.
    changes: Vec<StateChange>,
}

/// Состояние графа вошло (`entered`) или вышло — до отправки сообщением.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StateChange {
    layer: usize,
    state: String,
    entered: bool,
}

/// Состояние графа вошло: переход, начало, перезагрузка графа. Вложенная машина — вход
/// внешнего состояния, потом её начального.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct StateEntered {
    pub entity: Entity,
    pub layer: usize,
    pub state: String,
}

/// Состояние графа вышло — переходом, в том числе прерванным посередине. Вложенные выходят
/// раньше внешних.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct StateExited {
    pub entity: Entity,
    pub layer: usize,
    pub state: String,
}

/// Имена состояний пути начиная с уровня `from`: от внешнего к вложенному.
fn path_names(root: &Machine, path: &[(usize, u64)], from: usize) -> Vec<String> {
    let mut names = Vec::new();
    let mut machine = root;
    for (level, &(index, _)) in path.iter().enumerate() {
        let Some(state) = machine.states.get(index) else {
            break;
        };
        if level >= from {
            names.push(state.name.clone());
        }
        match &state.motion {
            Motion::Machine(inner) => machine = inner,
            _ => break,
        }
    }
    names
}

/// Состояние слоя графа.
#[derive(Debug, Clone, Default)]
struct LayerRun {
    /// Активное состояние на каждом уровне вложенности: индекс и хэш имени.
    path: Vec<(usize, u64)>,
    /// Секунды в текущем (самом вложенном) состоянии.
    elapsed: f32,
    /// Секунды до конца непрерываемого перехода.
    locked: f32,
    /// Вес слоя сейчас, куда он идёт и с какой скоростью в секунду (верхние слои
    /// уходят в 0 в состоянии без движения).
    weight: f32,
    target: f32,
    rate: f32,
}

impl LayerRun {
    fn fade(&mut self, target: f32, duration: f32) {
        self.target = target;
        self.rate = if duration > 0.0 {
            (target - self.weight).abs() / duration
        } else {
            f32::INFINITY
        };
    }

    /// Вес на `dt` ближе к цели. Слой, ушедший в 0 без движения, останавливается.
    fn ramp(&mut self, dt: f32, layer: &mut AnimationLayer) {
        let step = self.rate * dt;
        self.weight = if (self.target - self.weight).abs() <= step {
            self.target
        } else {
            self.weight + step.copysign(self.target - self.weight)
        };
        layer.set_weight(self.weight);
        if self.weight <= 0.0 && self.target <= 0.0 && layer.is_playing() {
            layer.stop();
        }
    }
}

impl Animator {
    pub fn new(graph: Handle<AnimGraph>) -> Self {
        Self {
            graph,
            params: Vec::new(),
            layers: Vec::new(),
            bound: false,
            changes: Vec::new(),
        }
    }

    /// Секунды в текущем (самом вложенном) состоянии слоя.
    pub fn state_time(&self, layer: usize) -> f32 {
        self.layers.get(layer).map_or(0.0, |run| run.elapsed)
    }

    pub fn graph(&self) -> &Handle<AnimGraph> {
        &self.graph
    }

    pub fn set_float(&mut self, name: &str, value: f32) -> &mut Self {
        self.set(name, ParamValue::Float(value))
    }

    pub fn set_bool(&mut self, name: &str, value: bool) -> &mut Self {
        self.set(name, ParamValue::Bool(value))
    }

    /// Поднять триггер: его заберёт первый переход, которому он нужен, на ближайшем шаге
    /// логики. Не понадобился за шаг — гаснет.
    pub fn trigger(&mut self, name: &str) -> &mut Self {
        self.set(name, ParamValue::Trigger(true))
    }

    pub fn float(&self, name: &str) -> Option<f32> {
        match self.get(name)? {
            ParamValue::Float(v) => Some(v),
            _ => None,
        }
    }

    /// Все параметры с текущими значениями — для отладки (АН-18).
    pub fn parameters(&self) -> impl Iterator<Item = (&str, ParamValue)> {
        self.params
            .iter()
            .map(|(name, value)| (name.as_str(), *value))
    }

    pub fn flag(&self, name: &str) -> Option<bool> {
        match self.get(name)? {
            ParamValue::Bool(v) => Some(v),
            _ => None,
        }
    }

    /// Имя текущего (самого вложенного) состояния слоя.
    pub fn state<'g>(&self, graph: &'g AnimGraph, layer: usize) -> Option<&'g str> {
        let path = &self.layers.get(layer)?.path;
        leaf(&graph.layers.get(layer)?.machine, path).map(|s| s.name.as_str())
    }

    fn get(&self, name: &str) -> Option<ParamValue> {
        self.params.iter().find(|(n, _)| n == name).map(|(_, v)| *v)
    }

    fn set(&mut self, name: &str, value: ParamValue) -> &mut Self {
        match self.params.iter_mut().find(|(n, _)| n == name) {
            Some((_, v)) if v.same_kind(value) => *v = value,
            Some(_) => tracing::debug!("Animator: у параметра «{name}» другой тип"),
            // Граф ещё грузится или такого параметра в нём нет: значение запомнится
            None => self.params.push((name.to_owned(), value)),
        }
        self
    }

    /// Шаг логики длиной `dt` (уже с учётом скорости и паузы проигрывателя).
    fn step(
        &mut self,
        graph: &AnimGraph,
        clips: &Assets<AnimationClip>,
        player: &mut AnimationPlayer,
        mut ik: Option<&mut Ik>,
        dt: f32,
    ) {
        if !self.bound {
            self.bind(graph, player, ik.as_deref_mut());
        }
        let Self {
            params,
            layers,
            changes,
            ..
        } = self;
        for (index, (layer, run)) in graph.layers.iter().zip(layers.iter_mut()).enumerate() {
            let target = player.layer_mut(index);
            run.elapsed += dt;
            run.locked = (run.locked - dt).max(0.0);
            let duration = target.motion_duration(clips);
            if run.locked <= 0.0
                && let Some((level, transition)) =
                    find(&layer.machine, &run.path, params, run.elapsed, duration)
            {
                // Триггеры условия забирает этот переход: другим слоям они уже не достанутся
                for check in &transition.conditions {
                    if let Check::Trigger(i) = *check {
                        params[i].1 = ParamValue::Trigger(false);
                    }
                }
                // Выходят вложенные раньше внешних, входят внешние раньше вложенных
                let left = path_names(&layer.machine, &run.path, level);
                changes.extend(left.into_iter().rev().map(|state| StateChange {
                    layer: index,
                    state,
                    entered: false,
                }));
                let state = enter(&layer.machine, &mut run.path, level, transition.to);
                changes.extend(
                    path_names(&layer.machine, &run.path, level)
                        .into_iter()
                        .map(|state| StateChange {
                            layer: index,
                            state,
                            entered: true,
                        }),
                );
                run.elapsed = 0.0;
                run.locked = if transition.interruptible {
                    0.0
                } else {
                    transition.duration
                };
                let blend = transition.blend;
                apply(
                    state,
                    layer,
                    target,
                    run,
                    transition.duration,
                    blend,
                    index == 0,
                );
                if let Some(ik) = ik.as_deref_mut() {
                    fade_ik(layer, state, ik, transition.duration);
                }
            }
            if let Some(Motion::Space { x, y, .. }) =
                leaf(&layer.machine, &run.path).map(|s| &s.motion)
            {
                let value = |i: usize| match params.get(i) {
                    Some((_, ParamValue::Float(v))) => *v,
                    _ => 0.0,
                };
                target.set_space_position(Vec2::new(value(*x), y.map_or(0.0, value)));
            }
            if index > 0 {
                run.ramp(dt, target);
            }
        }
        for (_, value) in params.iter_mut() {
            if let ParamValue::Trigger(raised) = value {
                *raised = false;
            }
        }
    }

    /// Сопоставить граф с проигрывателем: параметры по именам, состояния — те же, что
    /// были (после перезагрузки), иначе вход машины.
    fn bind(&mut self, graph: &AnimGraph, player: &mut AnimationPlayer, mut ik: Option<&mut Ik>) {
        let old = std::mem::take(&mut self.params);
        self.params = graph
            .params
            .iter()
            .map(|p| {
                let kept = old
                    .iter()
                    .find(|(n, v)| *n == p.name && v.same_kind(p.default));
                (p.name.clone(), kept.map_or(p.default, |(_, v)| *v))
            })
            .collect();
        self.params
            .extend(old.into_iter().filter(|(n, _)| graph.param(n).is_none()));

        let reload = !self.layers.is_empty();
        self.layers
            .resize_with(graph.layers.len(), LayerRun::default);
        for (index, (layer, run)) in graph.layers.iter().zip(&mut self.layers).enumerate() {
            let target = player.layer_mut(index);
            target.set_mask(layer.mask.clone()).set_blend(layer.blend);
            let old_path = std::mem::take(&mut run.path);
            let state = restore(&layer.machine, &old_path, &mut run.path);
            if old_path != run.path {
                run.elapsed = 0.0;
                // Первое сопоставление — вход в начальные; после перезагрузки — вход в то, что
                // поменялось (выход не сообщается: старого графа уже нет, имён не узнать)
                let same = old_path
                    .iter()
                    .zip(&run.path)
                    .take_while(|(a, b)| a.1 == b.1)
                    .count();
                self.changes
                    .extend(
                        path_names(&layer.machine, &run.path, same)
                            .into_iter()
                            .map(|state| StateChange {
                                layer: index,
                                state,
                                entered: true,
                            }),
                    );
            }
            if reload && same_motion(state, target) {
                target.looping = state.looping;
                let weight = if matches!(state.motion, Motion::None) {
                    0.0
                } else {
                    layer.weight
                };
                run.fade(weight, RELOAD_BLEND);
            } else {
                let duration = if reload { RELOAD_BLEND } else { 0.0 };
                let blend = TransitionBlend::Inertialize;
                apply(state, layer, target, run, duration, blend, index == 0);
            }
            if let Some(ik) = ik.as_deref_mut() {
                fade_ik(layer, state, ik, if reload { RELOAD_BLEND } else { 0.0 });
            }
        }
        self.bound = true;
    }
}

/// Самое вложенное состояние по пути. `None` — путь не подходит к графу.
fn leaf<'g>(root: &'g Machine, path: &[(usize, u64)]) -> Option<&'g State> {
    let mut machine = root;
    let mut state = None;
    for &(index, _) in path {
        let current = machine.states.get(index)?;
        state = Some(current);
        if let Motion::Machine(inner) = &current.motion {
            machine = inner;
        }
    }
    state
}

/// Первый переход, который можно сделать: на каждом уровне, от внешней машины к
/// вложенной, — переходы из любого состояния, потом из текущего. Возвращает уровень
/// машины и переход. `exit_time` проверяется только у самого вложенного состояния.
fn find<'g>(
    root: &'g Machine,
    path: &[(usize, u64)],
    params: &[(String, ParamValue)],
    elapsed: f32,
    duration: Option<f32>,
) -> Option<(usize, &'g crate::anim_graph::Transition)> {
    let mut machine = root;
    for (level, &(index, _)) in path.iter().enumerate() {
        let state = machine.states.get(index)?;
        let timing = (level + 1 == path.len()).then_some((elapsed, duration));
        let ready = |t: &&crate::anim_graph::Transition| {
            let timed = t.exit_time.is_none_or(|exit| {
                matches!(timing, Some((elapsed, Some(duration))) if elapsed >= exit * duration)
            });
            timed && t.conditions.iter().all(|c| check(*c, params))
        };
        let any = machine.any.iter().filter(|t| t.to != index);
        if let Some(transition) = any.chain(&state.transitions).find(ready) {
            return Some((level, transition));
        }
        match &state.motion {
            Motion::Machine(inner) => machine = inner,
            _ => break,
        }
    }
    None
}

fn check(check: Check, params: &[(String, ParamValue)]) -> bool {
    let value = |i: usize| params.get(i).map(|(_, v)| *v);
    match check {
        Check::Greater(i, x) => matches!(value(i), Some(ParamValue::Float(v)) if v > x),
        Check::Less(i, x) => matches!(value(i), Some(ParamValue::Float(v)) if v < x),
        Check::Is(i) => value(i) == Some(ParamValue::Bool(true)),
        Check::Not(i) => value(i) == Some(ParamValue::Bool(false)),
        Check::Trigger(i) => value(i) == Some(ParamValue::Trigger(true)),
    }
}

/// Перейти на уровне `level` в состояние `to`; вложенные машины начинаются со своего
/// входа. Возвращает самое вложенное состояние.
fn enter<'g>(
    root: &'g Machine,
    path: &mut Vec<(usize, u64)>,
    level: usize,
    to: usize,
) -> &'g State {
    let mut machine = root;
    for &(index, _) in &path[..level] {
        if let Motion::Machine(inner) = &machine.states[index].motion {
            machine = inner;
        }
    }
    path.truncate(level);
    let mut index = to;
    loop {
        let state = &machine.states[index];
        path.push((index, state.id));
        match &state.motion {
            Motion::Machine(inner) => {
                machine = inner;
                index = inner.entry;
            }
            _ => return state,
        }
    }
}

/// Путь по хэшам имён из `old` в новом графе; где имени нет — вход машины.
fn restore<'g>(root: &'g Machine, old: &[(usize, u64)], path: &mut Vec<(usize, u64)>) -> &'g State {
    path.clear();
    let mut machine = root;
    let mut matching = true;
    loop {
        let found = old
            .get(path.len())
            .filter(|_| matching)
            .and_then(|&(_, id)| machine.state_by_id(id));
        matching = found.is_some();
        let index = found.unwrap_or(machine.entry);
        let state = &machine.states[index];
        path.push((index, state.id));
        match &state.motion {
            Motion::Machine(inner) => machine = inner,
            _ => return state,
        }
    }
}

/// Слой проигрывателя уже играет движение состояния.
fn same_motion(state: &State, layer: &AnimationLayer) -> bool {
    match &state.motion {
        Motion::None => !layer.is_playing(),
        Motion::Clip(clip) => layer.current_space().is_none() && layer.current_clip() == Some(clip),
        Motion::Space { space, .. } => layer.current_space() == Some(space),
        Motion::Machine(_) => false,
    }
}

/// Движение состояния — в слой проигрывателя. Верхний слой без движения плавно уходит
/// в вес 0; из тишины движение начинается сразу, а вес растёт за время перехода.
/// Базовый слой без движения останавливается: скелет в позе из файла.
fn apply(
    state: &State,
    layer: &Layer,
    target: &mut AnimationLayer,
    run: &mut LayerRun,
    duration: f32,
    blend: TransitionBlend,
    base: bool,
) {
    target.looping = state.looping;
    let crossfade = blend == TransitionBlend::Crossfade;
    let blend_time = if target.is_playing() { duration } else { 0.0 };
    match &state.motion {
        Motion::None => {
            run.fade(0.0, duration);
            if base {
                target.stop();
            }
        }
        Motion::Clip(clip) => {
            target.enter_clip(clip.clone(), blend_time, crossfade);
            run.fade(layer.weight, duration);
        }
        Motion::Space { space, .. } => {
            target.enter_space(space.clone(), blend_time, crossfade);
            run.fade(layer.weight, duration);
        }
        // Самое вложенное состояние — не машина: `enter` и `restore` спускаются до движения
        Motion::Machine(_) => {}
    }
}

/// Веса целей IK, которые ведёт слой, — к значениям состояния за время перехода.
fn fade_ik(layer: &Layer, state: &State, ik: &mut Ik, duration: f32) {
    for goal in &layer.ik_goals {
        ik.fade(goal, state.ik_weight(goal), duration);
    }
}

/// Шаг логики всех аниматоров, параллельно — до выборки поз.
pub(crate) fn drive_animators(
    fixed: Res<FixedTime>,
    graphs: Res<Assets<AnimGraph>>,
    clips: Res<Assets<AnimationClip>>,
    mut animators: Query<(&mut Animator, &mut AnimationPlayer, Option<&mut Ik>)>,
) {
    let _zone = tracing::trace_span!("drive_animators").entered();
    let step = crate::lod::animation_step(&fixed);
    animators
        .par_iter_mut()
        .for_each(|(mut animator, mut player, mut ik)| {
            let Some(graph) = graphs.get_loaded(&animator.graph) else {
                return;
            };
            let dt = if player.paused {
                0.0
            } else {
                step * player.speed
            };
            animator.step(graph, &clips, &mut player, ik.as_deref_mut(), dt);
        });
}

/// Входы и выходы состояний за шаг — сообщениями (ИГ-13).
pub(crate) fn send_state_events(
    mut animators: Query<(Entity, &mut Animator)>,
    mut entered: MessageWriter<StateEntered>,
    mut exited: MessageWriter<StateExited>,
) {
    for (entity, mut animator) in &mut animators {
        if animator.changes.is_empty() {
            continue;
        }
        for change in animator.changes.drain(..) {
            if change.entered {
                entered.write(StateEntered {
                    entity,
                    layer: change.layer,
                    state: change.state,
                });
            } else {
                exited.write(StateExited {
                    entity,
                    layer: change.layer,
                    state: change.state,
                });
            }
        }
    }
}

/// Перезагруженный граф (горячая перезагрузка) — сопоставить заново на ближайшем шаге.
pub(crate) fn rebind_reloaded_graphs(
    mut events: MessageReader<AssetEvent<AnimGraph>>,
    mut animators: Query<&mut Animator>,
) {
    for event in events.read() {
        if let AssetEvent::Loaded(id) = event {
            for mut animator in &mut animators {
                if animator.graph.id() == *id {
                    animator.bound = false;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use engine_assets::formats::{
        AnimationClip, BoneCurve, BoneTrack, BoneTransform, Gltf, Keys, Skeleton,
    };
    use engine_assets::{AssetEvent, AssetPlugin, AssetServer, Assets, Handle};
    use engine_core::{App, CVarSource, CVars, Duration, FixedTime, Instant};
    use engine_ecs::prelude::*;
    use engine_math::Vec3;

    use super::Animator;
    use crate::{
        AnimGraph, AnimationPlayer, Condition, GraphDef, LayerDef, MachineDef, MotionDef, ParamDef,
        ScenePlugin, SceneRoot, SceneSpawned, SkeletonBones, StateDef, Transform, TransitionDef,
    };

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

    /// Виртуальные часы: кадры по одному шагу логики 0.5 с.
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

    /// Клип держит кость `bone` на X = `x` секунду.
    fn hold(app: &mut App, bone: &str, x: f32) -> Handle<AnimationClip> {
        let clip = AnimationClip::new("hold").with_bone(BoneTrack {
            bone: bone.to_owned(),
            curve: BoneCurve::Translation(Keys::step(vec![0.0, 1.0], vec![Vec3::X * x; 2])),
        });
        app.world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(clip)
    }

    fn clip(handle: &Handle<AnimationClip>) -> MotionDef {
        MotionDef::clip(handle.clone())
    }

    fn add_graph(app: &mut App, def: GraphDef) -> Handle<AnimGraph> {
        let graph = AnimGraph::new(def).unwrap();
        app.world_mut()
            .resource_mut::<Assets<AnimGraph>>()
            .add(graph)
    }

    /// Персонаж из костей `names` с аниматором. Возвращает сущность аниматора и кости.
    fn spawn(app: &mut App, names: &[&str], graph: &Handle<AnimGraph>) -> (Entity, Vec<Entity>) {
        let world = app.world_mut();
        let parents = names.iter().map(|_| None::<u16>);
        let skeleton = Skeleton::new(
            names
                .iter()
                .zip(parents)
                .map(|(n, p)| ((*n).to_owned(), p, BoneTransform::default())),
        );
        let skeleton = world.resource_mut::<Assets<Skeleton>>().add(skeleton);
        let bones: Vec<Entity> = names
            .iter()
            .map(|_| world.spawn(Transform::default()).id())
            .collect();
        let entity = world
            .spawn((
                SkeletonBones {
                    skeleton,
                    entities: bones.clone(),
                },
                Animator::new(graph.clone()),
            ))
            .id();
        (entity, bones)
    }

    fn x(app: &App, bone: Entity) -> f32 {
        app.world().get::<Transform>(bone).unwrap().translation.x
    }

    fn animator(app: &mut App, entity: Entity) -> bevy_ecs::world::Mut<'_, Animator> {
        app.world_mut().get_mut::<Animator>(entity).unwrap()
    }

    fn state(app: &App, entity: Entity, layer: usize) -> String {
        let animator = app.world().get::<Animator>(entity).unwrap();
        let graphs = app.world().resource::<Assets<AnimGraph>>();
        let graph = graphs.get_loaded(animator.graph()).unwrap();
        animator.state(graph, layer).unwrap_or_default().to_owned()
    }

    #[test]
    fn float_parameter_switches_states() {
        let mut app = app();
        let (zero, ten) = (hold(&mut app, "arm", 0.0), hold(&mut app, "arm", 10.0));
        let machine = MachineDef::default()
            .with_state(
                StateDef::new("idle", clip(&zero)).with_transition(
                    TransitionDef::to("run")
                        .when(Condition::greater("speed", 1.0))
                        .duration(0.0),
                ),
            )
            .with_state(
                StateDef::new("run", clip(&ten)).with_transition(
                    TransitionDef::to("idle")
                        .when(Condition::less("speed", 1.0))
                        .duration(0.0),
                ),
            );
        let graph = add_graph(
            &mut app,
            GraphDef::default()
                .with_parameter("speed", ParamDef::Float(0.0))
                .with_layer(LayerDef::new(machine)),
        );
        let (entity, bones) = spawn(&mut app, &["arm"], &graph);
        assert!(
            app.world().get::<AnimationPlayer>(entity).is_some(),
            "проигрыватель добавился сам"
        );
        run_steps(&mut app, 1);
        assert_eq!(
            (state(&app, entity, 0).as_str(), x(&app, bones[0])),
            ("idle", 0.0)
        );

        animator(&mut app, entity).set_float("speed", 2.0);
        run_steps(&mut app, 1);
        assert_eq!(
            (state(&app, entity, 0).as_str(), x(&app, bones[0])),
            ("run", 10.0)
        );

        animator(&mut app, entity).set_float("speed", 0.0);
        run_steps(&mut app, 1);
        assert_eq!(
            (state(&app, entity, 0).as_str(), x(&app, bones[0])),
            ("idle", 0.0)
        );
    }

    #[test]
    fn trigger_lives_one_step() {
        let mut app = app();
        let (zero, ten) = (hold(&mut app, "arm", 0.0), hold(&mut app, "arm", 10.0));
        let machine = MachineDef::default()
            .with_state(
                StateDef::new("a", clip(&zero)).with_transition(
                    TransitionDef::to("b")
                        .when(Condition::is("ready"))
                        .when(Condition::trigger("go"))
                        .duration(0.0),
                ),
            )
            .with_state(StateDef::new("b", clip(&ten)));
        let graph = add_graph(
            &mut app,
            GraphDef::default()
                .with_parameter("ready", ParamDef::Bool(false))
                .with_parameter("go", ParamDef::Trigger)
                .with_layer(LayerDef::new(machine)),
        );
        let (entity, _) = spawn(&mut app, &["arm"], &graph);
        run_steps(&mut app, 1);
        // Триггер без готовности — гаснет за шаг и потом не срабатывает
        animator(&mut app, entity).trigger("go");
        run_steps(&mut app, 1);
        animator(&mut app, entity).set_bool("ready", true);
        run_steps(&mut app, 1);
        assert_eq!(state(&app, entity, 0), "a", "старый триггер погас");
        animator(&mut app, entity).trigger("go");
        run_steps(&mut app, 1);
        assert_eq!(state(&app, entity, 0), "b");
    }

    #[test]
    fn any_state_and_nested_machine() {
        let mut app = app();
        let idle = hold(&mut app, "arm", 0.0);
        let walk = hold(&mut app, "arm", 1.0);
        let run = hold(&mut app, "arm", 2.0);
        let moving = MachineDef::default()
            .with_state(
                StateDef::new("walk", clip(&walk)).with_transition(
                    TransitionDef::to("run")
                        .when(Condition::greater("speed", 2.0))
                        .duration(0.0),
                ),
            )
            .with_state(StateDef::new("run", clip(&run)));
        let machine = MachineDef::default()
            .with_state(
                StateDef::new("idle", clip(&idle)).with_transition(
                    TransitionDef::to("move")
                        .when(Condition::is("moving"))
                        .duration(0.0),
                ),
            )
            .with_state(StateDef::new("move", MotionDef::Machine(moving)))
            .with_any(
                TransitionDef::to("idle")
                    .when(Condition::not("moving"))
                    .duration(0.0),
            );
        let graph = add_graph(
            &mut app,
            GraphDef::default()
                .with_parameter("moving", ParamDef::Bool(false))
                .with_parameter("speed", ParamDef::Float(3.0))
                .with_layer(LayerDef::new(machine)),
        );
        let (entity, bones) = spawn(&mut app, &["arm"], &graph);
        run_steps(&mut app, 1);
        assert_eq!(state(&app, entity, 0), "idle");

        // Вход во вложенную машину — с её входа, дальше её собственный переход
        animator(&mut app, entity).set_bool("moving", true);
        run_steps(&mut app, 1);
        assert_eq!(
            (state(&app, entity, 0).as_str(), x(&app, bones[0])),
            ("walk", 1.0)
        );
        run_steps(&mut app, 1);
        assert_eq!(
            (state(&app, entity, 0).as_str(), x(&app, bones[0])),
            ("run", 2.0)
        );

        // Переход из любого состояния внешней машины выводит из вложенной
        animator(&mut app, entity).set_bool("moving", false);
        run_steps(&mut app, 1);
        assert_eq!(
            (state(&app, entity, 0).as_str(), x(&app, bones[0])),
            ("idle", 0.0)
        );
        run_steps(&mut app, 1);
        assert_eq!(state(&app, entity, 0), "idle", "в себя any не переходит");
    }

    /// Что пришло сообщениями (ИГ-13): «+имя» — вход, «-имя» — выход, «конец» — клип доиграл.
    #[derive(Resource, Default)]
    struct Heard(Vec<String>);

    fn listen(app: &mut App) {
        app.init_resource::<Heard>().add_systems(
            engine_core::Stage::Update,
            |mut heard: ResMut<Heard>,
             mut entered: MessageReader<super::StateEntered>,
             mut exited: MessageReader<super::StateExited>,
             mut finished: MessageReader<crate::ClipFinished>| {
                heard
                    .0
                    .extend(exited.read().map(|e| format!("-{}", e.state)));
                heard
                    .0
                    .extend(entered.read().map(|e| format!("+{}", e.state)));
                heard
                    .0
                    .extend(finished.read().map(|e| format!("конец {}", e.layer)));
            },
        );
    }

    fn heard(app: &mut App) -> Vec<String> {
        std::mem::take(&mut app.world_mut().resource_mut::<Heard>().0)
    }

    /// Вход и выход: начало, переход, вложенная машина (внешние входят раньше вложенных,
    /// выходят позже), прерванный переход.
    #[test]
    fn state_enter_and_exit_messages() {
        let mut app = app();
        listen(&mut app);
        let (zero, one, two) = (
            hold(&mut app, "arm", 0.0),
            hold(&mut app, "arm", 1.0),
            hold(&mut app, "arm", 2.0),
        );
        let moving = MachineDef::default().with_state(StateDef::new("walk", clip(&one)));
        let machine = MachineDef::default()
            .with_state(
                StateDef::new("idle", clip(&zero)).with_transition(
                    // Долгий прерываемый переход: его перебьёт «hit»
                    TransitionDef::to("move")
                        .when(Condition::is("moving"))
                        .duration(2.0),
                ),
            )
            .with_state(StateDef::new("move", MotionDef::Machine(moving)))
            .with_state(StateDef::new("hit", clip(&two)))
            .with_any(
                TransitionDef::to("hit")
                    .when(Condition::trigger("hit"))
                    .duration(0.5),
            );
        let graph = add_graph(
            &mut app,
            GraphDef::default()
                .with_parameter("moving", ParamDef::Bool(false))
                .with_parameter("hit", ParamDef::Trigger)
                .with_layer(LayerDef::new(machine)),
        );
        let (entity, _) = spawn(&mut app, &["arm"], &graph);
        run_steps(&mut app, 1);
        assert_eq!(heard(&mut app), ["+idle"], "начальное состояние");

        animator(&mut app, entity).set_bool("moving", true);
        run_steps(&mut app, 1);
        assert_eq!(heard(&mut app), ["-idle", "+move", "+walk"]);

        // Переход в «move» ещё идёт (2 с) — удар его прерывает
        animator(&mut app, entity).trigger("hit");
        run_steps(&mut app, 1);
        assert_eq!(heard(&mut app), ["-walk", "-move", "+hit"]);
        run_steps(&mut app, 2);
        assert!(heard(&mut app).is_empty(), "без переходов — тишина");
        assert!((animator(&mut app, entity).state_time(0) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn uninterruptible_transition_waits() {
        let mut app = app();
        let (zero, ten) = (hold(&mut app, "arm", 0.0), hold(&mut app, "arm", 10.0));
        let machine = MachineDef::default()
            .with_state(
                StateDef::new("a", clip(&zero)).with_transition(
                    TransitionDef::to("b")
                        .when(Condition::is("go"))
                        .duration(1.0)
                        .uninterruptible(),
                ),
            )
            .with_state(
                StateDef::new("b", clip(&ten)).with_transition(
                    TransitionDef::to("a")
                        .when(Condition::not("go"))
                        .duration(0.0),
                ),
            );
        let graph = add_graph(
            &mut app,
            GraphDef::default()
                .with_parameter("go", ParamDef::Bool(false))
                .with_layer(LayerDef::new(machine)),
        );
        let (entity, _) = spawn(&mut app, &["arm"], &graph);
        run_steps(&mut app, 1);
        animator(&mut app, entity).set_bool("go", true);
        run_steps(&mut app, 1);
        animator(&mut app, entity).set_bool("go", false);
        run_steps(&mut app, 1);
        assert_eq!(state(&app, entity, 0), "b", "переход ещё идёт");
        run_steps(&mut app, 1);
        assert_eq!(state(&app, entity, 0), "a", "переход закончился");
    }

    /// Верхний слой: из тишины вес растёт за переход, после клипа (`exit_time`) уходит в 0.
    #[test]
    fn upper_layer_fades_in_and_out_by_exit_time() {
        let mut app = app();
        let base = hold(&mut app, "arm", 1.0);
        let look = hold(&mut app, "arm", 10.0);
        let base_layer =
            LayerDef::new(MachineDef::default().with_state(StateDef::new("base", clip(&base))));
        let upper = MachineDef::default()
            .with_state(StateDef::new("none", MotionDef::None))
            .with_state(
                StateDef::new("look", clip(&look))
                    .once()
                    .with_transition(TransitionDef::to("none").exit_time(1.0).duration(1.0)),
            )
            .with_any(
                TransitionDef::to("look")
                    .when(Condition::trigger("look"))
                    .duration(1.0),
            );
        let graph = add_graph(
            &mut app,
            GraphDef::default()
                .with_parameter("look", ParamDef::Trigger)
                .with_layer(base_layer)
                .with_layer(LayerDef::new(upper).with_mask("arm")),
        );
        let (entity, bones) = spawn(&mut app, &["arm"], &graph);
        run_steps(&mut app, 1);
        assert_eq!(x(&app, bones[0]), 1.0);

        animator(&mut app, entity).trigger("look");
        let mut seen = Vec::new();
        for _ in 0..4 {
            run_steps(&mut app, 1);
            seen.push((state(&app, entity, 1), x(&app, bones[0])));
        }
        let expected = [("look", 5.5), ("look", 10.0), ("none", 5.5), ("none", 1.0)];
        for ((state, x), (want_state, want_x)) in seen.iter().zip(expected) {
            assert!(state == want_state && (x - want_x).abs() < 1e-4, "{seen:?}");
        }
        let player = app.world().get::<AnimationPlayer>(entity).unwrap();
        assert!(
            player.layer(1).unwrap().current_clip().is_none(),
            "слой остановлен"
        );
    }

    /// Перезагрузка графа: то же состояние по имени, параметры на месте, новое движение.
    #[test]
    fn reloaded_graph_keeps_state_and_parameters() {
        let mut app = app();
        let (zero, ten) = (hold(&mut app, "arm", 0.0), hold(&mut app, "arm", 10.0));
        let def = |b: &Handle<AnimationClip>| {
            let machine = MachineDef::default()
                .with_state(
                    StateDef::new("a", clip(&zero)).with_transition(
                        TransitionDef::to("b")
                            .when(Condition::greater("speed", 1.0))
                            .duration(0.0),
                    ),
                )
                .with_state(StateDef::new("b", clip(b)));
            GraphDef::default()
                .with_parameter("speed", ParamDef::Float(0.0))
                .with_layer(LayerDef::new(machine))
        };
        let graph = add_graph(&mut app, def(&zero));
        let (entity, bones) = spawn(&mut app, &["arm"], &graph);
        animator(&mut app, entity).set_float("speed", 2.0);
        run_steps(&mut app, 1);
        assert_eq!(
            (state(&app, entity, 0).as_str(), x(&app, bones[0])),
            ("b", 0.0)
        );

        // Как горячая перезагрузка: новое значение в том же хэндле и событие Loaded
        let world = app.world_mut();
        *world
            .resource_mut::<Assets<AnimGraph>>()
            .get_mut(&graph)
            .unwrap() = AnimGraph::new(def(&ten)).unwrap();
        world.write_message(AssetEvent::Loaded(graph.id()));
        run_steps(&mut app, 2);
        assert_eq!(state(&app, entity, 0), "b", "состояние найдено по имени");
        assert_eq!(
            app.world().get::<Animator>(entity).unwrap().float("speed"),
            Some(2.0)
        );
        assert!(
            (x(&app, bones[0]) - 10.0).abs() < 1e-4,
            "{}",
            x(&app, bones[0])
        );
    }

    /// Состояние графа ведёт вес цели IK: в прыжке стопы выключаются за время перехода.
    #[test]
    fn graph_state_fades_ik_weight() {
        let mut app = app();
        let (zero, ten) = (hold(&mut app, "arm", 0.0), hold(&mut app, "arm", 10.0));
        let machine = MachineDef::default()
            .with_state(
                StateDef::new("ground", clip(&zero)).with_transition(
                    TransitionDef::to("jump")
                        .when(Condition::is("air"))
                        .duration(1.0),
                ),
            )
            .with_state(
                StateDef::new("jump", clip(&ten))
                    .with_ik("feet", 0.0)
                    .with_transition(
                        TransitionDef::to("ground")
                            .when(Condition::not("air"))
                            .duration(0.0),
                    ),
            );
        let graph = add_graph(
            &mut app,
            GraphDef::default()
                .with_parameter("air", ParamDef::Bool(false))
                .with_layer(LayerDef::new(machine)),
        );
        let (entity, _) = spawn(&mut app, &["arm"], &graph);
        let ik = crate::Ik::default()
            .with_goal(crate::IkGoal::foot("feet", "arm", "arm", "arm", "arm"))
            .with_goal(crate::IkGoal::look_at("look", "arm", Vec3::Z, 1.0));
        // IK работает с мировыми трансформами: без `Transform` персонаж ему не виден
        app.world_mut()
            .entity_mut(entity)
            .insert((ik, Transform::default()));
        let weights = |app: &App| {
            let ik = app.world().get::<crate::Ik>(entity).unwrap();
            [ik.goals()[0].weight(), ik.goals()[1].weight()]
        };
        run_steps(&mut app, 1);
        assert_eq!(weights(&app), [1.0, 0.0], "«look» граф не ведёт");
        animator(&mut app, entity).set_bool("air", true);
        run_steps(&mut app, 1);
        assert_eq!(weights(&app), [0.5, 0.0]);
        run_steps(&mut app, 1);
        assert_eq!(weights(&app), [0.0, 0.0]);
        animator(&mut app, entity).set_bool("air", false);
        run_steps(&mut app, 1);
        assert_eq!(weights(&app), [1.0, 0.0], "вне прыжка — снова 1");
    }

    /// Граф из `assets/anim/fox.animgraph.ron` на лисе: клипы по путям из файла, скорость
    /// переводит в blend space, триггер включает верхний слой.
    #[test]
    fn fox_graph_from_ron() {
        let mut app = app();
        app.update();
        let server = app.world().resource::<AssetServer>().clone();
        let gltf = server.load::<Gltf>("models/khronos/Fox/Fox.glb");
        let graph = server.load::<AnimGraph>("anim/fox.animgraph.ron");
        let root = app
            .world_mut()
            .spawn((SceneRoot(gltf), Animator::new(graph.clone())))
            .id();
        for _ in 0..2000 {
            app.update();
            let world = app.world_mut();
            let spawned = world.query::<&SceneSpawned>().iter(world).next().is_some();
            if spawned
                && matches!(
                    server.is_loaded_with_dependencies(graph.untyped_id()),
                    Ok(true)
                )
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        run_steps(&mut app, 1);
        assert_eq!(state(&app, root, 0), "idle");
        assert_eq!(state(&app, root, 1), "none");

        animator(&mut app, root)
            .set_float("speed", 3.0)
            .trigger("look");
        run_steps(&mut app, 1);
        assert_eq!(state(&app, root, 0), "move");
        assert_eq!(state(&app, root, 1), "look");
        let player = app.world().get::<AnimationPlayer>(root).unwrap();
        let clips = app.world().resource::<Assets<AnimationClip>>();
        let lead = player
            .current_clip()
            .and_then(|c| clips.get_loaded(c))
            .unwrap();
        assert_eq!(lead.name, "Run", "скорость 3 ближе к бегу");
    }
}
