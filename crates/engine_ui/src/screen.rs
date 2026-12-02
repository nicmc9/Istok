//! Экраны из RON (ИГ-09б): дерево элементов файлом, стиль — отдельным файлом. Правка любого
//! из них пересобирает экран на лету (`assets.watch`).
//!
//! ```ron
//! // assets/ui/battle.screen.ron
//! (
//!     style: Some("ui/game.style.ron"),
//!     root: (
//!         anchor: Bottom, offset: (0.0, -12.0), layout: Row, gap: 8.0, style: Some("bar"),
//!         children: [
//!             (name: Some("attack"), style: Some("button"), text: Some((content: Some("Атака"))),
//!              tooltip: Some("12–15 урона, 85 %")),
//!     // Текст и подсказка вида "@ключ" — строки языка игры (engine_text::Strings, ИГ-10)
//!             (name: Some("wait"), style: Some("button"), text: Some((content: Some("Ждать")))),
//!         ],
//!     ),
//! )
//! ```
//!
//! ```ron
//! // assets/ui/game.style.ron
//! (styles: {
//!     "bar": (panel: Some((color: Some((0.05, 0.06, 0.08, 0.9)))), padding: Some((left: 10.0, top: 10.0, right: 10.0, bottom: 10.0))),
//!     "button": (width: Some(Px(120.0)), height: Some(Px(40.0)), button: Some(()), text: Some((size: Some(16.0)))),
//! })
//! ```
//!
//! - Экран ставится сущностью `UiScreenRoot::new(server.load("ui/battle.screen.ron"))`: она —
//!   элемент во весь экран, дерево — её потомки. Правка файла: потомки удаляются, дерево
//!   собирается заново (состояние элементов — прокрутка, счётчики — сбрасывается).
//! - Кнопка узнаётся по имени: `UiClicked::is("attack")`.
//! - Стиль — именованные заготовки: панель, текст, кнопка, размеры, отступы. Свои поля узла
//!   важнее стиля. Цвета — sRGB, размеры — точки.
//! - Из кода экран собирается теми же компонентами — файл не обязателен.

use std::collections::HashMap;

use engine_assets::{AssetEvent, AssetServer, Assets, Handle};
use engine_ecs::prelude::*;
use engine_math::Vec2;
use engine_scene::Visibility;
use engine_text::{Text, TextAlign};
use serde::Deserialize;

use crate::{
    Align, Anchor, Edges, Layout, UiBar, UiButton, UiButtonColors, UiNode, UiPanel, UiScroll,
    UiTooltip, Val,
};

/// Фон элемента в файле. Отсутствующее поле берётся из стиля.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct PanelDesc {
    pub color: Option<[f32; 4]>,
    /// Путь картинки (как в `server.load`).
    pub image: Option<String>,
    pub uv: Option<[f32; 4]>,
    pub slice: Option<Edges>,
}

/// Выравнивание строк текста в файле.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum TextAlignDesc {
    Left,
    Center,
    Right,
}

/// Текст элемента в файле.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct TextDesc {
    pub content: Option<String>,
    /// Точки.
    pub size: Option<f32>,
    pub color: Option<[f32; 4]>,
    pub align: Option<TextAlignDesc>,
    /// Какая точка блока встаёт в ту же точку элемента: (0, 0) — левый верх, (0.5, 0.5) — центр.
    pub anchor: Option<[f32; 2]>,
    /// Путь шрифта.
    pub font: Option<String>,
}

/// Кнопка в файле.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ButtonDesc {
    pub disabled: bool,
    pub colors: Option<UiButtonColors>,
}

/// Полоса значения в файле.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct BarDesc {
    pub value: f32,
    pub fill: Option<[f32; 4]>,
    pub vertical: bool,
}

/// Именованная заготовка стиля.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct StyleDesc {
    pub panel: Option<PanelDesc>,
    pub text: Option<TextDesc>,
    pub button: Option<ButtonDesc>,
    pub width: Option<Val>,
    pub height: Option<Val>,
    pub padding: Option<Edges>,
    pub gap: Option<f32>,
}

