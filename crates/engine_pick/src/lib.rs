//! Выбор объектов лучом из камеры (ИГ-05), без физики.
//!
//! ```ignore
//! world.spawn((SceneRoot(orc), Transform::default(), Pickable::default()));
//!
//! fn select(mut picked: MessageReader<Picked>) {
//!     for pick in picked.read() {
//!         match pick.hit {
//!             Some(hit) => info!("выбран {:?} в точке {}", hit.entity, hit.point),
//!             None => info!("мимо"),
//!         }
//!     }
//! }
//!
//! // Свой луч (прицел, «куда смотрит камера»): системный параметр `Picking`
//! fn aim(picking: Picking, ...) { let hit = picking.cast(&ray); }
//! ```
//!
//! - [`Pickable`] ставится на сущность или предка мешей (корень модели — вся модель);
//!   попадание сообщает сущность с `Pickable`, а не отдельный меш.
//! - Форма: [`PickShape::Mesh`] — по треугольникам, у скелета — по рамкам костей (каждая кость
//!   — своя коробка в своём пространстве, повторяет позу); [`PickShape::Bounds`] — по AABB меша.
//! - Наведение — ресурс [`PickHover`] и сообщение [`HoverChanged`]; клик мышью (нажатие) и
//!   касание (отпустили, почти не сдвинув) — сообщение [`Picked`]. Указатель над интерфейсом
//!   игры (`Input::block_pointer`) и касания, захваченные интерфейсом или экранным управлением,
//!   не выбирают.
//! - Камера — с меньшим `order`, кадр — размер окна. Работает в перспективе и в орто: луч
//!   строится обратной матрицей камеры.
//! - Земля без меша — плоскостью: `pick.ray.intersect_plane(&Plane::from_point_normal(..))`.

mod bones;

use engine_assets::Assets;
use engine_assets::formats::Mesh;
use engine_core::{App, Plugin, Stage, Window};
use engine_ecs::prelude::bevy_ecs::system::SystemParam;
use engine_ecs::prelude::*;
use engine_input::{Input, InputSystems, MouseButton};
use engine_math::{Aabb, Mat4, Ray, Vec2, Vec3};
use engine_scene::{Camera, GlobalTransform, Mesh3d, SkinnedMesh};

pub use bones::BoneBoxes;

/// Подключает выбор. Требует `InputPlugin`, `AssetPlugin`, `ScenePlugin`.
#[derive(Debug, Default)]
pub struct PickPlugin;

impl Plugin for PickPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<Pickable>()
            .register_type::<PickShape>()
            .init_resource::<PickHover>()
            .init_resource::<BoneBoxes>()
            .add_message::<Picked>()
            .add_message::<HoverChanged>()
            .add_systems(
                Stage::PreUpdate,
                (bones::update_bone_boxes, pick_pointer)
                    .chain()
                    .in_set(PickSystems)
                    .after(InputSystems),
            );
    }
}

/// Системы выбора (`PreUpdate`, после ввода). Игра читает `Picked` в `Update`.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct PickSystems;

/// Объект выбирается лучом. На сущности меша или любом предке.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Default, Reflect)]
#[reflect(Component, Default)]
pub struct Pickable {
    pub shape: PickShape,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Reflect)]
#[reflect(Default)]
pub enum PickShape {
    /// Треугольники меша; у скелетного меша — рамки костей.
    #[default]
    Mesh,
    /// AABB меша: быстрее и щедрее (мелкое легче попасть).
    Bounds,
}

/// Попадание луча.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PickHit {
    /// Сущность с [`Pickable`].
    pub entity: Entity,
    /// Сущность меша, в который попали.
    pub mesh: Entity,
    pub point: Vec3,
    /// Расстояние от начала луча, метры.
    pub distance: f32,
}

/// Клик или касание по сцене (не по интерфейсу).
#[derive(Message, Debug, Clone, Copy, PartialEq)]
pub struct Picked {
    /// `None` — мимо всех `Pickable`.
    pub hit: Option<PickHit>,
    pub ray: Ray,
    /// Где на экране: физические пиксели, Y вниз.
    pub pixel: Vec2,
}

