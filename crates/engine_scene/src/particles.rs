//! Частицы (L-02, ИГ-08): эффект — несколько эмиттеров в файле данных `*.particles.ron`.
//!
//! ```ron
//! // assets/fx/torch.particles.ron
//! (emitters: [
//!     (name: "огонь", image: "fx/flame.png", blend: Additive,
//!      shape: Cone(angle: 12.0, radius: 0.08), rate: 60.0,
//!      lifetime: (0.4, 0.7), speed: (0.6, 1.0), size: (0.25, 0.35),
//!      color: [(0.0, (1.0, 0.8, 0.3, 1.0)), (1.0, (1.0, 0.2, 0.05, 1.0))],
//!      size_curve: [(0.0, 1.0), (1.0, 0.3)], gravity: -1.0),
//! ])
//! ```
//!
//! - Считает CPU в `FixedUpdate`; выпущенные живут в мире — сдвиг эмиттера их не тащит.
//! - [`Particles`] проигрывает эффект на сущности; [`Particles::once`] — один раз и
//!   исчезнуть (удар, взрыв). Сообщение [`SpawnEffect`] — эффект в точке; [`EffectOnEvent`] —
//!   эффект по событию клипа (`AnimEvent`), в том числе у кости.
//! - Правка файла видна на лету: живые частицы остаются, новые рождаются по-новому.
//! - Каждое значение при рождении — диапазон `(мин, макс)` или одно число; по жизни
//!   частицы — кривые цвета, размера и прозрачности (ключи `(доля жизни, значение)`).
//!
//! [`ParticleCloud`] — состояние проигрывания, в сцену не пишется (как `AnimationPlayer`).

use engine_assets::formats::Image;
use engine_assets::{Asset, AssetServer, Assets, Handle};
use engine_core::FixedTime;
use engine_ecs::prelude::*;
use engine_math::{Mat4, Quat, Vec3};
use serde::Deserialize;

use crate::{AnimEvent, GlobalTransform, Transform};

/// Эффект: эмиттеры, которые играют вместе.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, TypePath)]
#[serde(default)]
pub struct ParticleEffect {
    pub emitters: Vec<EmitterDef>,
}

impl Asset for ParticleEffect {}

/// Значение при рождении: случайное между `min` и `max`. В файле — число или `(мин, макс)`.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(from = "RangeRepr")]
pub struct Range {
    pub min: f32,
    pub max: f32,
}

impl Range {
    pub const fn new(min: f32, max: f32) -> Self {
        Self { min, max }
    }

    pub const fn one(value: f32) -> Self {
        Self {
            min: value,
            max: value,
        }
    }

