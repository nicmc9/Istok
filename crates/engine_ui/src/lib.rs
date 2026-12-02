//! Интерфейс игры (ИГ-09а, L-11): дерево элементов в ECS, вёрстка, ввод. Рисует `engine_render`
//! своим проходом после постэффектов, до отладочного egui.
//!
//! ```ignore
//! // Панель в правом нижнем углу безопасной зоны, в ней текст и кнопка столбиком
//! let panel = commands.spawn((
//!     UiNode { anchor: Anchor::BottomRight, offset: Vec2::new(-16.0, -16.0),
//!              layout: Layout::Column, padding: Edges::all(12.0), gap: 8.0, ..default() },
//!     UiPanel::color([0.1, 0.1, 0.12, 0.85]),
//! )).id();
//! commands.spawn((UiNode::default(), Text::ui("Ход орков", 18.0), ChildOf(panel)));
//! commands.spawn((UiNode::fixed(160.0, 40.0), UiPanel::color([0.3, 0.3, 0.4, 1.0]),
//!                 UiButton, ChildOf(panel)));
//!
//! fn clicks(mut clicked: MessageReader<UiClicked>) { for UiClicked(button) in clicked.read() { … } }
//! ```
//!
//! - **Элемент** — сущность с [`UiNode`]; иерархия — `ChildOf`, как у объектов сцены. Корни
//!   (без родителя-элемента) раскладываются в безопасной зоне окна. Видимость — `Visibility`
//!   сцены: скрытый элемент не занимает места, его дети скрыты.
//! - **Единицы** — точки (логические пиксели): на экране с плотностью 3 точка — 3 пикселя.
//!   Итог вёрстки — [`UiRect`] в физических пикселях.
//! - **Видно**: [`UiPanel`] (цвет или картинка), текст `engine_text` с `TextMode::Ui`
//!   (`Text::ui`). Порядок — дерево и [`UiNode::layer`], обрезка — [`UiNode::clip`].
//! - **Ввод**: указатель над панелью или кнопкой игра не видит (`Input::block_pointer`,
//!   захват касаний) — клик по интерфейсу не крутит камеру. [`UiButton`] — состояние
//!   [`UiInteraction`] и сообщение [`UiClicked`]; Tab и стрелки двигают фокус ([`UiFocus`]),
//!   Enter нажимает.
//! - Вёрстка — `PostUpdate` после текста (размер блока уже известен); попадание указателя —
//!   `PreUpdate` по прямоугольникам прошлого кадра.

mod layout;
mod pointer;
mod screen;
mod widgets;

use engine_assets::formats::Image;
use engine_assets::{AssetAppExt, Handle};
use engine_core::{App, Plugin, Stage};
use engine_ecs::prelude::*;
use engine_input::PointerSystems;
use engine_math::Vec2;
use serde::Deserialize;

pub use screen::{
    ButtonDesc, PanelDesc, ScreenNode, StyleDesc, TextDesc, UiScreen, UiScreenRoot, UiStyleSheet,
    spawn_screen,
};
pub use widgets::{
    TOOLTIP_DELAY, UiBar, UiButtonColors, UiHover, UiIgnorePointer, UiScroll, UiTooltip,
    UiWorldAnchor,
};

/// Размер по одной оси. В RON: `Auto`, `Px(40.0)`, `Percent(0.5)`, `Fill`.
#[derive(Debug, Clone, Copy, PartialEq, Default, Reflect, Deserialize)]
pub enum Val {
    /// По содержимому: дети, текст.
    #[default]
    Auto,
    /// Точки.
    Px(f32),
    /// Доля размера родителя (без его отступов), 0–1.
    Percent(f32),
    /// Всё оставшееся место: в строке или столбце — поровну между такими детьми; в наложении —
    /// весь родитель.
    Fill,
}

/// Где элемент в родителе-наложении (и корень — в безопасной зоне).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Reflect, Deserialize)]
pub enum Anchor {
    #[default]
    TopLeft,
    Top,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl Anchor {
    /// Доля по X и Y (Y вниз): `TopLeft` — (0, 0), `BottomRight` — (1, 1).
    pub fn fraction(self) -> Vec2 {
        let (x, y) = match self {
            Self::TopLeft => (0.0, 0.0),
            Self::Top => (0.5, 0.0),
            Self::TopRight => (1.0, 0.0),
            Self::Left => (0.0, 0.5),
            Self::Center => (0.5, 0.5),
            Self::Right => (1.0, 0.5),
            Self::BottomLeft => (0.0, 1.0),
            Self::Bottom => (0.5, 1.0),
            Self::BottomRight => (1.0, 1.0),
        };
        Vec2::new(x, y)
    }
}

/// Как раскладываются дети.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Reflect, Deserialize)]
pub enum Layout {
    /// Друг на друге, каждый — по своему якорю и сдвигу.
    #[default]
    Overlay,
    /// В строку слева направо.
    Row,
    /// В столбец сверху вниз.
    Column,
}

/// Выравнивание детей поперёк строки или столбца.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Reflect, Deserialize)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
    /// Растянуть ребёнка с размером `Auto` на всю ширину (высоту) родителя.
    Stretch,
}

