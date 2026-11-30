//! Граф анимаций (АН-10): параметры, слои и машины состояний. Описывается в RON
//! (`файл.animgraph.ron`) или собирается в коде; проигрывает [`crate::Animator`].
//!
//! ```ron
//! (
//!     clips: { "walk": "../models/khronos/Fox/Fox.glb#Animation1" },
//!     parameters: { "speed": Float(0.0), "look": Trigger },
//!     layers: [(machine: (states: [
//!         (name: "idle", motion: Clip("survey"),
//!          transitions: [(to: "move", when: [Greater("speed", 0.1)], duration: 0.3)]),
//!         (name: "move", motion: Line(points: [(1.0, "walk"), (4.0, "run")], x: "speed")),
//!     ]))],
//! )
//! ```
//!
//! Описание ([`GraphDef`]) ссылается на всё по именам. [`AnimGraph::new`] проверяет имена и
//! переводит их в индексы: ошибка в графе видна при загрузке, а не посреди игры.

use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};

use engine_assets::formats::AnimationClip;
use engine_assets::{Asset, AssetError, AssetLoader, Bytes, Handle, LoadContext};
use engine_core::tasks::BoxedFuture;
use engine_ecs::prelude::{TypePath, bevy_reflect};
use engine_math::Vec2;
use serde::Deserialize;

use crate::{BlendSpace, BoneMask, LayerBlend};

/// Ошибка в описании графа: имя, которого нет, или несовместимые настройки.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("граф анимаций: {0}")]
pub struct GraphError(String);

/// Ссылка на клип. В RON — путь (относительно файла графа) или имя из `clips`,
/// в коде — хэндл.
#[derive(Debug, Clone, Deserialize)]
#[serde(from = "String")]
pub enum ClipRef {
    Path(String),
    Handle(Handle<AnimationClip>),
}

impl From<String> for ClipRef {
    fn from(path: String) -> Self {
        Self::Path(path)
    }
}

impl From<Handle<AnimationClip>> for ClipRef {
    fn from(handle: Handle<AnimationClip>) -> Self {
        Self::Handle(handle)
    }
}

/// Параметр графа и его значение по умолчанию.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub enum ParamDef {
    Float(f32),
    Bool(bool),
    /// Флаг на один шаг логики: поднимается `Animator::trigger`, гаснет, когда его
    /// использовал переход или прошёл шаг.
    Trigger,
}

/// Описание графа: слои снизу вверх, у каждого своя машина состояний.
///
/// ```ignore
/// let graph = GraphDef::default()
///     .with_parameter("speed", ParamDef::Float(0.0))
///     .with_layer(LayerDef::new(
///         MachineDef::default()
///             .with_state(StateDef::new("idle", MotionDef::clip(idle))
///                 .with_transition(TransitionDef::to("run").when(Condition::greater("speed", 0.1))))
///             .with_state(StateDef::new("run", MotionDef::clip(run))),
///     ));
/// let graph = graphs.add(AnimGraph::new(graph)?);
/// ```
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphDef {
    /// Короткие имена клипов: `"run": "../models/fox.glb#Animation2"`. Только в RON.
    #[serde(default)]
    pub clips: HashMap<String, String>,
    #[serde(default)]
    pub parameters: BTreeMap<String, ParamDef>,
    pub layers: Vec<LayerDef>,
}

impl GraphDef {
    #[must_use]
    pub fn with_parameter(mut self, name: impl Into<String>, param: ParamDef) -> Self {
        self.parameters.insert(name.into(), param);
        self
    }

    #[must_use]
    pub fn with_layer(mut self, layer: LayerDef) -> Self {
        self.layers.push(layer);
        self
    }
}

/// Слой графа — слой проигрывателя: маска, режим, вес и машина состояний.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayerDef {
    /// Корни поддеревьев маски ([`BoneMask`]). Пусто — весь скелет.
    #[serde(default)]
    pub mask: Vec<String>,
    #[serde(default)]
    pub blend: LayerBlend,
    #[serde(default = "one")]
    pub weight: f32,
    pub machine: MachineDef,
}

