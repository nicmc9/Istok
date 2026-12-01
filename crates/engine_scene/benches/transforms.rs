//! Мировые трансформы: 100 корней × 100 потомков = 10 100 сущностей.
//!
//! - всё стоит — после первого кадра пересчитывать нечего (Б-21: неподвижные поддеревья
//!   не обходятся);
//! - двигается каждый десятый корень с потомками (как толпа, где LOD обновил часть).

use criterion::{Criterion, criterion_group, criterion_main};
use engine_core::{App, Stage};
use engine_ecs::prelude::*;
use engine_scene::{Transform, propagate_transforms};

/// Иерархия; возвращает корни и их потомков.
fn build() -> (App, Vec<Vec<Entity>>) {
    let mut app = App::new();
    app.add_systems(Stage::PostUpdate, propagate_transforms);
    let mut trees = Vec::new();
    #[allow(clippy::cast_precision_loss)]
    for r in 0..100 {
        let root = app
            .world_mut()
            .spawn(Transform::from_xyz(r as f32, 0.0, 0.0))
            .id();
        let mut tree = vec![root];
        for c in 0..100 {
            tree.push(
                app.world_mut()
                    .spawn((Transform::from_xyz(0.0, c as f32, 0.0), ChildOf(root)))
                    .id(),
            );
        }
        trees.push(tree);
    }
    app.update();
    (app, trees)
}

fn propagate(c: &mut Criterion) {
    let (mut app, _) = build();
    c.bench_function(
        "трансформы 10k сущностей, всё стоит",
        |b| {
            b.iter(|| app.update());
        },
    );

    let (mut app, trees) = build();
    let mut frame = 0.0_f32;
    c.bench_function(
        "трансформы 10k сущностей, двигается 10%",
        |b| {
            b.iter(|| {
                frame += 1.0;
                for tree in trees.iter().step_by(10) {
                    for &entity in &tree[1..] {
                        if let Some(mut t) = app.world_mut().get_mut::<Transform>(entity) {
                            t.translation.z = frame;
                        }
                    }
                }
                app.update();
            });
        },
    );
}

criterion_group!(benches, propagate);
criterion_main!(benches);
