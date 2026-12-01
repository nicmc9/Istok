//! Суставы (Б-18): связь двух тел — петля двери, ось колеса, цепь, пружина, сцепка.
//!
//! Сустав — компонент [`Joint`] на одном из тел, второе тело — `target`. Оба тела — обычные
//! сущности с `RigidBody` и `Collider`; порядок появления не важен: бэкенд ждёт оба тела и
//! восстанавливает сустав, если тело пересоздано (новый коллайдер, масштаб).
//!
//! Точки крепления и оси — в метрах в осях своего тела (масштаб `Transform` на них не
//! действует). Взаимный поворот тел в момент создания сустава считается исходным: петля
//! открыта на столько, на сколько тела повёрнуты при создании, — это угол 0 для пределов.

use engine_ecs::prelude::*;
use engine_math::Vec3;

/// Сустав между телом этой сущности и телом `target`.
///
/// ```ignore
/// // Дверь на петле: ось петли — вертикаль, крепление — край двери
/// commands.spawn((
///     RigidBody::Dynamic,
///     Collider::cuboid(Vec3::new(0.5, 1.0, 0.05)),
///     Transform::from_xyz(0.5, 1.0, 0.0),
///     Joint::hinge(frame, Vec3::Y)
///         .with_anchors(Vec3::new(-0.5, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0))
///         .with_limits(0.0, 1.6),
/// ));
/// ```
#[derive(Component, Debug, Clone, PartialEq, Reflect)]
#[reflect(Component)]
pub struct Joint {
    /// Второе тело. Ссылка сохраняется в сцене номером, как `ChildOf`.
    pub target: Entity,
    pub kind: JointKind,
    /// Точка крепления на этом теле.
    pub anchor: Vec3,
    /// Точка крепления на теле `target`.
    pub target_anchor: Vec3,
    /// Сталкиваются ли тела, связанные суставом. По умолчанию нет: соседние звенья цепи
    /// и рэгдолла почти всегда пересекаются в местах крепления.
    pub collide: bool,
}

/// Вид сустава.
#[derive(Debug, Clone, PartialEq, Reflect)]
pub enum JointKind {
    /// Жёсткая сцепка: тела двигаются как одно.
    Fixed,
    /// Шаровой шарнир: точки крепления совпадают, поворот свободный (плечо, цепь).
    Ball,
    /// Петля: поворот вокруг оси `axis` (оси этого тела). Пределы угла — радианы.
    Hinge {
        axis: Vec3,
        limits: Option<[f32; 2]>,
        motor: Option<Motor>,
    },
    /// Ползун: сдвиг вдоль оси `axis` (оси этого тела) без поворота. Пределы — метры.
    Slider {
        axis: Vec3,
        limits: Option<[f32; 2]>,
        motor: Option<Motor>,
    },
    /// Верёвка: точки крепления не дальше `length`, ближе — свободно.
    Rope { length: f32 },
    /// Пружина между точками крепления.
    Spring {
        rest_length: f32,
        /// Жёсткость: сила на метр растяжения.
        stiffness: f32,
        /// Гашение колебаний: сила на метр в секунду.
        damping: f32,
    },
}

/// Мотор петли или ползуна: держит скорость `speed` (рад/с или м/с), прилагая не больше
/// `max_force`.
#[derive(Debug, Clone, Copy, PartialEq, Reflect)]
pub struct Motor {
    pub speed: f32,
    pub max_force: f32,
}

impl Joint {
    fn new(target: Entity, kind: JointKind) -> Self {
        Self {
            target,
            kind,
            anchor: Vec3::ZERO,
            target_anchor: Vec3::ZERO,
            collide: false,
        }
    }

    pub fn fixed(target: Entity) -> Self {
        Self::new(target, JointKind::Fixed)
    }

    pub fn ball(target: Entity) -> Self {
        Self::new(target, JointKind::Ball)
    }

    pub fn hinge(target: Entity, axis: Vec3) -> Self {
        Self::new(
            target,
            JointKind::Hinge {
                axis,
                limits: None,
                motor: None,
            },
        )
    }

    pub fn slider(target: Entity, axis: Vec3) -> Self {
        Self::new(
            target,
            JointKind::Slider {
                axis,
                limits: None,
                motor: None,
            },
        )
    }

    pub fn rope(target: Entity, length: f32) -> Self {
        Self::new(target, JointKind::Rope { length })
    }

    pub fn spring(target: Entity, rest_length: f32, stiffness: f32, damping: f32) -> Self {
        Self::new(
            target,
            JointKind::Spring {
                rest_length,
                stiffness,
                damping,
            },
        )
    }

    /// Точки крепления: на этом теле и на `target`.
    #[must_use]
    pub fn with_anchors(mut self, anchor: Vec3, target_anchor: Vec3) -> Self {
        self.anchor = anchor;
        self.target_anchor = target_anchor;
        self
    }

    /// Пределы петли (радианы) или ползуна (метры). У других видов ничего не меняет.
    #[must_use]
    pub fn with_limits(mut self, min: f32, max: f32) -> Self {
        if let JointKind::Hinge { limits, .. } | JointKind::Slider { limits, .. } = &mut self.kind {
            *limits = Some([min, max]);
        }
        self
    }

    /// Мотор петли или ползуна. У других видов ничего не меняет.
    #[must_use]
    pub fn with_motor(mut self, speed: f32, max_force: f32) -> Self {
        if let JointKind::Hinge { motor, .. } | JointKind::Slider { motor, .. } = &mut self.kind {
            *motor = Some(Motor { speed, max_force });
        }
        self
    }

    /// Тела сталкиваются между собой.
    #[must_use]
    pub fn colliding(mut self) -> Self {
        self.collide = true;
        self
    }
}

/// Новые и изменённые суставы → бэкенд, снятые — из бэкенда. Изменение компонента (мотор,
/// пределы) пересоздаёт сустав.
pub(crate) fn sync_joints(
    mut physics: ResMut<crate::Physics>,
    mut removed: RemovedComponents<Joint>,
    changed: Query<(Entity, &Joint), Changed<Joint>>,
) {
    let backend = physics.backend_mut();
    for entity in removed.read() {
        backend.remove_joint(entity);
    }
    for (entity, joint) in &changed {
        backend.set_joint(entity, joint);
    }
}
