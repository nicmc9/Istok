//! ИГ-09а: кадр интерфейса (ввод + вёрстка) не выделяет память на элемент.
//!
//! Свой глобальный аллокатор считает выделения — поэтому тест в отдельном бинарнике.
//! Планировщик ECS выделяет немного сам (постоянная цена кадра), поэтому сравниваются
//! кадры со 100 и с 1000 элементами: число выделений не должно расти.

use std::alloc::{GlobalAlloc, Layout as AllocLayout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use engine_core::{App, Window};
use engine_ecs::prelude::*;
use engine_input::InputPlugin;
use engine_platform::WindowSize;
use engine_ui::{Layout, UiNode, UiPanel, UiPlugin, Val};

struct Counting;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: только пересылает вызовы системному аллокатору и считает выделения.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: AllocLayout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: контракт тот же, что у вызывающего.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: AllocLayout) {
        // SAFETY: контракт тот же, что у вызывающего.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: AllocLayout, new_size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: контракт тот же, что у вызывающего.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// Строки по 9 панелей в столбце; `rows × 10` элементов.
fn app(rows: usize) -> App {
    let mut app = App::new();
    app.add_plugin(InputPlugin).add_plugin(UiPlugin);
    let mut window = app.world_mut().resource_mut::<Window>();
    window.size = WindowSize {
        width: 1280,
        height: 720,
    };
    window.scale_factor = 2.0;
    let world = app.world_mut();
    let column = world
        .spawn((
            UiNode {
                width: Val::Fill,
                height: Val::Fill,
                layout: Layout::Column,
                ..UiNode::default()
            },
            UiPanel::default(),
        ))
        .id();
    for _ in 0..rows {
        let row = world
            .spawn((
                UiNode {
                    width: Val::Fill,
                    height: Val::Px(2.0),
                    layout: Layout::Row,
                    ..UiNode::default()
                },
                ChildOf(column),
            ))
            .id();
        for _ in 0..9 {
            world.spawn((
                UiNode {
                    width: Val::Fill,
                    ..UiNode::default()
                },
                UiPanel::default(),
                ChildOf(row),
            ));
        }
    }
    // Разогрев: рабочие списки дорастают до нужного размера
    for _ in 0..5 {
        app.update();
    }
    app
}

/// Выделений за 10 кадров.
fn allocations(app: &mut App) -> usize {
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    for _ in 0..10 {
        app.update();
    }
    ALLOCATIONS.load(Ordering::Relaxed) - before
}

#[test]
fn ui_frame_does_not_allocate_per_element() {
    let mut small = app(10);
    let mut large = app(100);
    let small_count = allocations(&mut small);
    let large_count = allocations(&mut large);
    assert!(
        large_count <= small_count,
        "100 элементов: {small_count} выделений за 10 кадров, 1000: {large_count} — растёт с числом элементов"
    );
}
