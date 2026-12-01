//! Экранное управление (Б-04): виртуальный стик и кнопки для телефонов.
//!
//! Элемент — сущность с [`TouchStick`] или [`TouchButton`]: имя действия, угол экрана,
//! сдвиг от угла безопасной зоны и радиус в точках. Палец, который начал касание внутри
//! элемента, захватывается им до отпускания: стик даёт ось, кнопка — нажатие, в действие с
//! тем же именем ([`crate::Actions`]). Захваченный палец не видят `Input::touches`,
//! `drag_delta` и `pinch_delta` — камера не крутится от пальца на стике.
//!
//! ```ignore
//! commands.spawn(TouchStick::new("move", Corner::BottomLeft, Vec2::new(110.0, 110.0), 70.0));
//! commands.spawn(TouchButton::new("run", Corner::BottomRight, Vec2::new(90.0, 110.0), 42.0, "Бег"));
//! ```
//!
//! Видимость — CVar `input.touch_controls`: `auto` (на Android и iOS, а в браузере — после
//! первого касания), `on`, `off`. Рисует `engine_render` поверх кадра.

use std::borrow::Cow;

use engine_core::{CVar, CVarString, Window};
use engine_ecs::prelude::*;
use engine_math::Vec2;

use crate::{Actions, Input};

pub static INPUT_TOUCH_CONTROLS: CVar<CVarString> = CVar::new(
    "input.touch_controls",
    Cow::Borrowed("auto"),
    "Экранные стик и кнопки: auto (телефоны; в браузере — после касания), on, off",
);

/// Угол экрана, от которого отсчитывается элемент (от угла безопасной зоны).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corner {
    BottomLeft,
    BottomRight,
    TopLeft,
    TopRight,
}

/// Виртуальный стик: ось действия, длина не больше 1, вверх — `+Y`.
#[derive(Component, Debug, Clone)]
#[require(TouchControl)]
pub struct TouchStick {
    pub action: Cow<'static, str>,
    pub corner: Corner,
    /// Центр от угла безопасной зоны, точки (вправо/влево и вверх/вниз — внутрь экрана).
    pub offset: Vec2,
    /// Радиус хода, точки. Касание захватывается в 1.5 радиуса — промахнуться трудно.
    pub radius: f32,
    /// Мёртвая зона: доля радиуса, внутри которой ось — ноль.
    pub dead_zone: f32,
}

impl TouchStick {
    pub fn new(
        action: impl Into<Cow<'static, str>>,
        corner: Corner,
        offset: Vec2,
        radius: f32,
    ) -> Self {
        Self {
            action: action.into(),
            corner,
            offset,
            radius,
            dead_zone: 0.12,
        }
    }
}

/// Экранная кнопка: действие нажато, пока палец на кнопке (или ушёл с неё, не отпустив).
#[derive(Component, Debug, Clone)]
#[require(TouchControl)]
pub struct TouchButton {
    pub action: Cow<'static, str>,
    pub corner: Corner,
    pub offset: Vec2,
    pub radius: f32,
    /// Подпись на кнопке.
    pub label: Cow<'static, str>,
}

impl TouchButton {
    pub fn new(
        action: impl Into<Cow<'static, str>>,
        corner: Corner,
        offset: Vec2,
        radius: f32,
        label: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            action: action.into(),
            corner,
            offset,
            radius,
            label: label.into(),
        }
    }
}

/// Состояние элемента за кадр, пишет система; рисование читает. Физические пиксели окна.
#[derive(Component, Debug, Clone, Copy, Default, PartialEq)]
pub struct TouchControl {
    pub visible: bool,
    pub center: Vec2,
    pub radius: f32,
    /// Захвативший палец.
    pub touch: Option<u64>,
    /// Ось стика (после мёртвой зоны) или `(0, 1)` у нажатой кнопки.
    pub value: Vec2,
    /// Ручка стика относительно центра, пиксели (до мёртвой зоны — следует за пальцем).
    pub knob: Vec2,
}

