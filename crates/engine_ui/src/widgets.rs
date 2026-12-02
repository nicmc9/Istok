//! Элементы поверх ядра (ИГ-09б): цвета кнопки по состоянию, полоса значения, список с
//! прокруткой, подсказка при наведении, элемент над точкой мира.

use engine_core::Window;
use engine_ecs::prelude::*;
use engine_math::{Vec2, Vec3};
use engine_scene::Visibility;
use engine_text::{Text, TextAlign};
use serde::Deserialize;

use crate::{Anchor, Edges, UiInteraction, UiNode, UiPanel};

/// Цвета панели кнопки по состоянию (sRGB). Система сама красит `UiPanel` той же сущности.
#[derive(Component, Debug, Clone, Copy, PartialEq, Reflect, Deserialize)]
#[reflect(Component, Default)]
pub struct UiButtonColors {
    pub normal: [f32; 4],
    pub hovered: [f32; 4],
    pub pressed: [f32; 4],
    pub disabled: [f32; 4],
}

impl Default for UiButtonColors {
    fn default() -> Self {
        Self {
            normal: [0.22, 0.32, 0.55, 1.0],
            hovered: [0.30, 0.43, 0.72, 1.0],
            pressed: [0.15, 0.22, 0.38, 1.0],
            disabled: [0.25, 0.25, 0.27, 0.8],
        }
    }
}

impl UiButtonColors {
    pub fn get(&self, interaction: UiInteraction) -> [f32; 4] {
        match interaction {
            UiInteraction::None => self.normal,
            UiInteraction::Hovered => self.hovered,
            UiInteraction::Pressed => self.pressed,
            UiInteraction::Disabled => self.disabled,
        }
    }
}

/// Полоса значения: фон — `UiPanel` элемента, поверх — заливка на долю `value` внутри
/// отступов. Здоровье, опыт, загрузка.
#[derive(Component, Debug, Clone, Copy, PartialEq, Reflect)]
#[reflect(Component, Default)]
pub struct UiBar {
    /// 0–1.
    pub value: f32,
    /// Цвет заливки, sRGB.
    pub fill: [f32; 4],
    /// Снизу вверх, а не слева направо.
    pub vertical: bool,
}

impl Default for UiBar {
    fn default() -> Self {
        Self {
            value: 1.0,
            fill: [0.35, 0.8, 0.35, 1.0],
            vertical: false,
        }
    }
}

/// Список с прокруткой: столбец детей сдвигается на `offset` точек и обрезается по рамке.
/// Колесо над списком и палец, сдвинутый дальше порога, листают его. `content` — высота
/// содержимого, её ставит вёрстка; `offset` она же держит в пределах.
#[derive(Component, Debug, Clone, Copy, PartialEq, Default, Reflect)]
#[reflect(Component, Default)]
pub struct UiScroll {
    pub offset: f32,
    pub content: f32,
}

/// Подсказка: появляется у указателя, если он задержался над элементом (или палец держит его).
#[derive(Component, Debug, Clone, PartialEq, Default, Reflect)]
#[reflect(Component, Default)]
pub struct UiTooltip(pub String);

/// Элемент не ловит указатель (сквозь него — в элемент ниже или в игру). Подсказка такая.
#[derive(Component, Debug, Clone, Copy, Default, Reflect)]
#[reflect(Component, Default)]
pub struct UiIgnorePointer;

/// Корень, привязанный к точке мира: над сущностью `target` со сдвигом `offset` (метры, в мире).
/// Какой точкой элемент встаёт на неё — его `anchor` (`Bottom` — низ посередине, над головой).
/// Цель за камерой или исчезла — элемент скрыт. Полоса здоровья над юнитом, метки.
#[derive(Component, Debug, Clone, Copy, PartialEq, Reflect)]
#[reflect(Component)]
pub struct UiWorldAnchor {
    pub target: Entity,
    pub offset: Vec3,
}

