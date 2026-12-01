//! Бэкенд физики на `rapier3d` (R2-09).
//!
//! ```ignore
//! App::new().add_plugin(RapierPhysicsPlugin) // + компоненты из engine_physics
//! ```
//!
//! Типы rapier наружу не выходят: всё общение — через трейт `PhysicsBackend`. Математика
//! rapier — glam другой версии, поэтому векторы на границе переводятся через массивы
//! (это копирование 12–16 байт, не дороже обычного присваивания).

use std::collections::HashMap;
use std::sync::Mutex;

use engine_core::{App, Plugin};
use engine_ecs::prelude::*;
use engine_math::{Quat, Vec3};
use engine_physics::{
    BodyDesc, CharacterController, CharacterMove, ColliderShape, CollisionEvent, CollisionGroups,
    Joint, JointKind, PHYSICS_ENABLED, Physics, PhysicsBackend, PhysicsPlugin, Pose, RayFilter,
    RayHit, RigidBody, Velocity,
};
use rapier3d::control as kcc;
use rapier3d::prelude as rp;

/// Подключает физику с бэкендом rapier.
#[derive(Debug, Default)]
pub struct RapierPhysicsPlugin;

impl Plugin for RapierPhysicsPlugin {
    fn build(&self, app: &mut App) {
        app.register_cvar(&PHYSICS_ENABLED);
        if !PHYSICS_ENABLED.get() {
            tracing::info!("Физика выключена (physics.enabled)");
            return;
        }
        app.insert_resource(Physics::new(RapierBackend::default()))
            .add_plugin(PhysicsPlugin);
    }
}

/// Мир rapier и соответствие сущностей его телам.
#[derive(Default)]
pub struct RapierBackend {
    world: rp::PhysicsWorld,
    bodies: HashMap<Entity, rp::RigidBodyHandle>,
    /// Суставы по сущности, на которой компонент. Хэндла нет, пока нет одного из тел;
    /// rapier удаляет суставы вместе с телом, поэтому описание хранится здесь.
    joints: HashMap<Entity, JointSlot>,
    /// Касания персонажа за шаг — буфер переиспользуется.
    character_hits: Vec<kcc::CharacterCollision>,
}

struct JointSlot {
    joint: Joint,
    handle: Option<rp::ImpulseJointHandle>,
}

// ---------- перевод типов на границе ----------

fn to_rp(v: Vec3) -> rp::Vector {
    rp::Vector::from_array(v.to_array())
}

fn from_rp(v: rp::Vector) -> Vec3 {
    Vec3::from_array(v.to_array())
}

fn pose_to_rp(pose: Pose) -> rp::Pose {
    rp::Pose::from_parts(
        to_rp(pose.translation),
        rp::Rotation::from_array(pose.rotation.to_array()),
    )
}

fn groups_to_rp(groups: CollisionGroups) -> rp::InteractionGroups {
    rp::InteractionGroups::new(
        rp::Group::from_bits_retain(groups.memberships),
        rp::Group::from_bits_retain(groups.filter),
        rp::InteractionTestMode::And,
    )
}

fn pose_from_rp(pose: &rp::Pose) -> Pose {
    Pose {
        translation: from_rp(pose.translation),
        rotation: Quat::from_array(pose.rotation.to_array()),
    }
}

/// Сущность хранится в `user_data` тела и коллайдера — так события и лучи rapier
/// переводятся обратно в сущности без отдельной таблицы.
fn entity_bits(entity: Entity) -> u128 {
    u128::from(entity.to_bits())
}

fn entity_from(user_data: u128) -> Option<Entity> {
    Entity::try_from_bits(u64::try_from(user_data).ok()?)
}

