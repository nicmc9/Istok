//! Многоканальное поле расстояний (MSDF, Б-15) из контура глифа.
//!
//! Обычный SDF (`sdf.rs`) хранит одно расстояние до контура. Между пикселями оно
//! интерполируется, и острый угол буквы на крупном тексте скругляется: внешний угол
//! — это точка, расстояние от которой растёт по окружности. MSDF хранит в R, G, B
//! расстояния до разных рёбер: каждое ребро контура «раскрашено» в два из трёх каналов,
//! соседние рёбра у угла — в разные пары. Шейдер берёт медиану трёх каналов: у угла она
//! повторяет прямые края по обе стороны, и угол остаётся острым при любом увеличении.
//!
//! Алгоритм — Chlumský, «Shape Decomposition for Multi-channel Distance Fields» (2015),
//! упрощённый, как `msdfgen` в режиме simple:
//! 1. контуры из команд пути (`cosmic-text` / `swash`), кривые разбиваются на отрезки;
//! 2. углы — где направление меняется резко; рёбра между углами раскрашиваются циклом
//!    голубой → пурпурный → жёлтый, контур без углов — белый (все каналы), с одним углом —
//!    три цвета по третям;
//! 3. для каждого пикселя и канала — ближайший отрезок своего цвета и псевдорасстояние
//!    до него (на концах ребра — до продолжения ребра по прямой: так края у угла
//!    «продлеваются» и пересекаются точно в вершине);
//! 4. знак и ошибки сверяются с точным SDF той же маски (канал A атласа): пиксели, где
//!    медиана расходится с ним по знаку дальше полупикселя от края, получают точный SDF во
//!    все каналы. Так лечатся перекрывающиеся контуры (переменные шрифты) и редкие
//!    артефакты раскраски.

// Имена a, b, c, d, p, q, t — точки и параметр кривых Безье, как в формулах: так код проще
// сверять со статьёй
#![allow(clippy::many_single_char_names)]

use cosmic_text::Command;
use engine_math::Vec2;

const RED: u8 = 1;
const GREEN: u8 = 2;
const BLUE: u8 = 4;
const WHITE: u8 = RED | GREEN | BLUE;
const CYAN: u8 = GREEN | BLUE;
const MAGENTA: u8 = RED | BLUE;
const YELLOW: u8 = RED | GREEN;
const CHANNELS: [u8; 3] = [RED, GREEN, BLUE];

/// Угол — если направление меняется больше чем на ~3 рад·(синус): как `msdfgen` по умолчанию.
const CORNER_SIN: f32 = 0.141;

/// Отрезок, кривая второго или третьего порядка.
#[derive(Debug, Clone, Copy)]
enum Curve {
    Line(Vec2, Vec2),
    Quad(Vec2, Vec2, Vec2),
    Cubic(Vec2, Vec2, Vec2, Vec2),
}

impl Curve {
    fn point(&self, t: f32) -> Vec2 {
        let u = 1.0 - t;
        match *self {
            Self::Line(a, b) => a.lerp(b, t),
            Self::Quad(a, b, c) => a * (u * u) + b * (2.0 * u * t) + c * (t * t),
            Self::Cubic(a, b, c, d) => {
                a * (u * u * u) + b * (3.0 * u * u * t) + c * (3.0 * u * t * t) + d * (t * t * t)
            }
        }
    }

    /// Направление в начале (`at_end == false`) или в конце. Вырожденная касательная
    /// (контрольная точка совпала с концом) — к следующей точке.
    fn direction(&self, at_end: bool) -> Vec2 {
        let points: &[Vec2] = match self {
            Self::Line(a, b) => &[*a, *b],
            Self::Quad(a, b, c) => &[*a, *b, *c],
            Self::Cubic(a, b, c, d) => &[*a, *b, *c, *d],
        };
        let n = points.len();
        if at_end {
            for i in (0..n - 1).rev() {
                let d = points[n - 1] - points[i];
                if d.length_squared() > 1e-12 {
                    return d.normalize();
                }
            }
        } else {
            for p in &points[1..] {
                let d = *p - points[0];
                if d.length_squared() > 1e-12 {
                    return d.normalize();
                }
            }
        }
        Vec2::ZERO
    }

    /// Длина контрольной ломаной — верхняя оценка длины кривой.
    fn control_length(&self) -> f32 {
        match *self {
            Self::Line(a, b) => a.distance(b),
            Self::Quad(a, b, c) => a.distance(b) + b.distance(c),
            Self::Cubic(a, b, c, d) => a.distance(b) + b.distance(c) + c.distance(d),
        }
    }

