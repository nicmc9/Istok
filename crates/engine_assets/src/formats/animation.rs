//! Анимационный клип (АН-03): набор дорожек на общей шкале времени.
//!
//! - кость — позиция, поворот или масштаб кости скелета (из glTF);
//! - свойство — поле компонента через рефлексию (`PointLight.intensity`);
//! - кадр спрайта — прямоугольник UV атласа;
//! - события — именованные метки во времени.
//!
//! Ключи у всех дорожек одного вида — [`Keys`]. Проигрывает клип `AnimationPlayer`
//! из `engine_scene`.

use engine_ecs::prelude::{TypePath, bevy_reflect};
use engine_math::{Quat, Vec2, Vec3, Vec4};

use crate::Asset;

/// Как значения меняются между ключами.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interpolation {
    /// Держать значение до следующего ключа.
    Step,
    /// Линейно (повороты — по дуге, slerp).
    Linear,
    /// Кубический сплайн Эрмита: у каждого ключа три значения — касательная входа,
    /// значение, касательная выхода (как в glTF).
    CubicSpline,
}

/// Значение, которое можно анимировать: смешать два и провести через них сплайн.
pub trait Animatable: Copy {
    #[must_use]
    fn interpolate(self, other: Self, t: f32) -> Self;
    /// Покомпонентная сумма с весами — для сплайна Эрмита.
    fn weighted_sum(values: [Self; 4], weights: [f32; 4]) -> Self;
}

// [Rust] macro_rules! — шаблон кода, раскрывается при компиляции. Здесь он пишет одну
// и ту же реализацию для типов с операторами `+`, `-` и `*` на f32.
macro_rules! animatable_linear {
    ($($ty:ty),*) => {$(
        impl Animatable for $ty {
            fn interpolate(self, other: Self, t: f32) -> Self {
                self + (other - self) * t
            }
            fn weighted_sum(v: [Self; 4], w: [f32; 4]) -> Self {
                v[0] * w[0] + v[1] * w[1] + v[2] * w[2] + v[3] * w[3]
            }
        }
    )*};
}
animatable_linear!(f32, Vec2, Vec3, Vec4);

impl Animatable for Quat {
    fn interpolate(self, other: Self, t: f32) -> Self {
        self.slerp(other, t)
    }
    /// Покомпонентно с нормализацией — как в спецификации glTF.
    fn weighted_sum(v: [Self; 4], w: [f32; 4]) -> Self {
        Quat::from_vec4(Vec4::weighted_sum(v.map(Vec4::from), w)).normalize()
    }
}

impl<const N: usize> Animatable for [f32; N] {
    fn interpolate(self, other: Self, t: f32) -> Self {
        std::array::from_fn(|i| self[i].interpolate(other[i], t))
    }
    fn weighted_sum(v: [Self; 4], w: [f32; 4]) -> Self {
        std::array::from_fn(|i| f32::weighted_sum(v.map(|x| x[i]), w))
    }
}

/// Ключи одного значения. Время — секунды, по возрастанию.
#[derive(Debug, Clone)]
pub struct Keys<T> {
    pub times: Vec<f32>,
    /// По одному на ключ, у `CubicSpline` — по три.
    pub values: Vec<T>,
    pub interpolation: Interpolation,
}

impl<T: Animatable> Keys<T> {
    pub fn new(times: Vec<f32>, values: Vec<T>, interpolation: Interpolation) -> Self {
        Self {
            times,
            values,
            interpolation,
        }
    }

    pub fn linear(times: Vec<f32>, values: Vec<T>) -> Self {
        Self::new(times, values, Interpolation::Linear)
    }

    pub fn step(times: Vec<f32>, values: Vec<T>) -> Self {
        Self::new(times, values, Interpolation::Step)
    }

    /// Время последнего ключа.
    pub fn duration(&self) -> f32 {
        self.times.last().copied().unwrap_or(0.0)
    }

