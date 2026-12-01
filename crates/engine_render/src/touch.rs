//! Рисование экранного управления (Б-04): стик и кнопки из `engine_input` — поверх кадра
//! слоем egui. Своего игрового интерфейса пока нет (L-11); когда появится, элементы
//! переедут в него, логика (`engine_input`) не изменится.

use engine_ecs::prelude::*;
use engine_input::{TouchButton, TouchControl, TouchStick};

use crate::ui::Ui;

type Controls<'w, 's> = Query<
    'w,
    's,
    (
        &'static TouchControl,
        Option<&'static TouchStick>,
        Option<&'static TouchButton>,
    ),
>;

/// Стадия `Update`, внутри прохода egui.
pub(crate) fn draw_touch_controls(ui: Res<Ui>, controls: Controls) {
    let ctx = ui.ctx();
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("touch_controls"),
    ));
    let ppp = ctx.pixels_per_point();
    let point = |v: engine_math::Vec2| egui::pos2(v.x / ppp, v.y / ppp);
    // Тёмная заливка и светлая обводка: видно и на светлом полу, и на тёмном небе
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let white = |alpha: f32| egui::Color32::from_white_alpha((alpha * 255.0) as u8);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let black = |alpha: f32| egui::Color32::from_black_alpha((alpha * 255.0) as u8);
    for (control, stick, button) in &controls {
        if !control.visible {
            continue;
        }
        let center = point(control.center);
        let radius = control.radius / ppp;
        let held = control.touch.is_some();
        if stick.is_some() {
            painter.circle(
                center,
                radius,
                black(if held { 0.28 } else { 0.18 }),
                egui::Stroke::new(2.0, white(0.6)),
            );
            painter.circle(
                point(control.center + control.knob),
                radius * 0.42,
                white(if held { 0.75 } else { 0.5 }),
                egui::Stroke::new(1.5, black(0.35)),
            );
        } else if let Some(button) = button {
            painter.circle(
                center,
                radius,
                if held { white(0.45) } else { black(0.22) },
                egui::Stroke::new(2.0, white(0.6)),
            );
            painter.text(
                center,
                egui::Align2::CENTER_CENTER,
                button.label.as_ref(),
                egui::FontId::proportional((radius * 0.42).clamp(10.0, 22.0)),
                white(0.9),
            );
        }
    }
}
