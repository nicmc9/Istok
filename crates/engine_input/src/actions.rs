//! Действия ввода (Б-04): игра читает «идти», «бежать», «прыжок», а не клавиши.
//!
//! ```ignore
//! fn setup(mut actions: ResMut<Actions>) {
//!     actions
//!         .bind("move", Binding::wasd())
//!         .bind("move", Binding::arrows())
//!         .bind("run", Key::ShiftLeft)
//!         .bind("jump", Key::Space);
//! }
//! fn play(actions: Res<Actions>) {
//!     let wish = actions.axis("move");      // Vec2, длина не больше 1, Y — вперёд
//!     if actions.pressed("jump") { /* … */ }
//! }
//! ```
//!
//! Экранные стик и кнопки (`TouchStick`, `TouchButton`) питают действие с тем же именем —
//! отдельной привязки не нужно. Геймпады — Б-27.

use std::borrow::Cow;
use std::collections::HashMap;

use engine_ecs::prelude::*;
use engine_math::Vec2;
use engine_platform::{Key, MouseButton};

use crate::Input;
use crate::gamepad::{GamepadAxis, GamepadButton, Stick};

/// Источник действия.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binding {
    Key(Key),
    Mouse(MouseButton),
    /// Ось из четырёх клавиш: влево, вправо, назад, вперёд.
    Keys {
        left: Key,
        right: Key,
        down: Key,
        up: Key,
    },
    /// Кнопка геймпада.
    Pad(GamepadButton),
    /// Стик геймпада — ось с мёртвой зоной.
    Stick(Stick),
    /// Крестовина — ось из четырёх кнопок.
    DPad,
    /// Ось геймпада (курок 0..1) — по Y, как кнопка с силой.
    PadAxis(GamepadAxis),
}

impl Binding {
    /// W A S D.
    pub const fn wasd() -> Self {
        Self::Keys {
            left: Key::A,
            right: Key::D,
            down: Key::S,
            up: Key::W,
        }
    }

    /// Стрелки.
    pub const fn arrows() -> Self {
        Self::Keys {
            left: Key::Left,
            right: Key::Right,
            down: Key::Down,
            up: Key::Up,
        }
    }

    /// Значение источника: ось (кнопка — `(0, 1)` при нажатии).
    fn value(self, input: &Input) -> Vec2 {
        let held = |down: bool| if down { 1.0 } else { 0.0 };
        match self {
            Self::Key(key) => Vec2::new(0.0, held(input.key_down(key))),
            Self::Mouse(button) => Vec2::new(0.0, held(input.button_down(button))),
            Self::Keys {
                left,
                right,
                down,
                up,
            } => Vec2::new(
                held(input.key_down(right)) - held(input.key_down(left)),
                held(input.key_down(up)) - held(input.key_down(down)),
            ),
            Self::Pad(button) => Vec2::new(0.0, held(input.pad_down(button))),
            Self::Stick(stick) => input.stick(stick),
            Self::DPad => Vec2::new(
                held(input.pad_down(GamepadButton::DPadRight))
                    - held(input.pad_down(GamepadButton::DPadLeft)),
                held(input.pad_down(GamepadButton::DPadUp))
                    - held(input.pad_down(GamepadButton::DPadDown)),
            ),
            // Курок нажат чуть-чуть — ещё не действие
            Self::PadAxis(axis) => {
                let value = input.pad_axis(axis);
                Vec2::new(0.0, if value.abs() > 0.1 { value } else { 0.0 })
            }
        }
    }
}

impl From<Key> for Binding {
    fn from(key: Key) -> Self {
        Self::Key(key)
    }
}

impl From<GamepadButton> for Binding {
    fn from(button: GamepadButton) -> Self {
        Self::Pad(button)
    }
}

impl From<MouseButton> for Binding {
    fn from(button: MouseButton) -> Self {
        Self::Mouse(button)
    }
}

/// Состояние действия в кадре.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ActionState {
    /// Ось: сумма источников, длина не больше 1. У кнопки — `(0, 1)`, пока держат.
    pub axis: Vec2,
    pub down: bool,
    /// Нажато в этом кадре.
    pub pressed: bool,
    /// Отпущено в этом кадре.
    pub released: bool,
}

/// Привязки и состояние действий (ресурс). Обновляется в `PreUpdate`, после ввода и экранных
/// элементов управления.
#[derive(Resource, Debug, Default)]
pub struct Actions {
    bindings: HashMap<Cow<'static, str>, Vec<Binding>>,
    states: HashMap<Cow<'static, str>, ActionState>,
    /// Значения экранных элементов за кадр: имя действия → ось. Имена остаются между кадрами
    /// (обнуляются значения) — строка имени выделяется один раз.
    touch: HashMap<Cow<'static, str>, Vec2>,
}

impl Actions {
    /// Добавить источник действию. Источников у действия может быть сколько угодно.
    pub fn bind(
        &mut self,
        action: impl Into<Cow<'static, str>>,
        binding: impl Into<Binding>,
    ) -> &mut Self {
        self.bindings
            .entry(action.into())
            .or_default()
            .push(binding.into());
        self
    }

    /// У действия есть источники (клавиши, мышь).
    pub fn is_bound(&self, action: &str) -> bool {
        self.bindings.get(action).is_some_and(|b| !b.is_empty())
    }

    /// Убрать все источники действия (кроме экранных элементов).
    pub fn unbind(&mut self, action: &str) {
        self.bindings.remove(action);
    }

    pub fn state(&self, action: &str) -> ActionState {
        self.states.get(action).copied().unwrap_or_default()
    }