    /// Значение в момент `time`. За границами — крайний ключ. `None` — ключей нет
    /// или значений меньше, чем нужно ключам.
    pub fn sample(&self, time: f32) -> Option<T> {
        // Курсора нет: начинаем с конца, оттуда сразу двоичный поиск
        let mut cursor = usize::MAX;
        self.sample_with(time, &mut cursor, T::interpolate)
    }

    /// Как [`Self::sample`], но ключ ищется от `cursor` — места прошлой выборки. Время
    /// обычно сдвигается на долю интервала, поэтому ключ находится за пару сравнений,
    /// а не двоичным поиском. `lerp` — смешивание соседних ключей.
    pub fn sample_with(
        &self,
        time: f32,
        cursor: &mut usize,
        lerp: fn(T, T, f32) -> T,
    ) -> Option<T> {
        let per_key = if self.interpolation == Interpolation::CubicSpline {
            3
        } else {
            1
        };
        if self.values.len() < self.times.len() * per_key {
            return None;
        }
        let (index, t, dt) = locate(&self.times, time, cursor)?;
        let last = self.times.len() - 1;
        let values = &self.values;
        Some(match self.interpolation {
            Interpolation::Step => values[index],
            Interpolation::Linear if index >= last => values[last],
            Interpolation::Linear => lerp(values[index], values[index + 1], t),
            Interpolation::CubicSpline if index >= last => values[last * 3 + 1],
            Interpolation::CubicSpline => {
                // Ключ i: [касательная входа, значение, касательная выхода].
                // Касательные glTF — на секунду, поэтому вес умножаем на длину интервала.
                let (t2, t3) = (t * t, t * t * t);
                T::weighted_sum(
                    [
                        values[index * 3 + 1],
                        values[index * 3 + 2],
                        values[(index + 1) * 3 + 1],
                        values[(index + 1) * 3],
                    ],
                    [
                        2.0 * t3 - 3.0 * t2 + 1.0,
                        (t3 - 2.0 * t2 + t) * dt,
                        -2.0 * t3 + 3.0 * t2,
                        (t3 - t2) * dt,
                    ],
                )
            }
        })
    }

    fn bytes(&self) -> u64 {
        bytes_of(&self.times) + bytes_of(&self.values)
    }
}

/// Индекс ключа слева, доля пути до следующего (0..1) и длина интервала.
/// `cursor` — индекс прошлого раза; обновляется.
pub(crate) fn locate(times: &[f32], time: f32, cursor: &mut usize) -> Option<(usize, f32, f32)> {
    /// Сколько ключей пройти вперёд, прежде чем перейти на двоичный поиск.
    const SCAN: usize = 4;
    let last = times.len().checked_sub(1)?;
    if time <= times[0] || last == 0 {
        *cursor = 0;
        return Some((0, 0.0, 0.0));
    }
    if time >= times[last] {
        *cursor = last;
        return Some((last, 0.0, 0.0));
    }
    // Здесь last ≥ 1 и times[0] < time < times[last]: ответ в 0..last
    let mut index = (*cursor).min(last - 1);
    if times[index] <= time {
        let mut steps = 0;
        while times[index + 1] <= time && steps < SCAN {
            index += 1;
            steps += 1;
        }
        if times[index + 1] <= time {
            index = binary(times, time);
        }
    } else {
        // Время ушло назад (зацикливание, seek)
        index = binary(times, time);
    }
    *cursor = index;
    let dt = times[index + 1] - times[index];
    let t = if dt > 0.0 {
        (time - times[index]) / dt
    } else {
        0.0
    };
    Some((index, t, dt))
}

/// Ключ слева от `time`. [Rust] `partition_point` — двоичный поиск первого элемента,
/// для которого условие ложно.
fn binary(times: &[f32], time: f32) -> usize {
    times.partition_point(|&t| t <= time) - 1
}

// ---------------------------------------------------------------------------------------
// Кости

/// Что двигает дорожка кости.
#[derive(Debug, Clone)]
pub enum BoneCurve {
    Translation(Keys<Vec3>),
    Rotation(Keys<Quat>),
    Scale(Keys<Vec3>),
    /// Сжатая (АН-17): лишние ключи удалены, значения квантованы.
    Packed(super::compress::PackedCurve),
}

