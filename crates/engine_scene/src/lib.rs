//! Сцена в ECS (`docs/acrhitecture.md`, раздел 6).
//!
//! - [`Transform`] — положение относительно родителя, [`GlobalTransform`] — в мире
//!   (считается в `PostUpdate`).
//! - Иерархия — компоненты `ChildOf`/`Children` из ECS. Отдельного графа сцены нет.
//! - [`Camera`], [`DirectionalLight`], [`PointLight`], [`SpotLight`], ресурс [`AmbientLight`].
//! - [`SceneRoot`] — разворачивает glTF в дерево сущностей, когда файл загрузится.
//! - [`AnimationPlayer`] — клип: кости скелета ([`SkeletonBones`]), поля компонентов,
//!   кадры спрайта и события ([`AnimEvent`]).
//! - [`Animator`] — граф анимаций ([`AnimGraph`], `*.animgraph.ron`): параметры, слои,
//!   машины состояний; командует проигрывателем.
//! - [`Particles`] и [`Decal`] — эффекты частиц из файлов (`*.particles.ron`, на CPU) и
//!   проекция текстуры на геометрию.
//! - [`SurfaceOverlay`] — клетки, пути и области на земле (ИГ-06), тоже проекцией.

mod anim_graph;
mod animation;
mod animator;
mod blend_space;
mod components;
mod fx;
mod gltf_scene;
mod ik;
mod inertia;
mod lod;
mod overlay;
mod particles;
mod pose;
mod propagate;
mod property;
mod retarget;
mod root_motion;

use engine_assets::AssetAppExt;
use engine_core::{App, Plugin, Stage};
use engine_ecs::prelude::{ChildOf, IntoScheduleConfigs, Name, SystemSet, bevy_ecs};

pub use anim_graph::{
    AnimGraph, AnimGraphLoader, ClipRef, Condition, GraphDef, GraphError, LayerDef, MachineDef,
    MotionDef, ParamDef, ParamValue, StateDef, TransitionBlend, TransitionDef,
};
pub use animation::{
    AdditiveReference, AnimEvent, AnimationLayer, AnimationPlayer, BoneMask, ClipFinished,
    LayerBlend, LayerTransition, SkeletonBones,
};
pub use animator::{Animator, StateEntered, StateExited};
pub use blend_space::BlendSpace;
pub use components::{
    AmbientLight, Camera, DirectionalLight, FitAxis, GlobalTransform, Mesh3d, MorphWeights,
    PointLight, Projection, Shot, SpotLight, Transform, TransformTreeChanged, Visibility,
};
pub use fx::Decal;
pub use gltf_scene::{SceneRoot, SceneSpawned, SkinnedMesh};
pub use ik::{Ground, Ik, IkGoal, IkKind, Probe};
pub use lod::{ANIM_LOD, ANIM_LOD_BUDGET, ANIM_LOD_DISTANCE, ANIM_TIME_SCALE};
pub use overlay::{CellKind, OverlayShape, OverlayStyle, SurfaceOverlay};
pub use particles::{
    EffectOnEvent, EmitShape, EmitterDef, EmitterState, Particle, ParticleBlend, ParticleCloud,
    ParticleEffect, ParticleFacing, Particles, Range, SpawnEffect, curve,
};
pub use propagate::{is_visible, propagate_transforms};
pub use retarget::{HumanBone, Humanoid, RetargetError, retarget};
pub use root_motion::RootMotion;

/// Набор систем шага анимации (`FixedUpdate`): граф, выборка поз, root motion, IK, запись
/// в кости, события. Физика идёт после него (`engine_physics::PhysicsSystems`). Игра,
/// которая читает `root_delta` или события шага, ставит системы `.after(AnimationSystems)`.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct AnimationSystems;

/// Подключает сцену. Требует `AssetPlugin` (для glTF).
#[derive(Debug, Default)]
pub struct ScenePlugin;

impl Plugin for ScenePlugin {
    fn build(&self, app: &mut App) {
        // Типы для сцен (сохранение, загрузка) — решение D7. Служебные (GlobalTransform,
        // кости, состояние анимации) не регистрируются: их восстанавливают системы
        app.register_type::<Transform>()
            .register_type::<Visibility>()
            .register_type::<Mesh3d>()
            .register_type::<MorphWeights>()
            .register_type::<Camera>()
            .register_type::<Shot>()
            .register_type::<FitAxis>()
            .register_type::<Projection>()
            .register_type::<DirectionalLight>()
            .register_type::<PointLight>()
            .register_type::<SpotLight>()
            .register_type::<SceneRoot>()
            .register_type::<ChildOf>()
            .register_type::<Name>()
            .register_type::<Particles>()
            .register_type::<EffectOnEvent>()
            .register_type::<fx::Decal>()
            .register_type::<SurfaceOverlay>()
            .register_type::<AmbientLight>();
        app.register_cvar(&lod::ANIM_LOD)
            .register_cvar(&lod::ANIM_LOD_DISTANCE)
            .register_cvar(&lod::ANIM_LOD_BUDGET)
            .register_cvar(&lod::ANIM_TIME_SCALE);
        app.init_resource::<AmbientLight>()
            .register_loader(anim_graph::AnimGraphLoader)
            .add_data_asset::<ParticleEffect>()
            .add_message::<SpawnEffect>()
            .add_systems(
                Stage::PreUpdate,
                (
                    gltf_scene::spawn_gltf_scenes,
                    animator::rebind_reloaded_graphs,
                ),
            )
            .add_message::<animation::AnimEvent>()
            .add_message::<animation::ClipFinished>()
            .add_message::<animator::StateEntered>()
            .add_message::<animator::StateExited>()
            .add_systems(
                Stage::FixedUpdate,
                (
                    animation::link_bones,
                    animator::drive_animators,
                    root_motion::prepare_root_motion,
                    lod::plan_lod,
                    animation::sample_poses,
                    root_motion::apply_root_motion,
                    ik::solve_ik,
                    animation::write_poses,
                    animation::send_anim_events,
                    animator::send_state_events,
                    property::apply_properties,
                    // Эффекты по событиям клипа — в тот же шаг, частицы считаются сразу
                    particles::effects_on_events,
                    particles::spawn_effects,
                    particles::simulate,
                )
                    .chain()
                    .in_set(AnimationSystems),
            )
            .add_systems(
                Stage::PostUpdate,
                (
                    propagate::propagate_transforms,
                    gltf_scene::bind_pose_transforms,
                )
                    .chain(),
            );
    }
}