    fn sample(self, unit: f32) -> f32 {
        self.min + (self.max - self.min) * unit
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RangeRepr {
    One(f32),
    Two(f32, f32),
}

impl From<RangeRepr> for Range {
    fn from(repr: RangeRepr) -> Self {
        match repr {
            RangeRepr::One(v) => Self::one(v),
            RangeRepr::Two(a, b) => Self::new(a, b),
        }
    }
}

/// Откуда и куда вылетают. Направление — от оси +Y сущности; `spread` эмиттера добавляет
/// разброс к любой форме.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Default)]
pub enum EmitShape {
    /// Из центра вверх.
    #[default]
    Point,
    /// Из объёма шара наружу.
    Sphere { radius: f32 },
    /// Из объёма коробки (полные размеры) вверх — снег, дождь.
    Box { size: [f32; 3] },
    /// С окружности в плоскости XZ наружу — ударная волна.
    Ring { radius: f32 },
    /// Из круга радиуса `radius` внутри конуса с полууглом `angle` (градусы) — огонь, фонтан.
    Cone { angle: f32, radius: f32 },
}

/// Как частица смешивается с кадром.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
pub enum ParticleBlend {
    /// Обычная прозрачность — дым, пыль.
    #[default]
    Alpha,
    /// Складывается со светом — огонь, искры, магия.
    Additive,
}

/// Куда повёрнут квад частицы.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
pub enum ParticleFacing {
    /// Лицом к камере.
    #[default]
    Camera,
    /// Стоит вертикально, поворачивается к камере только вокруг Y — огонь, трава.
    Vertical,
    /// Вытянут вдоль скорости — искры, дождь (`stretch` — длина на м/с).
    Velocity,
}

/// Один эмиттер эффекта.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct EmitterDef {
    /// Для чтения файла и отладки.
    pub name: String,
    /// Путь к картинке частицы.
    pub image: String,
    pub shape: EmitShape,
    /// Разброс направления, градусы.
    pub spread: f32,
    /// Штук в секунду.
    pub rate: f32,
    /// Разом при старте (и в начале каждого круга, если `looping`).
    pub burst: u32,
    /// Длина круга, секунды; 0 — без конца.
    pub duration: f32,
    pub looping: bool,
    pub lifetime: Range,
    pub speed: Range,
    /// Полная ширина квада, метры.
    pub size: Range,
    /// Цвет по жизни (линейный, альфа — непрозрачность): ключи `(доля жизни, цвет)`.
    pub color: Vec<(f32, [f32; 4])>,
    /// Множитель размера по жизни.
    pub size_curve: Vec<(f32, f32)>,
    /// Множитель прозрачности по жизни.
    pub opacity: Vec<(f32, f32)>,
    /// Ускорение вниз по миру, м/с²; меньше нуля — всплывает (дым).
    pub gravity: f32,
    /// Сопротивление: доля скорости, теряемая за секунду (экспонентой).
    pub drag: f32,
    pub blend: ParticleBlend,
    pub facing: ParticleFacing,
    /// Для `Velocity`: на сколько метров квад длиннее на каждый м/с.
    pub stretch: f32,
    /// Потолок живых частиц эмиттера.
    pub max: u32,
}

impl Default for EmitterDef {
    fn default() -> Self {
        Self {
            name: String::new(),
            image: String::new(),
            shape: EmitShape::Point,
            spread: 20.0,
            rate: 30.0,
            burst: 0,
            duration: 0.0,
            looping: true,
            lifetime: Range::one(1.0),
            speed: Range::one(2.0),
            size: Range::one(0.15),
            color: vec![(0.0, [1.0, 1.0, 1.0, 1.0])],
            size_curve: Vec::new(),
            opacity: vec![(0.0, 1.0), (1.0, 0.0)],
            gravity: 4.0,
            drag: 0.0,
            blend: ParticleBlend::Alpha,
            facing: ParticleFacing::Camera,
            stretch: 0.05,
            max: 256,
        }
    }
}

impl EmitterDef {
    /// Цвет частицы в доле жизни `t`: кривая цвета × кривая прозрачности.
    pub fn color_at(&self, t: f32) -> [f32; 4] {
        let mut color = curve4(&self.color, t, [1.0; 4]);
        color[3] *= curve(&self.opacity, t, 1.0);
        color
    }

    /// Множитель размера в доле жизни `t`.
    pub fn size_at(&self, t: f32) -> f32 {
        curve(&self.size_curve, t, 1.0)
    }
}

/// Кусочно-линейная кривая по ключам `(t, значение)` (ключи по возрастанию `t`).
pub fn curve(keys: &[(f32, f32)], t: f32, default: f32) -> f32 {
    let lerp = |a: f32, b: f32, k: f32| a + (b - a) * k;
    sample(keys, t, default, lerp)
}

fn curve4(keys: &[(f32, [f32; 4])], t: f32, default: [f32; 4]) -> [f32; 4] {
    let lerp = |a: [f32; 4], b: [f32; 4], k: f32| std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k);
    sample(keys, t, default, lerp)
}

fn sample<V: Copy>(keys: &[(f32, V)], t: f32, default: V, lerp: impl Fn(V, V, f32) -> V) -> V {
    let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
        return default;
    };
    if t <= first.0 {
        return first.1;
    }
    if t >= last.0 {
        return last.1;
    }
    let next = keys
        .iter()
        .position(|(at, _)| *at > t)
        .unwrap_or(keys.len() - 1);
    let (a, b) = (keys[next - 1], keys[next]);
    let span = (b.0 - a.0).max(1e-6);
    lerp(a.1, b.1, (t - a.0) / span)
}

