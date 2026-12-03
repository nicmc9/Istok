//! Интерфейс игры (ИГ-09а, ИГ-09б) — сцена `ui`: витрина и экраны из RON (`assets/ui/`).
//!
//! - Бой: порядок ходов сверху, действия снизу; «Атака» — подсказка урона, «Рывок» выключен.
//! - Диалог слева: портрет, реплика с переносом, ответы списком с прокруткой.
//! - Меню («Меню» в бою): затемнение и кнопки; «Закрыть» — обратно.
//! - Полосы здоровья над моделями; «Атака» отнимает здоровье у первой.
//!
//! Правка `assets/ui/*.ron` видна на лету. Клик по интерфейсу не крутит камеру.

use engine::assets::formats::{ColorSpace, Image};
use engine::prelude::*;
use engine::ui::{Anchor, Edges, UiBar, UiScreenRoot, UiWorldAnchor, Val};

use crate::scenes::{FitTo, SCENE};

/// Корни экранов сцены.
#[derive(Component, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    Battle,
    Dialogue,
    Menu,
}

/// Полоса здоровья над моделью (стоит на сущности полосы).
#[derive(Component)]
pub(crate) struct HealthBar;

/// У модели уже есть полоса.
#[derive(Component)]
pub(crate) struct HasHealthBar;

/// Сцена `ui`: экраны из файлов. Рамка окна для 9-slice — картинка кодом, по имени.
pub(crate) fn setup(
    mut commands: Commands,
    server: Res<AssetServer>,
    mut images: ResMut<Assets<Image>>,
) {
    // Те же экраны — в `ui` и в `tactics` (ИГ-16)
    if !matches!(SCENE.get().as_ref(), "ui" | "tactics") {
        return;
    }
    images.add_named("sandbox://ui/frame", frame(32, 8));
    commands.spawn((
        UiScreenRoot::new(server.load("ui/battle.screen.ron")),
        Screen::Battle,
    ));
    // В `tactics` диалог сперва скрыт: на телефоне в портрете он закрывает поле
    let tactics = SCENE.get().as_ref() == "tactics";
    commands.spawn((
        UiScreenRoot::new(server.load("ui/dialogue.screen.ron")),
        Screen::Dialogue,
        Visibility(!tactics),
    ));
    commands.spawn((
        UiScreenRoot::new(server.load("ui/menu.screen.ron")),
        Screen::Menu,
        Visibility(false),
    ));
}

/// Полосы здоровья над моделями витрины — когда модели появились.
pub(crate) fn spawn_health_bars(
    mut commands: Commands,
    models: Query<(Entity, &FitTo), Without<HasHealthBar>>,
) {
    if SCENE.get().as_ref() != "ui" {
        return;
    }
    for (index, (entity, fit)) in models.iter().enumerate() {
        commands.entity(entity).insert(HasHealthBar);
        #[allow(clippy::cast_precision_loss)]
        let value = 1.0 - (index % 4) as f32 * 0.2;
        commands.spawn((
            UiNode {
                width: Val::Px(64.0),
                height: Val::Px(9.0),
                anchor: Anchor::Bottom,
                padding: Edges::all(1.5),
                ..UiNode::default()
            },
            UiPanel::color([0.05, 0.05, 0.06, 0.85]),
            UiBar {
                value,
                fill: [0.85, 0.2, 0.18, 1.0],
                vertical: false,
            },
            UiWorldAnchor {
                target: entity,
                offset: Vec3::Y * (fit.height + 0.25),
            },
            HealthBar,
        ));
    }
}

/// Показать или скрыть экран.
fn show(screens: &mut Query<(&Screen, &mut Visibility)>, which: Screen, on: bool) {
    for (screen, mut visibility) in screens.iter_mut() {
        if *screen == which {
            visibility.0 = on;
        }
    }
}

/// Нажатия по именам кнопок из файлов экранов.
pub(crate) fn ui_demo(
    mut clicked: MessageReader<UiClicked>,
    mut screens: Query<(&Screen, &mut Visibility)>,
    mut bars: Query<&mut UiBar, With<HealthBar>>,
    mut texts: Query<(&Name, &mut Localized)>,
    mut asked: Local<usize>,
) {
    for click in clicked.read() {
        let Some(name) = click.name.as_deref() else {
            continue;
        };
        engine::log::info!("Интерфейс: нажата «{name}»");
        match name {
            "attack" => {
                if let Some(mut bar) = bars.iter_mut().next() {
                    bar.value = if bar.value <= 0.15 {
                        1.0
                    } else {
                        bar.value - 0.15
                    };
                }
            }
            "menu" => show(&mut screens, Screen::Menu, true),
            // «Ждать» — к старейшине: диалог (в `tactics` он сперва скрыт)
            "wait" => show(&mut screens, Screen::Dialogue, true),
            "close_menu" | "continue" | "new_game" => show(&mut screens, Screen::Menu, false),
            "fight" | "retreat" | "bye" => show(&mut screens, Screen::Dialogue, false),
            // Множественное число (ИГ-10): ответ меняется с каждым вопросом
            "count" => {
                const SEEN: [i64; 5] = [1, 3, 5, 21, 112];
                let n = SEEN[*asked % SEEN.len()];
                *asked += 1;
                for (name, mut text) in &mut texts {
                    if name.as_str() == "body" {
                        *text = Localized::new("dialogue.answer").with_count(n);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Рамка окна: тёмная середина, светлый край в 2 пикселя, скруглённые углы. `border` —
/// сколько пикселей с каждой стороны не растягивать (9-slice).
fn frame(size: u32, border: u32) -> Image {
    let mut data = vec![0u8; (size * size * 4) as usize];
    let radius = f32::from(u16::try_from(border).unwrap_or(8)) - 1.0;
    let last = f32::from(u16::try_from(size - 1).unwrap_or(0));
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (
                f32::from(u16::try_from(x).unwrap_or(0)),
                f32::from(u16::try_from(y).unwrap_or(0)),
            );
            // Расстояние до края со скруглением углов
            let cx = fx.clamp(radius, last - radius);
            let cy = fy.clamp(radius, last - radius);
            let corner = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            let edge = radius - corner; // > 0 — внутри
            let pixel: [u8; 4] = if edge < 0.0 {
                [0, 0, 0, 0]
            } else if edge < 2.0 {
                [196, 168, 104, 255]
            } else {
                [16, 18, 24, 235]
            };
            let offset = ((y * size + x) * 4) as usize;
            data[offset..offset + 4].copy_from_slice(&pixel);
        }
    }
    // Без мипов: у 9-slice уменьшенные копии смешали бы край с серединой
    Image {
        width: size,
        height: size,
        color_space: ColorSpace::Srgb,
        data,
        mips: Vec::new(),
        basis: Vec::new(),
    }
}
