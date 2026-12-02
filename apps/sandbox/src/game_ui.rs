//! Интерфейс игры (ИГ-09а) — сцена `ui`: витрина и панель в правом нижнем углу безопасной
//! зоны. В панели заголовок, картинка с подписью и кнопка-счётчик. Клик по панели не крутит
//! камеру; Tab — фокус на кнопку, Enter — нажать.

use engine::prelude::*;
use engine::ui::{
    Align, Anchor, Edges, Layout, UiButton, UiClicked, UiInteraction, UiNode, UiPanel, Val,
};

/// Кнопка-счётчик демо.
#[derive(Component)]
pub(crate) struct CounterButton(u32);

const BUTTON: [f32; 4] = [0.22, 0.32, 0.55, 1.0];

/// Сцена `ui`: витрина (её ставит `scenes::setup`) и панель интерфейса.
pub(crate) fn setup(mut commands: Commands, server: Res<AssetServer>) {
    if crate::scenes::SCENE.get().as_ref() == "ui" {
        spawn_demo(&mut commands, &server);
    }
}

fn spawn_demo(commands: &mut Commands, server: &AssetServer) {
    let panel = commands
        .spawn((
            UiNode {
                anchor: Anchor::BottomRight,
                offset: Vec2::new(-16.0, -16.0),
                layout: Layout::Column,
                padding: Edges::all(14.0),
                gap: 10.0,
                align: Align::Stretch,
                ..UiNode::default()
            },
            UiPanel::color([0.06, 0.07, 0.09, 0.88]),
            Name::new("Панель интерфейса"),
        ))
        .id();
    commands.spawn((
        UiNode::default(),
        Text::ui("Интерфейс игры", 20.0).with_color([0.95, 0.85, 0.55, 1.0]),
        ChildOf(panel),
    ));
    let row = commands
        .spawn((
            UiNode {
                layout: Layout::Row,
                gap: 10.0,
                align: Align::Center,
                ..UiNode::default()
            },
            ChildOf(panel),
        ))
        .id();
    commands.spawn((
        UiNode::fixed(48.0, 48.0),
        UiPanel::image(server.load("models/khronos/BoxTextured/BoxTextured.glb#Image0")),
        ChildOf(row),
    ));
    commands.spawn((
        UiNode::default(),
        Text {
            align: engine::text::TextAlign::Left,
            anchor: Vec2::new(0.0, 0.5),
            ..Text::ui("Картинка и текст\nв одной панели", 15.0)
        },
        ChildOf(row),
    ));
    commands.spawn((
        UiNode {
            height: Val::Px(40.0),
            ..UiNode::default()
        },
        UiPanel::color(BUTTON),
        UiButton,
        CounterButton(0),
        Text::ui("Нажато: 0", 16.0),
        Name::new("Кнопка-счётчик"),
        ChildOf(panel),
    ));
}

/// Счётчик по нажатиям, цвет кнопки по состоянию.
pub(crate) fn ui_demo(
    mut clicked: MessageReader<UiClicked>,
    mut buttons: Query<(&mut CounterButton, &mut Text, &mut UiPanel, &UiInteraction)>,
) {
    for UiClicked(entity) in clicked.read() {
        if let Ok((mut counter, mut text, ..)) = buttons.get_mut(*entity) {
            counter.0 += 1;
            text.content = format!("Нажато: {}", counter.0);
        }
    }
    for (_, _, mut panel, interaction) in &mut buttons {
        let scale = match interaction {
            UiInteraction::None => 1.0,
            UiInteraction::Hovered => 1.35,
            UiInteraction::Pressed => 0.7,
        };
        let color = [
            (BUTTON[0] * scale).min(1.0),
            (BUTTON[1] * scale).min(1.0),
            (BUTTON[2] * scale).min(1.0),
            1.0,
        ];
        // Точное сравнение намеренно: тот же цвет не пишем — панель не считается изменённой
        #[allow(clippy::float_cmp)]
        if panel.color != color {
            panel.color = color;
        }
    }
}
