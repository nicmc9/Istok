//! LOD анимации (АН-16): далёкие персонажи считают позу реже, невидимые — только время.
//!
//! Перед выборкой поз `plan_lod` решает для каждого проигрывателя:
//! - **вблизи** (до `anim.lod_distance`) — поза каждый шаг;
//! - **дальше** — каждые 2, 4, 8 шагов (на каждом удвоении расстояния). Пропущенное время
//!   копится и проходит одним шагом: события и root motion не теряются, переходы не ломаются;
//! - **вне камеры** — время, события и свойства идут, а позы нет: кости никто не видит.
//!   С root motion так нельзя (персонаж бы встал) — он считается как далёкий видимый;
//! - **бюджет** (`anim.lod_budget`) — сколько поз за шаг всего; лишние, самые дальние, ждут.
//!
//! Шаг обновления у соседей разнесён по номеру сущности: толпа не считается вся в один шаг.
//! Без камеры LOD не действует — всё как раньше.

use engine_core::{CVar, FixedTime};
use engine_ecs::prelude::*;
use engine_math::Vec3;

use crate::{AnimationPlayer, Camera, GlobalTransform};

pub static ANIM_LOD: CVar<bool> = CVar::new(
    "anim.lod",
    true,
    "LOD анимации: далёкие персонажи считают позу реже, невидимые — только время",
);
pub static ANIM_LOD_DISTANCE: CVar<f32> = CVar::new(
    "anim.lod_distance",
    15.0,
    "До этого расстояния, м, поза каждый шаг; дальше — каждые 2, 4, 8 шагов",
);
/// Замедление анимации для отладки (АН-18): множитель шага логики у проигрывателей,
/// аниматоров и IK. Физика и остальная игра идут как обычно.
pub static ANIM_TIME_SCALE: CVar<f32> = CVar::new(
    "anim.time_scale",
    1.0,
    "Скорость времени анимации: 0.1 — замедление в 10 раз, 0 — стоп (отладка)",
);

/// Шаг анимации: шаг логики × `anim.time_scale`.
pub(crate) fn animation_step(fixed: &FixedTime) -> f32 {
    fixed.step_secs() * ANIM_TIME_SCALE.get().max(0.0)
}

pub static ANIM_LOD_BUDGET: CVar<u32> = CVar::new(
    "anim.lod_budget",
    0,
    "Сколько поз считать за шаг, 0 — без ограничения. Не попавшие (дальние) ждут",
);

/// Запас на размер персонажа при проверке видимости, м. С запасом: лучше посчитать лишнего
/// персонажа, чем заморозить видимого.
const RADIUS: f32 = 3.0;
/// Соотношение сторон, которое конус обзора покрывает по длинной стороне экрана.
const WIDEST_ASPECT: f32 = 2.4;

/// Что проигрыватель делает на этом шаге.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Lod {
    /// Раз в сколько шагов считается поза.
    pub(crate) interval: u8,
    pub(crate) visible: bool,
    /// Поза считается на этом шаге.
    pub(crate) due: bool,
    /// Шаги, которые копятся до следующей позы, секунды.
    pub(crate) pending: f32,
    /// Что было на этом шаге.
    pub(crate) done: Done,
    distance: f32,
}

/// Что проигрыватель сделал на шаге.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Done {
    /// Ничего: время копится до шага с позой.
    Waiting,
    /// Шло время (события настоящие), позы нет.
    Time,
    /// Посчитана поза: её можно писать в кости и править IK.
    Pose,
}

impl Lod {
    pub(crate) fn posed(&self) -> bool {
        self.done == Done::Pose
    }

    pub(crate) fn advanced(&self) -> bool {
        self.done != Done::Waiting
    }
}

impl Default for Lod {
    fn default() -> Self {
        Self {
            interval: 1,
            visible: true,
            due: true,
            pending: 0.0,
            done: Done::Waiting,
            distance: 0.0,
        }
    }
}

/// Раз в сколько шагов поза на расстоянии `distance`.
pub(crate) fn interval_for(distance: f32, near: f32) -> u8 {
    if near <= 0.0 || distance < near {
        1
    } else if distance < near * 2.0 {
        2
    } else if distance < near * 4.0 {
        4
    } else {
        8
    }
}

/// Обзор камеры: конус (вершина, ось, половина угла по длинной стороне экрана) или, у орто,
/// коробка (ИГ-04).
#[derive(Debug, Clone, Copy)]
struct View {
    eye: Vec3,
    forward: Vec3,
    half_angle: f32,
    /// Орто: поворот камеры и половина видимой высоты.
    ortho: Option<(engine_math::Quat, f32)>,
    /// Орто: расстояние, на котором перспектива с тем же углом видит ту же высоту, — им
    /// меряется LOD (размер на экране зависит от высоты вида, а не от удаления).
    ortho_distance: f32,
}

impl View {
    fn new(camera: &Camera, global: &GlobalTransform) -> Self {
        let (_, rotation, eye) = global.0.to_scale_rotation_translation();
        let half_short = camera.fov * 0.5;
        let half_angle = (half_short.tan() * WIDEST_ASPECT).atan();
        let ortho = match camera.projection {
            crate::Projection::Perspective => None,
            // Видимая высота по меньшей стороне — с запасом на любой экран
            crate::Projection::Orthographic { size } => Some((rotation, size.max(1e-3) * 0.5)),
        };
        let ortho_distance = ortho.map_or(0.0, |(_, half)| half / half_short.tan().max(1e-3));
        Self {
            eye,
            forward: (rotation * -Vec3::Z).normalize_or(-Vec3::Z),
            half_angle,
            ortho,
            ortho_distance,
        }
    }