impl BoneCurve {
    /// Что двигает дорожка — у сжатой тоже.
    pub fn channel(&self) -> super::compress::Channel {
        use super::compress::Channel;
        match self {
            Self::Translation(_) => Channel::Translation,
            Self::Rotation(_) => Channel::Rotation,
            Self::Scale(_) => Channel::Scale,
            Self::Packed(packed) => packed.channel,
        }
    }

    /// Ключей в дорожке.
    pub fn key_count(&self) -> usize {
        match self {
            Self::Translation(keys) | Self::Scale(keys) => keys.times.len(),
            Self::Rotation(keys) => keys.times.len(),
            Self::Packed(packed) => packed.key_count(),
        }
    }
}

/// Значение дорожки кости в момент времени.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BoneSample {
    Translation(Vec3),
    Rotation(Quat),
    Scale(Vec3),
}

/// Позиция, поворот или масштаб одной кости.
#[derive(Debug, Clone)]
pub struct BoneTrack {
    /// Имя кости в [`Skeleton`](super::Skeleton). По имени клип находит кость в любом
    /// скелете, а не только в своём файле.
    pub bone: String,
    pub curve: BoneCurve,
}

impl BoneTrack {
    pub fn sample(&self, time: f32) -> Option<BoneSample> {
        let mut cursor = usize::MAX;
        self.sample_with(time, &mut cursor)
    }

    /// Выборка с курсором ключа (см. [`Keys::sample_with`]). Поворот между ключами —
    /// нормализованный lerp, а не slerp: у костей ключи плотные, разница не видна,
    /// а тригонометрии нет (так делают ozz-animation и ACL).
    pub fn sample_with(&self, time: f32, cursor: &mut usize) -> Option<BoneSample> {
        Some(match &self.curve {
            BoneCurve::Translation(keys) => {
                BoneSample::Translation(keys.sample_with(time, cursor, Vec3::lerp)?)
            }
            BoneCurve::Rotation(keys) => {
                BoneSample::Rotation(keys.sample_with(time, cursor, Quat::lerp)?)
            }
            BoneCurve::Scale(keys) => {
                BoneSample::Scale(keys.sample_with(time, cursor, Vec3::lerp)?)
            }
            BoneCurve::Packed(packed) => packed.sample_with(time, cursor)?,
        })
    }

    fn duration(&self) -> f32 {
        match &self.curve {
            BoneCurve::Translation(keys) | BoneCurve::Scale(keys) => keys.duration(),
            BoneCurve::Rotation(keys) => keys.duration(),
            BoneCurve::Packed(packed) => packed.duration(),
        }
    }

    fn bytes(&self) -> u64 {
        let keys = match &self.curve {
            BoneCurve::Translation(keys) | BoneCurve::Scale(keys) => keys.bytes(),
            BoneCurve::Rotation(keys) => keys.bytes(),
            BoneCurve::Packed(packed) => packed.bytes(),
        };
        keys + self.bone.len() as u64
    }
}

// ---------------------------------------------------------------------------------------
// Свойства

/// Кривая под тип поля. `Float3` — это `[f32; 3]` (цвет света), не [`Vec3`]:
/// рефлексия различает типы.
#[derive(Debug, Clone)]
pub enum Curve {
    Float(Keys<f32>),
    Vec2(Keys<Vec2>),
    Vec3(Keys<Vec3>),
    Vec4(Keys<Vec4>),
    Quat(Keys<Quat>),
    Float3(Keys<[f32; 3]>),
    Float4(Keys<[f32; 4]>),
}

/// Значение кривой свойства в момент времени.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    Float(f32),
    Vec2(Vec2),
    Vec3(Vec3),
    Vec4(Vec4),
    Quat(Quat),
    Float3([f32; 3]),
    Float4([f32; 4]),
}

