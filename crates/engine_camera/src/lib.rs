//! Управление камерой (ИГ-12): орбита вокруг точки, панорама, зум с пределами, плавное
//! следование за сущностью, перелёт к точке, тряска и границы области.
//!
//! ```ignore
//! commands.spawn((Camera::default(), CameraRig::new(Vec3::ZERO, 8.0)));
//!
//! rig.follow = Some(hero);              // следовать (сглаженно)
//! rig.fly_to(Vec3::new(10.0, 0.0, 4.0), Some(6.0), 1.2);  // перелёт за 1.2 с
//! rig.shake(0.6);                        // тряска — удар, взрыв
//! rig.bounds = Some(RigBounds { min, max });  // точка взгляда не выйдет за поле
//! ```
//!
//! - **Цель и текущее.** Ввод, игра и следование меняют *цель* (`target`, `distance`, `yaw`,
//!   `pitch`); камера догоняет её экспонентой за `smoothing` секунд — одинаково при любой
//!   частоте кадров. `snap()` — без догоняния (смена сцены).
//! - **Ввод:** мышь — левая кнопка вращает, правая или средняя двигает, колесо приближает;
//!   тачпад — два пальца вращают, щипок приближает; экран — палец вращает, два пальца:
//!   щипок приближает, сдвиг двигает; геймпад — правый стик вращает, курки приближают и
//!   отдаляют. Действия `camera.zoom_in` / `camera.zoom_out` (по умолчанию Q / E). Над интерфейсом (`Input::pointer_free`) камера ввод не берёт.
//! - **Орто** (`Projection::Orthographic`): зум меняет размер вида так, что кадр тот же, что у
//!   перспективы на этом расстоянии, а камера отходит далеко назад (`ortho_back`).
//! - **Тряска** — только вид: цель и состояние не сдвигаются, после неё камера там же.

use engine_core::{App, Plugin, Stage, Time};
use engine_ecs::prelude::*;
use engine_input::{Actions, GamepadAxis, Input, Key, MouseButton, Stick};
use engine_math::{Quat, Vec2, Vec3};
use engine_scene::{Camera, GlobalTransform, Projection, Transform};

/// Подключает управление камерой. Требует `InputPlugin`.
#[derive(Debug, Default)]
pub struct CameraPlugin;

impl Plugin for CameraPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<CameraRig>()
            .register_type::<RigControls>()
            .register_type::<RigBounds>()
            .add_systems(Stage::Startup, bind_default_actions)
            .add_systems(
                Stage::Update,
                (rig_input, rig_apply).chain().in_set(CameraSystems),
            );
    }
}

/// Системы камеры (`Update`): ввод → цель → `Transform`. Игра, меняющая цель (следование,
/// перелёт), ставит свои системы `.before(CameraSystems)`.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct CameraSystems;

/// Что из ввода камера слушает.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Reflect)]
#[reflect(Default)]
pub struct RigControls {
    pub orbit: bool,
    pub pan: bool,
    pub zoom: bool,
}

impl Default for RigControls {
    fn default() -> Self {
        Self {
            orbit: true,
            pan: true,
            zoom: true,
        }
    }
}

/// Область, из которой точка взгляда не выходит: углы коробки в мире.
#[derive(Debug, Clone, Copy, PartialEq, Default, Reflect)]
#[reflect(Default)]
pub struct RigBounds {
    pub min: Vec3,
    pub max: Vec3,
}