/// Отступы, точки. В RON: `(left: 8.0, top: 8.0, right: 8.0, bottom: 8.0)`, отсутствующие — 0.
#[derive(Debug, Clone, Copy, PartialEq, Default, Reflect, Deserialize)]
#[serde(default)]
pub struct Edges {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Edges {
    pub fn all(value: f32) -> Self {
        Self {
            left: value,
            top: value,
            right: value,
            bottom: value,
        }
    }

    /// Слева и справа — `horizontal`, сверху и снизу — `vertical`.
    pub fn xy(horizontal: f32, vertical: f32) -> Self {
        Self {
            left: horizontal,
            top: vertical,
            right: horizontal,
            bottom: vertical,
        }
    }

    pub(crate) fn size(&self) -> Vec2 {
        Vec2::new(self.left + self.right, self.top + self.bottom)
    }
}

/// Элемент интерфейса: размер, место и раскладка детей. Итог вёрстки — [`UiRect`].
#[derive(Component, Debug, Clone, PartialEq, Reflect)]
#[reflect(Component, Default)]
#[require(UiRect)]
pub struct UiNode {
    pub width: Val,
    pub height: Val,
    /// Предел ширины, точки: «заполнить» на телефоне — во всю ширину, на мониторе — не шире.
    pub max_width: Option<f32>,
    /// Предел высоты, точки.
    pub max_height: Option<f32>,
    /// Где в родителе-наложении. В строке и столбце не действует.
    pub anchor: Anchor,
    /// Сдвиг от якоря, точки (Y вниз). В строке и столбце — дополнительный сдвиг.
    pub offset: Vec2,
    /// Отступ содержимого от края.
    pub padding: Edges,
    /// Раскладка детей.
    pub layout: Layout,
    /// Промежуток между детьми в строке и столбце, точки.
    pub gap: f32,
    /// Выравнивание детей поперёк строки или столбца.
    pub align: Align,
    /// Порядок среди соседей: больше — выше (рисуется позже, первым ловит указатель).
    pub layer: i32,
    /// Обрезать детей по своей рамке (прокрутка, окна).
    pub clip: bool,
}

impl Default for UiNode {
    fn default() -> Self {
        Self {
            width: Val::Auto,
            height: Val::Auto,
            max_width: None,
            max_height: None,
            anchor: Anchor::TopLeft,
            offset: Vec2::ZERO,
            padding: Edges::default(),
            layout: Layout::Overlay,
            gap: 0.0,
            align: Align::Start,
            layer: 0,
            clip: false,
        }
    }
}

impl UiNode {
    /// Элемент заданного размера в точках.
    pub fn fixed(width: f32, height: f32) -> Self {
        Self {
            width: Val::Px(width),
            height: Val::Px(height),
            ..Self::default()
        }
    }
}

/// Итог вёрстки: прямоугольник в физических пикселях цели (Y вниз). Ставит `layout_ui`.
#[derive(Component, Debug, Clone, Copy, PartialEq, Default)]
pub struct UiRect {
    /// Левый верхний угол.
    pub min: Vec2,
    pub size: Vec2,
    /// Обрезка предками (`clip`): `[мин, макс]`. `None` — без обрезки.
    pub clip: Option<[Vec2; 2]>,
    /// Порядок рисования: чем больше, тем выше.
    pub order: u32,
    /// Видим (не скрыт сам и не скрыт предок).
    pub visible: bool,
    /// Отступ содержимого в пикселях: текст ставится внутри.
    pub padding: [f32; 4],
}

impl UiRect {
    pub fn max(&self) -> Vec2 {
        self.min + self.size
    }