/// Наведённый объект сменился (в том числе на «ничего»).
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoverChanged {
    pub previous: Option<Entity>,
    pub current: Option<Entity>,
}

/// Что сейчас под курсором. Касания наведения не дают.
#[derive(Resource, Debug, Default, Clone, Copy)]
pub struct PickHover {
    pub hit: Option<PickHit>,
}

impl PickHover {
    pub fn entity(&self) -> Option<Entity> {
        self.hit.map(|hit| hit.entity)
    }
}

/// Бросок луча по сцене. Системный параметр — им пользуется и игра (прицел, «что впереди»).
// Набор запросов и ресурсов: печатать в отладке нечего
#[allow(missing_debug_implementations)]
#[derive(SystemParam)]
pub struct Picking<'w, 's> {
    meshes: Option<Res<'w, Assets<Mesh>>>,
    bones: Res<'w, BoneBoxes>,
    objects: Query<
        'w,
        's,
        (
            Entity,
            &'static Mesh3d,
            &'static GlobalTransform,
            Option<&'static SkinnedMesh>,
        ),
    >,
    tree: Query<'w, 's, (Option<&'static Pickable>, Option<&'static ChildOf>)>,
    globals: Query<'w, 's, &'static GlobalTransform>,
    cameras: Query<'w, 's, (&'static Camera, &'static GlobalTransform)>,
}

impl Picking<'_, '_> {
    /// Луч из главной камеры через пиксель окна (`viewport` — размер кадра в пикселях).
    pub fn camera_ray(&self, pixel: Vec2, viewport: Vec2) -> Option<Ray> {
        self.cameras
            .iter()
            .min_by_key(|(camera, _)| camera.order)
            .map(|(camera, world)| camera.ray(pixel, viewport, world))
    }

    /// Ближайшее попадание по `Pickable`.
    pub fn cast(&self, ray: &Ray) -> Option<PickHit> {
        let meshes = self.meshes.as_deref()?;
        let mut best: Option<PickHit> = None;
        for (entity, mesh3d, global, skin) in &self.objects {
            let Some(mesh) = meshes.get_loaded(&mesh3d.mesh) else {
                continue;
            };
            // Грубо: AABB меша в мире. Скелет может выйти из позы привязки — запас, как у
            // отсечения в рендере
            let mut bounds = mesh_bounds(mesh).transformed(&global.0);
            if skin.is_some() {
                let (center, half) = (bounds.center(), bounds.half_extents() * 1.5);
                bounds = Aabb {
                    min: center - half,
                    max: center + half,
                };
            }
            let Some(enter) = ray.intersect_aabb(&bounds) else {
                continue;
            };
            if best.is_some_and(|b| enter >= b.distance) {
                continue;
            }
            let Some(pickable) = self.find_pickable(entity) else {
                continue;
            };
            let distance = match (pickable.1.shape, skin) {
                (PickShape::Bounds, _) => Some(enter),
                (PickShape::Mesh, Some(skin)) => self.cast_bones(ray, mesh3d, skin),
                (PickShape::Mesh, None) => cast_triangles(ray, mesh, &global.0),
            };
            if let Some(distance) = distance
                && best.is_none_or(|b| distance < b.distance)
            {
                best = Some(PickHit {
                    entity: pickable.0,
                    mesh: entity,
                    point: ray.at(distance),
                    distance,
                });
            }
        }
        best
    }

    /// Сущность с `Pickable`: сама или ближайший предок.
    fn find_pickable(&self, entity: Entity) -> Option<(Entity, Pickable)> {
        let mut current = entity;
        // Предел — защита от цикла в иерархии
        for _ in 0..64 {
            let (pickable, parent) = self.tree.get(current).ok()?;
            if let Some(pickable) = pickable {
                return Some((current, *pickable));
            }
            current = parent?.parent();
        }
        None
    }

    /// Скелет: коробка каждой кости в её пространстве, кость — в текущей позе.
    fn cast_bones(&self, ray: &Ray, mesh3d: &Mesh3d, skin: &SkinnedMesh) -> Option<f32> {
        let boxes = self.bones.get(mesh3d.mesh.id())?;
        let mut best: Option<f32> = None;
        for (joint, aabb) in skin.joints.iter().zip(boxes) {
            if aabb.is_empty() {
                continue;
            }
            let Ok(world) = self.globals.get(*joint) else {
                continue;
            };
            if let Some(t) = cast_local(ray, &world.0, |local| local.intersect_aabb(aabb))
                && best.is_none_or(|b| t < b)
            {
                best = Some(t);
            }
        }
        best
    }
}