// [Rust] Макрос повторяет одно выражение для каждого варианта Curve: у вариантов разные
// типы ключей, поэтому общий код через `match` иначе пришлось бы писать семь раз.
macro_rules! each_curve {
    ($curve:expr, $keys:ident => $body:expr) => {
        match $curve {
            Curve::Float($keys) => $body,
            Curve::Vec2($keys) => $body,
            Curve::Vec3($keys) => $body,
            Curve::Vec4($keys) => $body,
            Curve::Quat($keys) => $body,
            Curve::Float3($keys) => $body,
            Curve::Float4($keys) => $body,
        }
    };
}

impl Curve {
    pub fn sample(&self, time: f32) -> Option<Value> {
        Some(match self {
            Self::Float(keys) => Value::Float(keys.sample(time)?),
            Self::Vec2(keys) => Value::Vec2(keys.sample(time)?),
            Self::Vec3(keys) => Value::Vec3(keys.sample(time)?),
            Self::Vec4(keys) => Value::Vec4(keys.sample(time)?),
            Self::Quat(keys) => Value::Quat(keys.sample(time)?),
            Self::Float3(keys) => Value::Float3(keys.sample(time)?),
            Self::Float4(keys) => Value::Float4(keys.sample(time)?),
        })
    }

    pub fn duration(&self) -> f32 {
        each_curve!(self, keys => keys.duration())
    }

    fn bytes(&self) -> u64 {
        each_curve!(self, keys => keys.bytes())
    }
}

/// Поле компонента на сущности проигрывателя.
///
/// Компонент — короткое имя (`PointLight`) или полный путь типа. Поле — путь рефлексии:
/// `intensity`, `translation`, `translation.x`. Тип кривой совпадает с типом поля.
#[derive(Debug, Clone)]
pub struct PropertyTrack {
    pub component: String,
    pub field: String,
    pub curve: Curve,
}

impl PropertyTrack {
    pub fn new(component: impl Into<String>, field: impl Into<String>, curve: Curve) -> Self {
        Self {
            component: component.into(),
            field: field.into(),
            curve,
        }
    }

    fn bytes(&self) -> u64 {
        self.curve.bytes() + (self.component.len() + self.field.len()) as u64
    }
}

// ---------------------------------------------------------------------------------------
// Кадры спрайта

/// Прямоугольник в текстуре: лево, верх, право, низ. `(0, 0)` — левый верхний угол,
/// `(1, 1)` — правый нижний (как пиксели картинки и координаты текстуры в wgpu).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpriteFrame {
    pub uv: [f32; 4],
}

/// Кадры атласа по очереди, у каждого своя длительность.
#[derive(Debug, Clone)]
pub struct SpriteTrack {
    pub frames: Vec<SpriteFrame>,
    /// Длительность каждого кадра, секунды. Столько же, сколько кадров.
    pub durations: Vec<f32>,
}

impl SpriteTrack {
    /// Все кадры одной длительности.
    pub fn new(frames: Vec<SpriteFrame>, frame_duration: f32) -> Self {
        let durations = vec![frame_duration; frames.len()];
        Self { frames, durations }
    }

    /// Своя длительность каждого кадра.
    ///
    /// # Panics
    /// Если длительностей не столько, сколько кадров.
    #[must_use]
    pub fn with_durations(mut self, durations: Vec<f32>) -> Self {
        assert_eq!(
            durations.len(),
            self.frames.len(),
            "длительностей должно быть столько же, сколько кадров"
        );
        self.durations = durations;
        self
    }

    /// Сетка атласа: слева направо, сверху вниз.
    ///
    /// # Panics
    /// Если в сетке нет ячеек.
    pub fn grid(columns: u32, rows: u32, frame_duration: f32) -> Self {
        assert!(columns > 0 && rows > 0, "в сетке атласа нет ячеек");
        let du = 1.0 / unit(columns);
        let dv = 1.0 / unit(rows);
        let mut frames = Vec::new();
        for row in 0..rows {
            for column in 0..columns {
                let x = unit(column) * du;
                let y = unit(row) * dv;
                frames.push(SpriteFrame {
                    uv: [x, y, x + du, y + dv],
                });
            }
        }
        Self::new(frames, frame_duration)
    }