/// Камера на «штанге»: смотрит на `target` с расстояния `distance`, поворот `yaw` вокруг
/// вертикали и наклон `pitch` (радианы, меньше нуля — сверху). Пишет `Transform` камеры.
#[derive(Component, Debug, Clone, Reflect)]
#[reflect(Component)]
#[require(Transform)]
pub struct CameraRig {
    pub target: Vec3,
    pub distance: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub min_distance: f32,
    pub max_distance: f32,
    pub min_pitch: f32,
    pub max_pitch: f32,
    /// Область, из которой точка взгляда не выходит (поле боя, карта).
    pub bounds: Option<RigBounds>,
    /// Следовать за сущностью: цель — её позиция + `follow_offset`.
    pub follow: Option<Entity>,
    pub follow_offset: Vec3,
    /// За сколько секунд камера почти догоняет цель (63 %); 0 — сразу.
    pub smoothing: f32,
    pub controls: RigControls,
    /// Орто: насколько камера отходит назад, чтобы ничто не резалось ближней плоскостью.
    pub ortho_back: f32,
    #[reflect(ignore)]
    state: RigState,
}

/// Где камера сейчас (догоняет цель) и что с ней происходит.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct RigState {
    ready: bool,
    target: Vec3,
    distance: f32,
    yaw: f32,
    pitch: f32,
    flight: Option<Flight>,
    /// Сила тряски 0..1, гаснет сама.
    trauma: f32,
    shake_time: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Flight {
    from: Vec3,
    to: Vec3,
    from_distance: f32,
    to_distance: f32,
    seconds: f32,
    elapsed: f32,
}

impl CameraRig {
    pub fn new(target: Vec3, distance: f32) -> Self {
        Self {
            target,
            distance,
            yaw: 0.35,
            pitch: -0.25,
            min_distance: 0.3,
            max_distance: 200.0,
            min_pitch: -1.5,
            max_pitch: 1.5,
            bounds: None,
            follow: None,
            follow_offset: Vec3::ZERO,
            smoothing: 0.12,
            controls: RigControls::default(),
            ortho_back: 300.0,
            state: RigState::default(),
        }
    }

    /// Плавный перелёт к точке (и расстоянию) за `seconds`. Следование снимается.
    pub fn fly_to(&mut self, target: Vec3, distance: Option<f32>, seconds: f32) {
        self.follow = None;
        let (from, from_distance) = if self.state.ready {
            (self.state.target, self.state.distance)
        } else {
            (self.target, self.distance)
        };
        let to_distance = distance.unwrap_or(self.distance);
        self.state.flight = Some(Flight {
            from,
            to: target,
            from_distance,
            to_distance,
            seconds: seconds.max(1e-3),
            elapsed: 0.0,
        });
        self.target = target;
        self.distance = to_distance;
    }

    /// Тряска: `amount` 0..1 добавляется к текущей и гаснет примерно за секунду.
    pub fn shake(&mut self, amount: f32) {
        self.state.trauma = (self.state.trauma + amount.max(0.0)).min(1.0);
    }

    /// Встать в цель сразу, без догоняния.
    pub fn snap(&mut self) {
        self.state.ready = false;
        self.state.flight = None;
    }

    /// Летит ли камера к точке.
    pub fn flying(&self) -> bool {
        self.state.flight.is_some()
    }

    /// Где камера смотрит сейчас (догоняя цель).
    pub fn current_target(&self) -> Vec3 {
        if self.state.ready {
            self.state.target
        } else {
            self.target
        }
    }

    /// Поворот вокруг вертикали сейчас — «вперёд» для управления персонажем.
    pub fn current_yaw(&self) -> f32 {
        if self.state.ready {
            self.state.yaw
        } else {
            self.yaw
        }
    }

    fn clamp_goal(&mut self) {
        self.distance = self
            .distance
            .clamp(self.min_distance, self.max_distance.max(self.min_distance));
        self.pitch = self
            .pitch
            .clamp(self.min_pitch, self.max_pitch.max(self.min_pitch));
        if let Some(bounds) = self.bounds {
            self.target = self.target.clamp(bounds.min, bounds.max.max(bounds.min));
        }
    }

