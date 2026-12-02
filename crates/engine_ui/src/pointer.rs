//! Ввод интерфейса (`PreUpdate`, набор `PointerSystems`): попадание указателя и касаний по
//! прямоугольникам прошлого кадра, состояние кнопок, нажатия, фокус клавиатуры.
//!
//! Указатель над панелью или кнопкой → `Input::block_pointer`: игра не видит нажатия, колеса
//! и перетаскивания, начатого над интерфейсом. Касание, начатое на интерфейсе, захватывается
//! (`Input::capture`) — камера его не видит, как касание экранного стика.

use engine_ecs::prelude::*;
use engine_input::{Input, Key, MouseButton};
use engine_math::Vec2;

use crate::{UiButton, UiClicked, UiFocus, UiInteraction, UiPanel, UiRect};

/// Нажатия, которые ждут отпускания.
#[derive(Resource, Default)]
pub(crate) struct PointerState {
    /// Кнопка, на которой нажали мышью (`None` — нажали на панель).
    mouse_press: Option<Entity>,
    /// Касания, начатые на интерфейсе: номер, кнопка под пальцем при начале, где палец сейчас.
    touches: Vec<(u64, Option<Entity>, Vec2)>,
}

/// Элемент, который ловит указатель: порядок, сущность, кнопка ли.
type Solid = (u32, Entity, bool);

#[allow(clippy::too_many_arguments, clippy::needless_pass_by_value)] // система ECS
pub(crate) fn ui_pointer(
    mut input: ResMut<Input>,
    elements: Elements,
    mut interactions: Query<(Entity, &mut UiInteraction)>,
    mut state: ResMut<PointerState>,
    mut focus: ResMut<UiFocus>,
    mut clicked: MessageWriter<UiClicked>,
    mut solids: Local<Vec<Solid>>,
    mut started: Local<Vec<(u64, Vec2)>>,
) {
    // Что ловит указатель: видимые панели и кнопки, сверху вниз
    solids.clear();
    for (entity, rect, panel, button) in &elements {
        if rect.visible && (panel || button) && rect.size.x > 0.0 && rect.size.y > 0.0 {
            solids.push((rect.order, entity, button));
        }
    }
    solids.sort_unstable_by_key(|&(order, ..)| std::cmp::Reverse(order));
    let hit = |point: Vec2| -> Option<(Entity, bool)> {
        solids.iter().find_map(|&(_, entity, button)| {
            elements
                .get(entity)
                .is_ok_and(|(_, rect, ..)| rect.contains(point))
                .then_some((entity, button))
        })
    };
    let inside = |entity: Entity, point: Vec2| {
        elements
            .get(entity)
            .is_ok_and(|(_, rect, ..)| rect.visible && rect.contains(point))
    };

    // Мышь
    let mut hovered = None;
    if let Some(cursor) = input.cursor()
        && let Some((top, button)) = hit(cursor)
    {
        input.block_pointer();
        hovered = button.then_some(top);
        if input.button_pressed_raw(MouseButton::Left) {
            state.mouse_press = hovered;
        }
    }
    if input.button_released_raw(MouseButton::Left)
        && let Some(pressed) = state.mouse_press.take()
        && hovered == Some(pressed)
    {
        clicked.write(UiClicked(pressed));
    }

    // Касания: начатое на интерфейсе — его
    started.clear();
    started.extend(input.new_touches());
    for &(id, position) in &started {
        if let Some((top, button)) = hit(position) {
            input.capture(id);
            state.touches.push((id, button.then_some(top), position));
        }
    }
    let mut index = 0;
    while index < state.touches.len() {
        let (id, button, last) = state.touches[index];
        if let Some(position) = input.touch_at(id) {
            state.touches[index].2 = position;
            index += 1;
            continue;
        }
        // Палец поднят: нажатие, если он поднят над той же кнопкой
        if let Some(button) = button
            && inside(button, last)
        {
            clicked.write(UiClicked(button));
        }
        state.touches.swap_remove(index);
    }

    keyboard_focus(&input, &solids, &elements, &mut focus, &mut clicked);

    // Состояние кнопок
    update_interactions(
        &input,
        &state,
        hovered,
        focus.0,
        &elements,
        &mut interactions,
    );
}

type Elements<'w, 's> = Query<'w, 's, (Entity, &'static UiRect, Has<UiPanel>, Has<UiButton>)>;

/// Фокус: Tab — дальше (Shift+Tab — назад), стрелки — в фокусе, Enter — нажать, Esc — выйти.
/// Стрелки и Enter без фокуса не трогаем: ими может управлять игра.
fn keyboard_focus(
    input: &Input,
    solids: &[Solid],
    elements: &Elements,
    focus: &mut UiFocus,
    clicked: &mut MessageWriter<UiClicked>,
) {
    let shift = input.key_down(Key::ShiftLeft) || input.key_down(Key::ShiftRight);
    let step = if input.key_pressed(Key::Tab) {
        Some(if shift { -1 } else { 1 })
    } else if focus.0.is_some() && (input.key_pressed(Key::Down) || input.key_pressed(Key::Right)) {
        Some(1)
    } else if focus.0.is_some() && (input.key_pressed(Key::Up) || input.key_pressed(Key::Left)) {
        Some(-1)
    } else {
        None
    };
    // Фокус на исчезнувшей или скрытой кнопке — снять
    if let Some(current) = focus.0
        && !elements
            .get(current)
            .is_ok_and(|(_, rect, _, button)| button && rect.visible)
    {
        focus.0 = None;
    }
    if let Some(step) = step {
        // Кнопки по порядку рисования — как их видит человек: сверху вниз по дереву
        let mut buttons: Vec<(u32, Entity)> = Vec::new();
        buttons.extend(
            solids
                .iter()
                .filter(|(_, _, button)| *button)
                .map(|&(order, entity, _)| (order, entity)),
        );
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
    if input.key_pressed(Key::Escape) {
        focus.0 = None;
    }
    if input.key_pressed(Key::Enter)
        && let Some(current) = focus.0
    {
        clicked.write(UiClicked(current));
    }
}

/// `UiInteraction` каждой кнопки: нажата, наведена (или в фокусе), ничего.
fn update_interactions(
    input: &Input,
    state: &PointerState,
    hovered: Option<Entity>,
    focused: Option<Entity>,
    elements: &Elements,
    interactions: &mut Query<(Entity, &mut UiInteraction)>,
) {
    let inside = |entity: Entity, point: Vec2| {
        elements
            .get(entity)
            .is_ok_and(|(_, rect, ..)| rect.visible && rect.contains(point))
    };
    let mouse_down = input.button_down_raw(MouseButton::Left);
    for (entity, mut interaction) in interactions.iter_mut() {
        let touch_pressed = state
            .touches
            .iter()
            .any(|&(_, button, last)| button == Some(entity) && inside(entity, last));
        let pressed = touch_pressed
            || (mouse_down && state.mouse_press == Some(entity) && hovered == Some(entity));
        let next = if pressed {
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