/// Над чем стоит указатель и сколько: для подсказок и игры («под курсором кнопка атаки»).
#[derive(Resource, Debug, Clone, Copy, Default, PartialEq)]
pub struct UiHover {
    /// Верхний элемент под указателем.
    pub entity: Option<Entity>,
    /// Где указатель, физические пиксели.
    pub position: Vec2,
    /// Сколько секунд указатель над этим элементом.
    pub seconds: f32,
}

/// Через сколько секунд наведения появляется подсказка.
pub const TOOLTIP_DELAY: f32 = 0.35;

type ChangedButtons = Or<(Changed<UiInteraction>, Changed<UiButtonColors>)>;

/// Цвет панели кнопки по её состоянию.
pub(crate) fn apply_button_colors(
    mut buttons: Query<(&UiInteraction, &UiButtonColors, &mut UiPanel), ChangedButtons>,
) {
    for (interaction, colors, mut panel) in &mut buttons {
        let color = colors.get(*interaction);
        // Точное сравнение намеренно: тот же цвет не пишем — панель не считается изменённой
        #[allow(clippy::float_cmp)]
        if panel.color != color {
            panel.color = color;
        }
    }
}

/// Сущность подсказки: одна на всё приложение, создаётся при первой нужде.
#[derive(Resource, Debug, Default)]
pub(crate) struct TooltipEntity(Option<Entity>);

/// Показать подсказку у указателя, если он задержался над элементом с [`UiTooltip`].
#[allow(clippy::needless_pass_by_value)] // система ECS
pub(crate) fn show_tooltip(
    mut commands: Commands,
    hover: Res<UiHover>,
    window: Res<Window>,
    strings: Option<Res<engine_text::Strings>>,
    tooltips: Query<&UiTooltip>,
    mut entity: ResMut<TooltipEntity>,
    mut shown: Query<(&mut UiNode, &mut Text, &mut Visibility)>,
) {
    let wanted = hover
        .entity
        .filter(|_| hover.seconds >= TOOLTIP_DELAY)
        .and_then(|e| tooltips.get(e).ok());
    let Some(tooltip_entity) = entity.0 else {
        if wanted.is_some() {
            let id = commands
                .spawn((
                    UiNode {
                        padding: Edges::xy(10.0, 6.0),
                        layer: i32::MAX,
                        ..UiNode::default()
                    },
                    UiPanel::color([0.04, 0.04, 0.05, 0.92]),
                    UiIgnorePointer,
                    Text {
                        align: TextAlign::Left,
                        ..Text::ui("", 14.0)
                    },
                    Visibility(false),
                    Name::new("Подсказка"),
                ))
                .id();
            entity.0 = Some(id);
        }
        return;
    };
    let Ok((mut node, mut text, mut visibility)) = shown.get_mut(tooltip_entity) else {
        entity.0 = None; // подсказку удалили — создадим заново
        return;
    };
    let Some(tooltip) = wanted else {
        if visibility.0 {
            visibility.0 = false;
        }
        return;
    };
    // «@ключ» — строка на языке игры (ИГ-10)
    let content = strings
        .as_deref()
        .map_or(std::borrow::Cow::Borrowed(tooltip.0.as_str()), |s| {
            s.resolve(&tooltip.0)
        });
    if text.content != content {
        text.content = content.into_owned();
    }
    // Справа снизу от указателя; у правого края — слева, чтобы не уйти за экран
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let (scale, zone_min, width) = (
        (window.scale_factor as f32).max(0.01),
        Vec2::new(window.safe_area.left as f32, window.safe_area.top as f32),
        window.size.width as f32,
    );
    let point = (hover.position - zone_min) / scale;
    let right_side = hover.position.x < width * 0.6;
    let anchor = if right_side {
        Anchor::TopLeft
    } else {
        Anchor::TopRight
    };
    let offset = if right_side {
        point + Vec2::new(16.0, 18.0)
    } else {
        // Якорь справа: сдвиг от правого края зоны
        Vec2::new(
            point.x - (width - zone_min.x) / scale - 12.0,
            point.y + 18.0,
        )
    };
    if node.anchor != anchor || node.offset != offset {
        node.anchor = anchor;
        node.offset = offset;
    }
    if !visibility.0 {
        visibility.0 = true;
    }
}
