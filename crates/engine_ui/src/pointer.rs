//! Ввод интерфейса (`PreUpdate`, набор `PointerSystems`): попадание указателя и касаний по
//! прямоугольникам прошлого кадра, состояние кнопок, нажатия, прокрутка, наведение, фокус.
//!
//! Указатель над элементом, который ловит ввод (панель, кнопка, список, подсказка), →
//! `Input::block_pointer`: игра не видит нажатия, колеса и перетаскивания, начатого над
//! интерфейсом. Касание, начатое на интерфейсе, захватывается (`Input::capture`) — камера его
//! не видит, как касание экранного стика. Палец, сдвинутый в списке дальше порога, листает
//! список и уже не нажимает кнопку.

use engine_core::{Time, Window};
use engine_ecs::prelude::*;
use engine_input::{GamepadButton, Input, Key, MouseButton};
use engine_math::Vec2;

use crate::{
    UiButton, UiClicked, UiFocus, UiHover, UiIgnorePointer, UiInteraction, UiPanel, UiRect,
    UiScroll, UiTooltip,
};

/// Строка колеса мыши в точках прокрутки.
const WHEEL_LINE: f32 = 40.0;
/// Сдвиг пальца (точки), после которого касание в списке — прокрутка, а не нажатие.
const DRAG_THRESHOLD: f32 = 8.0;

/// Касание, начатое на интерфейсе.
#[derive(Debug, Clone, Copy)]
struct TrackedTouch {
    id: u64,
    /// Кнопка под пальцем при начале; `None` — не кнопка или касание стало прокруткой.
    button: Option<Entity>,
    /// Список, в котором начато касание.
    scroll: Option<Entity>,
    start: Vec2,
    last: Vec2,
    dragging: bool,
}

/// Нажатия, которые ждут отпускания.
#[derive(Resource, Default)]
pub(crate) struct PointerState {
    /// Кнопка, на которой нажали мышью (`None` — нажали не на кнопку).
    mouse_press: Option<Entity>,
    touches: Vec<TrackedTouch>,
}

/// Элемент, который ловит указатель: порядок, сущность.
type Solid = (u32, Entity);

pub(crate) type Elements<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static UiRect,
        Has<UiPanel>,
        Option<&'static UiButton>,
        Has<UiScroll>,
        Has<UiTooltip>,
        Has<UiIgnorePointer>,
    ),
>;

/// Кнопка, которую можно нажать: есть, видима, не выключена.
fn active_button(elements: &Elements, entity: Entity) -> bool {
    elements
        .get(entity)
        .is_ok_and(|(_, rect, _, button, ..)| rect.visible && button.is_some_and(|b| !b.disabled))
}

/// Ближайший список с прокруткой: сам элемент или предок.
fn scroll_of(
    entity: Entity,
    parents: &Query<&ChildOf>,
    scrolls: &Query<&mut UiScroll>,
) -> Option<Entity> {
    let mut current = Some(entity);
    while let Some(e) = current {
        if scrolls.contains(e) {
            return Some(e);
        }
        current = parents.get(e).ok().map(ChildOf::parent);
    }
    None
}