    pub fn duration(&self) -> f32 {
        self.durations.iter().sum()
    }

    /// Номер и UV кадра в момент `time`. За последним кадром остаётся последний.
    pub fn frame_at(&self, time: f32) -> Option<(usize, [f32; 4])> {
        let last = self.frames.len().checked_sub(1)?;
        let mut end = 0.0;
        for (index, duration) in self.durations.iter().enumerate().take(last) {
            end += duration;
            if time < end {
                return Some((index, self.frames[index].uv));
            }
        }
        Some((last, self.frames[last].uv))
    }
}

/// u16 → f32 без потери. Сетка больше 65535 ячеек по стороне не нужна.
fn unit(value: u32) -> f32 {
    f32::from(u16::try_from(value).unwrap_or(u16::MAX))
}

// ---------------------------------------------------------------------------------------
// Веса морфов

/// Веса морфов узла (АН-15): у каждого ключа по значению на форму, подряд — как в glTF.
/// У `CubicSpline` на ключ три группы: касательные входа, значения, касательные выхода.
#[derive(Debug, Clone)]
pub struct MorphTrack {
    /// Узел с мешем — по имени, как кость.
    pub node: String,
    /// Форм на ключ.
    pub targets: usize,
    pub times: Vec<f32>,
    pub values: Vec<f32>,
    pub interpolation: Interpolation,
}

impl MorphTrack {
    pub fn duration(&self) -> f32 {
        self.times.last().copied().unwrap_or(0.0)
    }

    /// Веса в момент `time` — в `out` с весом `weight` (`out = lerp(out, значение, weight)`):
    /// так клип подмешивается к позе, как дорожки костей. Без выделений памяти.
    pub fn sample_into(&self, time: f32, cursor: &mut usize, weight: f32, out: &mut [f32]) {
        let per_key = if self.interpolation == Interpolation::CubicSpline {
            3
        } else {
            1
        };
        let n = self.targets;
        if n == 0 || self.values.len() < self.times.len() * per_key * n {
            return;
        }
        let Some((index, t, dt)) = locate(&self.times, time, cursor) else {
            return;
        };
        let last = self.times.len() - 1;
        let at = |key: usize, part: usize, i: usize| self.values[(key * per_key + part) * n + i];
        for (i, slot) in out.iter_mut().enumerate().take(n) {
            let value = match self.interpolation {
                Interpolation::Step => at(index, 0, i),
                Interpolation::Linear if index >= last => at(last, 0, i),
                Interpolation::Linear => at(index, 0, i).interpolate(at(index + 1, 0, i), t),
                Interpolation::CubicSpline if index >= last => at(last, 1, i),
                Interpolation::CubicSpline => {
                    let (t2, t3) = (t * t, t * t * t);
                    f32::weighted_sum(
                        [
                            at(index, 1, i),
                            at(index, 2, i),
                            at(index + 1, 1, i),
                            at(index + 1, 0, i),
                        ],
                        [
                            2.0 * t3 - 3.0 * t2 + 1.0,
                            (t3 - 2.0 * t2 + t) * dt,
                            -2.0 * t3 + 3.0 * t2,
                            (t3 - t2) * dt,
                        ],
                    )
                }
            };
            *slot += (value - *slot) * weight;
        }
    }
}

// ---------------------------------------------------------------------------------------
// Клип

/// Метка во времени клипа: шаг, удар, звук. Проигрыватель шлёт её сообщением.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipEvent {
    pub time: f32,
    pub name: String,
}