fn collider_builder(desc: &BodyDesc) -> Option<rp::ColliderBuilder> {
    let builder = match &desc.collider.shape {
        ColliderShape::Cuboid { half_extents: h } => rp::ColliderBuilder::cuboid(h.x, h.y, h.z),
        ColliderShape::Ball { radius } => rp::ColliderBuilder::ball(*radius),
        ColliderShape::Capsule {
            half_height,
            radius,
        } => rp::ColliderBuilder::capsule_y(*half_height, *radius),
        ColliderShape::TriMesh { vertices, indices } => {
            let vertices = vertices.iter().map(|v| to_rp(*v)).collect();
            match rp::ColliderBuilder::trimesh(vertices, indices.clone()) {
                Ok(builder) => builder,
                Err(error) => {
                    tracing::error!("Коллайдер из меша не создан: {error}");
                    return None;
                }
            }
        }
    };
    Some(
        builder
            .friction(desc.collider.friction)
            .restitution(desc.collider.restitution)
            .density(desc.collider.density)
            .sensor(desc.collider.sensor)
            .translation(to_rp(desc.collider.offset))
            .collision_groups(groups_to_rp(desc.groups))
            .active_events(rp::ActiveEvents::COLLISION_EVENTS),
    )
}

impl std::fmt::Debug for RapierBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RapierBackend")
            .field("bodies", &self.bodies.len())
            .finish_non_exhaustive()
    }
}

impl PhysicsBackend for RapierBackend {
    fn add_body(&mut self, entity: Entity, desc: &BodyDesc) {
        let builder = match desc.kind {
            RigidBody::Dynamic => rp::RigidBodyBuilder::dynamic(),
            RigidBody::Fixed => rp::RigidBodyBuilder::fixed(),
            RigidBody::Kinematic => rp::RigidBodyBuilder::kinematic_position_based(),
        };
        let body = builder
            .pose(pose_to_rp(desc.pose))
            .linvel(to_rp(desc.velocity.linear))
            .angvel(to_rp(desc.velocity.angular))
            .linear_damping(desc.damping.linear)
            .angular_damping(desc.damping.angular)
            .ccd_enabled(desc.ccd)
            .user_data(entity_bits(entity));
        let handle = match collider_builder(desc) {
            Some(collider) => {
                self.world
                    .insert(body, collider.user_data(entity_bits(entity)))
                    .0
            }
            // Без формы тело всё равно создаётся: компоненты сущности остаются рабочими
            None => self.world.insert_body(body),
        };
        self.bodies.insert(entity, handle);
        self.restore_joints(entity);
    }

    fn remove_body(&mut self, entity: Entity) {
        if let Some(handle) = self.bodies.remove(&entity) {
            // rapier удаляет суставы тела вместе с ним — описания остаются ждать
            self.world.remove_body(handle);
            for (owner, slot) in &mut self.joints {
                if *owner == entity || slot.joint.target == entity {
                    slot.handle = None;
                }
            }
        }
    }

    fn set_pose(&mut self, entity: Entity, pose: Pose) {
        let Some(body) = self
            .bodies
            .get(&entity)
            .and_then(|h| self.world.bodies.get_mut(*h))
        else {
            return;
        };
        if body.is_kinematic() {
            body.set_next_kinematic_position(pose_to_rp(pose));
        } else {
            body.set_position(pose_to_rp(pose), true);
        }
    }

    fn set_velocity(&mut self, entity: Entity, velocity: Velocity) {
        if let Some(body) = self
            .bodies
            .get(&entity)
            .and_then(|h| self.world.bodies.get_mut(*h))
        {
            body.set_linvel(to_rp(velocity.linear), true);
            body.set_angvel(to_rp(velocity.angular), true);
        }
    }

    fn apply_impulse(&mut self, entity: Entity, linear: Vec3, angular: Vec3) {
        if let Some(body) = self
            .bodies
            .get(&entity)
            .and_then(|h| self.world.bodies.get_mut(*h))
        {
            body.apply_impulse(to_rp(linear), true);
            body.apply_torque_impulse(to_rp(angular), true);
        }
    }