#[allow(
    clippy::too_many_arguments,
    clippy::needless_pass_by_value,
    clippy::too_many_lines
)] // система ECS: ввод интерфейса целиком, по шагам
pub(crate) fn ui_pointer(
    mut input: ResMut<Input>,
    window: Res<Window>,
    time: Res<Time>,
    elements: Elements,
    parents: Query<&ChildOf>,
    names: Query<&Name>,
    mut scrolls: Query<&mut UiScroll>,
    mut interactions: Query<(Entity, &mut UiInteraction, &UiButton)>,
    mut state: ResMut<PointerState>,
    mut focus: ResMut<UiFocus>,
    mut hover: ResMut<UiHover>,
    mut clicked: MessageWriter<UiClicked>,
    mut solids: Local<Vec<Solid>>,
    mut started: Local<Vec<(u64, Vec2)>>,
    mut clicks: Local<Vec<Entity>>,
) {
    #[allow(clippy::cast_possible_truncation)]
    let scale = (window.scale_factor as f32).max(0.01);
    // Что ловит указатель: видимые панели, кнопки, списки, подсказки — сверху вниз
    solids.clear();
    for (entity, rect, panel, button, scroll, tooltip, ignore) in &elements {
        if rect.visible
            && !ignore
            && (panel || button.is_some() || scroll || tooltip)
            && rect.size.x > 0.0
            && rect.size.y > 0.0
        {
            solids.push((rect.order, entity));
        }
    }
    solids.sort_unstable_by_key(|&(order, _)| std::cmp::Reverse(order));
    let hit = |point: Vec2| -> Option<Entity> {
        solids.iter().find_map(|&(_, entity)| {
            elements
                .get(entity)
                .is_ok_and(|(_, rect, ..)| rect.contains(point))
                .then_some(entity)
        })
    };
    let inside = |entity: Entity, point: Vec2| {
        elements
            .get(entity)
            .is_ok_and(|(_, rect, ..)| rect.visible && rect.contains(point))
    };
    clicks.clear();

    // Мышь
    let mut hovered_top = None;
    let mut hovered = None;
    if let Some(cursor) = input.cursor()
        && let Some(top) = hit(cursor)
    {
        input.block_pointer();
        hovered_top = Some((top, cursor));
        hovered = active_button(&elements, top).then_some(top);
        if input.button_pressed_raw(MouseButton::Left) {
            state.mouse_press = hovered;
        }
        // Колесо листает ближайший список
        let lines = input.scroll_raw();
        if lines != 0.0
            && let Some(list) = scroll_of(top, &parents, &scrolls)
            && let Ok(mut scroll) = scrolls.get_mut(list)
        {
            scroll.offset -= lines * WHEEL_LINE;
        }
    }
    if input.button_released_raw(MouseButton::Left)
        && let Some(pressed) = state.mouse_press.take()
        && hovered == Some(pressed)
    {
        clicks.push(pressed);
    }

    // Касания: начатое на интерфейсе — его
    started.clear();
    started.extend(input.new_touches());
    for &(id, position) in &*started {
        if let Some(top) = hit(position) {
            input.capture(id);
            state.touches.push(TrackedTouch {
                id,
                button: active_button(&elements, top).then_some(top),
                scroll: scroll_of(top, &parents, &scrolls),
                start: position,
                last: position,
                dragging: false,
            });
        }
    }
    let mut index = 0;
    while index < state.touches.len() {
        let touch = state.touches[index];
        if let Some(position) = input.touch_at(touch.id) {
            let tracked = &mut state.touches[index];
            if !tracked.dragging
                && tracked.scroll.is_some()
                && position.distance(tracked.start) > DRAG_THRESHOLD * scale
            {
                // Палец поехал — это прокрутка, кнопку не нажимаем
                tracked.dragging = true;
                tracked.button = None;
            }
            if tracked.dragging
                && let Some(list) = tracked.scroll
                && let Ok(mut scroll) = scrolls.get_mut(list)
            {
                scroll.offset -= (position.y - tracked.last.y) / scale;
            }
            tracked.last = position;
            if hovered_top.is_none() && !tracked.dragging {
                hovered_top = hit(position).map(|top| (top, position));
            }
            index += 1;
            continue;
        }
        // Палец поднят: нажатие, если он поднят над той же кнопкой
        if let Some(button) = touch.button
            && inside(button, touch.last)
        {
            clicks.push(button);
        }
        state.touches.swap_remove(index);
    }

    // Наведение (для подсказок): сколько указатель стоит над одним элементом
    match hovered_top {
        Some((entity, position)) if hover.entity == Some(entity) => {
            hover.seconds += time.delta_secs();
            hover.position = position;
        }
        Some((entity, position)) => {
            *hover = UiHover {
                entity: Some(entity),
                position,
                seconds: 0.0,
            };
        }
        None => *hover = UiHover::default(),
    }

    keyboard_focus(&input, &solids, &elements, &mut focus, &mut clicks);
    for &entity in &*clicks {
        clicked.write(UiClicked {
            entity,
            name: names.get(entity).ok().map(|name| name.as_str().to_owned()),
        });
    }
    update_interactions(
        &input,
        &state,
        hovered,
        focus.0,
        &elements,
        &mut interactions,
    );
}

