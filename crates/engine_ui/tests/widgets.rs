//! ИГ-09б: выключенная кнопка, прокрутка, подсказка, элемент над точкой мира, предел ширины,
//! экран из RON.

use engine_assets::{AssetPlugin, Assets};
use engine_core::{App, PlatformInput, Window};
use engine_ecs::prelude::*;
use engine_input::{InputPlugin, Key, MouseButton};
use engine_math::{Vec2, Vec3};
use engine_platform::{InputEvent, WindowSize};
use engine_scene::{Camera, ScenePlugin, Transform, Visibility};
use engine_text::Text;
use engine_ui::{
    Layout, UiButton, UiClicked, UiFocus, UiInteraction, UiNode, UiPanel, UiPlugin, UiRect,
    UiScreen, UiScreenRoot, UiScroll, UiTooltip, UiWorldAnchor, Val,
};

/// Окно 800×600, плотность 1. С системой ресурсов и сценой — для экранов и камеры.
fn app() -> App {
    let mut app = App::new();
    app.add_plugin(engine_net::NetPlugin)
        .add_plugin(AssetPlugin)
        .add_plugin(ScenePlugin)
        .add_plugin(InputPlugin)
        .add_plugin(UiPlugin);
    app.init_resource::<Clicks>().add_systems(
        engine_core::Stage::Update,
        |mut clicks: ResMut<Clicks>, mut read: MessageReader<UiClicked>| {
            clicks.0.extend(read.read().cloned());
        },
    );
    let mut window = app.world_mut().resource_mut::<Window>();
    window.size = WindowSize {
        width: 800,
        height: 600,
    };
    window.scale_factor = 1.0;
    app
}

#[derive(Resource, Default)]
struct Clicks(Vec<UiClicked>);

fn rect(app: &App, entity: Entity) -> UiRect {
    *app.world().get::<UiRect>(entity).unwrap()
}

fn send(app: &mut App, event: InputEvent) {
    app.world_mut().write_message(PlatformInput(event));
}

fn click_at(app: &mut App, x: f32, y: f32) {
    send(app, InputEvent::CursorMoved { x, y });
    for pressed in [true, false] {
        send(
            app,
            InputEvent::MouseButton {
                button: MouseButton::Left,
                pressed,
            },
        );
        app.update();
    }
}

#[test]
fn disabled_button_does_not_click_or_take_focus() {
    let mut app = app();
    let off = app
        .world_mut()
        .spawn((
            UiNode::fixed(100.0, 40.0),
            UiPanel::default(),
            UiButton { disabled: true },
            Name::new("off"),
        ))
        .id();
    let on = app
        .world_mut()
        .spawn((
            UiNode {
                offset: Vec2::new(0.0, 50.0),
                ..UiNode::fixed(100.0, 40.0)
            },
            UiPanel::default(),
            UiButton::default(),
            Name::new("on"),
        ))
        .id();
    app.update();
    click_at(&mut app, 20.0, 20.0);
    assert_eq!(app.world().resource::<Clicks>().0, Vec::new());
    assert_eq!(
        *app.world().get::<UiInteraction>(off).unwrap(),
        UiInteraction::Disabled
    );
    // Нажатие по имени
    click_at(&mut app, 20.0, 70.0);
    let clicks = &app.world().resource::<Clicks>().0;
    assert_eq!(clicks.len(), 1);
    assert!(clicks[0].is("on") && clicks[0].entity == on);
    // Фокус перепрыгивает выключенную
    send(
        &mut app,
        InputEvent::Key {
            key: Key::Tab,
            pressed: true,
        },
    );
    app.update();
    assert_eq!(app.world().resource::<UiFocus>().0, Some(on));
}

#[test]
fn scroll_list_shifts_children_and_clamps() {
    let mut app = app();
    let list = app
        .world_mut()
        .spawn((
            UiNode {
                layout: Layout::Column,
                gap: 10.0,
                clip: true,
                ..UiNode::fixed(100.0, 50.0)
            },
            UiPanel::default(),
            UiScroll::default(),
        ))
        .id();
    let mut items = Vec::new();
    for _ in 0..5 {
        items.push(
            app.world_mut()
                .spawn((UiNode::fixed(100.0, 20.0), ChildOf(list)))
                .id(),
        );
    }
    app.update();
    // Содержимое: 5 × 20 + 4 × 10 = 140; видно 50 → сдвиг до 90
    assert_eq!(app.world().get::<UiScroll>(list).unwrap().content, 140.0);
    send(&mut app, InputEvent::CursorMoved { x: 50.0, y: 25.0 });
    send(&mut app, InputEvent::MouseWheel { lines: -1.0 }); // к себе — вниз по списку
    app.update();
    app.update();
    assert_eq!(app.world().get::<UiScroll>(list).unwrap().offset, 40.0);
    assert_eq!(rect(&app, items[0]).min.y, -40.0);
    assert!(
        !rect(&app, items[0]).contains(Vec2::new(10.0, -30.0)),
        "обрезан рамкой"
    );
    // Далеко вниз — не дальше конца
    send(&mut app, InputEvent::MouseWheel { lines: -10.0 });
    app.update();
    app.update();
    assert_eq!(app.world().get::<UiScroll>(list).unwrap().offset, 90.0);
}

