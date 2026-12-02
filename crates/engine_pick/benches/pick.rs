//! Луч по 10 000 объектам (ИГ-05): сетка 100×100 кубов, луч из камеры над сеткой в её
//! середину — как клик по толпе. Треугольники и AABB; плюс промах мимо всех.

use criterion::{Criterion, criterion_group, criterion_main};
use engine_assets::formats::Mesh;
use engine_assets::{AssetPlugin, Assets};
use engine_core::App;
use engine_ecs::prelude::bevy_ecs::system::SystemState;
use engine_math::{Ray, Vec3};
use engine_pick::{PickPlugin, PickShape, Pickable, Picking};
use engine_scene::{Mesh3d, ScenePlugin, Transform};
use std::hint::black_box;

fn build(shape: PickShape) -> App {
    let mut app = App::new();
    app.add_plugin(engine_net::NetPlugin)
        .add_plugin(AssetPlugin)
        .add_plugin(ScenePlugin)
        .add_plugin(engine_input::InputPlugin)
        .add_plugin(PickPlugin);
    let world = app.world_mut();
    let cube = world
        .resource_mut::<Assets<Mesh>>()
        .add(Mesh::cuboid(Vec3::new(0.6, 1.8, 0.6)));
    #[allow(clippy::cast_precision_loss)]
    for i in 0..10_000 {
        let (x, z) = ((i % 100) as f32 - 50.0, (i / 100) as f32 - 50.0);
        world.spawn((
            Mesh3d {
                mesh: cube.clone(),
                materials: vec![None],
            },
            Transform::from_xyz(x * 2.0, 0.9, z * 2.0),
            Pickable { shape },
        ));
    }
    // Мировые матрицы и загрузка
    app.update();
    app.update();
    app
}

fn pick(c: &mut Criterion) {
    let toward_center = Ray::new(Vec3::new(0.0, 40.0, 80.0), Vec3::new(0.3, -40.0, -79.0));
    let miss = Ray::new(Vec3::new(0.0, 40.0, 80.0), Vec3::new(0.0, 1.0, 0.0));
    for (name, shape) in [
        ("треугольники", PickShape::Mesh),
        ("AABB", PickShape::Bounds),
    ] {
        let mut app = build(shape);
        let world = app.world_mut();
        let mut state = SystemState::<Picking>::new(world);
        let picking = state.get(world).expect("параметры выбора");
        assert!(picking.cast(&toward_center).is_some(), "луч должен попасть");
        c.bench_function(&format!("луч по 10k: {name}"), |b| {
            b.iter(|| black_box(picking.cast(black_box(&toward_center))));
        });
        if shape == PickShape::Mesh {
            c.bench_function("луч по 10k: мимо", |b| {
                b.iter(|| black_box(picking.cast(black_box(&miss))));
            });
        }
    }
}

criterion_group!(benches, pick);
criterion_main!(benches);