    /// Часть кривой между `t0` и `t1` — отрезком (для раскраски коротких контуров хватает
    /// точности разбиения на отрезки).
    fn third(&self, index: u8) -> Vec<Segment> {
        let (t0, t1) = (f32::from(index) / 3.0, f32::from(index + 1) / 3.0);
        flatten_range(self, t0, t1)
    }
}

/// Отрезок для расчёта расстояний. `start_edge` / `end_edge` — конец совпадает с концом
/// ребра: только там расстояние продлевается по прямой (псевдорасстояние).
#[derive(Debug, Clone, Copy)]
struct Segment {
    a: Vec2,
    b: Vec2,
    start_edge: bool,
    end_edge: bool,
    color: u8,
}

/// Кривая на отрезках длиной не больше ~3 пикселей: прогиб дуги радиуса 10 пикселей на такой
/// хорде — 0.1 пикселя.
fn flatten_range(curve: &Curve, t0: f32, t1: f32) -> Vec<Segment> {
    let steps = if let Curve::Line(..) = curve {
        1
    } else {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let n = (curve.control_length() * (t1 - t0) / 3.0).ceil() as usize;
        n.clamp(2, 16)
    };
    #[allow(clippy::cast_precision_loss)]
    (0..steps)
        .map(|i| {
            let (s0, s1) = (i as f32 / steps as f32, (i + 1) as f32 / steps as f32);
            Segment {
                a: curve.point(t0 + (t1 - t0) * s0),
                b: curve.point(t0 + (t1 - t0) * s1),
                start_edge: i == 0,
                end_edge: i + 1 == steps,
                color: WHITE,
            }
        })
        .collect()
}

/// Контуры из команд пути. Координаты — пиксели растеризации, Y вверх.
fn contours(commands: &[Command]) -> Vec<Vec<Curve>> {
    let mut out: Vec<Vec<Curve>> = Vec::new();
    let mut current: Vec<Curve> = Vec::new();
    let (mut start, mut at) = (Vec2::ZERO, Vec2::ZERO);
    let mut close = |current: &mut Vec<Curve>, at: Vec2, start: Vec2| {
        if at.distance_squared(start) > 1e-10 && !current.is_empty() {
            current.push(Curve::Line(at, start));
        }
        if !current.is_empty() {
            out.push(std::mem::take(current));
        }
    };
    for command in commands {
        match *command {
            Command::MoveTo(p) => {
                close(&mut current, at, start);
                start = Vec2::new(p.x, p.y);
                at = start;
            }
            Command::LineTo(p) => {
                let p = Vec2::new(p.x, p.y);
                if p.distance_squared(at) > 1e-10 {
                    current.push(Curve::Line(at, p));
                }
                at = p;
            }
            Command::QuadTo(c, p) => {
                let p = Vec2::new(p.x, p.y);
                current.push(Curve::Quad(at, Vec2::new(c.x, c.y), p));
                at = p;
            }
            Command::CurveTo(c1, c2, p) => {
                let p = Vec2::new(p.x, p.y);
                current.push(Curve::Cubic(
                    at,
                    Vec2::new(c1.x, c1.y),
                    Vec2::new(c2.x, c2.y),
                    p,
                ));
                at = p;
            }
            Command::Close => {
                close(&mut current, at, start);
                at = start;
            }
        }
    }
    close(&mut current, at, start);
    out
}

fn is_corner(a: Vec2, b: Vec2) -> bool {
    a.dot(b) <= 0.0 || a.perp_dot(b).abs() > CORNER_SIN
}

/// Следующий двухканальный цвет, не равный текущему и (если можно) запрещённому.
fn next_color(color: u8, banned: u8) -> u8 {
    let cycle = [CYAN, MAGENTA, YELLOW];
    let at = cycle.iter().position(|&c| c == color).unwrap_or(2);
    let first = cycle[(at + 1) % 3];
    if first == banned {
        cycle[(at + 2) % 3]
    } else {
        first
    }
}