    fn step(&mut self, dt: f32, gravity: Vec3, events: &mut Vec<CollisionEvent>) {
        self.world.integration_parameters.dt = dt;
        self.world.gravity = to_rp(gravity);
        let collector = Collector::default();
        self.world.step_with_events(&(), &collector);
        let raw = collector
            .events
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Пары коллайдеров → пары сущностей
        let colliders = &self.world.colliders;
        let entity = |handle: rp::ColliderHandle| {
            colliders.get(handle).and_then(|c| entity_from(c.user_data))
        };
        events.extend(raw.into_iter().filter_map(|event| {
            let (a, b) = (entity(event.collider1())?, entity(event.collider2())?);
            let sensor = event.sensor();
            Some(if event.started() {
                CollisionEvent::Started { a, b, sensor }
            } else {
                CollisionEvent::Stopped { a, b, sensor }
            })
        }));
    }

    fn for_each_moved(&self, f: &mut dyn FnMut(Entity, Pose, Velocity)) {
        for (_, body) in self.world.active_bodies() {
            if !body.is_dynamic() {
                continue;
            }
            let Some(entity) = entity_from(body.user_data) else {
                continue;
            };
            let velocity = Velocity {
                linear: from_rp(body.linvel()),
                angular: from_rp(body.angvel()),
            };
            f(entity, pose_from_rp(body.position()), velocity);
        }
    }

    fn raycast(
        &self,
        origin: Vec3,
        direction: Vec3,
        max_distance: f32,
        ray_filter: &RayFilter,
    ) -> Option<RayHit> {
        let direction = direction.try_normalize()?;
        let ray = rp::Ray::new(to_rp(origin), to_rp(direction));
        let mut filter = rp::QueryFilter::default().groups(groups_to_rp(ray_filter.groups));
        if !ray_filter.sensors {
            filter = filter.exclude_sensors();
        }
        if let Some(handle) = ray_filter.exclude.and_then(|e| self.bodies.get(&e)) {
            filter = filter.exclude_rigid_body(*handle);
        }
        let (handle, hit) = self
            .world
            .cast_ray_and_get_normal(&ray, max_distance, true, filter)?;
        let entity = entity_from(self.world.colliders.get(handle)?.user_data)?;
        Some(RayHit {
            entity,
            distance: hit.time_of_impact,
            point: origin + direction * hit.time_of_impact,
            normal: from_rp(hit.normal),
        })
    }

    fn set_joint(&mut self, entity: Entity, joint: &Joint) {
        self.remove_joint(entity);
        self.joints.insert(
            entity,
            JointSlot {
                joint: joint.clone(),
                handle: None,
            },
        );
        self.create_joint(entity);
    }

    fn remove_joint(&mut self, entity: Entity) {
        if let Some(handle) = self.joints.remove(&entity).and_then(|slot| slot.handle) {
            self.world.remove_impulse_joint(handle);
        }
    }

