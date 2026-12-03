//! Интерфейс игры (ИГ-09а): вёрстка в безопасной зоне, строка и столбец, скрытые, обрезка,
//! указатель над интерфейсом не доходит до игры, нажатия мышью, касанием и с клавиатуры.

use engine_core::{App, PlatformInput, Window};
use engine_ecs::prelude::*;
use engine_input::{Input, InputPlugin, Key, MouseButton};
use engine_math::Vec2;
use engine_platform::{InputEvent, SafeArea, TouchPhase, WindowSize};
use engine_scene::Visibility;
use engine_text::{Text, TextLayout};
use engine_ui::{
    Align, Anchor, Edges, Layout, UiButton, UiClicked, UiFocus, UiInteraction, UiNode, UiPanel,
    UiPlugin, UiRect, Val,
};

/// Окно 800×600 физических пикселей, плотность 2, слева вырез 20 пикселей.
fn app() -> App {
    let mut app = App::new();
    app.add_plugin(InputPlugin).add_plugin(UiPlugin);
    app.init_resource::<Clicks>().add_systems(
        engine_core::Stage::Update,
        |mut clicks: ResMut<Clicks>, mut read: MessageReader<UiClicked>| {
            clicks.0.extend(read.read().map(|clicked| clicked.entity));
        },
    );
    let mut window = app.world_mut().resource_mut::<Window>();
    window.size = WindowSize {
        width: 800,
        height: 600,
    };
    window.scale_factor = 2.0;
    window.safe_area = SafeArea {
        left: 20,
        top: 0,
        right: 0,
        bottom: 0,
    };
    app
}

#[derive(Resource, Default)]
struct Clicks(Vec<Entity>);

/// Свёрстанный текст заданного размера (точки) — без шрифтов и атласа.
fn text_layout(size: Vec2) -> TextLayout {
    let mut layout = TextLayout::default();
    layout.size = size;
    layout
}

fn rect(app: &App, entity: Entity) -> UiRect {
    *app.world().get::<UiRect>(entity).unwrap()
}

fn send(app: &mut App, event: InputEvent) {
    app.world_mut().write_message(PlatformInput(event));
}

#[test]
fn root_anchored_in_safe_area_with_density() {
    let mut app = app();
    let corner = app
        .world_mut()
        .spawn(UiNode {
            anchor: Anchor::BottomRight,
            offset: Vec2::new(-10.0, -10.0),
            ..UiNode::fixed(100.0, 50.0)
        })
        .id();
    let left = app
        .world_mut()
        .spawn(UiNode {
            anchor: Anchor::TopLeft,
            ..UiNode::fixed(10.0, 10.0)
        })
        .id();
    app.update();
    // Зона в точках: x от 10 до 400, y от 0 до 300. Правый нижний угол: (400-10-100, 300-10-50)
    assert_eq!(rect(&app, corner).min, Vec2::new(580.0, 480.0));
    assert_eq!(rect(&app, corner).size, Vec2::new(200.0, 100.0));
    assert_eq!(
        rect(&app, left).min,
        Vec2::new(20.0, 0.0),
        "левый угол — за вырезом"
    );
}