    /// Шаг: цель → текущее, `dt` секунд; `follow` — позиция сущности следования.
    fn step(&mut self, dt: f32, follow: Option<Vec3>) {
        if let Some(position) = follow {
            self.target = position + self.follow_offset;
        }
        self.clamp_goal();
        if !self.state.ready {
            self.state = RigState {
                ready: true,
                target: self.target,
                distance: self.distance,
                yaw: self.yaw,
                pitch: self.pitch,
                ..self.state
            };
        }
        let state = &mut self.state;
        if let Some(flight) = &mut state.flight {
            flight.elapsed += dt;
            let t = (flight.elapsed / flight.seconds).clamp(0.0, 1.0);
            // Плавно трогается и плавно садится
            let k = t * t * (3.0 - 2.0 * t);
            state.target = flight.from.lerp(flight.to, k);
            state.distance = flight.from_distance + (flight.to_distance - flight.from_distance) * k;
            if t >= 1.0 {
                state.flight = None;
            }
        } else {
            state.target = smooth(state.target, self.target, dt, self.smoothing);
            state.distance = smooth_f(state.distance, self.distance, dt, self.smoothing);
        }
        state.yaw = smooth_f(state.yaw, self.yaw, dt, self.smoothing);
        state.pitch = smooth_f(state.pitch, self.pitch, dt, self.smoothing);
        // Тряска гаснет линейно
        state.trauma = (state.trauma - dt * 1.2).max(0.0);
        state.shake_time += dt;
    }

    /// Поворот и позиция камеры из текущего состояния (с тряской).
    fn pose(&self, ortho: bool) -> (Quat, Vec3) {
        let s = &self.state;
        // Тряска — квадрат силы: слабая почти незаметна, сильная резкая
        let amount = s.trauma * s.trauma;
        let wobble = |seed: f32| {
            let t = s.shake_time * 23.0 + seed;
            (t.sin() * 0.6 + (t * 1.7 + 1.3).sin() * 0.4) * amount
        };
        let rotation = Quat::from_rotation_y(s.yaw + wobble(0.0) * 0.04)
            * Quat::from_rotation_x(s.pitch + wobble(5.0) * 0.04)
            * Quat::from_rotation_z(wobble(9.0) * 0.03);
        let back = if ortho {
            s.distance + self.ortho_back
        } else {
            s.distance
        };
        (rotation, s.target + rotation * Vec3::new(0.0, 0.0, back))
    }
}

/// Экспонента «догоняния»: за `tau` секунд проходит 63 % пути, результат не зависит от того,
/// как `dt` разбит на кадры.
pub fn smooth_f(current: f32, goal: f32, dt: f32, tau: f32) -> f32 {
    if tau <= 0.0 {
        return goal;
    }
    current + (goal - current) * (1.0 - (-dt / tau).exp())
}

fn smooth(current: Vec3, goal: Vec3, dt: f32, tau: f32) -> Vec3 {
    if tau <= 0.0 {
        return goal;
    }
    current + (goal - current) * (1.0 - (-dt / tau).exp())
}

fn bind_default_actions(mut actions: Option<ResMut<Actions>>) {
    let Some(actions) = actions.as_deref_mut() else {
        return;
    };
    // Игра могла привязать своё раньше — тогда не трогаем
    if !actions.is_bound("camera.zoom_in") && !actions.is_bound("camera.zoom_out") {
        actions.bind("camera.zoom_in", Key::Q);
        actions.bind("camera.zoom_out", Key::E);
    }
}

/// Ввод за кадр в изменения цели.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Gesture {
    /// Пиксели.
    orbit: Vec2,
    /// Пиксели.
    pan: Vec2,
    /// Доля: 0.1 — на 10 % ближе.
    zoom: f32,
}