    fn move_character(
        &mut self,
        entity: Entity,
        controller: &CharacterController,
        pose: Pose,
        movement: Vec3,
        dt: f32,
    ) -> Option<CharacterMove> {
        let body = *self.bodies.get(&entity)?;
        let collider = self
            .world
            .bodies
            .get(body)?
            .colliders()
            .first()
            .and_then(|handle| self.world.colliders.get(*handle))?;
        // [Rust] `SharedShape` — Arc: копия дешёвая и отпускает заимствование мира,
        // которое понадобится изменяемым для толчка тел
        let shape = collider.shared_shape().clone();
        // Форма сдвинута относительно тела (`Collider::offset`): контроллер двигает форму
        let shape_pose = pose_to_rp(pose) * *collider.position_wrt_parent()?;
        let groups = collider.collision_groups();
        let solver = kcc::KinematicCharacterController {
            up: rp::Vector::Y,
            offset: kcc::CharacterLength::Absolute(controller.offset.max(1e-4)),
            slide: true,
            autostep: (controller.step_height > 0.0).then_some(kcc::CharacterAutostep {
                max_height: kcc::CharacterLength::Absolute(controller.step_height),
                min_width: kcc::CharacterLength::Absolute(controller.step_width),
                include_dynamic_bodies: false,
            }),
            max_slope_climb_angle: controller.max_slope,
            min_slope_slide_angle: controller.slide_slope,
            snap_to_ground: (controller.snap_to_ground > 0.0)
                .then_some(kcc::CharacterLength::Absolute(controller.snap_to_ground)),
            ..kcc::KinematicCharacterController::default()
        };
        let filter = rp::QueryFilter::default()
            .exclude_sensors()
            .exclude_rigid_body(body)
            .groups(groups);
        let hits = &mut self.character_hits;
        hits.clear();
        let queries = self.world.query_pipeline_with_filter(filter);
        // rapier выталкивает форму из препятствий, только когда сдвиг нулевой; с тяжестью
        // он почти никогда не нулевой, и персонаж, появившийся вплотную к полу, тонет в нём
        // и застревает. Поэтому сначала отдельный проход без сдвига
        let unstuck = solver
            .move_shape(dt, &queries, &*shape, &shape_pose, rp::Vector::ZERO, |_| {})
            .translation;
        let shape_pose = rp::Pose::from_translation(unstuck) * shape_pose;
        let mut result =
            solver.move_shape(dt, &queries, &*shape, &shape_pose, to_rp(movement), |hit| {
                hits.push(hit);
            });
        result.translation += unstuck;
        if controller.push_mass > 0.0 && !self.character_hits.is_empty() {
            let world = &mut self.world;
            let mut queries = world.broad_phase.as_query_pipeline_mut(
                world.narrow_phase.query_dispatcher(),
                &mut world.bodies,
                &mut world.colliders,
                filter,
            );
            solver.solve_character_collision_impulses(
                dt,
                &mut queries,
                &*shape,
                controller.push_mass,
                &self.character_hits,
            );
        }
        Some(CharacterMove {
            translation: from_rp(result.translation),
            grounded: result.grounded,
        })
    }

    fn body_count(&self) -> usize {
        self.bodies.len()
    }
}

impl RapierBackend {
    /// Суставы, ждавшие тело `entity` (своё или второе), — создать, если оба тела есть.
    fn restore_joints(&mut self, entity: Entity) {
        let waiting: Vec<Entity> = self
            .joints
            .iter()
            .filter(|(owner, slot)| {
                slot.handle.is_none() && (**owner == entity || slot.joint.target == entity)
            })
            .map(|(owner, _)| *owner)
            .collect();
        for owner in waiting {
            self.create_joint(owner);
        }
    }

    fn create_joint(&mut self, entity: Entity) {
        let Some(slot) = self.joints.get_mut(&entity) else {
            return;
        };
        let (Some(&own), Some(&target)) = (
            self.bodies.get(&entity),
            self.bodies.get(&slot.joint.target),
        ) else {
            return; // ждём второе тело
        };
        let rotation = |handle| {
            self.world
                .bodies
                .get(handle)
                .map(|b: &rp::RigidBody| pose_from_rp(b.position()).rotation)
        };
        let (Some(own_rotation), Some(target_rotation)) = (rotation(own), rotation(target)) else {
            return;
        };
        // Тело `target` — первое в суставе rapier, своё — второе
        let joint = joint_to_rp(&slot.joint, target_rotation.inverse() * own_rotation);
        slot.handle = Some(self.world.insert_impulse_joint(target, own, joint));
    }
}

