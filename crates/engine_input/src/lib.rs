//! Состояние ввода за кадр. Системы читают `Res<Input>`.
//!
//! ```ignore
//! fn camera(input: Res<Input>) {
//!     if input.button_down(MouseButton::Left) { let delta = input.cursor_delta(); }
//!     if input.key_pressed(Key::Space) { /* нажата в этом кадре */ }
//! }
//! ```
//!
//! - Действия ([`Actions`], Б-04): игра читает «идти», «прыжок», а не клавиши; у действия
//!   любые источники — клавиши, мышь, ось из четырёх клавиш, экранные стик и кнопки.
//! - Экранное управление на телефонах ([`TouchStick`], [`TouchButton`]).
//! - Геймпады (Б-27, [`gamepad`]): `gilrs` на desktop и Web; в действиях — `Binding::Pad`,
//!   `Binding::Stick`, `Binding::DPad`, `Binding::PadAxis`; интерфейс — крестовина и A/B.
//! - Захват указателя (ИГ-09а): интерфейс игры в наборе [`PointerSystems`] объявляет, что
//!   указатель над ним (`block_pointer`), — тогда игра не видит нажатий, колеса и перетаскивания,
//!   начатых над интерфейсом, как экранный стик прячет своё касание. Сам интерфейс читает ввод
//!   до захвата: `*_raw`.

mod actions;
pub mod gamepad;
mod touch;

use std::collections::{HashMap, HashSet};

use engine_core::{App, PlatformInput, Plugin, Stage};
use engine_ecs::prelude::*;
use engine_math::Vec2;

use engine_platform::InputEvent;
pub use engine_platform::{Key, MouseButton, TouchPhase};

pub use actions::{ActionState, Actions, Binding};
pub use gamepad::{GamepadAxis, GamepadButton, GamepadEvent, GamepadInput, Stick};
pub use touch::{Corner, INPUT_TOUCH_CONTROLS, TouchButton, TouchControl, TouchStick};

#[derive(Debug, Default)]
pub struct InputPlugin;

/// Набор систем ввода (`PreUpdate`): состояние ввода, экранные элементы, действия. Игра
/// читает `Input` и `Actions` после него — в `Update` и `FixedUpdate` это так и есть.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct InputSystems;

/// Место для интерфейса внутри [`InputSystems`]: после чтения событий и экранного управления,
/// до действий. Здесь интерфейс захватывает указатель и касания — действия и игра их уже
/// не увидят.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct PointerSystems;