    /// Расстояние для LOD.
    fn distance(&self, point: Vec3) -> f32 {
        if self.ortho.is_some() {
            self.ortho_distance
        } else {
            point.distance(self.eye)
        }
    }

    /// Сфера `RADIUS` вокруг точки задевает конус (у орто — коробку).
    fn sees(&self, point: Vec3) -> bool {
        let to = point - self.eye;
        if let Some((rotation, half)) = self.ortho {
            let local = rotation.inverse() * to;
            return local.z <= RADIUS
                && local.y.abs() <= half * WIDEST_ASPECT + RADIUS
                && local.x.abs() <= half * WIDEST_ASPECT + RADIUS;
        }
        let distance = to.length();
        if distance <= RADIUS {
            return true;
        }
        let margin = (RADIUS / distance).asin();
        to.angle_between(self.forward) <= self.half_angle + margin
    }
}

/// Перед выборкой поз: кому на этом шаге считать позу.
pub(crate) fn plan_lod(
    fixed: Res<FixedTime>,
    cameras: Query<(&Camera, &GlobalTransform)>,
    mut players: Query<(Entity, &mut AnimationPlayer, Option<&GlobalTransform>)>,
    mut due: Local<Vec<(f32, Entity)>>,
) {
    let _zone = tracing::trace_span!("plan_lod").entered();
    let view = cameras
        .iter()
        .min_by_key(|(camera, _)| camera.order)
        .map(|(camera, global)| View::new(camera, global))
        .filter(|_| ANIM_LOD.get());
    let near = ANIM_LOD_DISTANCE.get();
    let step = fixed.steps_total();
    due.clear();
    for (entity, mut player, global) in &mut players {
        let has_root = player.root.is_some();
        let lod = &mut player.lod;
        let (Some(view), Some(global)) = (view, global) else {
            *lod = Lod {
                pending: lod.pending,
                ..Lod::default()
            };
            continue;
        };
        let point = global.translation();
        lod.distance = view.distance(point);
        lod.interval = interval_for(lod.distance, near);
        // С root motion персонаж двигается сам: без позы он бы встал, поэтому «видим»
        lod.visible = view.sees(point) || has_root;
        // Шаг обновления разнесён по номеру сущности: толпа не считается в один шаг
        let phase = u64::from(entity.index_u32());
        lod.due = lod.visible && (step + phase).is_multiple_of(u64::from(lod.interval));
        if lod.due {
            due.push((lod.distance, entity));
        }
    }
    // Бюджет: лишние, самые дальние, ждут следующего шага
    let budget = usize::try_from(ANIM_LOD_BUDGET.get()).unwrap_or(usize::MAX);
    if budget > 0 && due.len() > budget {
        due.sort_by(|a, b| a.0.total_cmp(&b.0));
        for &(_, entity) in &due[budget..] {
            if let Ok((_, mut player, _)) = players.get_mut(entity) {
                player.lod.due = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_doubles_with_distance() {
        let near = 15.0;
        let got: Vec<u8> = [0.0, 14.0, 16.0, 31.0, 59.0, 61.0, 500.0]
            .iter()
            .map(|&d| interval_for(d, near))
            .collect();
        assert_eq!(got, [1, 1, 2, 4, 4, 8, 8]);
        assert_eq!(
            interval_for(100.0, 0.0),
            1,
            "0 — LOD по расстоянию выключен"
        );
    }

    /// Орто: видно коробку вида на любой глубине впереди; LOD — по высоте вида, не по удалению.
    #[test]
    fn ortho_view_is_a_box() {
        let camera = Camera {
            projection: crate::Projection::Orthographic { size: 20.0 },
            ..Camera::default()
        };
        let global = GlobalTransform(engine_math::Mat4::IDENTITY);
        let view = View::new(&camera, &global);
        assert!(view.sees(Vec3::new(0.0, 0.0, -500.0)), "далеко впереди");
        assert!(
            view.sees(Vec3::new(15.0, 0.0, -50.0)),
            "сбоку в широком экране"
        );
        assert!(!view.sees(Vec3::new(60.0, 0.0, -50.0)), "за краем коробки");
        assert!(!view.sees(Vec3::new(0.0, 0.0, 50.0)), "сзади");
        let near = view.distance(Vec3::new(0.0, 0.0, -10.0));
        let far = view.distance(Vec3::new(0.0, 0.0, -1000.0));
        assert!(
            (near - far).abs() < 1e-6 && near > 15.0 && near < 30.0,
            "{near}"
        );
    }

    #[test]
    fn view_cone_sees_ahead_and_not_behind() {
        let camera = Camera::default();
        let global = GlobalTransform(engine_math::Mat4::IDENTITY);
        let view = View::new(&camera, &global);
        assert!(view.sees(Vec3::new(0.0, 0.0, -50.0)), "впереди");
        assert!(
            view.sees(Vec3::new(40.0, 0.0, -50.0)),
            "сбоку в широком экране"
        );
        assert!(!view.sees(Vec3::new(0.0, 0.0, 50.0)), "сзади");
        assert!(
            view.sees(Vec3::new(0.0, 0.0, 2.0)),
            "рядом — с запасом на размер"
        );
    }
}