/// Проигрывает эффект на сущности. Направление вылета — её ось +Y.
#[derive(Component, Debug, Clone, Reflect)]
#[reflect(Component)]
#[require(Transform)]
pub struct Particles {
    pub effect: Handle<ParticleEffect>,
    /// Рождать новые. Выключили — живые доживают.
    pub playing: bool,
    /// Когда все эмиттеры отыграли и частиц не осталось — удалить сущность.
    pub despawn_when_done: bool,
}

impl Particles {
    pub fn new(effect: Handle<ParticleEffect>) -> Self {
        Self {
            effect,
            playing: true,
            despawn_when_done: false,
        }
    }

    /// Один раз и исчезнуть: удар, взрыв.
    pub fn once(effect: Handle<ParticleEffect>) -> Self {
        Self {
            despawn_when_done: true,
            ..Self::new(effect)
        }
    }
}

/// Эффект в точке: сущность с [`Particles::once`] появится и исчезнет сама.
#[derive(Message, Debug, Clone)]
pub struct SpawnEffect {
    pub effect: Handle<ParticleEffect>,
    pub transform: Transform,
}

/// Эффект по событию клипа: на сущности проигрывателя (её получает `AnimEvent`).
#[derive(Component, Debug, Clone, Reflect)]
#[reflect(Component)]
pub struct EffectOnEvent {
    /// Имя события клипа.
    pub event: String,
    pub effect: Handle<ParticleEffect>,
    /// Кость, у которой родится эффект (имя сущности в скелете); пусто — у самой сущности.
    pub bone: String,
}

/// Одна живая частица. `previous` — позиция на прошлом шаге логики, для кадра между шагами.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Particle {
    pub position: Vec3,
    pub previous: Vec3,
    pub velocity: Vec3,
    pub age: f32,
    pub lifetime: f32,
    /// Размер при рождении; по жизни умножается на `size_curve`.
    pub size: f32,
}

/// Живые частицы одного эмиттера.
#[derive(Debug, Clone, Default)]
pub struct EmitterState {
    acc: f32,
    time: f32,
    burst_done: bool,
    particles: Vec<Particle>,
    image_path: String,
    image: Option<Handle<Image>>,
}

impl EmitterState {
    pub fn live(&self) -> &[Particle] {
        &self.particles
    }

    pub fn image(&self) -> Option<&Handle<Image>> {
        self.image.as_ref()
    }

    /// Отыграл: круг кончился (не по кругу) и все частицы умерли.
    fn finished(&self, def: &EmitterDef) -> bool {
        let rate_over = def.duration > 0.0 && !def.looping && self.time >= def.duration;
        let no_rate = def.rate <= 0.0 || rate_over;
        no_rate && self.burst_done && self.particles.is_empty()
    }
}

/// Состояние проигрывания эффекта. Появляется само, в сохранённую сцену не входит.
#[derive(Component, Debug, Clone)]
pub struct ParticleCloud {
    rng: u32,
    emitters: Vec<EmitterState>,
}

impl Default for ParticleCloud {
    fn default() -> Self {
        Self {
            // Ноль заморозил бы xorshift: он так и остался бы нулём
            rng: 0xA341_316C,
            emitters: Vec::new(),
        }
    }
}

impl ParticleCloud {
    /// Эмиттеры по порядку эффекта.
    pub fn emitters(&self) -> &[EmitterState] {
        &self.emitters
    }

    /// Всего живых частиц.
    pub fn count(&self) -> usize {
        self.emitters.iter().map(|e| e.particles.len()).sum()
    }

    /// Шаг всех эмиттеров. `world` — мировая матрица сущности; `emit` — рождать ли новые.
    pub fn step(&mut self, effect: &ParticleEffect, world: &Mat4, emit: bool, dt: f32) {
        if dt <= 0.0 {
            return;
        }
        self.emitters
            .resize_with(effect.emitters.len(), EmitterState::default);
        let mut rng = Rng(self.rng);
        for (def, state) in effect.emitters.iter().zip(&mut self.emitters) {
            integrate(def, state, dt);
            if emit {
                spawn(def, state, world, dt, &mut rng);
            }
        }
        self.rng = rng.0;
    }