#[test]
fn column_auto_size_row_fill_and_alignment() {
    let mut app = app();
    let world = app.world_mut();
    let column = world
        .spawn(UiNode {
            layout: Layout::Column,
            padding: Edges::all(5.0),
            gap: 4.0,
            align: Align::Center,
            ..UiNode::default()
        })
        .id();
    let a = world
        .spawn((UiNode::fixed(40.0, 10.0), ChildOf(column)))
        .id();
    let b = world
        .spawn((UiNode::fixed(20.0, 10.0), ChildOf(column)))
        .id();
    // Текст по содержимому: размер блока из вёрстки текста
    let label = world
        .spawn((
            UiNode::default(),
            Text::ui("Ход", 12.0),
            text_layout(Vec2::new(30.0, 14.0)),
            ChildOf(column),
        ))
        .id();
    let row = world
        .spawn(UiNode {
            width: Val::Px(100.0),
            height: Val::Px(20.0),
            layout: Layout::Row,
            gap: 10.0,
            align: Align::Stretch,
            anchor: Anchor::Right,
            ..UiNode::default()
        })
        .id();
    let fixed = world.spawn((UiNode::fixed(20.0, 5.0), ChildOf(row))).id();
    let fill_a = world
        .spawn((
            UiNode {
                width: Val::Fill,
                ..UiNode::default()
            },
            ChildOf(row),
        ))
        .id();
    let fill_b = world
        .spawn((
            UiNode {
                width: Val::Fill,
                ..UiNode::default()
            },
            ChildOf(row),
        ))
        .id();
    app.update();

    // Столбец: ширина — самый широкий ребёнок + отступы, высота — сумма + промежутки
    let column_rect = rect(&app, column);
    assert_eq!(
        column_rect.size / 2.0,
        Vec2::new(50.0, 10.0 + 10.0 + 14.0 + 8.0 + 10.0)
    );
    // По центру поперёк: узкий ребёнок сдвинут
    assert_eq!(rect(&app, a).min / 2.0, Vec2::new(10.0 + 5.0, 5.0));
    assert_eq!(rect(&app, b).min / 2.0, Vec2::new(10.0 + 15.0, 19.0));
    assert_eq!(rect(&app, label).min / 2.0, Vec2::new(10.0 + 10.0, 33.0));
    // Строка: 100 - 20 - 2×10 = 60 → по 30 двум «заполнить»; растянуты по высоте
    assert_eq!(rect(&app, fill_a).size / 2.0, Vec2::new(30.0, 20.0));
    assert_eq!(
        rect(&app, fixed).size / 2.0,
        Vec2::new(20.0, 5.0),
        "размер задан — не растягивается"
    );
    assert_eq!(
        (rect(&app, fill_b).min - rect(&app, row).min) / 2.0,
        Vec2::new(20.0 + 10.0 + 30.0 + 10.0, 0.0)
    );
}

#[test]
fn hidden_takes_no_space_and_clip_is_inherited() {
    let mut app = app();
    let world = app.world_mut();
    let column = world
        .spawn(UiNode {
            layout: Layout::Column,
            clip: true,
            ..UiNode::fixed(50.0, 30.0)
        })
        .id();
    let hidden = world
        .spawn((
            UiNode::fixed(50.0, 10.0),
            Visibility(false),
            ChildOf(column),
        ))
        .id();
    let child = world
        .spawn((UiNode::fixed(80.0, 50.0), ChildOf(column)))
        .id();
    let grandchild = world.spawn((UiNode::fixed(5.0, 5.0), ChildOf(child))).id();
    app.update();
    assert!(!rect(&app, hidden).visible);
    assert_eq!(
        rect(&app, child).min.y,
        rect(&app, column).min.y,
        "скрытый не занимает места"
    );
    let clip = rect(&app, grandchild).clip.expect("обрезка от предка");
    assert_eq!(clip[1] / 2.0, Vec2::new(10.0 + 50.0, 30.0));
    // Точка в ребёнке, но за рамкой столбца — не попадает
    assert!(!rect(&app, child).contains(Vec2::new(150.0, 70.0)));
    assert!(rect(&app, child).contains(Vec2::new(30.0, 10.0)));
    assert!(
        rect(&app, child).order > rect(&app, column).order,
        "ребёнок рисуется поверх родителя"
    );
}

/// Кнопка 100×50 точек в левом верхнем углу зоны: пиксели (20..220, 0..100).
fn button(app: &mut App) -> Entity {
    let id = app
        .world_mut()
        .spawn((
            UiNode::fixed(100.0, 50.0),
            UiPanel::default(),
            UiButton::default(),
        ))
        .id();
    app.update(); // вёрстка — указатель видит прямоугольники прошлого кадра
    id
}

#[test]
fn click_on_button_is_hidden_from_game() {
    let mut app = app();
    let id = button(&mut app);
    send(&mut app, InputEvent::CursorMoved { x: 50.0, y: 50.0 });
    send(
        &mut app,
        InputEvent::MouseButton {
            button: MouseButton::Left,
            pressed: true,
        },
    );
    app.update();
    let input = app.world().resource::<Input>();
    assert!(
        !input.button_pressed(MouseButton::Left),
        "игра не видит нажатия"
    );
    assert!(!input.pointer_free());
    assert_eq!(
        *app.world().get::<UiInteraction>(id).unwrap(),
        UiInteraction::Pressed
    );

    // Тащим за пределы кнопки и обратно, отпускаем на ней — нажатие
    send(&mut app, InputEvent::CursorMoved { x: 300.0, y: 300.0 });
    app.update();
    assert_eq!(
        app.world().resource::<Input>().cursor_delta(),
        Vec2::ZERO,
        "камера не крутится"
    );
    assert_eq!(
        *app.world().get::<UiInteraction>(id).unwrap(),
        UiInteraction::None
    );
    send(&mut app, InputEvent::CursorMoved { x: 60.0, y: 40.0 });
    send(
        &mut app,
        InputEvent::MouseButton {
            button: MouseButton::Left,
            pressed: false,
        },
    );
    app.update();
    assert_eq!(app.world().resource::<Clicks>().0, vec![id]);

    // Мимо интерфейса — игре
    send(&mut app, InputEvent::CursorMoved { x: 500.0, y: 400.0 });
    send(
        &mut app,
        InputEvent::MouseButton {
            button: MouseButton::Left,
            pressed: true,
        },
    );
    app.update();
    assert!(
        app.world()
            .resource::<Input>()
            .button_pressed(MouseButton::Left)
    );
}

