//! Анимация скелета до переделки (АН-01): N орков из `assets/models/orc/orc.glb`
//! (69 костей, клип — 53 дорожки по 236 ключей, линейные), как в сцене `orcs` sandbox.
//!
//! - выборка: все дорожки клипа один раз, без ECS;
//! - `animate`: шаг логики — выборка и запись в `Transform` костей всех орков;
//! - `animate` + трансформы: шаг и `PostUpdate` — мировые матрицы всех узлов;
//! - шаг целиком: кадр с одним шагом логики (всё вместе плюс служебные системы).

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use engine_assets::formats::{AnimationClip, Gltf};
use engine_assets::{AssetPlugin, AssetServer, Assets, Handle};
use engine_core::{App, CVarSource, CVars, FixedTime, Instant, Stage};
use engine_ecs::prelude::*;
use engine_math::{Vec2, Vec3};
use engine_scene::{
    AdditiveReference, AnimGraph, AnimationPlayer, Animator, BlendSpace, BoneMask, Condition,
    GraphDef, Ground, Ik, IkGoal, IkKind, LayerBlend, LayerDef, MachineDef, MotionDef, ParamDef,
    ScenePlugin, SceneRoot, SceneSpawned, StateDef, Transform, TransitionDef,
};

const ORC: &str = "models/orc/orc.glb";