/// Сустав rapier. `relative` — поворот своего тела в осях тела `target` при создании:
/// с ним системы координат сустава на обоих телах совпадают, и текущее положение — нулевое.
fn joint_to_rp(joint: &Joint, relative: Quat) -> rp::GenericJoint {
    let rotation = |q: Quat| rp::Rotation::from_array(q.to_array());
    let (anchor1, anchor2) = (to_rp(joint.target_anchor), to_rp(joint.anchor));
    // Свободная ось петли и ползуна в rapier — X системы координат сустава
    let generic = |locked: rp::JointAxesMask, axis: Vec3| {
        let own = Quat::from_rotation_arc(Vec3::X, axis.normalize_or(Vec3::X));
        rp::GenericJointBuilder::new(locked)
            .local_frame1(rp::Pose::from_parts(anchor1, rotation(relative * own)))
            .local_frame2(rp::Pose::from_parts(anchor2, rotation(own)))
            .contacts_enabled(joint.collide)
    };
    let free = |builder: rp::GenericJointBuilder,
                axis: rp::JointAxis,
                limits: &Option<[f32; 2]>,
                motor: &Option<engine_physics::Motor>| {
        let mut builder = builder;
        if let Some(limits) = limits {
            builder = builder.limits(axis, *limits);
        }
        if let Some(motor) = motor {
            builder = builder
                .motor_velocity(axis, motor.speed, MOTOR_DAMPING)
                .motor_max_force(axis, motor.max_force);
        }
        builder
    };
    match &joint.kind {
        JointKind::Fixed => generic(rp::JointAxesMask::LOCKED_FIXED_AXES, Vec3::X).build(),
        JointKind::Ball => generic(rp::JointAxesMask::LOCKED_SPHERICAL_AXES, Vec3::X).build(),
        JointKind::Hinge {
            axis,
            limits,
            motor,
        } => free(
            generic(rp::JointAxesMask::LOCKED_REVOLUTE_AXES, *axis),
            rp::JointAxis::AngX,
            limits,
            motor,
        )
        .build(),
        JointKind::Slider {
            axis,
            limits,
            motor,
        } => free(
            generic(rp::JointAxesMask::LOCKED_PRISMATIC_AXES, *axis),
            rp::JointAxis::LinX,
            limits,
            motor,
        )
        .build(),
        JointKind::Rope { length } => rp::RopeJointBuilder::new(*length)
            .local_anchor1(anchor1)
            .local_anchor2(anchor2)
            .contacts_enabled(joint.collide)
            .build()
            .into(),
        JointKind::Spring {
            rest_length,
            stiffness,
            damping,
        } => rp::SpringJointBuilder::new(*rest_length, *stiffness, *damping)
            .local_anchor1(anchor1)
            .local_anchor2(anchor2)
            .contacts_enabled(joint.collide)
            .build()
            .into(),
    }
}

/// Насколько жёстко мотор держит скорость (коэффициент rapier при ошибке скорости).
const MOTOR_DAMPING: f32 = 1.0;

/// Сборщик событий столкновений за шаг. rapier вызывает обработчик через `&self` (возможно,
/// из нескольких потоков), поэтому накопление — под мьютексом; за шаг он берётся единицы раз.
#[derive(Default)]
struct Collector {
    events: Mutex<Vec<rp::CollisionEvent>>,
}

impl rp::EventHandler for Collector {
    fn handle_collision_event(
        &self,
        _bodies: &rp::RigidBodySet,
        _colliders: &rp::ColliderSet,
        event: rp::CollisionEvent,
        _contact_pair: Option<&rp::ContactPair>,
    ) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(event);
    }

    fn handle_contact_force_event(
        &self,
        _dt: f32,
        _bodies: &rp::RigidBodySet,
        _colliders: &rp::ColliderSet,
        _contact_pair: &rp::ContactPair,
        _total_force_magnitude: f32,
    ) {
    }

    fn handle_soft_body_tear_event(
        &self,
        _soft_bodies: &rp::SoftBodySet,
        _event: &rp::SoftBodyTearEvent,
    ) {
    }
}