#[test]
fn touch_on_button_is_captured_and_clicks() {
    let mut app = app();
    let id = button(&mut app);
    send(
        &mut app,
        InputEvent::Touch {
            id: 7,
            phase: TouchPhase::Started,
            x: 100.0,
            y: 50.0,
        },
    );
    app.update();
    assert_eq!(
        app.world().resource::<Input>().touch_count(),
        0,
        "камера касания не видит"
    );
    assert_eq!(
        *app.world().get::<UiInteraction>(id).unwrap(),
        UiInteraction::Pressed
    );
    send(
        &mut app,
        InputEvent::Touch {
            id: 7,
            phase: TouchPhase::Ended,
            x: 100.0,
            y: 50.0,
        },
    );
    app.update();
    assert_eq!(app.world().resource::<Clicks>().0, vec![id]);
}

#[test]
fn keyboard_focus_and_enter() {
    let mut app = app();
    let first = button(&mut app);
    let second = app
        .world_mut()
        .spawn((
            UiNode {
                offset: Vec2::new(0.0, 60.0),
                ..UiNode::fixed(100.0, 50.0)
            },
            UiButton::default(),
        ))
        .id();
    app.update();
    let key = |app: &mut App, key: Key| {
        send(app, InputEvent::Key { key, pressed: true });
        app.update();
        send(
            app,
            InputEvent::Key {
                key,
                pressed: false,
            },
        );
    };
    key(&mut app, Key::Tab);
    assert_eq!(app.world().resource::<UiFocus>().0, Some(first));
    assert_eq!(
        *app.world().get::<UiInteraction>(first).unwrap(),
        UiInteraction::Hovered
    );
    key(&mut app, Key::Down);
    assert_eq!(app.world().resource::<UiFocus>().0, Some(second));
    key(&mut app, Key::Enter);
    assert_eq!(app.world().resource::<Clicks>().0, vec![second]);
    key(&mut app, Key::Escape);
    assert_eq!(app.world().resource::<UiFocus>().0, None);
}

/// Б-27: геймпад — крестовина ведёт фокус (без фокуса — с первой кнопки), A нажимает, B выходит.
#[test]
fn gamepad_focus_and_press() {
    use engine_input::{GamepadButton, GamepadEvent, GamepadInput};
    let mut app = app();
    let first = button(&mut app);
    let second = app
        .world_mut()
        .spawn((
            UiNode {
                offset: Vec2::new(0.0, 60.0),
                ..UiNode::fixed(100.0, 50.0)
            },
            UiButton::default(),
        ))
        .id();
    app.update();
    let pad = |app: &mut App, button: GamepadButton| {
        for pressed in [true, false] {
            app.world_mut()
                .write_message(GamepadInput(GamepadEvent::Button {
                    id: 0,
                    button,
                    pressed,
                }));
            app.update();
        }
    };
    pad(&mut app, GamepadButton::DPadDown);
    assert_eq!(app.world().resource::<UiFocus>().0, Some(first));
    pad(&mut app, GamepadButton::DPadDown);
    assert_eq!(app.world().resource::<UiFocus>().0, Some(second));
    pad(&mut app, GamepadButton::DPadUp);
    assert_eq!(app.world().resource::<UiFocus>().0, Some(first));
    pad(&mut app, GamepadButton::South);
    assert_eq!(app.world().resource::<Clicks>().0, vec![first]);
    pad(&mut app, GamepadButton::East);
    assert_eq!(app.world().resource::<UiFocus>().0, None);
}