/// Приложение со сценой: `count` орков, каждый на своей фазе клипа.
fn orcs(count: usize) -> App {
    let mut app = App::new();
    {
        let mut cvars = app.world_mut().resource_mut::<CVars>();
        // Бенчмарк запускается из папки крейта
        cvars
            .set("assets.root", "../../assets", CVarSource::LaunchArguments)
            .unwrap();
        cvars
            .set("assets.strict", "true", CVarSource::LaunchArguments)
            .unwrap();
    }
    app.add_plugin(engine_net::NetPlugin)
        .add_plugin(AssetPlugin)
        .add_plugin(ScenePlugin);
    app.update();

    let gltf: Handle<Gltf> = app.world().resource::<AssetServer>().load(ORC);
    #[allow(clippy::cast_precision_loss)]
    for index in 0..count {
        app.world_mut().spawn((
            SceneRoot(gltf.clone()),
            Transform::from_translation(Vec3::new(index as f32 * 3.0, 0.0, 0.0)),
        ));
    }
    for _ in 0..5000 {
        app.update();
        let world = app.world_mut();
        let spawned = world
            .query_filtered::<(), With<SceneSpawned>>()
            .iter(world)
            .count();
        if spawned == count {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }

    // Как `autoplay` в sandbox: первый клип, фазы разведены золотым сечением
    let clip = clip_of(&app, &gltf);
    let duration = app
        .world()
        .resource::<Assets<AnimationClip>>()
        .get_loaded(&clip)
        .unwrap()
        .duration;
    let world = app.world_mut();
    let roots: Vec<Entity> = world
        .query_filtered::<Entity, With<SceneSpawned>>()
        .iter(world)
        .collect();
    assert_eq!(roots.len(), count, "орки не развернулись");
    #[allow(clippy::cast_precision_loss)]
    for (index, root) in roots.into_iter().enumerate() {
        let mut player = AnimationPlayer::default();
        player.play(clip.clone());
        player.seek((index as f32 * 0.618_034).fract() * duration);
        world.entity_mut(root).insert(player);
    }
    app.update();
    app
}

fn clip_of(app: &App, gltf: &Handle<Gltf>) -> Handle<AnimationClip> {
    let gltfs = app.world().resource::<Assets<Gltf>>();
    gltfs.get_loaded(gltf).unwrap().animations[0].clone()
}

fn sampling(c: &mut Criterion) {
    let app = orcs(1);
    let gltf = app.world().resource::<AssetServer>().load::<Gltf>(ORC);
    let handle = app
        .world()
        .resource::<Assets<AnimationClip>>()
        .get_loaded(&clip_of(&app, &gltf))
        .unwrap()
        .clone();
    let mut time = 0.0_f32;
    c.bench_function(
        "анимация: выборка клипа орка (53 канала)",
        |b| {
            b.iter(|| {
                time = (time + 1.0 / 60.0) % handle.duration;
                for track in &handle.bones {
                    std::hint::black_box(track.sample(std::hint::black_box(time)));
                }
            });
        },
    );
}

fn steps(c: &mut Criterion) {
    let mut group = c.benchmark_group("анимация орков (69 костей)");
    for count in [10, 100, 1000] {
        let mut app = orcs(count);
        // `animate` берёт шаг из `FixedTime`; расписание запускаем напрямую
        group.bench_with_input(BenchmarkId::new("animate", count), &count, |b, _| {
            b.iter(|| app.world_mut().run_schedule(Stage::FixedUpdate));
        });
        group.bench_with_input(
            BenchmarkId::new("animate + трансформы", count),
            &count,
            |b, _| {
                b.iter(|| {
                    app.world_mut().run_schedule(Stage::FixedUpdate);
                    app.world_mut().run_schedule(Stage::PostUpdate);
                });
            },
        );
        // Ровно один шаг логики на кадр
        let step = app.world().resource::<FixedTime>().step();
        let mut now = Instant::now();
        group.bench_with_input(
            BenchmarkId::new("шаг целиком", count),
            &count,
            |b, _| {
                b.iter(|| {
                    now += step;
                    app.update_at(now);
                });
            },
        );
    }
    // АН-06: верх тела вторым слоем с маской — тот же клип со сдвигом фазы
    let mut app = orcs(1000);
    let world = app.world_mut();
    let mut players = world.query::<&mut AnimationPlayer>();
    for mut player in players.iter_mut(world) {
        let clip = player.current_clip().unwrap().clone();
        player
            .layer_mut(1)
            .play(clip)
            .seek(1.0)
            .set_mask(Some(BoneMask::subtree("mixamorig:Spine")));
    }
    group.bench_function("animate + слой верха тела/1000", |b| {
        b.iter(|| app.world_mut().run_schedule(Stage::FixedUpdate));
    });
    // АН-07: тот же слой аддитивом на всё тело
    let world = app.world_mut();
    for mut player in players.iter_mut(world) {
        player
            .layer_mut(1)
            .set_mask(None)
            .set_blend(LayerBlend::Additive(AdditiveReference::FirstFrame));
    }
    group.bench_function("animate + аддитив/1000", |b| {
        b.iter(|| app.world_mut().run_schedule(Stage::FixedUpdate));
    });
    // АН-08: база — blend space из двух клипов посередине, слоя нет
    let world = app.world_mut();
    for mut player in players.iter_mut(world) {
        let clip = player.current_clip().unwrap().clone();
        player.layer_mut(1).stop();
        player
            .layer_mut(0)
            .play_space(BlendSpace::line([(0.0, clip.clone()), (1.0, clip)]))
            .set_space_position(Vec2::X * 0.5);
    }
    group.bench_function("blend space из двух клипов/1000", |b| {
        b.iter(|| app.world_mut().run_schedule(Stage::FixedUpdate));
    });
    // АН-09: все 1000 посреди долгого перехода — кроссфейд считает оба движения,
    // инерциализация — одно плюс затухающую разницу
    for (name, inertial) in [
        ("посреди кроссфейда/1000", false),
        ("посреди инерциализации/1000", true),
    ] {
        let world = app.world_mut();
        for mut player in players.iter_mut(world) {
            let clip = player
                .layer(0)
                .and_then(|l| l.current_clip())
                .unwrap()
                .clone();
            let layer = player.layer_mut(0);
            // Старое движение на 1 с впереди нового — разница поз настоящая
            layer.play(clip.clone()).seek(1.0);
            let target = BlendSpace::line([(0.0, clip)]);
            if inertial {
                layer.inertialize_space(target, 1.0e6);
            } else {
                layer.crossfade_space(target, 1.0e6);
            }
        }
        // Первый шаг считает сам переход
        app.world_mut().run_schedule(Stage::FixedUpdate);
        group.bench_function(name, |b| {
            b.iter(|| app.world_mut().run_schedule(Stage::FixedUpdate));
        });
    }
    // АН-10: тот же blend space из двух клипов, но через граф. Разница с «blend space из
    // двух клипов» — цена аниматора
    attach_graph(&mut app);
    bench_fixed(
        &mut group,
        &mut app,
        "граф: blend space из двух клипов/1000",
    );
    // АН-13: поверх того же — IK, две стопы на полу и взгляд головы
    attach_ik(&mut app);
    bench_fixed(&mut group, &mut app, "граф + IK: две стопы и взгляд/1000");
    group.finish();
}

/// Шаг логики целиком — бенчмарк `name`.
fn bench_fixed(
    group: &mut criterion::BenchmarkGroup<criterion::measurement::WallTime>,
    app: &mut App,
    name: &str,
) {
    group.bench_function(name, |b| {
        b.iter(|| app.world_mut().run_schedule(Stage::FixedUpdate));
    });
}

/// Граф на всех орках: idle ↔ move (blend space из двух клипов) по скорости, все в move.
fn attach_graph(app: &mut App) {
    let clip = clip_of(
        app,
        &app.world().resource::<AssetServer>().load::<Gltf>(ORC),
    );
    let machine = MachineDef::default()
        .with_state(
            StateDef::new("idle", MotionDef::clip(clip.clone()))
                .with_transition(TransitionDef::to("move").when(Condition::greater("speed", 0.25))),
        )
        .with_state(
            StateDef::new(
                "move",
                MotionDef::Line {
                    points: vec![(0.0, clip.clone().into()), (1.0, clip.into())],
                    x: "speed".to_owned(),
                },
            )
            .with_transition(TransitionDef::to("idle").when(Condition::less("speed", 0.25))),
        );
    let graph = AnimGraph::new(
        GraphDef::default()
            .with_parameter("speed", ParamDef::Float(0.5))
            .with_layer(LayerDef::new(machine)),
    )
    .unwrap();
    let graph = app
        .world_mut()
        .resource_mut::<Assets<AnimGraph>>()
        .add(graph);
    let world = app.world_mut();
    let roots: Vec<Entity> = world
        .query_filtered::<Entity, With<AnimationPlayer>>()
        .iter(world)
        .collect();
    for root in roots {
        world.entity_mut(root).insert(Animator::new(graph.clone()));
    }
    // Первые шаги: сопоставление графа и переход idle → move
    for _ in 0..2 {
        app.world_mut().run_schedule(Stage::FixedUpdate);
    }
}

/// IK на всех орках: обе стопы (земля — пол) и голова на точку перед орком.
fn attach_ik(app: &mut App) {
    let leg = |side: &str| {
        IkGoal::foot(
            side,
            format!("mixamorig:{side}UpLeg"),
            format!("mixamorig:{side}Leg"),
            format!("mixamorig:{side}Foot"),
            format!("mixamorig:{side}ToeBase"),
        )
    };
    let world = app.world_mut();
    let roots: Vec<Entity> = world
        .query_filtered::<Entity, With<AnimationPlayer>>()
        .iter(world)
        .collect();
    for root in roots {
        let mut ik = Ik::default()
            .with_pelvis("mixamorig:Hips")
            .with_goal(leg("Left"))
            .with_goal(leg("Right"))
            .with_goal(IkGoal::look_at("look", "mixamorig:Head", Vec3::Z, 1.0).with_weight(1.0));
        ik.set_target("look", Vec3::new(0.0, 1.6, 5.0));
        for goal in ik.goals_mut() {
            if let IkKind::Foot { ground, .. } = &mut goal.kind {
                *ground = Some(Ground {
                    point: Vec3::ZERO,
                    normal: Vec3::Y,
                });
            }
        }
        world.entity_mut(root).insert(ik);
    }
    // Мировые матрицы для корней скелетов и сопоставление костей
    app.world_mut().run_schedule(Stage::PostUpdate);
    app.world_mut().run_schedule(Stage::FixedUpdate);
}

/// АН-16: тысяча орков в ряд (шаг 3 м) и камера в начале ряда, смотрит вдоль него. Ближние
/// считают позу каждый шаг, дальние — раз в 2, 4, 8 шагов. Сравнивать с `animate/1000`.
fn lod(c: &mut Criterion) {
    let mut app = orcs(1000);
    app.world_mut().spawn((
        engine_scene::Camera::default(),
        Transform::from_xyz(-5.0, 3.0, 0.0).looking_at(Vec3::new(10.0, 1.0, 0.0), Vec3::Y),
    ));
    // Мировые матрицы камеры и орков
    app.world_mut().run_schedule(Stage::PostUpdate);
    let mut group = c.benchmark_group("анимация орков (69 костей)");
    group.bench_function(
        "animate + LOD, камера в начале ряда/1000",
        |b| {
            b.iter(|| app.world_mut().run_schedule(Stage::FixedUpdate));
        },
    );
    group.bench_function("animate + трансформы + LOD/1000", |b| {
        b.iter(|| {
            app.world_mut().run_schedule(Stage::FixedUpdate);
            app.world_mut().run_schedule(Stage::PostUpdate);
        });
    });
    group.finish();
}

criterion_group!(benches, sampling, steps, lod);
criterion_main!(benches);
