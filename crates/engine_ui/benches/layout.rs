//! Вёрстка интерфейса (ИГ-09а): тысяча элементов — столбец из 100 строк по 9 панелей.
//! Кадр приложения целиком: ввод интерфейса и вёрстка.

use criterion::{Criterion, criterion_group, criterion_main};
use engine_core::{App, Window};
use engine_ecs::prelude::*;
use engine_input::InputPlugin;
use engine_platform::WindowSize;
use engine_ui::{Layout, UiNode, UiPanel, UiPlugin, Val};

fn build() -> App {
    let mut app = App::new();
    app.add_plugin(InputPlugin).add_plugin(UiPlugin);
    {
        let mut window = app.world_mut().resource_mut::<Window>();
        window.size = WindowSize {
            width: 2560,
            height: 1440,
        };
        window.scale_factor = 2.0;
    }
    let world = app.world_mut();
    let column = world
        .spawn((
            UiNode {
                width: Val::Fill,
                height: Val::Fill,
                layout: Layout::Column,
                gap: 2.0,
                ..UiNode::default()
            },
            UiPanel::color([0.1, 0.1, 0.1, 1.0]),
        ))
        .id();
    for _ in 0..100 {
        let row = world
            .spawn((
                UiNode {
                    width: Val::Fill,
                    height: Val::Px(6.0),
                    layout: Layout::Row,
                    gap: 2.0,
                    ..UiNode::default()
                },
                ChildOf(column),
            ))
            .id();
        for _ in 0..9 {
            world.spawn((
                UiNode {
                    width: Val::Fill,
                    height: Val::Fill,
                    ..UiNode::default()
                },
                UiPanel::color([0.5, 0.5, 0.5, 1.0]),
                ChildOf(row),
            ));
        }
    }
    app.update();
    app
}

fn layout(c: &mut Criterion) {
    let mut app = build();
    c.bench_function(
        "интерфейс: 1001 элемент, кадр (ввод + вёрстка)",
        |b| {
            b.iter(|| app.update());
        },
    );
}

criterion_group!(benches, layout);
criterion_main!(benches);