impl LayerDef {
    pub fn new(machine: MachineDef) -> Self {
        Self {
            mask: Vec::new(),
            blend: LayerBlend::Override,
            weight: 1.0,
            machine,
        }
    }

    #[must_use]
    pub fn with_mask(mut self, bone: impl Into<String>) -> Self {
        self.mask.push(bone.into());
        self
    }

    #[must_use]
    pub fn with_blend(mut self, blend: LayerBlend) -> Self {
        self.blend = blend;
        self
    }

    #[must_use]
    pub fn with_weight(mut self, weight: f32) -> Self {
        self.weight = weight;
        self
    }
}

/// Машина состояний. Начинает с `entry`, по умолчанию — с первого состояния.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineDef {
    #[serde(default)]
    pub entry: Option<String>,
    pub states: Vec<StateDef>,
    /// Переходы из любого состояния этой машины. Проверяются раньше переходов состояния.
    #[serde(default)]
    pub any: Vec<TransitionDef>,
}

impl MachineDef {
    #[must_use]
    pub fn with_state(mut self, state: StateDef) -> Self {
        self.states.push(state);
        self
    }

    #[must_use]
    pub fn with_entry(mut self, state: impl Into<String>) -> Self {
        self.entry = Some(state.into());
        self
    }

    #[must_use]
    pub fn with_any(mut self, transition: TransitionDef) -> Self {
        self.any.push(transition);
        self
    }
}

/// Состояние: что играет и куда из него можно перейти.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateDef {
    pub name: String,
    #[serde(default)]
    pub motion: MotionDef,
    /// `false` — клип играет один раз и замирает на последнем кадре.
    #[serde(default = "yes")]
    pub looping: bool,
    #[serde(default)]
    pub transitions: Vec<TransitionDef>,
    /// Вес целей IK (`crate::Ik`) в этом состоянии: `{"feet": 0.0}` в прыжке. Граф ведёт
    /// цели, названные хоть в одном состоянии слоя; где цель не названа, её вес 1.
    /// Меняется плавно, за время перехода.
    #[serde(default)]
    pub ik: BTreeMap<String, f32>,
}

impl StateDef {
    pub fn new(name: impl Into<String>, motion: MotionDef) -> Self {
        Self {
            name: name.into(),
            motion,
            looping: true,
            transitions: Vec::new(),
            ik: BTreeMap::new(),
        }
    }

    /// Вес цели IK в этом состоянии.
    #[must_use]
    pub fn with_ik(mut self, goal: impl Into<String>, weight: f32) -> Self {
        self.ik.insert(goal.into(), weight);
        self
    }

    /// Клип играет один раз.
    #[must_use]
    pub fn once(mut self) -> Self {
        self.looping = false;
        self
    }

    #[must_use]
    pub fn with_transition(mut self, transition: TransitionDef) -> Self {
        self.transitions.push(transition);
        self
    }
}

/// Что играет состояние.
#[derive(Debug, Clone, Default, Deserialize)]
pub enum MotionDef {
    /// Ничего: базовый слой встаёт в позу из файла, верхний плавно уходит в вес 0.
    #[default]
    None,
    Clip(ClipRef),
    /// Одномерный blend space: клип в каждой точке, `x` — параметр-число.
    Line {
        points: Vec<(f32, ClipRef)>,
        x: String,
    },
    /// Двумерный blend space по параметрам `x` и `y`.
    Plane {
        points: Vec<((f32, f32), ClipRef)>,
        x: String,
        y: String,
    },
    /// Вложенная машина: пока состояние активно, играет её текущее состояние.
    Machine(MachineDef),
}

impl MotionDef {
    pub fn clip(clip: Handle<AnimationClip>) -> Self {
        Self::Clip(clip.into())
    }
}

/// Как переход смешивает старое движение с новым.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub enum TransitionBlend {
    /// Считается только новое движение, разница со старым затухает (АН-09).
    #[default]
    Inertialize,
    /// Оба движения весь переход.
    Crossfade,
}