#[test]
fn tooltip_appears_after_delay() {
    let mut app = app();
    app.world_mut().spawn((
        UiNode::fixed(100.0, 40.0),
        UiPanel::default(),
        UiTooltip("12–15 урона, 85 %".into()),
    ));
    app.update();
    send(&mut app, InputEvent::CursorMoved { x: 20.0, y: 20.0 });
    app.update();
    std::thread::sleep(std::time::Duration::from_millis(400));
    app.update();
    app.update();
    let mut query = app
        .world_mut()
        .query::<(&Name, &Text, &Visibility, &UiRect)>();
    let (_, text, visibility, rect) = query
        .iter(app.world())
        .find(|(name, ..)| name.as_str() == "Подсказка")
        .expect("подсказка создана");
    assert_eq!(text.content, "12–15 урона, 85 %");
    assert!(visibility.0);
    assert!(
        rect.min.x > 20.0 && rect.min.y > 20.0,
        "справа снизу от указателя"
    );
    // Ушли с элемента — подсказка прячется
    send(&mut app, InputEvent::CursorMoved { x: 500.0, y: 500.0 });
    app.update();
    let mut query = app.world_mut().query::<(&Name, &Visibility)>();
    let hidden = query
        .iter(app.world())
        .any(|(name, visibility)| name.as_str() == "Подсказка" && !visibility.0);
    assert!(hidden);
}

#[test]
fn world_anchor_follows_target_and_hides_behind_camera() {
    let mut app = app();
    let world = app.world_mut();
    world.spawn((
        Camera::default(),
        Transform::from_xyz(0.0, 0.0, 10.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    let target = world.spawn(Transform::from_xyz(0.0, 0.0, 0.0)).id();
    let behind = world.spawn(Transform::from_xyz(0.0, 0.0, 20.0)).id();
    let bar = world
        .spawn((
            UiNode {
                anchor: engine_ui::Anchor::Center,
                ..UiNode::fixed(60.0, 10.0)
            },
            UiWorldAnchor {
                target,
                offset: Vec3::ZERO,
            },
        ))
        .id();
    let hidden = world
        .spawn((
            UiNode::fixed(60.0, 10.0),
            UiWorldAnchor {
                target: behind,
                offset: Vec3::ZERO,
            },
        ))
        .id();
    app.update();
    app.update(); // трансформы посчитаны в прошлом кадре
    let r = rect(&app, bar);
    assert!(r.visible);
    assert!(
        ((r.min + r.size * 0.5) - Vec2::new(400.0, 300.0)).length() < 0.5,
        "{r:?}"
    );
    assert!(!rect(&app, hidden).visible, "за камерой — скрыт");
}

#[test]
fn max_width_limits_fill() {
    let mut app = app();
    let bar = app
        .world_mut()
        .spawn(UiNode {
            width: Val::Fill,
            height: Val::Px(20.0),
            max_width: Some(300.0),
            ..UiNode::default()
        })
        .id();
    app.update();
    assert_eq!(rect(&app, bar).size, Vec2::new(300.0, 20.0));
}

#[test]
fn screen_from_ron_builds_named_tree() {
    let mut app = app();
    let screen: UiScreen = engine_assets::formats::parse_data(
        r#"(root: (layout: Row, gap: 8.0, children: [
            (name: "attack", width: Px(100.0), height: Px(30.0), button: (), text: (content: "Атака"), tooltip: "12–15"),
            (name: "hp", width: Px(80.0), height: Px(10.0), panel: (color: (0.1, 0.1, 0.1, 1.0)), bar: (value: 0.5)),
        ]))"#
            .as_bytes(),
        false,
    )
    .unwrap();
    let handle = app
        .world_mut()
        .resource_mut::<Assets<UiScreen>>()
        .add(screen);
    app.world_mut().spawn(UiScreenRoot::new(handle));
    for _ in 0..3 {
        app.update();
    }
    let mut query = app.world_mut().query::<(
        &Name,
        Option<&UiButton>,
        Option<&Text>,
        Option<&UiTooltip>,
        &UiRect,
    )>();
    let (_, button, text, tooltip, attack) = query
        .iter(app.world())
        .find(|(name, ..)| name.as_str() == "attack")
        .expect("кнопка из файла");
    assert!(button.is_some() && tooltip.is_some());
    assert_eq!(text.unwrap().content, "Атака");
    assert_eq!(attack.size, Vec2::new(100.0, 30.0));
    let attack_min = attack.min;
    let (.., hp) = query
        .iter(app.world())
        .find(|(name, ..)| name.as_str() == "hp")
        .unwrap();
    assert_eq!(hp.min.x - attack_min.x, 108.0, "строка с промежутком");
}

#[test]
fn finger_drag_scrolls_and_does_not_click() {
    use engine_platform::TouchPhase;
    let mut app = app();
    let list = app
        .world_mut()
        .spawn((
            UiNode {
                layout: Layout::Column,
                clip: true,
                ..UiNode::fixed(100.0, 50.0)
            },
            UiScroll::default(),
        ))
        .id();
    for _ in 0..5 {
        app.world_mut().spawn((
            UiNode::fixed(100.0, 30.0),
            UiPanel::default(),
            UiButton::default(),
            ChildOf(list),
        ));
    }
    app.update();
    let touch = |app: &mut App, phase, y: f32| {
        send(
            app,
            InputEvent::Touch {
                id: 1,
                phase,
                x: 50.0,
                y,
            },
        );
        app.update();
    };
    touch(&mut app, TouchPhase::Started, 40.0);
    touch(&mut app, TouchPhase::Moved, 20.0); // 20 точек вверх — больше порога
    touch(&mut app, TouchPhase::Moved, 10.0);
    touch(&mut app, TouchPhase::Ended, 10.0);
    app.update();
    let offset = app.world().get::<UiScroll>(list).unwrap().offset;
    assert!((offset - 30.0).abs() < 1e-3, "сдвиг {offset}");
    assert!(
        app.world().resource::<Clicks>().0.is_empty(),
        "прокрутка — не нажатие"
    );
}