/// Раскраска контура и разбиение на отрезки.
fn color_contour(curves: &[Curve]) -> Vec<Segment> {
    let n = curves.len();
    let corners: Vec<usize> = (0..n)
        .filter(|&i| {
            is_corner(
                curves[(i + n - 1) % n].direction(true),
                curves[i].direction(false),
            )
        })
        .collect();
    let paint = |curve: &Curve, color: u8| -> Vec<Segment> {
        let mut segments = flatten_range(curve, 0.0, 1.0);
        for s in &mut segments {
            s.color = color;
        }
        segments
    };
    match corners.len() {
        0 => curves.iter().flat_map(|c| paint(c, WHITE)).collect(),
        1 => {
            // «Капля»: один угол. Рёбра — три цвета по третям контура, чтобы у угла
            // встретились разные цвета
            let colors = [MAGENTA, WHITE, YELLOW];
            let corner = corners[0];
            if n >= 3 {
                (0..n)
                    .flat_map(|i| {
                        let curve = &curves[(corner + i) % n];
                        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
                        let third = (3.0 + 2.875 * i as f32 / (n - 1) as f32 - 1.4375 + 0.5).floor()
                            as i32
                            - 3;
                        let index = usize::try_from(third + 1).unwrap_or(1).min(2);
                        paint(curve, colors[index])
                    })
                    .collect()
            } else {
                // Одно-два ребра: делим каждое на трети
                let mut parts = Vec::new();
                for i in 0..n {
                    for k in 0..3_u8 {
                        let mut segs = curves[(corner + i) % n].third(k);
                        let index = if n == 1 {
                            usize::from(k)
                        } else {
                            // два ребра: 0 0 1 | 1 2 2
                            [[0, 0, 1], [1, 2, 2]][i][usize::from(k)]
                        };
                        for s in &mut segs {
                            s.color = colors[index];
                        }
                        // Концы третей — не концы ребра
                        if let Some(first) = segs.first_mut() {
                            first.start_edge = k == 0;
                        }
                        if let Some(last) = segs.last_mut() {
                            last.end_edge = k == 2;
                        }
                        parts.extend(segs);
                    }
                }
                parts
            }
        }
        count => {
            // Цвет меняется в каждом углу; последнее ребро не совпадает по цвету с первым
            let start = corners[0];
            let initial = CYAN;
            let mut color = initial;
            let mut spline = 0;
            let mut out = Vec::new();
            for i in 0..n {
                let index = (start + i) % n;
                if spline + 1 < count && corners[spline + 1] == index {
                    spline += 1;
                    let banned = if spline == count - 1 { initial } else { 0 };
                    color = next_color(color, banned);
                }
                out.extend(paint(&curves[index], color));
            }
            out
        }
    }
}

/// Расстояние до отрезка: (со знаком, «наклон» для выбора при равенстве, параметр t).
/// Знак — сторона: слева от направления (Y вверх) — плюс.
fn distance(s: &Segment, p: Vec2) -> (f32, f32, f32) {
    let d = s.b - s.a;
    let len2 = d.length_squared().max(1e-12);
    let t = (p - s.a).dot(d) / len2;
    let q = s.a + d * t.clamp(0.0, 1.0);
    let v = p - q;
    let dist = v.length();
    let side = if d.perp_dot(p - s.a) >= 0.0 {
        1.0
    } else {
        -1.0
    };
    // У общего конца двух отрезков расстояния равны — ближе тот, к которому точка
    // перпендикулярнее
    let slope = if dist > 1e-9 {
        (d / len2.sqrt()).dot(v / dist).abs()
    } else {
        0.0
    };
    (side * dist, slope, t)
}

/// Псевдорасстояние: за концом ребра — расстояние до его продолжения, если оно ближе.
fn pseudo_distance(s: &Segment, p: Vec2, signed: f32, t: f32) -> f32 {
    let d = (s.b - s.a).normalize_or_zero();
    let from = if t < 0.0 && s.start_edge {
        Some(s.a)
    } else if t > 1.0 && s.end_edge {
        Some(s.b)
    } else {
        None
    };
    if let Some(end) = from {
        let along = (p - end).dot(d);
        if (t < 0.0 && along < 0.0) || (t > 1.0 && along > 0.0) {
            let perp = d.perp_dot(p - end);
            if perp.abs() <= signed.abs() {
                return perp;
            }
        }
    }
    signed
}

fn median(a: u8, b: u8, c: u8) -> u8 {
    a.max(b).min(a.min(b).max(c))
}