/// Переход: условия (все сразу), длительность и способ смешивания.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransitionDef {
    pub to: String,
    #[serde(default)]
    pub when: Vec<Condition>,
    /// Не раньше этой доли длительности движения от входа в состояние: 1 — клип
    /// доигран один раз. Только у состояний с клипом или blend space.
    #[serde(default)]
    pub exit_time: Option<f32>,
    #[serde(default = "default_duration")]
    pub duration: f32,
    #[serde(default)]
    pub blend: TransitionBlend,
    /// `false` — пока переход идёт, другие переходы этого слоя ждут.
    #[serde(default = "yes")]
    pub interruptible: bool,
}

impl TransitionDef {
    pub fn to(state: impl Into<String>) -> Self {
        Self {
            to: state.into(),
            when: Vec::new(),
            exit_time: None,
            duration: default_duration(),
            blend: TransitionBlend::Inertialize,
            interruptible: true,
        }
    }

    #[must_use]
    pub fn when(mut self, condition: Condition) -> Self {
        self.when.push(condition);
        self
    }

    #[must_use]
    pub fn exit_time(mut self, fraction: f32) -> Self {
        self.exit_time = Some(fraction);
        self
    }

    #[must_use]
    pub fn duration(mut self, seconds: f32) -> Self {
        self.duration = seconds;
        self
    }

    #[must_use]
    pub fn crossfade(mut self) -> Self {
        self.blend = TransitionBlend::Crossfade;
        self
    }

    #[must_use]
    pub fn uninterruptible(mut self) -> Self {
        self.interruptible = false;
        self
    }
}

/// Условие перехода по параметру.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub enum Condition {
    Greater(String, f32),
    Less(String, f32),
    /// Флаг поднят.
    Is(String),
    /// Флаг опущен.
    Not(String),
    Trigger(String),
}

impl Condition {
    pub fn greater(param: impl Into<String>, value: f32) -> Self {
        Self::Greater(param.into(), value)
    }
    pub fn less(param: impl Into<String>, value: f32) -> Self {
        Self::Less(param.into(), value)
    }
    pub fn is(param: impl Into<String>) -> Self {
        Self::Is(param.into())
    }
    pub fn not(param: impl Into<String>) -> Self {
        Self::Not(param.into())
    }
    pub fn trigger(param: impl Into<String>) -> Self {
        Self::Trigger(param.into())
    }
}

fn one() -> f32 {
    1.0
}

fn yes() -> bool {
    true
}

fn default_duration() -> f32 {
    0.2
}

// ---------------------------------------------------------------------------
// Собранный граф: индексы вместо имён

/// Значение параметра аниматора.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ParamValue {
    Float(f32),
    Bool(bool),
    Trigger(bool),
}

impl ParamValue {
    pub(crate) fn same_kind(self, other: Self) -> bool {
        std::mem::discriminant(&self) == std::mem::discriminant(&other)
    }
}