fn gesture(input: &Input, actions: Option<&Actions>, dt: f32) -> Gesture {
    let mut g = Gesture::default();
    let free = input.pointer_free();
    if free && input.button_down(MouseButton::Left) {
        g.orbit += input.cursor_delta();
    }
    if free && (input.button_down(MouseButton::Right) || input.button_down(MouseButton::Middle)) {
        g.pan += input.cursor_delta();
    }
    // Два пальца по тачпаду: «тянем» сцену за пальцами
    g.orbit -= input.trackpad_scroll();
    g.zoom += input.scroll() * 0.1 + input.trackpad_pinch();
    // Экран: один палец вращает, два — щипок и сдвиг
    if let Some(drag) = input.drag_delta() {
        g.orbit += drag;
    }
    if let Some(pinch) = input.pinch_delta() {
        g.zoom += pinch * 0.005;
        let mut touches = input.touches();
        if let (Some(a), Some(b)) = (touches.next(), touches.next()) {
            g.pan += (a.position + b.position - a.previous - b.previous) * 0.5;
        }
    }
    // Геймпад (Б-27): правый стик вращает (вверх — взгляд вверх), курки — зум
    let stick = input.stick(Stick::Right);
    g.orbit += Vec2::new(stick.x, -stick.y) * STICK_SPEED * dt;
    g.zoom +=
        (input.pad_axis(GamepadAxis::RightTrigger) - input.pad_axis(GamepadAxis::LeftTrigger)) * dt;
    if let Some(actions) = actions {
        if actions.down("camera.zoom_in") {
            g.zoom += dt;
        }
        if actions.down("camera.zoom_out") {
            g.zoom -= dt;
        }
    }
    g
}

/// Радиан поворота на пиксель жеста.
const ROTATE: f32 = 0.006;

/// Стик до упора — как мышь на столько пикселей в секунду (~2.7 рад/с).
const STICK_SPEED: f32 = 450.0;

fn rig_input(
    input: Option<Res<Input>>,
    actions: Option<Res<Actions>>,
    time: Res<Time>,
    mut rigs: Query<&mut CameraRig>,
) {
    let Some(input) = input else {
        return;
    };
    let g = gesture(&input, actions.as_deref(), time.delta_secs());
    if g == Gesture::default() {
        return;
    }
    for mut rig in &mut rigs {
        let controls = rig.controls;
        if controls.orbit {
            rig.yaw -= g.orbit.x * ROTATE;
            rig.pitch -= g.orbit.y * ROTATE;
        }
        if controls.zoom {
            rig.distance *= 1.0 - g.zoom;
        }
        if controls.pan && g.pan != Vec2::ZERO && rig.follow.is_none() {
            // Сдвиг по земле: вправо и «вперёд» от камеры; на пиксель — доля расстояния
            let turn = Quat::from_rotation_y(rig.current_yaw());
            let (right, forward) = (turn * Vec3::X, turn * Vec3::NEG_Z);
            let scale = rig.distance * 0.0015;
            let delta = (-right * g.pan.x + forward * g.pan.y) * scale;
            rig.target += delta;
            rig.state.flight = None;
        }
        rig.clamp_goal();
    }
}