/// Анимационный клип: дорожки разных видов на общей шкале времени.
///
/// Клипы glTF — вложенные ресурсы `файл.glb#Animation0` с дорожками костей. Из кода:
///
/// ```ignore
/// let pulse = AnimationClip::new("pulse").with_property(
///     "PointLight",
///     "intensity",
///     Curve::Float(Keys::linear(vec![0.0, 1.0, 2.0], vec![8.0, 40.0, 8.0])),
/// );
/// ```
#[derive(Debug, Clone, Default, TypePath)]
pub struct AnimationClip {
    pub name: String,
    /// Длительность, секунды: конец самой длинной дорожки. Конструкторы `with_*`
    /// пересчитывают её сами.
    pub duration: f32,
    pub bones: Vec<BoneTrack>,
    pub properties: Vec<PropertyTrack>,
    pub sprite: Option<SpriteTrack>,
    /// По возрастанию времени.
    pub events: Vec<ClipEvent>,
    /// Веса морфов узлов (АН-15).
    pub morphs: Vec<MorphTrack>,
}

impl AnimationClip {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn with_bone(mut self, track: BoneTrack) -> Self {
        self.duration = self.duration.max(track.duration());
        self.bones.push(track);
        self
    }

    #[must_use]
    pub fn with_property(
        mut self,
        component: impl Into<String>,
        field: impl Into<String>,
        curve: Curve,
    ) -> Self {
        self.duration = self.duration.max(curve.duration());
        self.properties
            .push(PropertyTrack::new(component, field, curve));
        self
    }

    #[must_use]
    pub fn with_morph(mut self, track: MorphTrack) -> Self {
        self.duration = self.duration.max(track.duration());
        self.morphs.push(track);
        self
    }

    #[must_use]
    pub fn with_sprite(mut self, track: SpriteTrack) -> Self {
        self.duration = self.duration.max(track.duration());
        self.sprite = Some(track);
        self
    }

    #[must_use]
    pub fn with_event(mut self, time: f32, name: impl Into<String>) -> Self {
        self.add_event(time, name);
        self
    }

    /// Метка во времени, по порядку времени. Так приложение размечает загруженный клип
    /// (в glTF событий нет): шаги, удар, звук.
    pub fn add_event(&mut self, time: f32, name: impl Into<String>) {
        self.duration = self.duration.max(time);
        let at = self.events.partition_point(|e| e.time <= time);
        self.events.insert(
            at,
            ClipEvent {
                time,
                name: name.into(),
            },
        );
    }
}

impl Asset for AnimationClip {
    fn memory_size(&self) -> u64 {
        let bones: u64 = self.bones.iter().map(BoneTrack::bytes).sum();
        let properties: u64 = self.properties.iter().map(PropertyTrack::bytes).sum();
        let sprite = self
            .sprite
            .as_ref()
            .map_or(0, |s| bytes_of(&s.frames) + bytes_of(&s.durations));
        let events: u64 = self.events.iter().map(|e| e.name.len() as u64 + 4).sum();
        let morphs: u64 = self
            .morphs
            .iter()
            .map(|m| bytes_of(&m.times) + bytes_of(&m.values))
            .sum();
        bones + properties + sprite + events + morphs + self.name.len() as u64
    }
}