    /// Всё отыграло — можно убирать.
    pub fn finished(&self, effect: &ParticleEffect) -> bool {
        effect
            .emitters
            .iter()
            .zip(&self.emitters)
            .all(|(def, state)| state.finished(def))
            && self.emitters.len() == effect.emitters.len()
    }
}

fn integrate(def: &EmitterDef, state: &mut EmitterState, dt: f32) {
    // Сопротивление экспонентой: не зависит от длины шага и не переворачивает скорость
    let keep = (-def.drag.max(0.0) * dt).exp();
    for p in &mut state.particles {
        // Прошлая точка — до интегрирования, чтобы кадр между шагами не прыгал
        p.previous = p.position;
        p.velocity.y -= def.gravity * dt;
        p.velocity *= keep;
        p.position += p.velocity * dt;
        p.age += dt;
    }
    state.particles.retain(|p| p.age < p.lifetime);
}

fn spawn(def: &EmitterDef, state: &mut EmitterState, world: &Mat4, dt: f32, rng: &mut Rng) {
    let max = usize::try_from(def.max).unwrap_or(usize::MAX);
    let mut count = 0usize;
    if !state.burst_done {
        state.burst_done = true;
        count += def.burst as usize;
    }
    let active = def.duration <= 0.0 || state.time < def.duration;
    if active && def.rate > 0.0 {
        state.acc += def.rate * dt;
        let whole = state.acc.floor();
        state.acc -= whole;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            count += whole as usize;
        }
    }
    state.time += dt;
    if def.looping && def.duration > 0.0 && state.time >= def.duration {
        state.time -= def.duration;
        state.burst_done = false;
    }
    let room = max.saturating_sub(state.particles.len());
    if count > room {
        // Упёрлись в потолок: лишнее не копится, иначе потом выплеснется пачкой
        state.acc = 0.0;
        count = room;
    }
    for _ in 0..count {
        let (offset, direction) = shape_sample(def.shape, rng);
        let direction = deviate(direction, def.spread.to_radians(), rng);
        let position = world.transform_point3(offset);
        let velocity =
            world.transform_vector3(direction).normalize_or_zero() * def.speed.sample(rng.unit());
        state.particles.push(Particle {
            position,
            previous: position,
            velocity,
            age: 0.0,
            lifetime: def.lifetime.sample(rng.unit()).max(1e-3),
            size: def.size.sample(rng.unit()),
        });
    }
}

/// Точка и направление вылета в пространстве сущности.
fn shape_sample(shape: EmitShape, rng: &mut Rng) -> (Vec3, Vec3) {
    match shape {
        EmitShape::Point => (Vec3::ZERO, Vec3::Y),
        EmitShape::Sphere { radius } => {
            let dir = rng.on_sphere();
            (dir * radius * rng.unit().cbrt(), dir)
        }
        EmitShape::Box { size } => {
            let half = Vec3::from(size) * 0.5;
            let p = Vec3::new(rng.signed(), rng.signed(), rng.signed()) * half;
            (p, Vec3::Y)
        }
        EmitShape::Ring { radius } => {
            let angle = rng.unit() * std::f32::consts::TAU;
            let dir = Vec3::new(angle.cos(), 0.0, angle.sin());
            (dir * radius, dir)
        }
        EmitShape::Cone { angle, radius } => {
            let a = rng.unit() * std::f32::consts::TAU;
            let r = radius * rng.unit().sqrt();
            let offset = Vec3::new(a.cos() * r, 0.0, a.sin() * r);
            (offset, deviate(Vec3::Y, angle.to_radians(), rng))
        }
    }
}

/// Случайное направление внутри конуса с полууглом `angle` вокруг `dir`.
fn deviate(dir: Vec3, angle: f32, rng: &mut Rng) -> Vec3 {
    if angle <= 0.0 {
        return dir;
    }
    // Равномерно по площади шапки сферы
    let cos = 1.0 - rng.unit() * (1.0 - angle.min(std::f32::consts::PI).cos());
    let sin = (1.0 - cos * cos).max(0.0).sqrt();
    let turn = rng.unit() * std::f32::consts::TAU;
    let local = Vec3::new(sin * turn.cos(), cos, sin * turn.sin());
    Quat::from_rotation_arc(Vec3::Y, dir.normalize_or(Vec3::Y)) * local
}