fn rig_apply(
    time: Res<Time>,
    globals: Query<&GlobalTransform>,
    mut rigs: Query<(&mut CameraRig, &mut Transform, Option<&mut Camera>)>,
) {
    let dt = time.delta_secs();
    for (mut rig, mut transform, camera) in &mut rigs {
        let follow = rig
            .follow
            .and_then(|e| globals.get(e).ok())
            .map(GlobalTransform::translation);
        rig.step(dt, follow);
        let mut ortho = false;
        if let Some(mut camera) = camera
            && let Projection::Orthographic { size } = camera.projection
        {
            ortho = true;
            // Тот же кадр, что у перспективы на этом расстоянии
            let wanted = 2.0 * rig.state.distance * (camera.fov * 0.5).tan();
            if (wanted - size).abs() > 1e-4 {
                camera.projection = Projection::Orthographic { size: wanted };
            }
        }
        let (rotation, translation) = rig.pose(ortho);
        if transform.translation != translation || transform.rotation != rotation {
            transform.translation = translation;
            transform.rotation = rotation;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoothing_converges_and_ignores_frame_split() {
        // 63 % за tau
        let one = smooth_f(0.0, 1.0, 0.2, 0.2);
        assert!((one - 0.632).abs() < 1e-3, "{one}");
        // Секунда одним шагом и 60 шагами — одно и то же
        let mut many = 0.0;
        for _ in 0..60 {
            many = smooth_f(many, 10.0, 1.0 / 60.0, 0.3);
        }
        let single = smooth_f(0.0, 10.0, 1.0, 0.3);
        assert!((many - single).abs() < 1e-3, "{many} vs {single}");
        assert!(
            (smooth_f(3.0, 7.0, 0.01, 0.0) - 7.0).abs() < 1e-6,
            "0 — сразу"
        );
    }

    #[test]
    fn limits_and_bounds_hold() {
        let mut rig = CameraRig::new(Vec3::ZERO, 10.0);
        rig.bounds = Some(RigBounds {
            min: Vec3::new(-5.0, 0.0, -5.0),
            max: Vec3::new(5.0, 0.0, 5.0),
        });
        rig.min_distance = 2.0;
        rig.max_distance = 30.0;
        rig.target = Vec3::new(100.0, 3.0, -100.0);
        rig.distance = 500.0;
        rig.pitch = -3.0;
        rig.step(1.0 / 60.0, None);
        assert_eq!(rig.target, Vec3::new(5.0, 0.0, -5.0));
        assert!((rig.distance - 30.0).abs() < 1e-6);
        assert!((rig.pitch - rig.min_pitch).abs() < 1e-6);
        // Следование не уводит за границу
        rig.step(1.0 / 60.0, Some(Vec3::new(-50.0, 0.0, 0.0)));
        assert_eq!(rig.target, Vec3::new(-5.0, 0.0, 0.0));
    }

    #[test]
    fn follow_catches_up_smoothly() {
        let mut rig = CameraRig::new(Vec3::ZERO, 5.0);
        rig.follow_offset = Vec3::Y;
        rig.step(1.0 / 60.0, Some(Vec3::ZERO));
        let mut previous = rig.current_target().x;
        for _ in 0..120 {
            rig.step(1.0 / 60.0, Some(Vec3::new(10.0, 0.0, 0.0)));
            let x = rig.current_target().x;
            assert!(x >= previous, "без рывков назад");
            previous = x;
        }
        assert!((rig.current_target() - Vec3::new(10.0, 1.0, 0.0)).length() < 1e-3);
    }

    #[test]
    fn flight_lands_exactly_and_eases() {
        let mut rig = CameraRig::new(Vec3::ZERO, 5.0);
        rig.step(1.0 / 60.0, None);
        rig.fly_to(Vec3::new(10.0, 0.0, 0.0), Some(8.0), 1.0);
        assert!(rig.flying());
        rig.step(0.1, None);
        let early = rig.current_target().x;
        assert!(early > 0.0 && early < 1.0, "трогается плавно: {early}");
        rig.step(0.4, None);
        let middle = rig.current_target().x;
        assert!(
            (middle - 5.0).abs() < 0.01,
            "середина пути на середине времени: {middle}"
        );
        rig.step(0.6, None);
        assert!(!rig.flying());
        assert_eq!(rig.current_target(), Vec3::new(10.0, 0.0, 0.0));
        assert!((rig.state.distance - 8.0).abs() < 1e-6);
    }

    #[test]
    fn shake_moves_view_only_and_fades() {
        let mut rig = CameraRig::new(Vec3::ZERO, 5.0);
        rig.step(1.0 / 60.0, None);
        let (calm, _) = rig.pose(false);
        rig.shake(1.0);
        rig.step(0.05, None);
        let (shaken, _) = rig.pose(false);
        assert!(calm.angle_between(shaken) > 1e-3, "трясёт");
        assert_eq!(rig.current_target(), Vec3::ZERO, "цель не сдвинулась");
        for _ in 0..90 {
            rig.step(1.0 / 60.0, None);
        }
        let (after, _) = rig.pose(false);
        assert!(calm.angle_between(after) < 1e-5, "погасла");
    }
}