impl Plugin for InputPlugin {
    fn build(&self, app: &mut App) {
        // Геймпады — ресурс главного потока: gilrs держит устройства ОС
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if let Some(backend) = gamepad::backend::GilrsBackend::new() {
            app.world_mut().insert_non_send(backend);
        }
        app.register_cvar(&INPUT_TOUCH_CONTROLS)
            .add_message::<GamepadInput>()
            .init_resource::<Input>()
            .init_resource::<Actions>()
            .add_systems(
                Stage::PreUpdate,
                (update_input, poll_gamepads, touch::update_touch_controls)
                    .chain()
                    .in_set(InputSystems)
                    .before(PointerSystems),
            )
            .add_systems(
                Stage::PreUpdate,
                actions::update_actions
                    .in_set(InputSystems)
                    .after(PointerSystems),
            );
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Touch {
    pub position: Vec2,
    pub previous: Vec2,
}

// Флаги — независимые да/нет состояния кадра; перечисление сочетаний читалось бы хуже
#[allow(clippy::struct_excessive_bools)]
#[derive(Resource, Debug, Default)]
pub struct Input {
    keys_down: HashSet<Key>,
    keys_pressed: HashSet<Key>,
    keys_released: HashSet<Key>,
    buttons_down: HashSet<MouseButton>,
    buttons_pressed: HashSet<MouseButton>,
    buttons_released: HashSet<MouseButton>,
    cursor: Option<Vec2>,
    cursor_delta: Vec2,
    scroll: f32,
    trackpad_scroll: Vec2,
    trackpad_pinch: f32,
    touches: HashMap<u64, Touch>,
    /// Касания, начатые в этом кадре.
    started: HashSet<u64>,
    /// Начаты и отпущены в этом кадре (быстрый тап): уйдут в начале следующего.
    ending: HashSet<u64>,
    /// Захвачены экранными элементами: их не видят `touches`, `drag_delta`, `pinch_delta`.
    captured: HashSet<u64>,
    /// Касание уже было — устройство сенсорное (для `input.touch_controls=auto` в браузере).
    touch_seen: bool,
    /// Указатель над интерфейсом в этом кадре (`block_pointer`).
    pointer_blocked: bool,
    /// Нажатие началось над интерфейсом: указатель его, пока все кнопки не отпущены.
    pointer_captured: bool,
    /// Клавиатура у интерфейса в этом кадре (фокус в поле ввода, консоль): действия её не видят.
    keyboard_blocked: bool,
    gamepads: gamepad::Gamepads,
}

impl Input {
    /// Клавиша удерживается.
    pub fn key_down(&self, key: Key) -> bool {
        self.keys_down.contains(&key)
    }
    /// Клавиша нажата в этом кадре.
    pub fn key_pressed(&self, key: Key) -> bool {
        self.keys_pressed.contains(&key)
    }
    pub fn key_released(&self, key: Key) -> bool {
        self.keys_released.contains(&key)
    }
    /// Кнопка мыши удерживается. Нажатие, начатое над интерфейсом, игра не видит.
    pub fn button_down(&self, button: MouseButton) -> bool {
        !self.pointer_captured && self.buttons_down.contains(&button)
    }
    /// Кнопка мыши нажата в этом кадре (не над интерфейсом).
    pub fn button_pressed(&self, button: MouseButton) -> bool {
        !self.pointer_captured && !self.pointer_blocked && self.buttons_pressed.contains(&button)
    }
    /// Положение курсора в физических пикселях окна. Видно и над интерфейсом: игре бывает
    /// нужно знать, где курсор (подсказка, прицел).
    pub fn cursor(&self) -> Option<Vec2> {
        self.cursor
    }
    /// Сдвиг курсора за кадр. Пока указатель захвачен интерфейсом (перетаскивание ползунка) —
    /// ноль: камера не крутится.
    pub fn cursor_delta(&self) -> Vec2 {
        if self.pointer_captured {
            Vec2::ZERO
        } else {
            self.cursor_delta
        }
    }
    /// Колесо мыши за кадр (строки; от себя — положительная). Над интерфейсом — ноль.
    pub fn scroll(&self) -> f32 {
        if self.pointer_free() {
            self.scroll
        } else {
            0.0
        }
    }
    /// Прокрутка двумя пальцами по тачпаду за кадр (пиксели). Над интерфейсом — ноль.
    pub fn trackpad_scroll(&self) -> Vec2 {
        if self.pointer_free() {
            self.trackpad_scroll
        } else {
            Vec2::ZERO
        }
    }
    /// Щипок на тачпаде за кадр (изменение масштаба; раздвинуть пальцы — положительное).
    /// Над интерфейсом — ноль.
    pub fn trackpad_pinch(&self) -> f32 {
        if self.pointer_free() {
            self.trackpad_pinch
        } else {
            0.0
        }
    }

    /// Указатель не занят интерфейсом: не над ним и не держится нажатием, начатым на нём.
    pub fn pointer_free(&self) -> bool {
        !self.pointer_blocked && !self.pointer_captured
    }

    /// Интерфейс: указатель над ним в этом кадре. Нажатие этого кадра захватывает указатель
    /// до отпускания всех кнопок. Вызывать в [`PointerSystems`].
    pub fn block_pointer(&mut self) {
        self.pointer_blocked = true;
        if !self.buttons_pressed.is_empty() {
            self.pointer_captured = true;
        }
    }

    /// Интерфейс: клавиатура его в этом кадре (поле ввода в фокусе). Действия (`Actions`) не
    /// видят клавиш; сами `key_*` видят — интерфейсу и тексту они нужны. Вызывать в
    /// [`PointerSystems`].
    pub fn block_keyboard(&mut self) {
        self.keyboard_blocked = true;
    }

    /// Клавиатура не занята интерфейсом.
    pub fn keyboard_free(&self) -> bool {
        !self.keyboard_blocked
    }

    /// Событие геймпада (их подаёт опрос `gilrs`; тесты и мост — так же).
    pub fn apply_gamepad(&mut self, event: GamepadEvent) {
        self.gamepads.apply(event);
    }

    /// Кнопка геймпада удерживается (на любом из подключённых).
    pub fn pad_down(&self, button: GamepadButton) -> bool {
        self.gamepads.down(button)
    }

    /// Кнопка геймпада нажата в этом кадре.
    pub fn pad_pressed(&self, button: GamepadButton) -> bool {
        self.gamepads.pressed(button)
    }

    pub fn pad_released(&self, button: GamepadButton) -> bool {
        self.gamepads.released(button)
    }

    /// Ось геймпада без мёртвой зоны: стики −1..1 (Y вверх), курки 0..1.
    pub fn pad_axis(&self, axis: GamepadAxis) -> f32 {
        self.gamepads.axis(axis)
    }

    /// Стик с мёртвой зоной ([`gamepad::STICK_DEADZONE`]).
    pub fn stick(&self, stick: Stick) -> Vec2 {
        self.gamepads.stick(stick)
    }

    /// Сколько геймпадов подключено.
    pub fn gamepad_count(&self) -> usize {
        self.gamepads.count()
    }

    /// Кнопка удерживается — без учёта интерфейса (для самого интерфейса).
    pub fn button_down_raw(&self, button: MouseButton) -> bool {
        self.buttons_down.contains(&button)
    }
    /// Кнопка нажата в этом кадре — без учёта интерфейса.
    pub fn button_pressed_raw(&self, button: MouseButton) -> bool {
        self.buttons_pressed.contains(&button)
    }
    /// Кнопка отпущена в этом кадре — без учёта интерфейса.
    pub fn button_released_raw(&self, button: MouseButton) -> bool {
        self.buttons_released.contains(&button)
    }
    /// Колесо за кадр — без учёта интерфейса.
    pub fn scroll_raw(&self) -> f32 {
        self.scroll
    }
    /// Касания, кроме захваченных экранными элементами.
    pub fn touches(&self) -> impl Iterator<Item = &Touch> {
        self.touches
            .iter()
            .filter(|(id, _)| !self.captured.contains(id))
            .map(|(_, touch)| touch)
    }
    pub fn touch_count(&self) -> usize {
        self.touches().count()
    }

    /// Перетаскивание одним пальцем: сдвиг за кадр.
    pub fn drag_delta(&self) -> Option<Vec2> {
        let mut touches = self.touches();
        match (touches.next(), touches.next()) {
            (Some(touch), None) => Some(touch.position - touch.previous),
            _ => None,
        }
    }

    /// «Щипок» двумя пальцами: изменение расстояния между ними за кадр (пиксели).
    pub fn pinch_delta(&self) -> Option<f32> {
        let mut touches = self.touches();
        let (Some(a), Some(b), None) = (touches.next(), touches.next(), touches.next()) else {
            return None;
        };
        Some(a.position.distance(b.position) - a.previous.distance(b.previous))
    }

    pub(crate) fn has_touch(&self, id: u64) -> bool {
        self.touches.contains_key(&id)
    }

    pub(crate) fn touch_position(&self, id: u64) -> Option<Vec2> {
        self.touches.get(&id).map(|t| t.position)
    }

    /// Касание с номером `id` ещё на экране.
    pub fn touch_active(&self, id: u64) -> bool {
        self.has_touch(id)
    }

    /// Где касание `id` (физические пиксели).
    pub fn touch_at(&self, id: u64) -> Option<Vec2> {
        self.touch_position(id)
    }

    /// Начатые в этом кадре и не захваченные: (номер, положение). Для экранного управления
    /// и интерфейса — кто первый захватил, того и касание.
    pub fn new_touches(&self) -> impl Iterator<Item = (u64, Vec2)> + '_ {
        self.started
            .iter()
            .filter(|id| !self.captured.contains(id))
            .filter_map(|&id| self.touch_position(id).map(|p| (id, p)))
    }

    /// Захватить касание: `touches`, `drag_delta`, `pinch_delta` его больше не видят.
    pub fn capture(&mut self, id: u64) {
        self.captured.insert(id);
    }

    /// Касание `id` на экране и не захвачено интерфейсом или экранным управлением.
    pub fn touch_free(&self, id: u64) -> bool {
        self.has_touch(id) && !self.captured.contains(&id)
    }

    /// Вернуть касание игре.
    pub fn release(&mut self, id: u64) {
        self.captured.remove(&id);
    }

    fn begin_frame(&mut self) {
        for id in self.ending.drain() {
            self.touches.remove(&id);
        }
        self.started.clear();
        self.keys_pressed.clear();
        self.keys_released.clear();
        self.buttons_pressed.clear();
        self.buttons_released.clear();
        self.pointer_blocked = false;
        self.keyboard_blocked = false;
        self.gamepads.begin_frame();
        // Захват держится, пока нажата хоть одна кнопка
        if self.buttons_down.is_empty() {
            self.pointer_captured = false;
        }
        self.cursor_delta = Vec2::ZERO;
        self.scroll = 0.0;
        self.trackpad_scroll = Vec2::ZERO;
        self.trackpad_pinch = 0.0;
        for touch in self.touches.values_mut() {
            touch.previous = touch.position;
        }
    }

    fn apply(&mut self, event: InputEvent) {
        match event {
            InputEvent::Key { key, pressed: true } => {
                if self.keys_down.insert(key) {
                    self.keys_pressed.insert(key);
                }
            }
            InputEvent::Key {
                key,
                pressed: false,
            } => {
                self.keys_down.remove(&key);
                self.keys_released.insert(key);
            }
            InputEvent::MouseButton {
                button,
                pressed: true,
            } => {
                if self.buttons_down.insert(button) {
                    self.buttons_pressed.insert(button);
                }
            }
            InputEvent::MouseButton {
                button,
                pressed: false,
            } => {
                self.buttons_down.remove(&button);
                self.buttons_released.insert(button);
            }
            InputEvent::CursorMoved { x, y } => {
                let position = Vec2::new(x, y);
                if let Some(previous) = self.cursor {
                    self.cursor_delta += position - previous;
                }
                self.cursor = Some(position);
            }
            InputEvent::MouseWheel { lines } => self.scroll += lines,
            InputEvent::TrackpadScroll { x, y } => self.trackpad_scroll += Vec2::new(x, y),
            InputEvent::TrackpadPinch { delta } => self.trackpad_pinch += delta,
            InputEvent::Char(_) => {} // текст читают текстовые поля (UI)
            InputEvent::Touch { id, phase, x, y } => {
                let position = Vec2::new(x, y);
                match phase {
                    TouchPhase::Started => {
                        self.touch_seen = true;
                        self.started.insert(id);
                        self.touches.insert(
                            id,
                            Touch {
                                position,
                                previous: position,
                            },
                        );
                    }
                    TouchPhase::Moved => {
                        if let Some(touch) = self.touches.get_mut(&id) {
                            touch.position = position;
                        }
                    }
                    // Быстрый тап — начало и конец в одном кадре: касание доживает до конца
                    // кадра, иначе интерфейс и выбор его не увидят (ИГ-16, нашлось на эмуляторе)
                    TouchPhase::Ended if self.started.contains(&id) => {
                        if let Some(touch) = self.touches.get_mut(&id) {
                            touch.position = position;
                        }
                        self.ending.insert(id);
                    }
                    TouchPhase::Ended | TouchPhase::Cancelled => {
                        self.touches.remove(&id);
                        self.started.remove(&id);
                    }
                }
            }
        }
    }
}

/// События геймпадов с прошлого кадра — в `Input` (после `begin_frame`).
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn poll_gamepads(
    mut input: ResMut<Input>,
    backend: Option<NonSendMut<gamepad::backend::GilrsBackend>>,
) {
    if let Some(mut backend) = backend {
        backend.poll(|event| input.apply_gamepad(event));
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn poll_gamepads() {}

fn update_input(
    mut input: ResMut<Input>,
    mut events: MessageReader<PlatformInput>,
    mut pads: MessageReader<GamepadInput>,
) {
    input.begin_frame();
    for PlatformInput(event) in events.read() {
        input.apply(*event);
    }
    for GamepadInput(event) in pads.read() {
        input.apply_gamepad(*event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Тап короче кадра: в этом кадре — новое касание, в следующем — уже отпущено.
    #[test]
    fn tap_within_one_frame_is_seen() {
        let mut input = Input::default();
        input.begin_frame();
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            input.apply(InputEvent::Touch {
                id: 7,
                phase,
                x: 5.0,
                y: 6.0,
            });
        }
        assert_eq!(
            input.new_touches().collect::<Vec<_>>(),
            [(7, Vec2::new(5.0, 6.0))]
        );
        assert!(input.touch_active(7));
        input.begin_frame();
        assert!(!input.touch_active(7), "в следующем кадре — отпущено");
        // Отменённое — не тап
        input.apply(InputEvent::Touch {
            id: 8,
            phase: TouchPhase::Started,
            x: 0.0,
            y: 0.0,
        });
        input.apply(InputEvent::Touch {
            id: 8,
            phase: TouchPhase::Cancelled,
            x: 0.0,
            y: 0.0,
        });
        assert_eq!(input.new_touches().count(), 0);
    }

    #[test]
    fn pressed_only_in_first_frame_and_pinch() {
        let mut input = Input::default();
        input.apply(InputEvent::Key {
            key: Key::W,
            pressed: true,
        });
        assert!(input.key_pressed(Key::W) && input.key_down(Key::W));
        input.begin_frame();
        assert!(!input.key_pressed(Key::W) && input.key_down(Key::W));

        input.apply(InputEvent::Touch {
            id: 1,
            phase: TouchPhase::Started,
            x: 0.0,
            y: 0.0,
        });
        input.apply(InputEvent::Touch {
            id: 2,
            phase: TouchPhase::Started,
            x: 100.0,
            y: 0.0,
        });
        input.begin_frame();
        input.apply(InputEvent::Touch {
            id: 2,
            phase: TouchPhase::Moved,
            x: 150.0,
            y: 0.0,
        });
        assert_eq!(input.pinch_delta(), Some(50.0));
    }

    fn press(input: &mut Input, pressed: bool) {
        input.apply(InputEvent::MouseButton {
            button: MouseButton::Left,
            pressed,
        });
    }

    #[test]
    fn pointer_over_ui_is_hidden_from_game_until_release() {
        let mut input = Input::default();
        input.apply(InputEvent::CursorMoved { x: 10.0, y: 10.0 });
        press(&mut input, true);
        input.apply(InputEvent::MouseWheel { lines: 2.0 });
        // Интерфейс сказал: указатель над ним
        input.block_pointer();
        assert!(input.button_pressed_raw(MouseButton::Left));
        assert!(!input.button_pressed(MouseButton::Left) && !input.button_down(MouseButton::Left));
        assert_eq!(input.scroll(), 0.0);
        assert_eq!(input.scroll_raw(), 2.0);

        // Следующий кадр: курсор ушёл с интерфейса, кнопка ещё нажата — тащим ползунок
        input.begin_frame();
        input.apply(InputEvent::CursorMoved { x: 50.0, y: 10.0 });
        assert!(
            !input.button_down(MouseButton::Left),
            "захват держится до отпускания"
        );
        assert_eq!(input.cursor_delta(), Vec2::ZERO);

        press(&mut input, false);
        assert!(input.button_released_raw(MouseButton::Left));
        input.begin_frame();
        input.apply(InputEvent::CursorMoved { x: 60.0, y: 10.0 });
        assert!(input.pointer_free());
        assert_eq!(input.cursor_delta(), Vec2::new(10.0, 0.0));
    }

    #[test]
    fn drag_started_in_game_is_not_stolen() {
        let mut input = Input::default();
        input.apply(InputEvent::CursorMoved { x: 10.0, y: 10.0 });
        press(&mut input, true);
        assert!(input.button_pressed(MouseButton::Left));
        // Камеру крутят и заводят курсор на панель: кнопка уже держалась — не захват
        input.begin_frame();
        input.apply(InputEvent::CursorMoved { x: 30.0, y: 10.0 });
        input.block_pointer();
        assert!(input.button_down(MouseButton::Left));
        assert_eq!(input.cursor_delta(), Vec2::new(20.0, 0.0));
    }
}