/// MSDF глифа: RGB на пиксель в сетке `width × height` (уже с полями `spread`), где
/// `sdf` — точный SDF той же сетки (из маски, `sdf.rs`). `origin` — центр левого верхнего
/// пикселя в координатах контура (Y вверх). `None` — у глифа нет контура.
pub(crate) fn build(
    commands: &[Command],
    sdf: &[u8],
    width: usize,
    height: usize,
    origin: Vec2,
    spread: usize,
) -> Option<Vec<[u8; 3]>> {
    let segments: Vec<Segment> = contours(commands)
        .iter()
        .flat_map(|c| color_contour(c))
        .collect();
    if segments.is_empty() {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let scale = 1.0 / (2.0 * spread as f32);
    let mut out = field(&segments, sdf, width, height, origin, scale);
    match_sign(&mut out, sdf);
    correct(&mut out, sdf, width, height, scale);
    Some(out)
}

/// Значения каналов: псевдорасстояние до ближайшего отрезка своего цвета.
fn field(
    segments: &[Segment],
    sdf: &[u8],
    width: usize,
    height: usize,
    origin: Vec2,
    scale: f32,
) -> Vec<[u8; 3]> {
    // Рамки отрезков: дальние пропускаются без расчёта расстояния
    let boxes: Vec<(Vec2, Vec2)> = segments
        .iter()
        .map(|s| (s.a.min(s.b), s.a.max(s.b)))
        .collect();
    let mut out = Vec::with_capacity(width * height);
    // Ближайшие отрезки предыдущего пикселя: с них начинается поиск — соседние пиксели
    // почти всегда ближе всего к тем же рёбрам, и отсечение по рамкам работает сразу
    let mut previous = [0usize; 3];
    for y in 0..height {
        for x in 0..width {
            // Дальше поля (значение насыщено) каналы всё равно насытятся: точный SDF
            let exact = sdf[y * width + x];
            if exact == 0 || exact == 255 {
                out.push([exact; 3]);
                continue;
            }
            #[allow(clippy::cast_precision_loss)]
            let p = origin + Vec2::new(x as f32, -(y as f32));
            // Ближайший отрезок каждого канала: (|расстояние|, наклон, отрезок, расстояние, t)
            let mut best = [(f32::MAX, f32::MAX, 0usize, 0.0, 0.0); 3];
            for ((slot, &i), channel) in best.iter_mut().zip(&previous).zip(CHANNELS) {
                if segments[i].color & channel != 0 {
                    let (signed, slope, t) = distance(&segments[i], p);
                    *slot = (signed.abs(), slope, i, signed, t);
                }
            }
            for (i, s) in segments.iter().enumerate() {
                // Нижняя граница расстояния — до рамки; не ближе худшего из каналов отрезка
                let (lo, hi) = boxes[i];
                let gap = (lo - p).max(p - hi).max(Vec2::ZERO).length_squared();
                let worst = CHANNELS
                    .iter()
                    .zip(&best)
                    .filter(|(c, _)| s.color & **c != 0)
                    .map(|(_, b)| b.0)
                    .fold(0.0, f32::max);
                if gap > worst * worst {
                    continue;
                }
                let (signed, slope, t) = distance(s, p);
                let key = (signed.abs(), slope);
                for (channel, slot) in CHANNELS.iter().zip(&mut best) {
                    if s.color & channel != 0 && (key.0, key.1) < (slot.0, slot.1) {
                        *slot = (key.0, key.1, i, signed, t);
                    }
                }
            }
            previous = best.map(|b| b.2);
            let mut pixel = [0u8; 3];
            for (value, slot) in pixel.iter_mut().zip(&best) {
                let d = if slot.0 >= f32::MAX {
                    -1e3
                } else {
                    pseudo_distance(&segments[slot.2], p, slot.3, slot.4)
                };
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                {
                    *value = ((0.5 + d * scale).clamp(0.0, 1.0) * 255.0).round() as u8;
                }
            }
            out.push(pixel);
        }
    }
    out
}

/// Направление обхода контуров у шрифтов разное (TrueType и CFF): знак берём у точного
/// SDF — по большинству пикселей, далёких от края.
fn match_sign(out: &mut [[u8; 3]], sdf: &[u8]) {
    let (mut agree, mut disagree) = (0usize, 0usize);
    for (pixel, &s) in out.iter().zip(sdf) {
        let m = median(pixel[0], pixel[1], pixel[2]);
        if s.abs_diff(128) > 40 && m.abs_diff(128) > 40 {
            if (m >= 128) == (s >= 128) {
                agree += 1;
            } else {
                disagree += 1;
            }
        }
    }
    if disagree > agree {
        for pixel in out.iter_mut() {
            for v in pixel.iter_mut() {
                *v = 255 - *v;
            }
        }
    }
}

/// Исправление ошибок, точный SDF во все каналы:
/// 1. медиана с другим знаком, чем у точного SDF. В центрах пикселей знак у верного MSDF
///    всегда как у SDF (острота угла — из интерполяции между пикселями, а не из значений).
///    Расходится он у вогнутых углов: ребро, продлённое за вершину, проходит внутри буквы
///    (стык перекладины и ножки у «т», у «4»), и у края изнутри два канала из трёх
///    говорят «снаружи» — при увеличении буква становится полой;
/// 2. «столкновение» с соседом: канал между соседними пикселями меняется больше, чем
///    расстояние может измениться на один пиксель — значит, каналы взяты от разных рёбер
///    (перекрывающиеся контуры, переменные шрифты), и интерполяция между пикселями
///    нарисует ложный край.
fn correct(out: &mut [[u8; 3]], sdf: &[u8], width: usize, height: usize, scale: f32) {
    let mut wrong: Vec<bool> = out
        .iter()
        .zip(sdf)
        .map(|(p, &s)| (median(p[0], p[1], p[2]) >= 128) != (s >= 128))
        .collect();
    let pixel_step = scale * 255.0;
    for (dx, dy, step) in [
        (1, 0, pixel_step),
        (0, 1, pixel_step),
        (1, 1, pixel_step * std::f32::consts::SQRT_2),
    ] {
        // Порог чуть больше шага: расстояние меняется не быстрее, чем на шаг между центрами.
        // +1 — округление значений до байта
        let threshold = step * 1.001 + 1.0;
        for y in 0..height - dy {
            for x in 0..width - dx {
                let (i, j) = (y * width + x, (y + dy) * width + x + dx);
                if clash(out[i], out[j], threshold) {
                    wrong[i] = true;
                }
                if clash(out[j], out[i], threshold) {
                    wrong[j] = true;
                }
            }
        }
    }
    for ((pixel, &s), wrong) in out.iter_mut().zip(sdf).zip(wrong) {
        if wrong {
            *pixel = [s; 3];
        }
    }
}

/// Столкновение каналов у пикселя `a` с соседом `b` (как `detectClash` в `msdfgen`): два
/// канала с наибольшей разницей меняются больше порога, а `a` дальше от края, чем `b` (из
/// пары исправляется дальний — ближний держит форму края).
fn clash(a: [u8; 3], b: [u8; 3], threshold: f32) -> bool {
    let mut pairs = [0, 1, 2].map(|c| (f32::from(a[c]), f32::from(b[c])));
    pairs.sort_by(|p, q| (q.1 - q.0).abs().total_cmp(&(p.1 - p.0).abs()));
    let [_, second, third] = pairs;
    let flat = b[0] == b[1] && b[1] == b[2];
    (second.1 - second.0).abs() >= threshold
        && !flat
        && (third.0 - 127.5).abs() >= (third.1 - 127.5).abs()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(size: f32) -> Vec<Command> {
        vec![
            Command::MoveTo((0.0, 0.0).into()),
            Command::LineTo((size, 0.0).into()),
            Command::LineTo((size, size).into()),
            Command::LineTo((0.0, size).into()),
            Command::Close,
        ]
    }

    /// Точный SDF квадрата на той же сетке — для сверки знака.
    fn square_sdf(size: f32, w: usize, h: usize, origin: Vec2, spread: usize) -> Vec<u8> {
        #[allow(clippy::cast_precision_loss)]
        let scale = 1.0 / (2.0 * spread as f32);
        let mut out = Vec::new();
        for y in 0..h {
            for x in 0..w {
                #[allow(clippy::cast_precision_loss)]
                let p = origin + Vec2::new(x as f32, -(y as f32));
                let inside = p.x > 0.0 && p.x < size && p.y > 0.0 && p.y < size;
                let dx = (-p.x).max(p.x - size).max(0.0);
                let dy = (-p.y).max(p.y - size).max(0.0);
                let outside = dx.hypot(dy);
                let inner = p.x.min(size - p.x).min(p.y).min(size - p.y);
                let d = if inside { inner } else { -outside };
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                out.push(((0.5 + d * scale).clamp(0.0, 1.0) * 255.0).round() as u8);
            }
        }
        out
    }

    /// Билинейная выборка канала в точке контура.
    fn sample(values: &[f32], w: usize, origin: Vec2, p: Vec2) -> f32 {
        let fx = p.x - origin.x;
        let fy = origin.y - p.y;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (x0, y0) = (fx.floor() as usize, fy.floor() as usize);
        #[allow(clippy::cast_precision_loss)]
        let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
        let at = |x: usize, y: usize| values[y * w + x];
        let top = at(x0, y0) * (1.0 - tx) + at(x0 + 1, y0) * tx;
        let bottom = at(x0, y0 + 1) * (1.0 - tx) + at(x0 + 1, y0 + 1) * tx;
        top * (1.0 - ty) + bottom * ty
    }

    #[test]
    fn square_corners_get_different_colors() {
        let curves = &contours(&square(10.0))[0];
        assert_eq!(curves.len(), 4);
        let segments = color_contour(curves);
        for pair in segments.windows(2) {
            assert_ne!(pair[0].color, pair[1].color, "у каждого угла цвет меняется");
            assert_eq!(
                (pair[0].color & pair[1].color).count_ones(),
                1,
                "соседние цвета делят ровно один канал"
            );
        }
        assert_ne!(
            segments[0].color, segments[3].color,
            "и на стыке последнего с первым"
        );
    }

    #[test]
    fn circle_without_corners_is_white() {
        // Окружность из четырёх кубических дуг: углов нет
        let k = 0.552;
        let commands = vec![
            Command::MoveTo((1.0, 0.0).into()),
            Command::CurveTo((1.0, k).into(), (k, 1.0).into(), (0.0, 1.0).into()),
            Command::CurveTo((-k, 1.0).into(), (-1.0, k).into(), (-1.0, 0.0).into()),
            Command::CurveTo((-1.0, -k).into(), (-k, -1.0).into(), (0.0, -1.0).into()),
            Command::CurveTo((k, -1.0).into(), (1.0, -k).into(), (1.0, 0.0).into()),
            Command::Close,
        ];
        let curves = &contours(&commands)[0];
        assert!(color_contour(curves).iter().all(|s| s.color == WHITE));
    }

    #[test]
    fn corner_stays_sharp_unlike_sdf() {
        let (size, spread) = (10.0, 4);
        let (w, h) = (18, 18);
        let origin = Vec2::new(-3.5, 13.5);
        let sdf = square_sdf(size, w, h, origin, spread);
        let msdf = build(&square(size), &sdf, w, h, origin, spread).unwrap();
        // Как в шейдере: каждый канал интерполируется, медиана — после
        let channel =
            |c: usize| -> Vec<f32> { msdf.iter().map(|p| f32::from(p[c]) / 255.0).collect() };
        let (r, g, b) = (channel(0), channel(1), channel(2));
        let at = |p: Vec2| {
            let (r, g, b) = (
                sample(&r, w, origin, p),
                sample(&g, w, origin, p),
                sample(&b, w, origin, p),
            );
            r.max(g).min(r.min(g).max(b))
        };
        let plain: Vec<f32> = sdf.iter().map(|&v| f32::from(v) / 255.0).collect();
        // В самой вершине угла медиана — на контуре, а интерполированный SDF — уже снаружи:
        // угол у SDF скруглён
        let corner = Vec2::new(size, size);
        let m = at(corner);
        let s = sample(&plain, w, origin, corner);
        assert!((m - 0.5).abs() < 0.02, "MSDF: угол на контуре, {m}");
        assert!(s < 0.47, "SDF: угол скруглён, {s}");
        // Середина стороны и центр — как у SDF
        let middle = at(Vec2::new(5.0, size));
        assert!((middle - 0.5).abs() < 0.02, "середина стороны: {middle}");
        assert!(at(Vec2::new(5.0, 5.0)) > 0.9);
    }

    #[test]
    fn reversed_winding_is_fixed_by_sdf() {
        // Тот же квадрат, обход в другую сторону (как у CFF): знак выравнивается по SDF
        let mut reversed = vec![Command::MoveTo((0.0, 0.0).into())];
        for p in [(0.0, 10.0), (10.0, 10.0), (10.0, 0.0)] {
            reversed.push(Command::LineTo((p.0, p.1).into()));
        }
        reversed.push(Command::Close);
        let (w, h, spread) = (18, 18, 4);
        let origin = Vec2::new(-3.5, 13.5);
        let sdf = square_sdf(10.0, w, h, origin, spread);
        let msdf = build(&reversed, &sdf, w, h, origin, spread).unwrap();
        let center = msdf[(13 - 5) * w + (5 + 3)];
        assert!(
            median(center[0], center[1], center[2]) > 200,
            "центр внутри: {center:?}"
        );
    }

    #[test]
    fn empty_outline_has_no_field() {
        assert!(build(&[], &[0; 4], 2, 2, Vec2::ZERO, 2).is_none());
    }
}
