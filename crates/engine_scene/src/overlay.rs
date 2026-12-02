//! Наложения на поверхность (ИГ-06): клетки, пути, многоугольники на земле.
//!
//! Фигуры лежат в плоскости XZ сущности (её `Y` — «вверх») и проецируются на то, что уже
//! нарисовано, вдоль её `Y` на `±thickness` — как декаль: ложатся на любой рельеф. Крутые
//! поверхности (ноги стоящих на клетке) не красятся. Все фигуры кадра рисуются одним вызовом.
//!
//! ```ignore
//! let mut overlay = SurfaceOverlay::default();
//! overlay.shapes.push(OverlayShape::cell(Vec2::new(2.0, 3.0), 1.0, OverlayStyle::fill([0.2, 0.6, 1.0, 0.4])));
//! overlay.shapes.push(OverlayShape::path(vec![a, b, c], 0.3, OverlayStyle::fill(YELLOW)));
//! commands.spawn((overlay, Transform::default()));
//! ```
//!
//! Подсветка каждый кадр — правка `shapes` на месте (`clear` + `push` не выделяет память,
//! ёмкость остаётся); буферы рендера тоже не пересоздаются, пока фигур не стало больше.

use engine_ecs::prelude::*;
use engine_math::Vec2;

use crate::Transform;

/// Набор фигур в плоскости XZ сущности.
#[derive(Component, Debug, Clone, Reflect)]
#[reflect(Component, Default)]
#[require(Transform)]
pub struct SurfaceOverlay {
    pub shapes: Vec<OverlayShape>,
    /// Насколько выше и ниже плоскости сущности фигура ещё ложится на поверхность, метры.
    /// Больше — ловит холмы, но и красит дальше по высоте.
    pub thickness: f32,
}

impl Default for SurfaceOverlay {
    fn default() -> Self {
        Self {
            shapes: Vec::new(),
            thickness: 1.0,
        }
    }
}

/// Вид клетки.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Reflect)]
pub enum CellKind {
    #[default]
    Square,
    /// Правильный шестиугольник «плоской стороной вверх» по Z (вершины на оси X).
    Hex,
}

#[derive(Debug, Clone, PartialEq, Reflect)]
pub enum OverlayShape {
    /// Клетка: `size` — расстояние между противоположными сторонами, `rotation` — радианы
    /// вокруг Y.
    Cell {
        kind: CellKind,
        center: Vec2,
        size: f32,
        rotation: f32,
        style: OverlayStyle,
    },
    /// Ломаная шириной `width`: изломы — острым углом (срез по биссектрисе, без двойного
    /// наложения), концы — прямые.
    Path {
        points: Vec<Vec2>,
        width: f32,
        style: OverlayStyle,
    },
    /// Простой многоугольник (без самопересечений), любой обход.
    Polygon {
        points: Vec<Vec2>,
        style: OverlayStyle,
    },
}

impl OverlayShape {
    /// Квадратная клетка.
    pub fn cell(center: Vec2, size: f32, style: OverlayStyle) -> Self {
        Self::Cell {
            kind: CellKind::Square,
            center,
            size,
            rotation: 0.0,
            style,
        }
    }

    /// Шестиугольная клетка.
    pub fn hex(center: Vec2, size: f32, style: OverlayStyle) -> Self {
        Self::Cell {
            kind: CellKind::Hex,
            center,
            size,
            rotation: 0.0,
            style,
        }
    }

    pub fn path(points: Vec<Vec2>, width: f32, style: OverlayStyle) -> Self {
        Self::Path {
            points,
            width,
            style,
        }
    }

    pub fn polygon(points: Vec<Vec2>, style: OverlayStyle) -> Self {
        Self::Polygon { points, style }
    }

    pub fn style(&self) -> &OverlayStyle {
        match self {
            Self::Cell { style, .. } | Self::Path { style, .. } | Self::Polygon { style, .. } => {
                style
            }
        }
    }
}

/// Цвета фигуры: линейные, альфа — непрозрачность. Рамка — внутри фигуры по краю.
#[derive(Debug, Clone, Copy, PartialEq, Reflect)]
#[reflect(Default)]
pub struct OverlayStyle {
    pub fill: [f32; 4],
    pub border: [f32; 4],
    /// Ширина рамки, метры; 0 — без рамки.
    pub border_width: f32,
    /// Пульсация непрозрачности, раз в секунду; 0 — ровно.
    pub pulse: f32,
}

impl Default for OverlayStyle {
    fn default() -> Self {
        Self {
            fill: [1.0, 1.0, 1.0, 0.35],
            border: [1.0, 1.0, 1.0, 0.9],
            border_width: 0.0,
            pulse: 0.0,
        }
    }
}

impl OverlayStyle {
    /// Только заливка.
    pub fn fill(color: [f32; 4]) -> Self {
        Self {
            fill: color,
            ..Self::default()
        }
    }

    /// Заливка и рамка.
    #[must_use]
    pub fn with_border(mut self, color: [f32; 4], width: f32) -> Self {
        self.border = color;
        self.border_width = width;
        self
    }

    #[must_use]
    pub fn with_pulse(mut self, per_second: f32) -> Self {
        self.pulse = per_second;
        self
    }
}
