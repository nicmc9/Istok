//! Геймпады (Б-27): `gilrs` на desktop и Web (Gamepad API браузера). На телефонах — экранное
//! управление (`TouchStick`), геймпады там не опрашиваются.
//!
//! Кнопки названы по месту, а не по букве: `South` — нижняя (A у Xbox, крест у PlayStation),
//! `East` — правая (B, круг). События `gilrs` переводятся в свои [`GamepadEvent`] — тесты и
//! другие источники (мост, запись ввода) подают их в `Input::apply_gamepad` так же.
//!
//! Игре геймпад виден через действия: `Binding::Pad`, `Binding::Stick`, `Binding::DPad`,
//! `Binding::PadAxis`. Несколько геймпадов — пока как один (игра на одного игрока).

use std::collections::{HashMap, HashSet};

use engine_ecs::prelude::*;

use engine_math::Vec2;

/// Кнопка геймпада — по месту на корпусе.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GamepadButton {
    /// Нижняя правая: A (Xbox), крест (PlayStation) — «да».
    South,
    /// Правая: B, круг — «назад».
    East,
    /// Левая: X, квадрат.
    West,
    /// Верхняя: Y, треугольник.
    North,
    LeftBumper,
    RightBumper,
    /// Курки — ещё и оси (`GamepadAxis::LeftTrigger`): кнопка — нажат больше чем наполовину.
    LeftTrigger,
    RightTrigger,
    Select,
    Start,
    /// Нажатие стика.
    LeftStick,
    RightStick,
    DPadUp,
    DPadDown,
    DPadLeft,
    DPadRight,
}

/// Ось геймпада: стики −1..1 (Y вверх), курки 0..1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GamepadAxis {
    LeftX,
    LeftY,
    RightX,
    RightY,
    LeftTrigger,
    RightTrigger,
}

impl GamepadAxis {
    const ALL: [Self; 6] = [
        Self::LeftX,
        Self::LeftY,
        Self::RightX,
        Self::RightY,
        Self::LeftTrigger,
        Self::RightTrigger,
    ];

    fn index(self) -> usize {
        Self::ALL.iter().position(|a| *a == self).unwrap_or(0)
    }
}

/// Стик целиком.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stick {
    Left,
    Right,
}

/// Событие геймпада. `id` — номер устройства.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GamepadEvent {
    Connected {
        id: u32,
    },
    Disconnected {
        id: u32,
    },
    Button {
        id: u32,
        button: GamepadButton,
        pressed: bool,
    },
    Axis {
        id: u32,
        axis: GamepadAxis,
        value: f32,
    },
}

/// Событие геймпада сообщением: так его подают тесты, мост, запись ввода — `Input` примет
/// его в начале кадра, как события платформы.
#[derive(Message, Debug, Clone, Copy, PartialEq)]
pub struct GamepadInput(pub GamepadEvent);

/// Мёртвая зона стика: меньше — ноль (стики редко стоят ровно в центре).
pub const STICK_DEADZONE: f32 = 0.18;

#[derive(Debug, Default, Clone)]
struct Pad {
    down: HashSet<GamepadButton>,
    axes: [f32; 6],
}

/// Состояние всех геймпадов за кадр.
#[derive(Debug, Default)]
pub(crate) struct Gamepads {
    pads: HashMap<u32, Pad>,
    pressed: HashSet<GamepadButton>,
    released: HashSet<GamepadButton>,
}

impl Gamepads {
    pub(crate) fn begin_frame(&mut self) {
        self.pressed.clear();
        self.released.clear();
    }

