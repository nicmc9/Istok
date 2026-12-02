//! Выбор (ИГ-05) в мире без рендера: три скелетных орка из glTF и земля. Клик и касание —
//! событиями платформы, как от окна.

use engine_assets::formats::{Gltf, Mesh};
use engine_assets::{AssetPlugin, AssetServer, Assets};
use engine_core::{App, CVarSource, CVars, PlatformInput, Stage, Window};
use engine_ecs::prelude::*;
use engine_input::{Input, InputPlugin, MouseButton, PointerSystems};
use engine_math::{Vec2, Vec3};
use engine_pick::{BoneBoxes, PickHover, PickPlugin, Pickable, Picked};
use engine_platform::{InputEvent, TouchPhase, WindowSize};
use engine_scene::{
    Camera, GlobalTransform, Mesh3d, ScenePlugin, SceneRoot, SkinnedMesh, Transform,
};

const VIEWPORT: Vec2 = Vec2::new(800.0, 600.0);

#[derive(Resource, Default)]
struct Log(Vec<Picked>);

struct Scene {
    app: App,
    orcs: [Entity; 3],
    ground: Entity,
}

fn scene() -> Scene {
    let mut app = App::new();
    app.world_mut()
        .resource_mut::<CVars>()
        .set("assets.root", "../../assets", CVarSource::LaunchArguments)
        .unwrap();
    app.add_plugin(engine_net::NetPlugin)
        .add_plugin(AssetPlugin)
        .add_plugin(ScenePlugin)
        .add_plugin(InputPlugin)
        .add_plugin(PickPlugin)
        .init_resource::<Log>()
        .add_systems(
            Stage::Update,
            |mut log: ResMut<Log>, mut read: MessageReader<Picked>| {
                log.0.extend(read.read().copied());
            },
        );
    app.world_mut().resource_mut::<Window>().size = WindowSize {
        width: 800,
        height: 600,
    };
    app.update();
    let orc = app
        .world()
        .resource::<AssetServer>()
        .load::<Gltf>("models/orc/orc.glb");
    let world = app.world_mut();
    let orcs = [-3.0, 0.0, 3.0].map(|x| {
        world
            .spawn((
                SceneRoot(orc.clone()),
                Transform::from_xyz(x, 0.0, 0.0),
                Pickable::default(),
            ))
            .id()
    });
    let plane = world.resource_mut::<Assets<Mesh>>().add(Mesh::plane(100.0));
    let ground = world
        .spawn((
            Mesh3d {
                mesh: plane,
                materials: vec![None],
            },
            Transform::default(),
            Pickable::default(),
        ))
        .id();
    world.spawn((
        Camera::default(),
        Transform::from_xyz(0.0, 4.0, 10.0).looking_at(Vec3::new(0.0, 1.0, 0.0), Vec3::Y),
    ));
    // Пока орки не загрузятся и у скелетов не появятся рамки костей
    for _ in 0..2000 {
        app.update();
        let world = app.world_mut();
        let skinned: Vec<_> = world
            .query::<(&Mesh3d, &SkinnedMesh)>()
            .iter(world)
            .map(|(mesh, _)| mesh.mesh.id())
            .collect();
        let boxes = world.resource::<BoneBoxes>();
        if skinned.len() >= 3 && skinned.iter().all(|id| boxes.get(*id).is_some()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    // Мировые матрицы костей
    app.update();
    Scene { app, orcs, ground }
}

fn send(app: &mut App, event: InputEvent) {
    app.world_mut().write_message(PlatformInput(event));
}

fn take_log(app: &mut App) -> Vec<Picked> {
    std::mem::take(&mut app.world_mut().resource_mut::<Log>().0)
}

fn click(app: &mut App, pixel: Vec2) -> Vec<Picked> {
    send(
        app,
        InputEvent::CursorMoved {
            x: pixel.x,
            y: pixel.y,
        },
    );
    send(
        app,
        InputEvent::MouseButton {
            button: MouseButton::Left,
            pressed: true,
        },
    );
    app.update();
    send(
        app,
        InputEvent::MouseButton {
            button: MouseButton::Left,
            pressed: false,
        },
    );
    app.update();
    take_log(app)
}

fn root_of(world: &World, mut entity: Entity) -> Entity {
    for _ in 0..64 {
        match world.get::<ChildOf>(entity) {
            Some(parent) => entity = parent.parent(),
            None => break,
        }
    }
    entity
}

/// Пиксель, где видна середина костей орка (грудь, а не ноги).
fn orc_pixel(app: &mut App, orc: Entity) -> Vec2 {
    let world = app.world_mut();
    let skins: Vec<Vec<Entity>> = world
        .query::<&SkinnedMesh>()
        .iter(world)
        .map(|skin| skin.joints.clone())
        .collect();
    let joints = skins
        .into_iter()
        .find(|joints| root_of(world, joints[0]) == orc)
        .expect("скелет орка");
    let sum: Vec3 = joints
        .iter()
        .map(|j| world.get::<GlobalTransform>(*j).unwrap().translation())
        .sum();
    #[allow(clippy::cast_precision_loss)]
    let chest = sum / joints.len() as f32;
    let (camera, global) = world
        .query::<(&Camera, &GlobalTransform)>()
        .single(world)
        .unwrap();
    camera.world_to_screen(chest, VIEWPORT, global).unwrap()
}

fn touch(app: &mut App, id: u64, phase: TouchPhase, at: Vec2) {
    send(
        app,
        InputEvent::Touch {
            id,
            phase,
            x: at.x,
            y: at.y,
        },
    );
    app.update();
}

#[test]
fn click_and_tap_pick_orcs_and_ground() {
    let Scene {
        mut app,
        orcs,
        ground,
    } = scene();

    // Клик по каждому орку выбирает именно его; точка — на теле, не на земле
    for orc in orcs {
        let pixel = orc_pixel(&mut app, orc);
        let picks = click(&mut app, pixel);
        assert_eq!(picks.len(), 1, "один выбор на клик");
        let hit = picks[0].hit.expect("попали в орка");
        assert_eq!(hit.entity, orc, "в пикселе {pixel}");
        assert!(hit.point.y > 0.2, "точка на теле: {}", hit.point);
    }

    // Наведение — тот же орк
    let pixel = orc_pixel(&mut app, orcs[1]);
    send(
        &mut app,
        InputEvent::CursorMoved {
            x: pixel.x,
            y: pixel.y,
        },
    );
    app.update();
    assert_eq!(app.world().resource::<PickHover>().entity(), Some(orcs[1]));

    // Земля перед орками: точка на ней
    let picks = click(&mut app, Vec2::new(400.0, 560.0));
    let hit = picks[0].hit.expect("земля");
    assert_eq!(hit.entity, ground);
    assert!(
        hit.point.y.abs() < 1e-3 && hit.point.z > 0.0,
        "{}",
        hit.point
    );
    assert!(picks[0].ray.at(hit.distance).abs_diff_eq(hit.point, 1e-3));

    // Небо — мимо
    let picks = click(&mut app, Vec2::new(400.0, 5.0));
    assert_eq!(picks.len(), 1);
    assert_eq!(picks[0].hit, None);

    // Касание: короткий тап выбирает при отпускании, перетаскивание — нет
    let tap = orc_pixel(&mut app, orcs[0]);
    touch(&mut app, 1, TouchPhase::Started, tap);
    assert!(take_log(&mut app).is_empty(), "до отпускания выбора нет");
    touch(&mut app, 1, TouchPhase::Ended, tap);
    app.update();
    let picks = take_log(&mut app);
    assert_eq!(picks.len(), 1, "тап");
    assert_eq!(picks[0].hit.map(|h| h.entity), Some(orcs[0]));

    touch(&mut app, 2, TouchPhase::Started, tap);
    touch(&mut app, 2, TouchPhase::Moved, tap + Vec2::new(60.0, 0.0));
    touch(&mut app, 2, TouchPhase::Ended, tap + Vec2::new(60.0, 0.0));
    app.update();
    assert!(take_log(&mut app).is_empty(), "перетаскивание не выбирает");
}

/// Указатель над интерфейсом (`block_pointer`) — ни выбора, ни наведения.
#[test]
fn pointer_over_ui_does_not_pick() {
    let Scene { mut app, orcs, .. } = scene();
    app.add_systems(
        Stage::PreUpdate,
        (|mut input: ResMut<Input>| input.block_pointer()).in_set(PointerSystems),
    );
    let pixel = orc_pixel(&mut app, orcs[1]);
    let picks = click(&mut app, pixel);
    assert!(picks.is_empty(), "{picks:?}");
    assert_eq!(app.world().resource::<PickHover>().entity(), None);
}