fn bytes_of<T>(items: &[T]) -> u64 {
    u64::try_from(std::mem::size_of_val(items)).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_step_and_clamping() {
        let keys = Keys::linear(
            vec![0.0, 1.0, 3.0],
            vec![Vec3::ZERO, Vec3::X, Vec3::X * 3.0],
        );
        assert_eq!(keys.sample(0.5), Some(Vec3::X * 0.5));
        assert_eq!(keys.sample(2.0), Some(Vec3::X * 2.0));
        assert_eq!(
            keys.sample(-1.0),
            Some(Vec3::ZERO),
            "до начала — первый ключ"
        );
        assert_eq!(
            keys.sample(9.0),
            Some(Vec3::X * 3.0),
            "после конца — последний"
        );
        let step = Keys::step(vec![0.0, 1.0, 3.0], vec![Vec3::ZERO, Vec3::X, Vec3::Y]);
        assert_eq!(step.sample(0.99), Some(Vec3::ZERO));
        let short = Keys::linear(vec![0.0, 1.0], vec![1.0_f32]);
        assert_eq!(short.sample(0.5), None, "значений меньше, чем ключей");
    }

    #[test]
    fn cubic_spline_passes_through_keys() {
        // Нулевые касательные: на ключах — ровно значения, посередине — среднее
        let zero = Vec3::ZERO;
        let keys = Keys::new(
            vec![0.0, 1.0, 3.0],
            vec![zero, zero, zero, zero, Vec3::X, zero, zero, Vec3::Y, zero],
            Interpolation::CubicSpline,
        );
        assert_eq!(keys.sample(1.0), Some(Vec3::X));
        assert!((keys.sample(0.5).unwrap() - Vec3::X * 0.5).length() < 1e-5);
        assert_eq!(keys.sample(5.0), Some(Vec3::Y));
    }

    #[test]
    fn cubic_spline_tangents_scale_with_interval() {
        // p0 = 0, p1 = 0, касательная выхода 1/с на интервале 2 с: в t = 0.5 значение
        // (t³ − 2t² + t) · m · dt = 0.125 · 1 · 2
        let keys = Keys::new(
            vec![0.0, 2.0],
            vec![0.0_f32, 0.0, 1.0, 0.0, 0.0, 0.0],
            Interpolation::CubicSpline,
        );
        assert!((keys.sample(1.0).unwrap() - 0.25).abs() < 1e-6);
    }

    #[test]
    fn cursor_matches_binary_search() {
        let times: Vec<f32> = (0..50_u16).map(|i| f32::from(i) * 0.1).collect();
        let values: Vec<f32> = (0..50_u16).map(|i| f32::from(i * i)).collect();
        let keys = Keys::linear(times, values);
        let mut cursor = 0;
        // Вперёд мелкими и крупными шагами, назад, за границы
        for time in [0.0, 0.05, 0.12, 0.13, 0.9, 2.47, 1.0, -1.0, 4.95, 7.0, 0.31] {
            let expected = keys.sample(time);
            assert_eq!(
                keys.sample_with(time, &mut cursor, f32::interpolate),
                expected,
                "{time}"
            );
        }
    }

    #[test]
    fn color_arrays_blend_per_channel() {
        let keys = Keys::linear(vec![0.0, 1.0], vec![[0.0, 0.0, 0.0], [1.0, 2.0, 4.0]]);
        assert_eq!(keys.sample(0.5), Some([0.5, 1.0, 2.0]));
    }

    #[test]
    fn sprite_grid_goes_left_to_right_then_down() {
        let track = SpriteTrack::grid(2, 2, 0.25);
        assert!((track.duration() - 1.0).abs() < 1e-4);
        assert_eq!(track.frame_at(0.0), Some((0, [0.0, 0.0, 0.5, 0.5])));
        assert_eq!(track.frame_at(0.25).unwrap().0, 1);
        assert_eq!(track.frame_at(0.5), Some((2, [0.0, 0.5, 0.5, 1.0])));
        assert_eq!(track.frame_at(0.99).unwrap().0, 3);
        assert_eq!(
            track.frame_at(5.0).unwrap().0,
            3,
            "после конца — последний кадр"
        );
        let own = SpriteTrack::grid(1, 2, 1.0).with_durations(vec![0.1, 0.9]);
        assert_eq!(own.frame_at(0.05).unwrap().0, 0);
        assert_eq!(own.frame_at(0.5).unwrap().0, 1);
    }

    #[test]
    fn clip_duration_covers_all_tracks() {
        let clip = AnimationClip::new("mix")
            .with_property(
                "PointLight",
                "intensity",
                Curve::Float(Keys::linear(vec![0.0, 2.0], vec![0.0, 1.0])),
            )
            .with_sprite(SpriteTrack::grid(2, 2, 0.75))
            .with_event(1.5, "step")
            .with_event(0.5, "start");
        assert!((clip.duration - 3.0).abs() < 1e-6, "кадры: 4 × 0.75");
        let names: Vec<_> = clip.events.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["start", "step"], "события по времени");
    }
}
