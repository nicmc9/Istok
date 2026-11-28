//! АН-04: шаг анимации не выделяет память на персонажа. АН-10: с графом анимаций тоже.
//!
//! Свой глобальный аллокатор считает выделения — поэтому тест в отдельном бинарнике.
//! Совсем без выделений шаг не обходится: планировщик bevy выделяет около одного раза
//! на систему, а `par_iter` — по задаче на пачку (≈ 14 на вызов). Это постоянная цена,
//! она не растёт с числом персонажей. Тест сравнивает шаг на 50 и на 500 орках.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use engine_assets::formats::Gltf;
use engine_assets::{AssetPlugin, AssetServer, Assets, Handle};
use engine_core::{App, CVarSource, CVars, Stage};
use engine_ecs::prelude::*;
use engine_math::Vec3;
use engine_scene::{
    AnimGraph, AnimationPlayer, Animator, Condition, GraphDef, LayerDef, MachineDef, MotionDef,
    ParamDef, ScenePlugin, SceneRoot, SceneSpawned, StateDef, Transform, TransitionDef,
};

struct Counting;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: только пересылает вызовы системному аллокатору и считает выделения.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: контракт тот же, что у вызывающего.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: контракт тот же, что у вызывающего.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: контракт тот же, что у вызывающего.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

const ORC: &str = "models/orc/orc.glb";

/// Ещё `count` орков, которые играют первый клип файла (или граф, если он есть). Ждёт,
/// пока все развернутся.
fn spawn_orcs(app: &mut App, count: u16, graph: Option<&Handle<AnimGraph>>) {
    let gltf: Handle<Gltf> = app.world().resource::<AssetServer>().load(ORC);
    for i in 0..count {
        app.world_mut().spawn((
            SceneRoot(gltf.clone()),
            Transform::from_translation(Vec3::X * f32::from(i)),
        ));
    }
    for _ in 0..5000 {
        app.update();
        let world = app.world_mut();
        let waiting = world
            .query_filtered::<(), (With<SceneRoot>, Without<SceneSpawned>)>()
            .iter(world)
            .count();
        if waiting == 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let gltfs = app.world().resource::<Assets<Gltf>>();
    let clip = gltfs.get_loaded(&gltf).unwrap().animations[0].clone();
    let world = app.world_mut();
    let idle: Vec<Entity> = world
        .query_filtered::<Entity, (With<SceneSpawned>, Without<AnimationPlayer>)>()
        .iter(world)
        .collect();
    for root in idle {
        let mut entity = world.entity_mut(root);
        entity.insert(AnimationPlayer::new(clip.clone()));
        if let Some(graph) = graph {
            entity.insert(Animator::new(graph.clone()));
        }
    }
}

/// Граф: idle ↔ move (blend space) по скорости; скорость ставится каждый шаг.
fn graph(app: &mut App) -> Handle<AnimGraph> {
    let gltf: Handle<Gltf> = app.world().resource::<AssetServer>().load(ORC);
    let clip = app
        .world()
        .resource::<Assets<Gltf>>()
        .get_loaded(&gltf)
        .unwrap()
        .animations[0]
        .clone();
    let machine = MachineDef::default()
        .with_state(
            StateDef::new("idle", MotionDef::clip(clip.clone()))
                .with_transition(TransitionDef::to("move").when(Condition::greater("speed", 0.25))),
        )
        .with_state(StateDef::new(
            "move",
            MotionDef::Line {
                points: vec![(0.0, clip.clone().into()), (1.0, clip.into())],
                x: "speed".to_owned(),
            },
        ));
    let graph = AnimGraph::new(
        GraphDef::default()
            .with_parameter("speed", ParamDef::Float(0.5))
            .with_layer(LayerDef::new(machine)),
    )
    .unwrap();
    app.world_mut()
        .resource_mut::<Assets<AnimGraph>>()
        .add(graph)
}

/// Среднее число выделений за шаг логики с распространением трансформов.
fn allocations_per_step(app: &mut App) -> usize {
    // Как игра: параметр графа каждый шаг. Запрос создаётся один раз — сам он выделяет
    let mut animators = app.world_mut().query::<&mut Animator>();
    let mut step = || {
        for mut animator in animators.iter_mut(app.world_mut()) {
            animator.set_float("speed", 0.6);
        }
        app.world_mut().run_schedule(Stage::FixedUpdate);
        app.world_mut().run_schedule(Stage::PostUpdate);
    };
    // Разгон: кости помечены, буферы поз и курсоры выделены
    for _ in 0..10 {
        step();
    }
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    for _ in 0..100 {
        step();
    }
    (ALLOCATIONS.load(Ordering::Relaxed) - before) / 100
}

/// Выделений за шаг на 50 и на 500 орках.
fn allocations_for_50_and_500(with_graph: bool) -> (usize, usize) {
    let mut app = App::new();
    app.world_mut()
        .resource_mut::<CVars>()
        .set("assets.root", "../../assets", CVarSource::LaunchArguments)
        .unwrap();
    app.add_plugin(engine_net::NetPlugin)
        .add_plugin(AssetPlugin)
        .add_plugin(ScenePlugin);
    app.update();

    spawn_orcs(&mut app, 1, None);
    let graph = with_graph.then(|| graph(&mut app));
    spawn_orcs(&mut app, 49, graph.as_ref());
    let few = allocations_per_step(&mut app);
    spawn_orcs(&mut app, 450, graph.as_ref());
    let many = allocations_per_step(&mut app);
    (few, many)
}

/// Оба замера в одном тесте: счётчик выделений общий на процесс, параллельные тесты
/// мешали бы друг другу.
#[test]
fn step_allocations_do_not_grow_with_characters() {
    // Пул задач делит работу на пачки чуть по-разному — допуск в пару выделений.
    // Выделение на персонажа дало бы сотни лишних
    for with_graph in [false, true] {
        let (few, many) = allocations_for_50_and_500(with_graph);
        assert!(
            many <= few + 2,
            "выделений за шаг (граф: {with_graph}): 50 орков — {few}, 500 — {many}"
        );
        println!("граф: {with_graph}, выделений за шаг: 50 орков — {few}, 500 — {many}");
    }
}