/// Узел экрана в файле: элемент и его дети.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ScreenNode {
    /// Имя (`Name`): по нему узнают кнопку в `UiClicked` и находят элемент из кода.
    pub name: Option<String>,
    /// Заготовка из файла стиля.
    pub style: Option<String>,
    pub width: Option<Val>,
    pub height: Option<Val>,
    /// Предел ширины и высоты, точки.
    pub max_width: Option<f32>,
    pub max_height: Option<f32>,
    pub anchor: Anchor,
    pub offset: [f32; 2],
    pub padding: Option<Edges>,
    pub layout: Layout,
    pub gap: Option<f32>,
    pub align: Align,
    pub layer: i32,
    pub clip: bool,
    /// Скрыт при старте (`Visibility(false)`).
    pub hidden: bool,
    pub panel: Option<PanelDesc>,
    pub text: Option<TextDesc>,
    pub button: Option<ButtonDesc>,
    pub bar: Option<BarDesc>,
    /// Список с прокруткой (обрезается по рамке).
    pub scroll: bool,
    pub tooltip: Option<String>,
    pub children: Vec<ScreenNode>,
}

/// Экран: дерево элементов и путь файла стиля.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, TypePath)]
#[serde(default)]
pub struct UiScreen {
    pub style: Option<String>,
    pub root: ScreenNode,
}

impl engine_assets::Asset for UiScreen {}

/// Файл стиля: заготовки по имени.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, TypePath)]
#[serde(default)]
pub struct UiStyleSheet {
    pub styles: HashMap<String, StyleDesc>,
}

impl engine_assets::Asset for UiStyleSheet {}

/// Экран из файла: элемент во весь экран, дерево — его потомки. Пересобирается при правке
/// файла экрана или стиля.
#[derive(Component, Debug, Clone)]
#[require(UiNode = UiScreenRoot::node())]
pub struct UiScreenRoot {
    pub screen: Handle<UiScreen>,
}

impl UiScreenRoot {
    pub fn new(screen: Handle<UiScreen>) -> Self {
        Self { screen }
    }

    fn node() -> UiNode {
        UiNode {
            width: Val::Fill,
            height: Val::Fill,
            ..UiNode::default()
        }
    }
}

/// Что собрано из экрана: стиль (держим, чтобы знать о его правке) и собран ли.
#[derive(Component, Debug)]
pub(crate) struct ScreenState {
    style: Option<Handle<UiStyleSheet>>,
    built: bool,
}

/// Собрать экраны, файлы которых загрузились или изменились.
#[allow(clippy::needless_pass_by_value)] // система ECS
pub(crate) fn spawn_screens(
    mut commands: Commands,
    server: Option<Res<AssetServer>>,
    screens: Option<Res<Assets<UiScreen>>>,
    styles: Option<Res<Assets<UiStyleSheet>>>,
    mut screen_events: MessageReader<AssetEvent<UiScreen>>,
    mut style_events: MessageReader<AssetEvent<UiStyleSheet>>,
    mut roots: Query<(
        Entity,
        &UiScreenRoot,
        Option<&mut ScreenState>,
        Option<&Children>,
    )>,
) {
    let (Some(server), Some(screens), Some(styles)) = (server, screens, styles) else {
        return;
    };
    // Изменённые файлы: экран с ними собирается заново
    let mut changed_screens = Vec::new();
    for event in screen_events.read() {
        if let AssetEvent::Loaded(id) = event {
            changed_screens.push(*id);
        }
    }
    let mut changed_styles = Vec::new();
    for event in style_events.read() {
        if let AssetEvent::Loaded(id) = event {
            changed_styles.push(*id);
        }
    }
    for (entity, root, state, children) in &mut roots {
        let Some(screen) = screens.get_loaded(&root.screen) else {
            continue;
        };
        let Some(mut state) = state else {
            let style = screen.style.as_deref().map(|path| server.load(path));
            commands.entity(entity).insert(ScreenState {
                style,
                built: false,
            });
            continue;
        };
        let style_changed = state
            .style
            .as_ref()
            .is_some_and(|s| changed_styles.contains(&s.id()));
        if state.built && !changed_screens.contains(&root.screen.id()) && !style_changed {
            continue;
        }
        // Файл стиля мог смениться в самом экране
        let path = screen.style.as_deref();
        if state
            .style
            .as_ref()
            .and_then(|s| server.path(s.untyped_id()))
            .as_deref()
            != path
        {
            state.style = path.map(|path| server.load(path));
        }
        let sheet = match &state.style {
            Some(handle) => match styles.status(handle) {
                engine_assets::AssetStatus::Ready => styles.get_loaded(handle),
                engine_assets::AssetStatus::Loading => continue, // ждём стиль
                engine_assets::AssetStatus::Failed(_) => None,
            },
            None => None,
        };
        for child in children.into_iter().flatten() {
            commands.entity(*child).despawn();
        }
        spawn_screen(&mut commands, &server, &screen.root, sheet, entity);
        state.built = true;
    }
}

