//! АН-04: шаг анимации не выделяет память на персонажа.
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
use engine_scene::{AnimationPlayer, ScenePlugin, SceneRoot, SceneSpawned, Transform};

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

/// Ещё `count` орков, которые играют первый клип файла. Ждёт, пока все развернутся.
fn spawn_orcs(app: &mut App, count: u16) {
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
        world
            .entity_mut(root)
            .insert(AnimationPlayer::new(clip.clone()));
    }
}

/// Среднее число выделений за шаг логики с распространением трансформов.
fn allocations_per_step(app: &mut App) -> usize {
    let mut step = || {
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

#[test]
fn step_allocations_do_not_grow_with_characters() {
    let mut app = App::new();
    app.world_mut()
        .resource_mut::<CVars>()
        .set("assets.root", "../../assets", CVarSource::LaunchArguments)
        .unwrap();
    app.add_plugin(engine_net::NetPlugin)
        .add_plugin(AssetPlugin)
        .add_plugin(ScenePlugin);
    app.update();

    spawn_orcs(&mut app, 50);
    let few = allocations_per_step(&mut app);
    spawn_orcs(&mut app, 450);
    let many = allocations_per_step(&mut app);
    // Пул задач делит работу на пачки чуть по-разному — допуск в пару выделений.
    // Выделение на персонажа дало бы сотни лишних
    assert!(
        many <= few + 2,
        "выделений за шаг: 50 орков — {few}, 500 — {many}"
    );
}