    pub(crate) fn apply(&mut self, event: GamepadEvent) {
        match event {
            GamepadEvent::Connected { id } => {
                self.pads.entry(id).or_default();
            }
            GamepadEvent::Disconnected { id } => {
                // Отключили с нажатой кнопкой — кнопка отпущена
                if let Some(pad) = self.pads.remove(&id) {
                    for button in pad.down {
                        if !self.down(button) {
                            self.released.insert(button);
                        }
                    }
                }
            }
            GamepadEvent::Button {
                id,
                button,
                pressed,
            } => {
                let was = self.down(button);
                let pad = self.pads.entry(id).or_default();
                if pressed {
                    pad.down.insert(button);
                } else {
                    pad.down.remove(&button);
                }
                let now = self.down(button);
                if now && !was {
                    self.pressed.insert(button);
                } else if was && !now {
                    self.released.insert(button);
                }
            }
            GamepadEvent::Axis { id, axis, value } => {
                let pad = self.pads.entry(id).or_default();
                pad.axes[axis.index()] = value.clamp(-1.0, 1.0);
            }
        }
    }

    pub(crate) fn down(&self, button: GamepadButton) -> bool {
        self.pads.values().any(|pad| pad.down.contains(&button))
    }

    pub(crate) fn pressed(&self, button: GamepadButton) -> bool {
        self.pressed.contains(&button)
    }

    pub(crate) fn released(&self, button: GamepadButton) -> bool {
        self.released.contains(&button)
    }

    /// Самое отклонённое значение оси среди геймпадов.
    pub(crate) fn axis(&self, axis: GamepadAxis) -> f32 {
        self.pads
            .values()
            .map(|pad| pad.axes[axis.index()])
            .fold(0.0, |best, v| if v.abs() > best.abs() { v } else { best })
    }

    /// Стик с мёртвой зоной: по кругу, дальше пересчёт в 0..1 — без скачка на её краю.
    pub(crate) fn stick(&self, stick: Stick) -> Vec2 {
        let (x, y) = match stick {
            Stick::Left => (GamepadAxis::LeftX, GamepadAxis::LeftY),
            Stick::Right => (GamepadAxis::RightX, GamepadAxis::RightY),
        };
        apply_deadzone(Vec2::new(self.axis(x), self.axis(y)))
    }

    pub(crate) fn count(&self) -> usize {
        self.pads.len()
    }
}

pub(crate) fn apply_deadzone(raw: Vec2) -> Vec2 {
    let length = raw.length();
    if length <= STICK_DEADZONE {
        return Vec2::ZERO;
    }
    let scaled = ((length - STICK_DEADZONE) / (1.0 - STICK_DEADZONE)).min(1.0);
    raw / length * scaled
}