/// Собрать узел экрана и его детей потомками `parent`. Возвращает сущность узла.
pub fn spawn_screen(
    commands: &mut Commands,
    server: &AssetServer,
    node: &ScreenNode,
    styles: Option<&UiStyleSheet>,
    parent: Entity,
) -> Entity {
    let style = node
        .style
        .as_ref()
        .and_then(|name| {
            let found = styles.and_then(|sheet| sheet.styles.get(name));
            if found.is_none() {
                tracing::warn!("Интерфейс: стиля «{name}» нет в файле стиля");
            }
            found
        })
        .cloned()
        .unwrap_or_default();
    let ui_node = UiNode {
        width: node.width.or(style.width).unwrap_or_default(),
        height: node.height.or(style.height).unwrap_or_default(),
        max_width: node.max_width,
        max_height: node.max_height,
        anchor: node.anchor,
        offset: Vec2::from(node.offset),
        padding: node.padding.or(style.padding).unwrap_or_default(),
        layout: node.layout,
        gap: node.gap.or(style.gap).unwrap_or_default(),
        align: node.align,
        layer: node.layer,
        clip: node.clip || node.scroll,
    };
    let mut entity = commands.spawn((ui_node, ChildOf(parent)));
    if let Some(name) = &node.name {
        entity.insert(Name::new(name.clone()));
    }
    if node.hidden {
        entity.insert(Visibility(false));
    }
    let button = merge_button(node.button.as_ref(), style.button.as_ref());
    let panel = merge_panel(node.panel.as_ref(), style.panel.as_ref());
    if let Some(panel) = panel.or_else(|| button.as_ref().map(|_| PanelDesc::default())) {
        let mut ui_panel = UiPanel::default();
        if let Some(color) = panel.color {
            ui_panel.color = color;
        }
        ui_panel.image = panel.image.as_deref().map(|path| server.load(path));
        if let Some(uv) = panel.uv {
            ui_panel.uv = uv;
        }
        ui_panel.slice = panel.slice;
        entity.insert(ui_panel);
    }
    if let Some(button) = button {
        entity.insert((
            UiButton {
                disabled: button.disabled,
            },
            button.colors.unwrap_or_default(),
        ));
    }
    if let Some(text) = merge_text(node.text.as_ref(), style.text.as_ref()) {
        // «@ключ» — строка на языке игры (ИГ-10); `Localized` перепишет текст при смене языка
        if let Some(key) = text
            .content
            .as_deref()
            .and_then(|c| c.strip_prefix('@'))
            .filter(|k| !k.starts_with('@'))
        {
            entity.insert(engine_text::Localized::new(key));
        }
        entity.insert(build_text(&text, server));
    }
    if let Some(bar) = &node.bar {
        let mut ui_bar = UiBar {
            value: bar.value,
            vertical: bar.vertical,
            ..UiBar::default()
        };
        if let Some(fill) = bar.fill {
            ui_bar.fill = fill;
        }
        entity.insert(ui_bar);
    }
    if node.scroll {
        entity.insert(UiScroll::default());
    }
    if let Some(tooltip) = &node.tooltip {
        entity.insert(UiTooltip(tooltip.clone()));
    }
    let id = entity.id();
    for child in &node.children {
        spawn_screen(commands, server, child, styles, id);
    }
    id
}