    /// Точка внутри видимой (не обрезанной) части.
    pub fn contains(&self, point: Vec2) -> bool {
        let max = self.max();
        let inside =
            point.x >= self.min.x && point.y >= self.min.y && point.x < max.x && point.y < max.y;
        inside
            && self.clip.is_none_or(|[min, max]| {
                point.x >= min.x && point.y >= min.y && point.x < max.x && point.y < max.y
            })
    }
}

/// Фон элемента: цвет или картинка с цветом-множителем. Панель ловит указатель: клик по ней
/// не уходит в игру.
#[derive(Component, Debug, Clone, PartialEq, Reflect)]
#[reflect(Component, Default)]
pub struct UiPanel {
    /// sRGB, с прозрачностью.
    pub color: [f32; 4],
    pub image: Option<Handle<Image>>,
    /// Часть картинки: `[u0, v0, u1, v1]`.
    pub uv: [f32; 4],
    /// 9-slice: края картинки в её пикселях, которые не растягиваются (рамка окна, кнопка
    /// со скруглёнными углами). На экране край — столько же точек. `None` — растянуть целиком.
    pub slice: Option<Edges>,
}

impl Default for UiPanel {
    fn default() -> Self {
        Self {
            color: [1.0; 4],
            image: None,
            uv: [0.0, 0.0, 1.0, 1.0],
            slice: None,
        }
    }
}

impl UiPanel {
    pub fn color(color: [f32; 4]) -> Self {
        Self {
            color,
            ..Self::default()
        }
    }

    pub fn image(image: Handle<Image>) -> Self {
        Self {
            image: Some(image),
            ..Self::default()
        }
    }
}

/// Кнопка: состояние [`UiInteraction`], нажатие — сообщение [`UiClicked`], участвует в фокусе.
/// Выключенная не нажимается и не получает фокус.
#[derive(Component, Debug, Clone, Copy, Default, Reflect)]
#[reflect(Component, Default)]
#[require(UiInteraction)]
pub struct UiButton {
    pub disabled: bool,
}

/// Состояние кнопки в этом кадре. Меняется, только когда меняется (детектор изменений
/// не срабатывает зря).
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiInteraction {
    #[default]
    None,
    /// Указатель над кнопкой или кнопка в фокусе.
    Hovered,
    /// Нажата и ещё не отпущена.
    Pressed,
    /// Выключена (`UiButton::disabled`).
    Disabled,
}

/// Кнопку нажали: отпустили над той же кнопкой, на которой нажимали (или Enter в фокусе).
/// `name` — её `Name`, если есть: в экранах из RON кнопку узнают по имени, а не по сущности.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct UiClicked {
    pub entity: Entity,
    pub name: Option<String>,
}

impl UiClicked {
    /// Нажата кнопка с этим именем.
    pub fn is(&self, name: &str) -> bool {
        self.name.as_deref() == Some(name)
    }
}

/// Кнопка в фокусе клавиатуры (и геймпада, Б-27): Tab / стрелки — дальше, Enter — нажать.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct UiFocus(pub Option<Entity>);

/// Вёрстка интерфейса (`PostUpdate`, после текста). Игра, которой нужны прямоугольники этого
/// кадра, ставит системы `.after(UiSystems)`.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct UiSystems;

/// Подключает интерфейс игры. Требует `InputPlugin`, `TextPlugin`; рисует `RenderPlugin`.
#[derive(Debug, Default)]
pub struct UiPlugin;

impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<UiNode>()
            .register_type::<UiPanel>()
            .register_type::<UiButton>()
            .register_type::<UiButtonColors>()
            .register_type::<UiBar>()
            .register_type::<UiScroll>()
            .register_type::<UiTooltip>()
            .register_type::<UiIgnorePointer>()
            .register_type::<UiWorldAnchor>()
            .register_type::<Val>()
            .register_type::<Anchor>()
            .register_type::<Layout>()
            .register_type::<Align>()
            .register_type::<Edges>()
            .init_resource::<UiFocus>()
            .init_resource::<UiHover>()
            .init_resource::<widgets::TooltipEntity>()
            .init_resource::<pointer::PointerState>()
            .init_resource::<layout::LayoutScratch>()
            .add_message::<UiClicked>()
            .add_systems(Stage::PreUpdate, pointer::ui_pointer.in_set(PointerSystems))
            .add_systems(
                Stage::PostUpdate,
                (widgets::apply_button_colors, widgets::show_tooltip)
                    .before(engine_text::TextSystems),
            )
            .add_systems(
                Stage::PostUpdate,
                layout::layout_ui
                    .in_set(UiSystems)
                    .after(engine_text::TextSystems)
                    .after(engine_scene::propagate_transforms),
            );
        // Экраны из файлов — если есть система ресурсов (в тестах вёрстки её может не быть)
        if app
            .world()
            .contains_resource::<engine_assets::AssetServer>()
        {
            app.add_data_asset::<UiScreen>()
                .add_data_asset::<UiStyleSheet>()
                .add_systems(
                    Stage::PostUpdate,
                    screen::spawn_screens.before(engine_text::TextSystems),
                );
        }
    }
}