/// Фокус: Tab — дальше (Shift+Tab — назад), стрелки — в фокусе, Enter — нажать, Esc — выйти.
/// Стрелки и Enter без фокуса не трогаем: ими может управлять игра.
/// Геймпад (Б-27): крестовина — как Tab (без фокуса — с первой кнопки: мыши у геймпада нет),
/// нижняя кнопка (A) — нажать, правая (B) — выйти.
fn keyboard_focus(
    input: &Input,
    solids: &[Solid],
    elements: &Elements,
    focus: &mut UiFocus,
    clicks: &mut Vec<Entity>,
) {
    let shift = input.key_down(Key::ShiftLeft) || input.key_down(Key::ShiftRight);
    let pad_next =
        input.pad_pressed(GamepadButton::DPadDown) || input.pad_pressed(GamepadButton::DPadRight);
    let pad_back =
        input.pad_pressed(GamepadButton::DPadUp) || input.pad_pressed(GamepadButton::DPadLeft);
    let step = if input.key_pressed(Key::Tab) {
        Some(if shift { -1 } else { 1 })
    } else if pad_next {
        Some(1)
    } else if pad_back {
        Some(-1)
    } else if focus.0.is_some() && (input.key_pressed(Key::Down) || input.key_pressed(Key::Right)) {
        Some(1)
    } else if focus.0.is_some() && (input.key_pressed(Key::Up) || input.key_pressed(Key::Left)) {
        Some(-1)
    } else {
        None
    };
    // Фокус на исчезнувшей, скрытой или выключенной кнопке — снять
    if let Some(current) = focus.0
        && !active_button(elements, current)
    {
        focus.0 = None;
    }
    if let Some(step) = step {
        // Кнопки по порядку рисования — как их видит человек: сверху вниз по дереву
        let mut buttons: Vec<(u32, Entity)> = solids
            .iter()
            .filter(|&&(_, entity)| active_button(elements, entity))
            .copied()
            .collect();
        buttons.sort_unstable_by_key(|&(order, _)| order);
        if !buttons.is_empty() {
            let count = buttons.len();
            let at = focus
                .0
                .and_then(|current| buttons.iter().position(|&(_, e)| e == current));
            let next = match (at, step) {
                (None, 1) => 0,
                (None, _) => count - 1,
                (Some(at), 1) => (at + 1) % count,
                (Some(at), _) => (at + count - 1) % count,
            };
            focus.0 = Some(buttons[next].1);
        }
    }
    if input.key_pressed(Key::Escape) || input.pad_pressed(GamepadButton::East) {
        focus.0 = None;
    }
    if (input.key_pressed(Key::Enter) || input.pad_pressed(GamepadButton::South))
        && let Some(current) = focus.0
    {
        clicks.push(current);
    }
}

/// `UiInteraction` каждой кнопки: выключена, нажата, наведена (или в фокусе), ничего.
fn update_interactions(
    input: &Input,
    state: &PointerState,
    hovered: Option<Entity>,
    focused: Option<Entity>,
    elements: &Elements,
    interactions: &mut Query<(Entity, &mut UiInteraction, &UiButton)>,
) {
    let inside = |entity: Entity, point: Vec2| {
        elements
            .get(entity)
            .is_ok_and(|(_, rect, ..)| rect.visible && rect.contains(point))
    };
    let mouse_down = input.button_down_raw(MouseButton::Left);
    for (entity, mut interaction, button) in interactions.iter_mut() {
        let touch_pressed = state
            .touches
            .iter()
            .any(|touch| touch.button == Some(entity) && inside(entity, touch.last));
        let pressed = touch_pressed
            || (mouse_down && state.mouse_press == Some(entity) && hovered == Some(entity));
        let next = if button.disabled {
            UiInteraction::Disabled
        } else if pressed {
            UiInteraction::Pressed
        } else if hovered == Some(entity) || focused == Some(entity) {
            UiInteraction::Hovered
        } else {
            UiInteraction::None
        };
        if *interaction != next {
            *interaction = next;
        }
    }
}