fn merge_panel(own: Option<&PanelDesc>, style: Option<&PanelDesc>) -> Option<PanelDesc> {
    match (own, style) {
        (None, None) => None,
        (own, style) => {
            let own = own.cloned().unwrap_or_default();
            let style = style.cloned().unwrap_or_default();
            Some(PanelDesc {
                color: own.color.or(style.color),
                image: own.image.or(style.image),
                uv: own.uv.or(style.uv),
                slice: own.slice.or(style.slice),
            })
        }
    }
}

fn merge_text(own: Option<&TextDesc>, style: Option<&TextDesc>) -> Option<TextDesc> {
    // Текст есть, только если у узла есть содержимое: стиль одного размера текста не создаёт
    let own = own?;
    let style = style.cloned().unwrap_or_default();
    Some(TextDesc {
        content: own.content.clone().or(style.content),
        size: own.size.or(style.size),
        color: own.color.or(style.color),
        align: own.align.or(style.align),
        anchor: own.anchor.or(style.anchor),
        font: own.font.clone().or(style.font),
    })
}

fn merge_button(own: Option<&ButtonDesc>, style: Option<&ButtonDesc>) -> Option<ButtonDesc> {
    match (own, style) {
        (None, None) => None,
        (Some(own), style) => Some(ButtonDesc {
            disabled: own.disabled,
            colors: own.colors.or(style.and_then(|s| s.colors)),
        }),
        (None, Some(style)) => Some(style.clone()),
    }
}

fn build_text(desc: &TextDesc, server: &AssetServer) -> Text {
    let mut text = Text::ui(
        desc.content.clone().unwrap_or_default(),
        desc.size.unwrap_or(16.0),
    );
    if let Some(color) = desc.color {
        text.color = color;
    }
    if let Some(align) = desc.align {
        text.align = match align {
            TextAlignDesc::Left => TextAlign::Left,
            TextAlignDesc::Center => TextAlign::Center,
            TextAlignDesc::Right => TextAlign::Right,
        };
    }
    if let Some([x, y]) = desc.anchor {
        text.anchor = Vec2::new(x, y);
    }
    text.font = desc.font.as_deref().map(|path| server.load(path));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_and_style_parse_from_ron() {
        let screen: UiScreen = engine_assets::formats::parse_data(
            r#"(
                style: Some("ui/game.style.ron"),
                root: (layout: Row, gap: 8.0, anchor: Bottom, children: [
                    (name: Some("attack"), style: Some("button"), text: Some((content: Some("Атака"))),
                     tooltip: Some("12–15 урона"), button: Some((disabled: true))),
                    (bar: Some((value: 0.5)), width: Some(Px(100.0)), height: Some(Fill)),
                ]),
            )"#
            .as_bytes(),
            false,
        )
        .unwrap();
        assert_eq!(screen.root.children.len(), 2);
        assert_eq!(screen.root.children[1].width, Some(Val::Px(100.0)));
        assert!(screen.root.children[0].button.as_ref().unwrap().disabled);
        let sheet: UiStyleSheet = engine_assets::formats::parse_data(
            r#"(styles: { "button": (height: Some(Px(40.0)), text: Some((size: Some(18.0)))) })"#
                .as_bytes(),
            false,
        )
        .unwrap();
        assert_eq!(sheet.styles["button"].height, Some(Val::Px(40.0)));
    }

    #[test]
    fn own_fields_win_over_style() {
        let style = TextDesc {
            size: Some(18.0),
            color: Some([1.0, 0.0, 0.0, 1.0]),
            ..TextDesc::default()
        };
        let own = TextDesc {
            content: Some("Атака".into()),
            color: Some([0.0, 1.0, 0.0, 1.0]),
            ..TextDesc::default()
        };
        let merged = merge_text(Some(&own), Some(&style)).unwrap();
        assert_eq!(merged.size, Some(18.0));
        assert_eq!(merged.color, Some([0.0, 1.0, 0.0, 1.0]));
        assert!(
            merge_text(None, Some(&style)).is_none(),
            "стиль сам текст не создаёт"
        );
        assert!(merge_button(None, Some(&ButtonDesc::default())).is_some());
    }
}