impl From<ParamDef> for ParamValue {
    fn from(def: ParamDef) -> Self {
        match def {
            ParamDef::Float(v) => Self::Float(v),
            ParamDef::Bool(v) => Self::Bool(v),
            ParamDef::Trigger => Self::Trigger(false),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Param {
    pub(crate) name: String,
    pub(crate) default: ParamValue,
}

/// Граф анимаций, готовый к проигрыванию: имена проверены и заменены индексами.
/// Ресурс: `server.load("anim/fox.animgraph.ron")` или `graphs.add(AnimGraph::new(def)?)`.
#[derive(Debug, Clone, TypePath)]
pub struct AnimGraph {
    pub(crate) params: Vec<Param>,
    pub(crate) layers: Vec<Layer>,
}

impl Asset for AnimGraph {}

#[derive(Debug, Clone)]
pub(crate) struct Layer {
    pub(crate) mask: Option<BoneMask>,
    pub(crate) blend: LayerBlend,
    pub(crate) weight: f32,
    pub(crate) machine: Machine,
    /// Цели IK, которые ведёт этот слой: названные хоть в одном его состоянии.
    pub(crate) ik_goals: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct Machine {
    pub(crate) states: Vec<State>,
    pub(crate) entry: usize,
    pub(crate) any: Vec<Transition>,
}

#[derive(Debug, Clone)]
pub(crate) struct State {
    pub(crate) name: String,
    /// Хэш имени: по нему `Animator` находит своё состояние в перезагруженном графе.
    pub(crate) id: u64,
    pub(crate) motion: Motion,
    pub(crate) looping: bool,
    pub(crate) transitions: Vec<Transition>,
    /// Вес целей IK в состоянии; остальные цели слоя — 1.
    pub(crate) ik: Vec<(String, f32)>,
}

impl State {
    /// Вес цели IK `goal` в этом состоянии.
    pub(crate) fn ik_weight(&self, goal: &str) -> f32 {
        self.ik
            .iter()
            .find(|(name, _)| name == goal)
            .map_or(1.0, |(_, w)| w.clamp(0.0, 1.0))
    }
}

/// Имена целей IK во всех состояниях машины, с вложенными.
fn ik_goals(machine: &Machine, out: &mut Vec<String>) {
    for state in &machine.states {
        for (name, _) in &state.ik {
            if !out.contains(name) {
                out.push(name.clone());
            }
        }
        if let Motion::Machine(inner) = &state.motion {
            ik_goals(inner, out);
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum Motion {
    None,
    Clip(Handle<AnimationClip>),
    Space {
        space: BlendSpace,
        x: usize,
        y: Option<usize>,
    },
    Machine(Machine),
}

#[derive(Debug, Clone)]
pub(crate) struct Transition {
    pub(crate) to: usize,
    pub(crate) conditions: Vec<Check>,
    pub(crate) exit_time: Option<f32>,
    pub(crate) duration: f32,
    pub(crate) blend: TransitionBlend,
    pub(crate) interruptible: bool,
}

/// Условие с индексом параметра.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Check {
    Greater(usize, f32),
    Less(usize, f32),
    Is(usize),
    Not(usize),
    Trigger(usize),
}

impl AnimGraph {
    /// Граф из описания, собранного в коде. Клипы — хэндлами: путь в коде не к чему
    /// приложить, это ошибка.
    pub fn new(def: GraphDef) -> Result<Self, GraphError> {
        compile(def, &mut |path| {
            Err(GraphError(format!(
                "клип «{path}» задан путём; в коде передайте хэндл"
            )))
        })
    }

    /// Имена параметров.
    pub fn parameters(&self) -> impl Iterator<Item = &str> {
        self.params.iter().map(|p| p.name.as_str())
    }

    pub fn layer_count(&self) -> usize {
        self.layers.len()
    }

    pub(crate) fn param(&self, name: &str) -> Option<usize> {
        self.params.iter().position(|p| p.name == name)
    }
}

impl Machine {
    pub(crate) fn state_by_id(&self, id: u64) -> Option<usize> {
        self.states.iter().position(|s| s.id == id)
    }
}

/// Хэш имени состояния. `DefaultHasher::new` — одни и те же ключи в процессе, поэтому
/// хэш одного имени в старом и новом графе совпадает.
fn state_id(name: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    hasher.finish()
}

type ResolveClip<'a> = dyn FnMut(&str) -> Result<Handle<AnimationClip>, GraphError> + 'a;

/// Описание → граф. `resolve` превращает путь клипа в хэндл.
fn compile(def: GraphDef, resolve: &mut ResolveClip) -> Result<AnimGraph, GraphError> {
    if def.layers.is_empty() {
        return Err(GraphError("нет ни одного слоя".to_owned()));
    }
    let params: Vec<Param> = def
        .parameters
        .into_iter()
        .map(|(name, p)| Param {
            name,
            default: p.into(),
        })
        .collect();
    let mut compiler = Compiler {
        params: &params,
        aliases: &def.clips,
        resolve,
    };
    let layers = def
        .layers
        .into_iter()
        .enumerate()
        .map(|(index, layer)| {
            let machine = compiler
                .machine(layer.machine)
                .map_err(|e| GraphError(format!("слой {index}: {}", e.0)))?;
            let mask = (!layer.mask.is_empty()).then(|| {
                let mut roots = layer.mask.into_iter();
                let first = BoneMask::subtree(roots.next().unwrap_or_default());
                roots.fold(first, BoneMask::and_subtree)
            });
            let mut goals = Vec::new();
            ik_goals(&machine, &mut goals);
            Ok(Layer {
                mask,
                blend: layer.blend,
                weight: layer.weight.clamp(0.0, 1.0),
                machine,
                ik_goals: goals,
            })
        })
        .collect::<Result<_, GraphError>>()?;
    Ok(AnimGraph { params, layers })
}

struct Compiler<'a, 'r> {
    params: &'a [Param],
    aliases: &'a HashMap<String, String>,
    resolve: &'a mut ResolveClip<'r>,
}

impl Compiler<'_, '_> {
    fn machine(&mut self, def: MachineDef) -> Result<Machine, GraphError> {
        if def.states.is_empty() {
            return Err(GraphError("машина без состояний".to_owned()));
        }
        let names: Vec<String> = def.states.iter().map(|s| s.name.clone()).collect();
        for (i, name) in names.iter().enumerate() {
            if names[..i].contains(name) {
                return Err(GraphError(format!("два состояния «{name}»")));
            }
        }
        let find = |name: &str| {
            names
                .iter()
                .position(|n| n == name)
                .ok_or_else(|| GraphError(format!("нет состояния «{name}»")))
        };
        let entry = def.entry.as_deref().map_or(Ok(0), find)?;
        let any = def
            .any
            .into_iter()
            .map(|t| {
                if t.exit_time.is_some() {
                    return Err(GraphError(format!(
                        "переход из любого состояния в «{}»: exit_time не к чему отнести",
                        t.to
                    )));
                }
                self.transition(t, &find)
            })
            .collect::<Result<_, _>>()
            .map_err(|e| GraphError(format!("any: {}", e.0)))?;
        let states = def
            .states
            .into_iter()
            .map(|state| {
                let name = state.name.clone();
                self.state(state, &find)
                    .map_err(|e| GraphError(format!("{name}: {}", e.0)))
            })
            .collect::<Result<_, _>>()?;
        Ok(Machine { states, entry, any })
    }

    fn state(
        &mut self,
        def: StateDef,
        find: &dyn Fn(&str) -> Result<usize, GraphError>,
    ) -> Result<State, GraphError> {
        let motion = self.motion(def.motion)?;
        let timed = matches!(motion, Motion::Clip(_) | Motion::Space { .. });
        let transitions = def
            .transitions
            .into_iter()
            .map(|t| {
                if t.exit_time.is_some() && !timed {
                    return Err(GraphError(format!(
                        "переход в «{}»: exit_time бывает только у клипа или blend space",
                        t.to
                    )));
                }
                self.transition(t, find)
            })
            .collect::<Result<_, _>>()?;
        Ok(State {
            id: state_id(&def.name),
            name: def.name,
            motion,
            looping: def.looping,
            transitions,
            ik: def.ik.into_iter().collect(),
        })
    }

    fn motion(&mut self, def: MotionDef) -> Result<Motion, GraphError> {
        Ok(match def {
            MotionDef::None => Motion::None,
            MotionDef::Clip(clip) => Motion::Clip(self.clip(clip)?),
            MotionDef::Line { points, x } => {
                let points = points
                    .into_iter()
                    .map(|(at, clip)| Ok((at, self.clip(clip)?)))
                    .collect::<Result<Vec<_>, GraphError>>()?;
                Motion::Space {
                    space: BlendSpace::line(points),
                    x: self.float(&x)?,
                    y: None,
                }
            }
            MotionDef::Plane { points, x, y } => {
                let points = points
                    .into_iter()
                    .map(|((px, py), clip)| Ok((Vec2::new(px, py), self.clip(clip)?)))
                    .collect::<Result<Vec<_>, GraphError>>()?;
                Motion::Space {
                    space: BlendSpace::plane(points),
                    x: self.float(&x)?,
                    y: Some(self.float(&y)?),
                }
            }
            MotionDef::Machine(machine) => Motion::Machine(self.machine(machine)?),
        })
    }

    fn transition(
        &mut self,
        def: TransitionDef,
        find: &dyn Fn(&str) -> Result<usize, GraphError>,
    ) -> Result<Transition, GraphError> {
        let conditions = def
            .when
            .iter()
            .map(|c| self.check(c))
            .collect::<Result<_, _>>()?;
        Ok(Transition {
            to: find(&def.to)?,
            conditions,
            exit_time: def.exit_time,
            duration: def.duration.max(0.0),
            blend: def.blend,
            interruptible: def.interruptible,
        })
    }

    fn check(&self, condition: &Condition) -> Result<Check, GraphError> {
        Ok(match condition {
            Condition::Greater(p, v) => Check::Greater(self.float(p)?, *v),
            Condition::Less(p, v) => Check::Less(self.float(p)?, *v),
            Condition::Is(p) => Check::Is(self.param(p, ParamValue::Bool(false), "флаг")?),
            Condition::Not(p) => Check::Not(self.param(p, ParamValue::Bool(false), "флаг")?),
            Condition::Trigger(p) => {
                Check::Trigger(self.param(p, ParamValue::Trigger(false), "триггер")?)
            }
        })
    }

    fn float(&self, name: &str) -> Result<usize, GraphError> {
        self.param(name, ParamValue::Float(0.0), "число")
    }

    fn param(&self, name: &str, kind: ParamValue, kind_name: &str) -> Result<usize, GraphError> {
        let index = self
            .params
            .iter()
            .position(|p| p.name == name)
            .ok_or_else(|| GraphError(format!("нет параметра «{name}»")))?;
        if !self.params[index].default.same_kind(kind) {
            return Err(GraphError(format!("параметр «{name}» — не {kind_name}")));
        }
        Ok(index)
    }

    fn clip(&mut self, clip: ClipRef) -> Result<Handle<AnimationClip>, GraphError> {
        match clip {
            ClipRef::Handle(handle) => Ok(handle),
            ClipRef::Path(path) => {
                let path = self
                    .aliases
                    .get(&path)
                    .map_or(path.as_str(), String::as_str);
                (self.resolve)(path)
            }
        }
    }
}

/// Разбор RON. `implicit_some`: `exit_time: 1.0` вместо `exit_time: Some(1.0)`.
pub(crate) fn parse(text: &str) -> Result<GraphDef, GraphError> {
    ron::Options::default()
        .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
        .from_str(text)
        .map_err(|e| GraphError(e.to_string()))
}

/// Загрузчик `*.animgraph.ron`. Клипы грузятся как зависимости, пути — от папки графа.
#[derive(Debug)]
pub struct AnimGraphLoader;

impl AssetLoader for AnimGraphLoader {
    type Asset = AnimGraph;

    fn extensions(&self) -> &[&'static str] {
        &["ron"]
    }

    fn load<'a>(
        &'a self,
        bytes: Bytes,
        ctx: &'a mut LoadContext,
    ) -> BoxedFuture<'a, Result<AnimGraph, AssetError>> {
        Box::pin(async move {
            let text =
                std::str::from_utf8(&bytes).map_err(|e| AssetError::format(ctx.path(), e))?;
            let def = parse(text).map_err(|e| AssetError::format(ctx.path(), e))?;
            let path = ctx.path().clone();
            compile(def, &mut |clip| Ok(ctx.load::<AnimationClip>(clip)))
                .map_err(|e| AssetError::format(&path, e))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOX: &str = r#"
        // Комментарии в RON разрешены
        (
            clips: { "walk": "fox.glb#Animation1", "run": "fox.glb#Animation2" },
            parameters: { "speed": Float(0.0), "moving": Bool(false), "look": Trigger },
            layers: [
                (machine: (
                    entry: "idle",
                    states: [
                        (name: "idle", motion: Clip("fox.glb#Animation0"),
                         transitions: [(to: "move", when: [Is("moving")], duration: 0.3)]),
                        (name: "move", motion: Machine((states: [
                            (name: "walk", motion: Clip("walk"),
                             transitions: [(to: "run", when: [Greater("speed", 2.0)])]),
                            (name: "run", motion: Line(points: [(2.0, "walk"), (4.0, "run")], x: "speed")),
                        ]))),
                    ],
                    any: [(to: "idle", when: [Not("moving")], blend: Crossfade)],
                )),
                (mask: ["b_Spine01_02"], weight: 0.8, machine: (states: [
                    (name: "none"),
                    (name: "look", motion: Clip("fox.glb#Animation0"), looping: false,
                     transitions: [(to: "none", exit_time: 1.0, interruptible: false)]),
                ], any: [(to: "look", when: [Trigger("look")])])),
            ],
        )
    "#;

    /// Хэндл-заглушка: у `Handle` нет значения по умолчанию, его выдаёт хранилище.
    fn some_clip() -> Handle<AnimationClip> {
        let mut app = engine_core::App::new();
        app.add_plugin(engine_net::NetPlugin)
            .add_plugin(engine_assets::AssetPlugin);
        app.world_mut()
            .resource_mut::<engine_assets::Assets<AnimationClip>>()
            .add(AnimationClip::new("x"))
    }

    fn compile_with_paths(text: &str) -> Result<(AnimGraph, Vec<String>), GraphError> {
        let mut paths = Vec::new();
        let clip = some_clip();
        let graph = compile(parse(text)?, &mut |path| {
            paths.push(path.to_owned());
            Ok(clip.clone())
        })?;
        Ok((graph, paths))
    }

    #[test]
    fn ron_graph_compiles_names_to_indices() {
        let (graph, paths) = compile_with_paths(FOX).unwrap();
        assert_eq!(
            graph.parameters().collect::<Vec<_>>(),
            ["look", "moving", "speed"]
        );
        assert_eq!(graph.layer_count(), 2);
        let base = &graph.layers[0].machine;
        assert_eq!(base.entry, 0);
        assert_eq!(base.states[0].transitions[0].to, 1);
        assert_eq!(base.states[0].transitions[0].duration, 0.3);
        assert_eq!(base.any[0].blend, TransitionBlend::Crossfade);
        let Motion::Machine(moving) = &base.states[1].motion else {
            panic!("move — вложенная машина");
        };
        assert_eq!(
            moving.states[0].transitions[0].conditions,
            [Check::Greater(2, 2.0)]
        );
        assert!(matches!(
            moving.states[1].motion,
            Motion::Space { x: 2, y: None, .. }
        ));
        let upper = &graph.layers[1];
        assert!(upper.mask.is_some());
        assert_eq!(upper.weight, 0.8);
        assert!(!upper.machine.states[1].looping);
        assert_eq!(upper.machine.states[1].transitions[0].exit_time, Some(1.0));
        assert!(!upper.machine.states[1].transitions[0].interruptible);
        assert_eq!(
            paths,
            [
                "fox.glb#Animation0",
                "fox.glb#Animation1",
                "fox.glb#Animation1",
                "fox.glb#Animation2",
                "fox.glb#Animation0"
            ],
            "короткие имена клипов заменены путями"
        );
    }

    #[test]
    fn mistakes_are_reported_with_place() {
        let error = |text: &str| compile_with_paths(text).unwrap_err().to_string();
        let one_state = |state: &str| {
            format!(
                "(parameters: {{\"on\": Bool(false)}}, layers: [(machine: (states: [{state}]))])"
            )
        };
        assert!(
            error(&one_state("(name: \"a\", transitions: [(to: \"b\")])"))
                .contains("слой 0: a: нет состояния «b»")
        );
        assert!(
            error(&one_state(
                "(name: \"a\", transitions: [(to: \"a\", when: [Greater(\"on\", 1.0)])])"
            ))
            .contains("параметр «on» — не число")
        );
        assert!(
            error(&one_state(
                "(name: \"a\", transitions: [(to: \"a\", exit_time: 1.0)])"
            ))
            .contains("exit_time бывает только у клипа")
        );
        assert!(error(&one_state("(name: \"a\"), (name: \"a\")")).contains("два состояния «a»"));
        assert!(error("(layers: [])").contains("нет ни одного слоя"));
        assert!(error("(layers: [(machine: (states: []))], typo: 1)").contains("typo"));
    }

    #[test]
    fn code_graph_needs_handles() {
        let state = StateDef::new(
            "a",
            MotionDef::Clip(ClipRef::Path("x.glb#Animation0".into())),
        );
        let def =
            GraphDef::default().with_layer(LayerDef::new(MachineDef::default().with_state(state)));
        assert!(
            AnimGraph::new(def)
                .unwrap_err()
                .to_string()
                .contains("передайте хэндл")
        );
    }
}