    pub fn axis(&self, action: &str) -> Vec2 {
        self.state(action).axis
    }

    pub fn down(&self, action: &str) -> bool {
        self.state(action).down
    }

    pub fn pressed(&self, action: &str) -> bool {
        self.state(action).pressed
    }

    pub fn released(&self, action: &str) -> bool {
        self.state(action).released
    }

    /// Значение экранного элемента за кадр — пишет система экранного управления.
    pub(crate) fn feed_touch(&mut self, action: &str, value: Vec2) {
        if let Some(sum) = self.touch.get_mut(action) {
            *sum += value;
        } else {
            self.touch.insert(Cow::Owned(action.to_owned()), value);
        }
    }

    /// Новое состояние всех действий: привязки и экранные элементы.
    pub(crate) fn update(&mut self, input: &Input) {
        let mut names: Vec<Cow<'static, str>> = self.bindings.keys().cloned().collect();
        names.extend(self.touch.keys().cloned());
        names.extend(self.states.keys().cloned());
        names.sort_unstable();
        names.dedup();
        for name in names {
            let mut axis = self.touch.get(&name).copied().unwrap_or_default();
            for binding in self.bindings.get(&name).into_iter().flatten() {
                // Клавиатура у интерфейса (печатают в консоли) — клавиши не действуют
                let keyboard = matches!(binding, Binding::Key(_) | Binding::Keys { .. });
                if keyboard && !input.keyboard_free() {
                    continue;
                }
                axis += binding.value(input);
            }
            let axis = axis.clamp_length_max(1.0);
            let down = axis != Vec2::ZERO;
            let was = self.states.get(&name).is_some_and(|s| s.down);
            self.states.insert(
                name,
                ActionState {
                    axis,
                    down,
                    pressed: down && !was,
                    released: was && !down,
                },
            );
        }
        for value in self.touch.values_mut() {
            *value = Vec2::ZERO;
        }
    }
}

pub(crate) fn update_actions(mut actions: ResMut<Actions>, input: Res<Input>) {
    actions.update(&input);
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_platform::InputEvent;

    fn press(input: &mut Input, key: Key, pressed: bool) {
        input.apply(InputEvent::Key { key, pressed });
    }

    /// Б-27: стик, крестовина и кнопка геймпада — те же действия, что клавиши; клавиатура
    /// у интерфейса геймпад не глушит.
    #[test]
    fn gamepad_drives_actions() {
        use crate::gamepad::{GamepadAxis, GamepadButton, GamepadEvent, Stick};
        let (mut input, mut actions) = (Input::default(), Actions::default());
        actions
            .bind("move", Binding::wasd())
            .bind("move", Binding::Stick(Stick::Left))
            .bind("move", Binding::DPad)
            .bind("run", GamepadButton::RightBumper);
        input.apply_gamepad(GamepadEvent::Axis {
            id: 0,
            axis: GamepadAxis::LeftY,
            value: 1.0,
        });
        input.apply_gamepad(GamepadEvent::Button {
            id: 0,
            button: GamepadButton::RightBumper,
            pressed: true,
        });
        input.block_keyboard();
        actions.update(&input);
        assert!((actions.axis("move").y - 1.0).abs() < 1e-5);
        assert!(actions.pressed("run"));
        // Стик в мёртвой зоне — стоим; крестовина — идём
        input.apply_gamepad(GamepadEvent::Axis {
            id: 0,
            axis: GamepadAxis::LeftY,
            value: 0.05,
        });
        actions.update(&input);
        assert_eq!(actions.axis("move"), Vec2::ZERO);
        input.apply_gamepad(GamepadEvent::Button {
            id: 0,
            button: GamepadButton::DPadLeft,
            pressed: true,
        });
        actions.update(&input);
        assert!((actions.axis("move").x + 1.0).abs() < 1e-5);
    }

    #[test]
    fn keys_make_axis_and_button() {
        let (mut input, mut actions) = (Input::default(), Actions::default());
        actions
            .bind("move", Binding::wasd())
            .bind("move", Binding::arrows())
            .bind("jump", Key::Space);
        press(&mut input, Key::W, true);
        press(&mut input, Key::D, true);
        press(&mut input, Key::Space, true);
        actions.update(&input);
        let axis = actions.axis("move");
        assert!(
            (axis.length() - 1.0).abs() < 1e-5,
            "диагональ не длиннее 1: {axis}"
        );
        assert!(axis.x > 0.0 && axis.y > 0.0);
        assert!(actions.pressed("jump") && actions.down("jump"));
        // Следующий кадр: держат — уже не «нажато»
        actions.update(&input);
        assert!(!actions.pressed("jump") && actions.down("jump"));
        press(&mut input, Key::Space, false);
        actions.update(&input);
        assert!(actions.released("jump") && !actions.down("jump"));
        // Противоположные клавиши гасят друг друга; стрелка — тот же «move»
        press(&mut input, Key::S, true);
        press(&mut input, Key::Left, true);
        actions.update(&input);
        assert_eq!(actions.axis("move"), Vec2::ZERO);
    }

    #[test]
    fn touch_feeds_action_by_name() {
        let (input, mut actions) = (Input::default(), Actions::default());
        actions.feed_touch("move", Vec2::new(0.0, 0.5));
        actions.update(&input);
        assert_eq!(actions.axis("move"), Vec2::new(0.0, 0.5));
        assert!(actions.pressed("move"));
        // Палец убрали — действие отпущено
        actions.update(&input);
        assert!(actions.released("move"));
        assert_eq!(actions.axis("unknown"), Vec2::ZERO);
    }
}