/// xorshift32: быстрый и детерминированный — повтор эффекта даёт ту же картину.
struct Rng(u32);

impl Rng {
    /// 0..1 из 16 старших бит: младшие в f32 всё равно не помещаются.
    fn unit(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        f32::from(u16::try_from(x >> 16).unwrap_or(u16::MAX)) / 65535.0
    }

    fn signed(&mut self) -> f32 {
        self.unit() * 2.0 - 1.0
    }

    fn on_sphere(&mut self) -> Vec3 {
        let z = self.signed();
        let a = self.unit() * std::f32::consts::TAU;
        let r = (1.0 - z * z).max(0.0).sqrt();
        Vec3::new(r * a.cos(), z, r * a.sin())
    }
}

/// Шаг частиц (`FixedUpdate`).
pub(crate) fn simulate(
    time: Res<FixedTime>,
    mut commands: Commands,
    effects: Option<Res<Assets<ParticleEffect>>>,
    server: Option<Res<AssetServer>>,
    missing: Query<Entity, (With<Particles>, Without<ParticleCloud>)>,
    mut clouds: Query<(Entity, &Particles, &GlobalTransform, &mut ParticleCloud)>,
) {
    let _zone = tracing::trace_span!("particles").entered();
    // Облако появляется в конце стадии: первый шаг эффекта ещё ничего не считает
    for entity in &missing {
        commands.entity(entity).insert(ParticleCloud::default());
    }
    let Some(effects) = effects else {
        return;
    };
    let dt = time.step_secs();
    for (entity, particles, global, mut cloud) in &mut clouds {
        let Some(effect) = effects.get_loaded(&particles.effect) else {
            continue;
        };
        cloud.step(effect, &global.0, particles.playing, dt);
        // Картинки — по путям из файла; путь сменился (правка) — новая
        if let Some(server) = server.as_deref() {
            for (def, state) in effect.emitters.iter().zip(&mut cloud.emitters) {
                if state.image.is_none() || state.image_path != def.image {
                    state.image_path.clone_from(&def.image);
                    state.image = (!def.image.is_empty()).then(|| server.load(&def.image));
                }
            }
        }
        if particles.despawn_when_done && cloud.finished(effect) {
            commands.entity(entity).despawn();
        }
    }
}

/// [`SpawnEffect`] → сущность с одноразовым эффектом.
pub(crate) fn spawn_effects(mut commands: Commands, mut requests: MessageReader<SpawnEffect>) {
    for request in requests.read() {
        commands.spawn((Particles::once(request.effect.clone()), request.transform));
    }
}

/// `AnimEvent` → эффект у сущности или её кости.
pub(crate) fn effects_on_events(
    mut events: MessageReader<AnimEvent>,
    triggers: Query<(&EffectOnEvent, &GlobalTransform)>,
    children: Query<&Children>,
    bones: Query<(&Name, &GlobalTransform)>,
    mut spawn: MessageWriter<SpawnEffect>,
) {
    for event in events.read() {
        let Ok((trigger, global)) = triggers.get(event.entity) else {
            continue;
        };
        if trigger.event != event.name {
            continue;
        }
        let place = if trigger.bone.is_empty() {
            global.0
        } else {
            find_bone(event.entity, &trigger.bone, &children, &bones).unwrap_or(global.0)
        };
        let (_, rotation, translation) = place.to_scale_rotation_translation();
        spawn.write(SpawnEffect {
            effect: trigger.effect.clone(),
            transform: Transform {
                translation,
                rotation,
                ..Transform::default()
            },
        });
    }
}