/// Видны ли экранные элементы.
fn controls_visible(input: &Input) -> bool {
    match INPUT_TOUCH_CONTROLS.get().as_ref() {
        "on" => true,
        "off" => false,
        _ => cfg!(any(target_os = "android", target_os = "ios")) || input.touch_seen,
    }
}

/// Центр элемента в пикселях окна: угол безопасной зоны + сдвиг в точках.
fn center(window: &Window, corner: Corner, offset: Vec2) -> Vec2 {
    #[allow(clippy::cast_possible_truncation)]
    let scale = window.scale_factor.max(0.5) as f32;
    #[allow(clippy::cast_precision_loss)]
    let (w, h) = (window.size.width as f32, window.size.height as f32);
    let safe = window.safe_area;
    #[allow(clippy::cast_precision_loss)]
    let (left, top, right, bottom) = (
        safe.left as f32,
        safe.top as f32,
        w - safe.right as f32,
        h - safe.bottom as f32,
    );
    let o = offset * scale;
    match corner {
        Corner::BottomLeft => Vec2::new(left + o.x, bottom - o.y),
        Corner::BottomRight => Vec2::new(right - o.x, bottom - o.y),
        Corner::TopLeft => Vec2::new(left + o.x, top + o.y),
        Corner::TopRight => Vec2::new(right - o.x, top + o.y),
    }
}

type Sticks<'w, 's> = Query<'w, 's, (&'static TouchStick, &'static mut TouchControl)>;
type Buttons<'w, 's> =
    Query<'w, 's, (&'static TouchButton, &'static mut TouchControl), Without<TouchStick>>;