/// Границы всех примитивов меша.
fn mesh_bounds(mesh: &Mesh) -> Aabb {
    mesh.primitives
        .iter()
        .fold(Aabb::EMPTY, |all, primitive| all.union(&primitive.bounds))
}

/// Луч в локальное пространство `world`, проверка там, расстояние — обратно в мировое.
fn cast_local(ray: &Ray, world: &Mat4, test: impl FnOnce(&Ray) -> Option<f32>) -> Option<f32> {
    let local = ray.transformed(&world.inverse());
    let t = test(&local)?;
    let point = world.transform_point3(local.at(t));
    Some((point - ray.origin).dot(ray.direction))
}

/// Треугольники: в локальном пространстве меша, примитив сначала по своему AABB.
fn cast_triangles(ray: &Ray, mesh: &Mesh, world: &Mat4) -> Option<f32> {
    cast_local(ray, world, |local| {
        let mut best: Option<f32> = None;
        for primitive in &mesh.primitives {
            if local.intersect_aabb(&primitive.bounds).is_none() {
                continue;
            }
            let p = |i: u32| Vec3::from(primitive.positions[i as usize]);
            for triangle in primitive.indices.as_chunks::<3>().0 {
                if let Some(t) =
                    local.intersect_triangle(p(triangle[0]), p(triangle[1]), p(triangle[2]))
                    && best.is_none_or(|b| t < b)
                {
                    best = Some(t);
                }
            }
        }
        best
    })
}

/// Где начато касание: выбор — при отпускании, если палец почти не сдвинулся (иначе это
/// было перетаскивание камеры).
#[derive(Default)]
struct TouchStarts(Vec<(u64, Vec2, Vec2)>);

/// Сдвиг пальца, после которого касание уже не «тап», физические пиксели.
const TAP_SLOP: f32 = 12.0;

fn pick_pointer(
    input: Res<Input>,
    window: Res<Window>,
    picking: Picking,
    mut hover: ResMut<PickHover>,
    mut picked: MessageWriter<Picked>,
    mut hover_changed: MessageWriter<HoverChanged>,
    mut touches: Local<TouchStarts>,
) {
    #[allow(clippy::cast_precision_loss)]
    let viewport = Vec2::new(window.size.width as f32, window.size.height as f32);
    let cast_at = |pixel: Vec2| {
        let ray = picking.camera_ray(pixel, viewport)?;
        Some((ray, picking.cast(&ray)))
    };

    // Наведение: курсор не над интерфейсом
    let previous = hover.entity();
    hover.hit = input
        .cursor()
        .filter(|_| input.pointer_free())
        .and_then(|pixel| cast_at(pixel).and_then(|(_, hit)| hit));
    if hover.entity() != previous {
        hover_changed.write(HoverChanged {
            previous,
            current: hover.entity(),
        });
    }

    if input.button_pressed(MouseButton::Left)
        && let Some(pixel) = input.cursor()
        && let Some((ray, hit)) = cast_at(pixel)
    {
        picked.write(Picked { hit, ray, pixel });
    }

    // Касания: новые запоминаем, исчезнувшие без сдвига — выбор в последней точке
    for (id, pixel) in input.new_touches() {
        touches.0.push((id, pixel, pixel));
    }
    let mut taps = Vec::new();
    touches.0.retain_mut(|(id, start, last)| {
        // Захвачено интерфейсом или экранным стиком — не наше
        let free = input.touch_free(*id);
        match input.touch_at(*id) {
            Some(position) if free => {
                *last = position;
                start.distance(position) <= TAP_SLOP
            }
            Some(_) => false,
            None => {
                taps.push(*last);
                false
            }
        }
    });
    for pixel in taps {
        if let Some((ray, hit)) = cast_at(pixel) {
            picked.write(Picked { hit, ray, pixel });
        }
    }
}
