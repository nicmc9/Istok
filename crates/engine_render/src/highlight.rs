//! Подсветка экземпляра (ИГ-07): тинт, свечение и вспышка с затуханием — без нового
//! материала. Значения идут атрибутами экземпляра, поэтому подсвеченный орк рисуется в том же
//! вызове, что и вся толпа; работает со скиннингом (оба пути) и в любом стиле поверхности.
//!
//! ```ignore
//! commands.entity(orc).insert(Highlight::tint([1.0, 0.8, 0.2], 0.35));
//! highlight.flash([1.0, 0.2, 0.1], 4.0, 0.3); // «получил удар»
//! ```
//!
//! Ставится на сущность меша или предка (корень модели — вся модель), как `Outline`.

use engine_core::Time;
use engine_ecs::prelude::*;

use crate::scene::HighlightFrame;
use crate::style::srgb_to_linear;

#[derive(Component, Debug, Clone, Copy, PartialEq, Reflect)]
#[reflect(Component, Default)]
pub struct Highlight {
    /// sRGB; `a` — сила 0..1: насколько цвет поверхности тянется к этому.
    pub tint: [f32; 4],
    /// sRGB; `a` — яркость свечения (больше 1 — ярче; с bloom светится ореолом).
    pub glow: [f32; 4],
    /// Вспышка: sRGB, `a` — яркость в начале. Гаснет за `flash_duration` секунд.
    pub flash: [f32; 4],
    pub flash_duration: f32,
    /// Сколько ещё вспышке, секунды. Уменьшается само.
    pub flash_left: f32,
}

impl Default for Highlight {
    fn default() -> Self {
        Self {
            tint: [1.0, 1.0, 1.0, 0.0],
            glow: [1.0, 1.0, 1.0, 0.0],
            flash: [1.0, 1.0, 1.0, 0.0],
            flash_duration: 0.0,
            flash_left: 0.0,
        }
    }
}

impl Highlight {
    /// Только тинт.
    pub fn tint(color: [f32; 3], strength: f32) -> Self {
        Self {
            tint: [color[0], color[1], color[2], strength],
            ..Self::default()
        }
    }

    /// Только свечение.
    pub fn glow(color: [f32; 3], brightness: f32) -> Self {
        Self {
            glow: [color[0], color[1], color[2], brightness],
            ..Self::default()
        }
    }

    /// Начать вспышку заново: яркость `brightness`, гаснет за `seconds`.
    pub fn flash(&mut self, color: [f32; 3], brightness: f32, seconds: f32) {
        self.flash = [color[0], color[1], color[2], brightness];
        self.flash_duration = seconds.max(1e-3);
        self.flash_left = self.flash_duration;
    }

    /// В линейные цвета кадра. Вспышка гаснет квадратично: резкий удар, мягкий хвост.
    pub(crate) fn frame(&self) -> HighlightFrame {
        let linear = |c: [f32; 4]| {
            [
                srgb_to_linear(c[0]),
                srgb_to_linear(c[1]),
                srgb_to_linear(c[2]),
            ]
        };
        let tint = linear(self.tint);
        let glow = linear(self.glow);
        let flash = linear(self.flash);
        let k = if self.flash_duration > 0.0 {
            (self.flash_left / self.flash_duration).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let flash_brightness = self.flash[3] * k * k;
        let mut out = [0.0; 4];
        for i in 0..3 {
            out[i] = glow[i] * self.glow[3].max(0.0) + flash[i] * flash_brightness.max(0.0);
        }
        HighlightFrame {
            tint: [tint[0], tint[1], tint[2], self.tint[3].clamp(0.0, 1.0)],
            glow: out,
        }
    }
}

/// Вспышки гаснут по времени кадра. Пишет только в идущие вспышки — остальные не помечаются
/// изменёнными.
pub(crate) fn fade_flashes(time: Res<Time>, mut highlights: Query<&mut Highlight>) {
    let dt = time.delta_secs();
    for mut highlight in &mut highlights {
        if highlight.flash_left > 0.0 {
            highlight.flash_left = (highlight.flash_left - dt).max(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flash_fades_quadratically_and_adds_to_glow() {
        let mut highlight = Highlight::glow([1.0, 1.0, 1.0], 0.5);
        highlight.flash([1.0, 0.0, 0.0], 4.0, 1.0);
        let start = highlight.frame();
        assert!((start.glow[0] - 4.5).abs() < 1e-5, "{:?}", start.glow);
        assert!((start.glow[1] - 0.5).abs() < 1e-5);
        highlight.flash_left = 0.5;
        let half = highlight.frame();
        assert!(
            (half.glow[0] - 1.5).abs() < 1e-5,
            "четверть яркости: {:?}",
            half.glow
        );
        highlight.flash_left = 0.0;
        assert!((highlight.frame().glow[0] - 0.5).abs() < 1e-5);
        // По умолчанию — ничего: сила тинта 0, свечения нет
        let none = Highlight::default().frame();
        assert!(none.tint[3] <= 0.0 && none.glow.iter().all(|g| *g <= 0.0));
    }
}