/// Касания → элементы → действия. `PreUpdate`, после ввода, до действий.
pub(crate) fn update_touch_controls(
    window: Res<Window>,
    mut input: ResMut<Input>,
    mut actions: ResMut<Actions>,
    mut sticks: Sticks,
    mut buttons: Buttons,
) {
    let visible = controls_visible(&input);
    #[allow(clippy::cast_possible_truncation)]
    let scale = window.scale_factor.max(0.5) as f32;
    // Положение и размер; отпущенные пальцы освобождают элемент
    let mut layout = |control: &mut TouchControl, corner, offset, radius: f32| {
        control.visible = visible;
        control.center = center(&window, corner, offset);
        control.radius = radius * scale;
        if let Some(id) = control.touch
            && (!visible || !input.has_touch(id))
        {
            control.touch = None;
            input.release(id);
        }
    };
    for (stick, mut control) in &mut sticks {
        layout(&mut control, stick.corner, stick.offset, stick.radius);
    }
    for (button, mut control) in &mut buttons {
        layout(&mut control, button.corner, button.offset, button.radius);
    }
    if visible {
        // Новые пальцы — элементу, внутри которого начались
        let started: Vec<(u64, Vec2)> = input.new_touches().collect();
        for (id, position) in started {
            let mut free = sticks
                .iter_mut()
                .map(|(_, c)| (c, 1.5))
                .chain(buttons.iter_mut().map(|(_, c)| (c, 1.15)))
                .filter(|(c, reach)| {
                    c.touch.is_none() && position.distance(c.center) <= c.radius * reach
                });
            if let Some((mut control, _)) = free.next() {
                control.touch = Some(id);
                input.capture(id);
            }
        }
    }
    for (stick, mut control) in &mut sticks {
        let position = control.touch.and_then(|id| input.touch_position(id));
        let (knob, value) = position.map_or((Vec2::ZERO, Vec2::ZERO), |p| {
            let radius = control.radius.max(1.0);
            let knob = (p - control.center).clamp_length_max(radius);
            // На экране Y вниз, у оси — вверх
            let axis = Vec2::new(knob.x, -knob.y) / radius;
            let length = axis.length();
            let value = if length <= stick.dead_zone {
                Vec2::ZERO
            } else {
                // После мёртвой зоны ось снова растёт от нуля до 1
                axis * ((length - stick.dead_zone) / (1.0 - stick.dead_zone) / length)
            };
            (knob, value)
        });
        control.knob = knob;
        control.value = value;
        if value != Vec2::ZERO {
            actions.feed_touch(&stick.action, value);
        }
    }
    for (button, mut control) in &mut buttons {
        control.value = if control.touch.is_some() {
            Vec2::Y
        } else {
            Vec2::ZERO
        };
        if control.touch.is_some() {
            actions.feed_touch(&button.action, Vec2::Y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{App, CVarSource, CVars, PlatformInput};
    use engine_platform::{InputEvent, SafeArea, TouchPhase, WindowSize};

    fn app() -> App {
        let mut app = App::new();
        app.add_plugin(crate::InputPlugin);
        app.world_mut()
            .resource_mut::<CVars>()
            .set("input.touch_controls", "on", CVarSource::LaunchArguments)
            .unwrap();
        *app.world_mut().resource_mut::<Window>() = Window {
            size: WindowSize {
                width: 1000,
                height: 500,
            },
            scale_factor: 2.0,
            safe_area: SafeArea {
                left: 40,
                ..SafeArea::default()
            },
            ..Window::default()
        };
        // Стик: центр в (40 + 100·2, 500 − 100·2) = (240, 300) px, радиус 100 px
        app.world_mut().spawn(TouchStick::new(
            "move",
            Corner::BottomLeft,
            Vec2::new(100.0, 100.0),
            50.0,
        ));
        // Кнопка: центр в (1000 − 50·2, 500 − 50·2) = (900, 400), радиус 60 px
        app.world_mut().spawn(TouchButton::new(
            "jump",
            Corner::BottomRight,
            Vec2::new(50.0, 50.0),
            30.0,
            "Прыжок",
        ));
        app
    }

    fn touch(app: &mut App, id: u64, phase: TouchPhase, x: f32, y: f32) {
        app.world_mut()
            .write_message(PlatformInput(InputEvent::Touch { id, phase, x, y }));
    }

    #[test]
    fn stick_and_button_feed_actions_and_hide_their_touches() {
        let mut app = app();
        // Палец на стике и тянет вправо-вверх; второй — на камеру (свободное место)
        touch(&mut app, 1, TouchPhase::Started, 240.0, 300.0);
        touch(&mut app, 2, TouchPhase::Started, 600.0, 200.0);
        app.update();
        touch(&mut app, 1, TouchPhase::Moved, 240.0 + 300.0, 300.0 - 50.0);
        touch(&mut app, 2, TouchPhase::Moved, 620.0, 200.0);
        app.update();
        let actions = app.world().resource::<Actions>();
        let axis = actions.axis("move");
        assert!(
            axis.length() > 0.99 && axis.x > 0.9 && axis.y > 0.0,
            "стик до упора: {axis}"
        );
        let input = app.world().resource::<Input>();
        assert_eq!(input.touch_count(), 1, "палец стика скрыт");
        assert_eq!(
            input.drag_delta(),
            Some(Vec2::new(20.0, 0.0)),
            "камера — второй палец"
        );

        // Кнопка: нажатие, отпускание
        touch(&mut app, 3, TouchPhase::Started, 905.0, 395.0);
        app.update();
        assert!(app.world().resource::<Actions>().pressed("jump"));
        touch(&mut app, 3, TouchPhase::Ended, 905.0, 395.0);
        touch(&mut app, 1, TouchPhase::Ended, 540.0, 250.0);
        app.update();
        let actions = app.world().resource::<Actions>();
        assert!(actions.released("jump"));
        assert_eq!(actions.axis("move"), Vec2::ZERO, "стик отпущен");
    }

    #[test]
    fn dead_zone_and_drag_started_outside() {
        let mut app = app();
        // Чуть сдвинутый палец — в мёртвой зоне
        touch(&mut app, 1, TouchPhase::Started, 240.0, 300.0);
        app.update();
        touch(&mut app, 1, TouchPhase::Moved, 245.0, 300.0);
        app.update();
        assert_eq!(app.world().resource::<Actions>().axis("move"), Vec2::ZERO);
        // Палец, начатый вне стика и заведённый на него, стик не захватывает
        touch(&mut app, 2, TouchPhase::Started, 700.0, 100.0);
        app.update();
        touch(&mut app, 2, TouchPhase::Moved, 250.0, 300.0);
        app.update();
        assert_eq!(app.world().resource::<Input>().touch_count(), 1);
    }
}