/// Опрос `gilrs`: события устройства → [`GamepadEvent`].
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) mod backend {
    use super::{GamepadAxis, GamepadButton, GamepadEvent};
    use gilrs::{Axis, Button, EventType};

    /// `gilrs` держит устройства ОС — ресурс главного потока.
    pub(crate) struct GilrsBackend(gilrs::Gilrs);

    impl GilrsBackend {
        pub(crate) fn new() -> Option<Self> {
            match gilrs::Gilrs::new() {
                Ok(gilrs) => {
                    let names: Vec<String> = gilrs
                        .gamepads()
                        .map(|(_, pad)| pad.name().to_owned())
                        .collect();
                    tracing::info!("Геймпады: подключено {} {names:?}", names.len());
                    Some(Self(gilrs))
                }
                Err(error) => {
                    tracing::warn!("Геймпады недоступны: {error}");
                    None
                }
            }
        }

        /// Все события с прошлого кадра.
        pub(crate) fn poll(&mut self, mut emit: impl FnMut(GamepadEvent)) {
            while let Some(event) = self.0.next_event() {
                let id = u32::try_from(usize::from(event.id)).unwrap_or(u32::MAX);
                match event.event {
                    EventType::Connected => {
                        let name = self.0.gamepad(event.id).name().to_owned();
                        tracing::info!("Геймпад подключён: {name}");
                        emit(GamepadEvent::Connected { id });
                    }
                    EventType::Disconnected => emit(GamepadEvent::Disconnected { id }),
                    EventType::ButtonPressed(button, _) | EventType::ButtonRepeated(button, _) => {
                        if let Some(button) = map_button(button) {
                            emit(GamepadEvent::Button {
                                id,
                                button,
                                pressed: true,
                            });
                        }
                    }
                    EventType::ButtonReleased(button, _) => {
                        if let Some(button) = map_button(button) {
                            emit(GamepadEvent::Button {
                                id,
                                button,
                                pressed: false,
                            });
                        }
                    }
                    // Аналоговые курки приходят «кнопкой со значением» — это ось
                    EventType::ButtonChanged(button, value, _) => {
                        let axis = match button {
                            Button::LeftTrigger2 => Some(GamepadAxis::LeftTrigger),
                            Button::RightTrigger2 => Some(GamepadAxis::RightTrigger),
                            _ => None,
                        };
                        if let Some(axis) = axis {
                            emit(GamepadEvent::Axis { id, axis, value });
                        }
                    }
                    EventType::AxisChanged(axis, value, _) => {
                        let axis = match axis {
                            Axis::LeftStickX => Some(GamepadAxis::LeftX),
                            Axis::LeftStickY => Some(GamepadAxis::LeftY),
                            Axis::RightStickX => Some(GamepadAxis::RightX),
                            Axis::RightStickY => Some(GamepadAxis::RightY),
                            Axis::LeftZ => Some(GamepadAxis::LeftTrigger),
                            Axis::RightZ => Some(GamepadAxis::RightTrigger),
                            _ => None,
                        };
                        if let Some(axis) = axis {
                            emit(GamepadEvent::Axis { id, axis, value });
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn map_button(button: Button) -> Option<GamepadButton> {
        Some(match button {
            Button::South => GamepadButton::South,
            Button::East => GamepadButton::East,
            Button::West => GamepadButton::West,
            Button::North => GamepadButton::North,
            // В gilrs «Trigger» — бампер (L1), «Trigger2» — курок (L2)
            Button::LeftTrigger => GamepadButton::LeftBumper,
            Button::RightTrigger => GamepadButton::RightBumper,
            Button::LeftTrigger2 => GamepadButton::LeftTrigger,
            Button::RightTrigger2 => GamepadButton::RightTrigger,
            Button::Select => GamepadButton::Select,
            Button::Start => GamepadButton::Start,
            Button::LeftThumb => GamepadButton::LeftStick,
            Button::RightThumb => GamepadButton::RightStick,
            Button::DPadUp => GamepadButton::DPadUp,
            Button::DPadDown => GamepadButton::DPadDown,
            Button::DPadLeft => GamepadButton::DPadLeft,
            Button::DPadRight => GamepadButton::DPadRight,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadzone_is_radial_and_continuous() {
        assert_eq!(apply_deadzone(Vec2::new(0.1, 0.1)), Vec2::ZERO);
        let edge = apply_deadzone(Vec2::new(STICK_DEADZONE + 0.001, 0.0));
        assert!(edge.x > 0.0 && edge.x < 0.01, "без скачка на краю: {edge}");
        let full = apply_deadzone(Vec2::new(0.0, -1.0));
        assert!((full.y + 1.0).abs() < 1e-6);
    }

    #[test]
    fn buttons_merge_across_pads_and_disconnect_releases() {
        let mut pads = Gamepads::default();
        let press = |id, pressed| GamepadEvent::Button {
            id,
            button: GamepadButton::South,
            pressed,
        };
        pads.apply(press(0, true));
        assert!(pads.pressed(GamepadButton::South) && pads.down(GamepadButton::South));
        pads.begin_frame();
        pads.apply(press(1, true)); // второй геймпад — кнопка уже держится
        assert!(!pads.pressed(GamepadButton::South));
        pads.apply(press(0, false));
        assert!(!pads.released(GamepadButton::South), "держит второй");
        pads.apply(GamepadEvent::Disconnected { id: 1 });
        assert!(pads.released(GamepadButton::South) && !pads.down(GamepadButton::South));
        assert_eq!(pads.count(), 1);
    }
}