fn find_bone(
    root: Entity,
    name: &str,
    children: &Query<&Children>,
    bones: &Query<(&Name, &GlobalTransform)>,
) -> Option<Mat4> {
    let mut stack = vec![root];
    while let Some(entity) = stack.pop() {
        if let Ok((bone, global)) = bones.get(entity)
            && bone.as_str() == name
        {
            return Some(global.0);
        }
        if let Ok(list) = children.get(entity) {
            stack.extend(list.iter());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def() -> EmitterDef {
        EmitterDef {
            rate: 0.0,
            spread: 0.0,
            gravity: 0.0,
            lifetime: Range::one(10.0),
            ..EmitterDef::default()
        }
    }

    fn effect(emitters: Vec<EmitterDef>) -> ParticleEffect {
        ParticleEffect { emitters }
    }

    #[test]
    fn curves_interpolate_between_keys() {
        let keys = [(0.0, 1.0), (0.5, 3.0), (1.0, 0.0)];
        assert!((curve(&keys, 0.25, 0.0) - 2.0).abs() < 1e-6);
        assert!((curve(&keys, 0.75, 0.0) - 1.5).abs() < 1e-6);
        assert!((curve(&keys, -1.0, 0.0) - 1.0).abs() < 1e-6);
        assert!((curve(&[], 0.3, 7.0) - 7.0).abs() < 1e-6);
        let d = EmitterDef::default();
        assert!(
            (d.color_at(0.5)[3] - 0.5).abs() < 1e-6,
            "прозрачность гаснет к концу"
        );
    }

    #[test]
    fn burst_once_then_done_and_rate_with_cap() {
        let once = effect(vec![EmitterDef {
            burst: 12,
            looping: false,
            lifetime: Range::one(0.5),
            ..def()
        }]);
        let mut cloud = ParticleCloud::default();
        cloud.step(&once, &Mat4::IDENTITY, true, 0.1);
        assert_eq!(cloud.count(), 12);
        cloud.step(&once, &Mat4::IDENTITY, true, 0.1);
        assert_eq!(cloud.count(), 12, "выброс — один раз");
        assert!(!cloud.finished(&once));
        for _ in 0..6 {
            cloud.step(&once, &Mat4::IDENTITY, true, 0.1);
        }
        assert_eq!(cloud.count(), 0);
        assert!(cloud.finished(&once));

        let steady = effect(vec![EmitterDef {
            rate: 10.0,
            max: 5,
            ..def()
        }]);
        let mut cloud = ParticleCloud::default();
        cloud.step(&steady, &Mat4::IDENTITY, true, 0.35);
        assert_eq!(cloud.count(), 3);
        cloud.step(&steady, &Mat4::IDENTITY, true, 10.0);
        assert_eq!(cloud.count(), 5, "потолок");
        assert!(!cloud.finished(&steady));
    }

    #[test]
    fn shapes_stay_inside_and_point_outward() {
        let mut rng = Rng(12345);
        for _ in 0..200 {
            let (p, d) = shape_sample(EmitShape::Sphere { radius: 2.0 }, &mut rng);
            assert!(p.length() <= 2.0 + 1e-4);
            assert!((d.length() - 1.0).abs() < 1e-4);
            let (p, d) = shape_sample(EmitShape::Ring { radius: 3.0 }, &mut rng);
            assert!((p.length() - 3.0).abs() < 1e-4 && p.y == 0.0);
            assert!(p.normalize().abs_diff_eq(d, 1e-4));
            let (p, _) = shape_sample(
                EmitShape::Box {
                    size: [2.0, 4.0, 6.0],
                },
                &mut rng,
            );
            assert!(p.x.abs() <= 1.0 && p.y.abs() <= 2.0 && p.z.abs() <= 3.0);
            let (_, d) = shape_sample(
                EmitShape::Cone {
                    angle: 30.0,
                    radius: 0.0,
                },
                &mut rng,
            );
            assert!(d.dot(Vec3::Y) >= 30f32.to_radians().cos() - 1e-4, "{d}");
        }
    }

    #[test]
    fn drag_and_gravity_and_world_space() {
        let fx = effect(vec![EmitterDef {
            burst: 1,
            speed: Range::one(10.0),
            drag: 1.0,
            gravity: 0.0,
            ..def()
        }]);
        let mut cloud = ParticleCloud::default();
        let at = Mat4::from_translation(Vec3::new(5.0, 0.0, 0.0));
        cloud.step(&fx, &at, true, 0.1);
        let p = cloud.emitters()[0].live()[0];
        assert!(
            (p.position.x - 5.0).abs() < 1e-4,
            "родилась в точке сущности"
        );
        cloud.step(&fx, &Mat4::IDENTITY, true, 1.0);
        let p = cloud.emitters()[0].live()[0];
        // За секунду сопротивление 1/с оставляет e⁻¹ скорости
        assert!((p.velocity.length() - 10.0 / std::f32::consts::E).abs() < 1e-3);
        assert!(
            (p.position.x - 5.0).abs() < 1e-4,
            "сдвиг сущности частицу не тащит"
        );
    }

    /// Событие клипа → одноразовый эффект у кости; отыграл — сущность исчезла.
    #[test]
    fn anim_event_spawns_effect_at_bone_and_it_despawns() {
        use crate::ScenePlugin;
        use engine_assets::AssetPlugin;
        use engine_core::{App, Duration, Instant};

        let mut app = App::new();
        app.add_plugin(engine_net::NetPlugin)
            .add_plugin(AssetPlugin)
            .add_plugin(ScenePlugin);
        app.world_mut()
            .insert_resource(FixedTime::new(Duration::from_secs_f64(0.05), 8));
        let effect = app
            .world_mut()
            .resource_mut::<Assets<ParticleEffect>>()
            .add(effect(vec![EmitterDef {
                burst: 5,
                looping: false,
                lifetime: Range::one(0.2),
                ..def()
            }]));
        let world = app.world_mut();
        let orc = world
            .spawn((
                Transform::from_xyz(10.0, 0.0, 0.0),
                EffectOnEvent {
                    event: "strike".to_owned(),
                    effect,
                    bone: "hand".to_owned(),
                },
            ))
            .id();
        world.spawn((
            Name::new("hand"),
            Transform::from_xyz(0.5, 1.5, 0.0),
            ChildOf(orc),
        ));
        let start = Instant::now();
        let mut now = start;
        let mut tick = |app: &mut App| {
            now += Duration::from_secs_f64(0.05);
            app.update_at(now);
        };
        tick(&mut app);
        tick(&mut app);
        app.world_mut().write_message(AnimEvent {
            entity: orc,
            name: "strike".to_owned(),
        });
        let mut seen = None;
        for _ in 0..6 {
            tick(&mut app);
            let world = app.world_mut();
            let mut clouds = world.query::<(&ParticleCloud, &GlobalTransform)>();
            if let Some((cloud, global)) = clouds.iter(world).next()
                && cloud.count() > 0
            {
                seen = Some((cloud.count(), global.translation()));
                break;
            }
        }
        let (count, at) = seen.expect("эффект родился");
        assert_eq!(count, 5);
        assert!(
            at.abs_diff_eq(Vec3::new(10.5, 1.5, 0.0), 1e-4),
            "у кости: {at}"
        );
        for _ in 0..20 {
            tick(&mut app);
        }
        let world = app.world_mut();
        assert_eq!(
            world.query::<&Particles>().iter(world).count(),
            0,
            "одноразовый эффект убрал себя"
        );
    }

    #[test]
    fn effect_file_parses_ranges_and_curves() {
        let text = r#"(emitters: [
            (name: "искры", image: "fx/spark.png", shape: Cone(angle: 25.0, radius: 0.1),
             lifetime: (0.3, 0.6), speed: 4.0, blend: Additive, facing: Velocity,
             color: [(0.0, (1.0, 0.9, 0.5, 1.0)), (1.0, (1.0, 0.3, 0.1, 1.0))]),
            (shape: Box(size: (10.0, 1.0, 10.0)), drag: 0.5),
        ])"#;
        let fx: ParticleEffect =
            engine_assets::formats::parse_data(text.as_bytes(), false).unwrap();
        assert_eq!(fx.emitters.len(), 2);
        let sparks = &fx.emitters[0];
        assert_eq!(sparks.lifetime, Range::new(0.3, 0.6));
        assert_eq!(sparks.speed, Range::one(4.0));
        assert_eq!(sparks.blend, ParticleBlend::Additive);
        assert_eq!(sparks.facing, ParticleFacing::Velocity);
        assert!(matches!(fx.emitters[1].shape, EmitShape::Box { .. }));
        assert!(
            (fx.emitters[1].rate - 30.0).abs() < 1e-6,
            "поле по умолчанию"
        );
    }
}
