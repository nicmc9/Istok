//! Тест сравнения картинок (golden image, задача T-01): сцена рисуется без окна в текстуру
//! и сравнивается с эталоном `tests/golden/*.png` с допуском — у разных GPU и драйверов
//! пиксели немного отличаются.
//!
//! Нет эталона — тест создаёт его и падает: посмотрите картинку и закоммитьте.
//! Обновить эталон: удалить файл и запустить тест. Нет GPU — тест пропускается.

use engine_assets::formats::Gltf;
use engine_assets::{AssetPlugin, AssetServer};
use engine_core::{App, CVarSource, CVars};
use engine_math::Vec3;
use engine_render::{ClearColor, Color, RenderPlugin, RenderStats, request_screenshot};
use engine_scene::{Camera, DirectionalLight, ScenePlugin, SceneRoot, Transform};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 240;

fn render_scene(model: &str) -> Option<engine_render::Screenshot> {
    let mut app = scene_app(model)?;
    Some(screenshot(&mut app))
}

/// Приложение без окна с моделью, камерой и солнцем; модель уже на экране.
/// `None` — нет GPU.
fn scene_app(model: &str) -> Option<App> {
    let mut app = App::new();
    {
        let mut cvars = app.world_mut().resource_mut::<CVars>();
        for (name, value) in [
            ("render.headless", "true"),
            ("render.headless_width", &WIDTH.to_string()),
            ("render.headless_height", &HEIGHT.to_string()),
            // Тест запускается из папки крейта
            ("assets.root", "../../assets"),
            ("assets.strict", "true"),
            // Для проверки поведения без GPU: GOLDEN_BACKEND=gl на macOS (там GL нет)
            (
                "render.backend",
                &std::env::var("GOLDEN_BACKEND").unwrap_or_else(|_| "auto".to_owned()),
            ),
        ] {
            cvars.set(name, value, CVarSource::LaunchArguments).unwrap();
        }
    }
    app.add_plugin(engine_net::NetPlugin)
        .add_plugin(AssetPlugin)
        .add_plugin(ScenePlugin)
        .add_plugin(RenderPlugin)
        .insert_resource(ClearColor(Color::rgb(0.1, 0.1, 0.12)));
    app.update();

    let handle = app.world().resource::<AssetServer>().load::<Gltf>(model);
    let world = app.world_mut();
    world.spawn((SceneRoot(handle.clone()), Transform::default()));
    world.spawn((
        Camera::default(),
        Transform::from_xyz(1.6, 1.3, 2.2).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    world.spawn((
        DirectionalLight::default(),
        Transform::from_xyz(2.0, 4.0, 3.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    // Кадры, пока не загрузится модель и рендер не нарисует её
    for _ in 0..2000 {
        app.update();
        let stats = *app.world().resource::<RenderStats>();
        if stats.drawn > 0 && stats.gpu_textures > 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    if app.world().resource::<RenderStats>().frames_rendered == 0 {
        eprintln!("Пропуск: нет GPU (кадр не нарисован)");
        return None;
    }
    Some(app)
}

fn screenshot(app: &mut App) -> engine_render::Screenshot {
    let receiver = request_screenshot(app.world_mut());
    for _ in 0..100 {
        app.update();
        if let Some(result) = receiver.try_get() {
            return result.expect("скриншот");
        }
    }
    panic!("скриншот не получен");
}

fn compare(name: &str, shot: &engine_render::Screenshot) {
    let path = format!("{}/tests/golden/{name}.png", env!("CARGO_MANIFEST_DIR"));
    let Ok(golden) = image::open(&path) else {
        engine_render::save_png(shot, &path).unwrap();
        panic!("Эталона не было — создан {path}. Проверьте картинку и закоммитьте.");
    };
    let golden = golden.to_rgba8();
    let golden = engine_render::Screenshot {
        width: golden.width(),
        height: golden.height(),
        data: golden.into_raw(),
    };
    // Допуск: отличие пикселя больше 8/255 по любому каналу — «другой» пиксель.
    // Таких допускается не больше 0.5% (сглаживание краёв, точность драйвера).
    // То же сравнение у кадров режиссёра (ИГ-18): `engine_render::diff_images`
    let share = engine_render::diff_images(&golden, shot, 8)
        .expect("размер кадра")
        .share();
    if share > 0.005 {
        // CARGO_TARGET_TMPDIR — временная папка интеграционных тестов внутри общего target/
        let actual = format!("{}/golden-{name}-actual.png", env!("CARGO_TARGET_TMPDIR"));
        let _ = engine_render::save_png(shot, &actual);
        panic!(
            "{name}: отличается {:.2}% пикселей (допуск 0.5%). Кадр: {actual}",
            share * 100.0
        );
    }
}

/// Б-08: устройство GPU потеряно — рендер создаёт новое, ресурсы приходят заново,
/// картинка та же.
#[test]
fn device_loss_restores_the_frame() {
    let Some(mut app) = scene_app("models/khronos/BoxTextured/BoxTextured.glb") else {
        return;
    };
    let before = screenshot(&mut app);
    // Через команду своему рендеру, а не CVar: тесты идут параллельно в одном процессе
    engine_render::debug_lose_device(app.world_mut());
    for _ in 0..2000 {
        app.update();
        let stats = *app.world().resource::<RenderStats>();
        if stats.device_losses > 0 && stats.drawn > 0 && stats.gpu_textures > 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let stats = *app.world().resource::<RenderStats>();
    assert_eq!(
        stats.device_losses, 1,
        "потеря устройства не дошла до главного потока"
    );
    assert!(stats.gpu_textures > 0, "текстуры не вернулись на GPU");
    let after = screenshot(&mut app);
    assert_eq!(before.data.len(), after.data.len());
    let different = before
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .zip(after.data.as_chunks::<4>().0)
        .filter(|(a, b)| a.iter().zip(b.iter()).any(|(x, y)| x.abs_diff(*y) > 8))
        .count();
    assert!(
        different * 200 <= before.data.len() / 4,
        "после потери устройства отличается {different} пикселей"
    );
}

/// ИГ-18: кадр режиссёра с ракурса главной камеры — та же картинка, что кадр окна (без
/// интерфейса его тут и нет); с другого ракурса — другая. Снимок не ждёт кадра окна.
#[test]
fn shot_matches_camera_view_and_differs_elsewhere() {
    let Some(mut app) = scene_app("models/khronos/BoxTextured/BoxTextured.glb") else {
        return;
    };
    let frame = screenshot(&mut app);
    engine_render::add_shot_from_camera(app.world_mut(), "как камера", WIDTH, HEIGHT).unwrap();
    let same = take_shot(&mut app, "как камера");
    let diff = engine_render::diff_images(&frame, &same, 8).unwrap();
    assert!(
        diff.share() <= 0.005,
        "кадр с ракурса камеры отличается на {:.2}%",
        diff.share() * 100.0
    );

    app.world_mut().spawn((
        engine_scene::Shot {
            name: "сбоку".to_owned(),
            width: 200,
            height: 100,
            ..Default::default()
        },
        Transform::from_xyz(-2.5, 0.5, 0.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    let side = take_shot(&mut app, "сбоку");
    assert_eq!((side.width, side.height), (200, 100));
    let wrong = engine_render::request_shot(app.world_mut(), "нет такого");
    assert!(wrong.is_err());

    let other = take_shot(&mut app, "как камера");
    let moved = {
        let mut query = app.world_mut().query::<&mut Transform>();
        // Повернуть кубик: тот же кадр должен стать другим
        for mut transform in query.iter_mut(app.world_mut()) {
            if transform.translation == Vec3::ZERO {
                transform.rotation = engine_math::Quat::from_rotation_y(0.7);
            }
        }
        for _ in 0..3 {
            app.update();
        }
        take_shot(&mut app, "как камера")
    };
    let changed = engine_render::diff_images(&other, &moved, 8).unwrap();
    assert!(
        changed.share() > 0.02,
        "поворот модели не виден в кадре: {:.2}%",
        changed.share() * 100.0
    );
    assert_eq!(changed.image.width, WIDTH);
}

fn take_shot(app: &mut App, name: &str) -> engine_render::Screenshot {
    let receiver = engine_render::request_shot(app.world_mut(), name).expect("кадр есть");
    for _ in 0..100 {
        app.update();
        if let Some(result) = receiver.try_get() {
            return result.expect("снимок кадра");
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    panic!("снимок кадра «{name}» не получен");
}

/// ИГ-02: шлем в стиле «полосы» — свой эталон, и картинка заметно другая, чем у PBR.
/// Шлем, а не кубик: на плоских гранях ступеням освещённости негде появиться.
#[test]
fn golden_helmet_toon() {
    let Some(mut app) = scene_app("models/khronos/DamagedHelmet/DamagedHelmet.glb") else {
        return;
    };
    let pbr = screenshot(&mut app);
    let pack = engine_render::StylePack {
        shading: engine_render::StyleShading::Toon,
        bands: 3,
        softness: 0.02,
        shadow: [0.3, 0.3, 0.35],
        rim: engine_render::RimStyle {
            strength: 0.6,
            width: 0.3,
            color: [1.0, 0.9, 0.8],
        },
        specular: engine_render::SpecularStyle {
            strength: 0.5,
            threshold: 0.98,
        },
        tonemap: engine_render::Tonemap::Soft,
        ..Default::default()
    };
    let world = app.world_mut();
    let handle = world
        .resource_mut::<engine_assets::Assets<engine_render::StylePack>>()
        .add(pack);
    let camera = world
        .query_filtered::<engine_ecs::prelude::Entity, engine_ecs::prelude::With<Camera>>()
        .single(world)
        .unwrap();
    world
        .entity_mut(camera)
        .insert(engine_render::SurfaceStyle(handle));
    // Рампа строится и заливается на GPU за пару кадров
    for _ in 0..10 {
        app.update();
    }
    let toon = screenshot(&mut app);
    let changed = engine_render::diff_images(&pbr, &toon, 8).unwrap();
    assert!(
        changed.share() > 0.05,
        "полосы почти не отличаются от PBR: {:.2}%",
        changed.share() * 100.0
    );
    compare("helmet_toon", &toon);
}

/// ИГ-03: контур — вывернутая оболочка (компонент на корне модели, PBR) и экранный контур
/// по глубине из пакета стиля. Свой эталон; оба заметно меняют кадр.
#[test]
fn golden_helmet_outline() {
    let Some(mut app) = scene_app("models/khronos/DamagedHelmet/DamagedHelmet.glb") else {
        return;
    };
    let plain = screenshot(&mut app);
    let world = app.world_mut();
    let root = world
        .query_filtered::<engine_ecs::prelude::Entity, engine_ecs::prelude::With<SceneRoot>>()
        .single(world)
        .unwrap();
    world.entity_mut(root).insert(engine_render::Outline {
        width: 3.0,
        color: [0.9, 0.2, 0.1, 1.0],
    });
    for _ in 0..3 {
        app.update();
    }
    let hull = screenshot(&mut app);
    let added = engine_render::diff_images(&plain, &hull, 8)
        .unwrap()
        .share();
    assert!(
        added > 0.005,
        "оболочка почти не видна: {:.2}%",
        added * 100.0
    );

    let pack = engine_render::StylePack {
        contour: engine_render::ContourStyle {
            width: 1.0,
            color: [0.0, 0.0, 0.0],
            ..Default::default()
        },
        ..Default::default()
    };
    let world = app.world_mut();
    let handle = world
        .resource_mut::<engine_assets::Assets<engine_render::StylePack>>()
        .add(pack);
    let camera = world
        .query_filtered::<engine_ecs::prelude::Entity, engine_ecs::prelude::With<Camera>>()
        .single(world)
        .unwrap();
    world
        .entity_mut(camera)
        .insert(engine_render::SurfaceStyle(handle));
    for _ in 0..3 {
        app.update();
    }
    let both = screenshot(&mut app);
    let contour = engine_render::diff_images(&hull, &both, 8).unwrap().share();
    assert!(
        contour > 0.003,
        "экранный контур почти не виден: {:.2}%",
        contour * 100.0
    );
    compare("helmet_outline", &both);
}

/// ИГ-06: наложения на полу и на кубе — клетки (квадрат и шестиугольник), путь с изломом,
/// вогнутая область; на кубе фигура ложится на верхнюю грань, боковые не красятся.
#[test]
fn golden_overlays() {
    use engine_math::Vec2;
    use engine_scene::{Mesh3d, OverlayShape, OverlayStyle, SurfaceOverlay};
    let Some(mut app) = scene_app("models/khronos/BoxTextured/BoxTextured.glb") else {
        return;
    };
    let world = app.world_mut();
    let plane = world
        .resource_mut::<engine_assets::Assets<engine_assets::formats::Mesh>>()
        .add(engine_assets::formats::Mesh::plane(6.0));
    world.spawn((
        Mesh3d {
            mesh: plane,
            materials: vec![None],
        },
        Transform::from_xyz(0.0, -0.5, 0.0),
    ));
    let style = |r: f32, g: f32, b: f32| {
        OverlayStyle::fill([r, g, b, 0.5]).with_border([1.0, 1.0, 1.0, 0.9], 0.04)
    };
    let mut overlay = SurfaceOverlay::default();
    for i in 0..5 {
        #[allow(clippy::cast_precision_loss)]
        let x = -1.6 + i as f32 * 0.45;
        overlay.shapes.push(OverlayShape::cell(
            Vec2::new(x, 1.0),
            0.4,
            style(0.2, 0.5, 1.0),
        ));
        overlay.shapes.push(OverlayShape::hex(
            Vec2::new(x, 1.5),
            0.4,
            style(1.0, 0.4, 0.2),
        ));
    }
    overlay.shapes.push(OverlayShape::path(
        vec![
            Vec2::new(-1.8, -0.2),
            Vec2::new(0.0, 0.0),
            Vec2::new(0.6, -1.2),
        ],
        0.2,
        style(1.0, 0.85, 0.2),
    ));
    overlay.shapes.push(OverlayShape::polygon(
        vec![
            Vec2::new(0.8, 0.4),
            Vec2::new(1.8, 0.4),
            Vec2::new(1.8, 1.4),
            Vec2::new(1.3, 1.4),
            Vec2::new(1.3, 0.9),
            Vec2::new(0.8, 0.9),
        ],
        style(0.3, 1.0, 0.4),
    ));
    world.spawn((overlay, Transform::from_xyz(0.0, -0.5, 0.0)));
    for _ in 0..3 {
        app.update();
    }
    let shot = screenshot(&mut app);
    compare("overlays", &shot);
}

/// ИГ-04: орто-камера в 100 м от сцены — тень куба на полу на месте (каскады от видимого,
/// а не от камеры), блик не «плывёт». Свой эталон.
#[test]
fn golden_ortho_shadow() {
    let Some(mut app) = scene_app("models/khronos/BoxTextured/BoxTextured.glb") else {
        return;
    };
    let world = app.world_mut();
    let plane = world
        .resource_mut::<engine_assets::Assets<engine_assets::formats::Mesh>>()
        .add(engine_assets::formats::Mesh::plane(6.0));
    world.spawn((
        engine_scene::Mesh3d {
            mesh: plane,
            materials: vec![None],
        },
        Transform::from_xyz(0.0, -0.5, 0.0),
    ));
    let (camera, _) = world
        .query::<(engine_ecs::prelude::Entity, &Camera)>()
        .single(world)
        .unwrap();
    // Сбоку от солнца: тень куба (к −X, −Z) видна
    let eye = Vec3::new(-1.2, 1.6, 0.5).normalize() * 100.0;
    world.entity_mut(camera).insert((
        Camera {
            projection: engine_scene::Projection::Orthographic { size: 3.0 },
            ..Camera::default()
        },
        Transform::from_translation(eye).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    // Камера прыгнула на 100 м, а рендер смешивает её положение между шагами логики: пока не
    // прошло двух шагов (часы настоящие), кадр — из точки посередине. И каскады орто берутся
    // по видимому в прошлом кадре
    for _ in 0..10 {
        app.update();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let shot = screenshot(&mut app);
    compare("ortho_shadow", &shot);
}

#[test]
fn golden_box_textured() {
    if let Some(shot) = render_scene("models/khronos/BoxTextured/BoxTextured.glb") {
        compare("box_textured", &shot);
    }
}

/// Две копии одного glTF — один вызов на примитив, не по вызову на копию.
#[test]
fn duplicates_share_one_draw() {
    assert_batched("models/khronos/BoxTextured/BoxTextured.glb");
    assert_batched("models/khronos/Fox/Fox.glb");
}

fn assert_batched(model: &str) {
    let Some(stats) = render_copies(model) else {
        return;
    };
    assert!(
        stats.drawn >= 2,
        "{model}: обе копии должны быть нарисованы, нарисовано {}",
        stats.drawn
    );
    assert!(
        stats.draw_calls < stats.drawn,
        "{model}: вызовов {} при {} примитивах — копии не склеились",
        stats.draw_calls,
        stats.drawn
    );
}

/// Две лисы: compute и вершинный шейдер дают одну картинку, оба пути склеивают вызов.
#[test]
fn fox_compute_matches_vertex_skinning() {
    let _reset = ResetSkinCompute::lock();
    let Some((on, on_shot)) = render_fox(true, None, None) else {
        return;
    };
    let Some((off, off_shot)) = render_fox(false, None, None) else {
        return;
    };
    assert!(
        on.draw_calls < on.drawn,
        "compute: вызовов {} при {} примитивах",
        on.draw_calls,
        on.drawn
    );
    assert!(
        off.draw_calls < off.drawn,
        "вершинный: вызовов {} при {} примитивах",
        off.draw_calls,
        off.drawn
    );
    assert_eq!(
        off.skin_compute, 0,
        "render.skin_compute false всё ещё считает на compute"
    );
    if on.gpu_tier == engine_render::GpuTier::Compute {
        assert!(
            on.skin_compute >= 2,
            "две лисы должны попасть в бюджет compute, сейчас {}",
            on.skin_compute
        );
    }
    let share = difference_share(&on_shot, &off_shot);
    if share > 0.005 {
        let dir = env!("CARGO_TARGET_TMPDIR");
        let _ = engine_render::save_png(&on_shot, &format!("{dir}/fox-compute.png"));
        let _ = engine_render::save_png(&off_shot, &format!("{dir}/fox-vertex.png"));
        panic!(
            "лиса: compute и вершинный шейдер отличаются на {:.2}% пикселей. Кадры: {dir}/fox-*.png",
            share * 100.0
        );
    }
}

/// `render.skin_compute` — глобальная CVar: тесты, которые её выключают, идут по одному,
/// и тест морфов (ему нужен compute) ждёт их.
static SKIN_COMPUTE: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct ResetSkinCompute(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

impl ResetSkinCompute {
    fn lock() -> Self {
        Self(
            SKIN_COMPUTE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }
}

impl Drop for ResetSkinCompute {
    fn drop(&mut self) {
        engine_render::RENDER_SKIN_COMPUTE.set(true);
    }
}

fn difference_share(left: &engine_render::Screenshot, right: &engine_render::Screenshot) -> f64 {
    assert_eq!(
        (left.width, left.height),
        (right.width, right.height),
        "размер кадра"
    );
    let different = left
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .zip(right.data.as_chunks::<4>().0)
        .filter(|(a, b)| a.iter().zip(b.iter()).any(|(x, y)| x.abs_diff(*y) > 8))
        .count();
    let total = (left.width * left.height) as usize;
    #[allow(clippy::cast_precision_loss)]
    {
        different as f64 / total as f64
    }
}

/// ИГ-03: контур скелета одинаков в обоих путях скиннинга и заметен. `Outline` — на корне
/// сцены, мешей он достаёт через предков.
#[test]
fn fox_outline_compute_matches_vertex_skinning() {
    let _reset = ResetSkinCompute::lock();
    let outline = engine_render::Outline {
        width: 3.0,
        color: [1.0, 0.1, 0.1, 1.0],
    };
    let Some((_, plain)) = render_fox(true, None, None) else {
        return;
    };
    let Some((on, on_shot)) = render_fox(true, Some(outline), None) else {
        return;
    };
    let Some((_, off_shot)) = render_fox(false, Some(outline), None) else {
        return;
    };
    // Обводка — отдельный вызов на склеенную группу
    assert!(on.draw_calls >= 2, "вызовов {}", on.draw_calls);
    let added = difference_share(&plain, &on_shot);
    assert!(
        added > 0.002,
        "контур почти не виден: {:.3}% пикселей",
        added * 100.0
    );
    let share = difference_share(&on_shot, &off_shot);
    if share > 0.005 {
        let dir = env!("CARGO_TARGET_TMPDIR");
        let _ = engine_render::save_png(&on_shot, &format!("{dir}/fox-outline-compute.png"));
        let _ = engine_render::save_png(&off_shot, &format!("{dir}/fox-outline-vertex.png"));
        panic!(
            "контур лисы: compute и вершинный шейдер отличаются на {:.2}%. Кадры: {dir}/fox-outline-*.png",
            share * 100.0
        );
    }
}

/// ИГ-07: подсветка одной лисы из двух — тот же вызов (склейка не ломается), заметна, одинакова
/// в compute и вершинном скиннинге. Свой эталон.
#[test]
fn fox_highlight_keeps_batching() {
    let _reset = ResetSkinCompute::lock();
    let mut highlight = engine_render::Highlight::tint([0.2, 0.6, 1.0], 0.6);
    highlight.glow = [1.0, 0.3, 0.1, 0.4];
    let Some((plain_stats, plain)) = render_fox(true, None, None) else {
        return;
    };
    let Some((on, on_shot)) = render_fox(true, None, Some(highlight)) else {
        return;
    };
    let Some((off, off_shot)) = render_fox(false, None, Some(highlight)) else {
        return;
    };
    assert_eq!(
        on.draw_calls, plain_stats.draw_calls,
        "подсветка не должна добавлять вызовов"
    );
    assert!(on.draw_calls < on.drawn && off.draw_calls < off.drawn);
    let changed = difference_share(&plain, &on_shot);
    assert!(
        changed > 0.003,
        "подсветка почти не видна: {:.3}%",
        changed * 100.0
    );
    let share = difference_share(&on_shot, &off_shot);
    assert!(
        share <= 0.005,
        "подсветка: compute и вершинный скиннинг отличаются на {:.2}%",
        share * 100.0
    );
    compare("fox_highlight", &on_shot);
}

/// ИГ-07: в стиле «полосы» подсветка тоже работает (общий `read_surface`).
#[test]
fn highlight_works_in_toon() {
    let Some(mut app) = scene_app("models/khronos/DamagedHelmet/DamagedHelmet.glb") else {
        return;
    };
    let world = app.world_mut();
    let handle = world
        .resource_mut::<engine_assets::Assets<engine_render::StylePack>>()
        .add(engine_render::StylePack {
            shading: engine_render::StyleShading::Toon,
            ..Default::default()
        });
    let camera = world
        .query_filtered::<engine_ecs::prelude::Entity, engine_ecs::prelude::With<Camera>>()
        .single(world)
        .unwrap();
    world
        .entity_mut(camera)
        .insert(engine_render::SurfaceStyle(handle));
    for _ in 0..10 {
        app.update();
    }
    let toon = screenshot(&mut app);
    let world = app.world_mut();
    let root = world
        .query_filtered::<engine_ecs::prelude::Entity, engine_ecs::prelude::With<SceneRoot>>()
        .single(world)
        .unwrap();
    world
        .entity_mut(root)
        .insert(engine_render::Highlight::tint([1.0, 0.2, 0.2], 0.7));
    for _ in 0..3 {
        app.update();
    }
    let tinted = screenshot(&mut app);
    let changed = engine_render::diff_images(&toon, &tinted, 8)
        .unwrap()
        .share();
    assert!(
        changed > 0.05,
        "тинт в полосах почти не виден: {:.2}%",
        changed * 100.0
    );
}

fn render_fox(
    compute: bool,
    outline: Option<engine_render::Outline>,
    highlight: Option<engine_render::Highlight>,
) -> Option<(engine_render::RenderStats, engine_render::Screenshot)> {
    let mut app = App::new();
    {
        let mut cvars = app.world_mut().resource_mut::<CVars>();
        let flag = if compute { "true" } else { "false" };
        for (name, value) in [
            ("render.headless", "true"),
            ("render.headless_width", &WIDTH.to_string()),
            ("render.headless_height", &HEIGHT.to_string()),
            ("assets.root", "../../assets"),
            ("assets.strict", "true"),
            ("render.skin_compute", flag),
        ] {
            cvars.set(name, value, CVarSource::LaunchArguments).unwrap();
        }
    }
    app.add_plugin(engine_net::NetPlugin)
        .add_plugin(AssetPlugin)
        .add_plugin(ScenePlugin)
        .add_plugin(RenderPlugin)
        .insert_resource(ClearColor(Color::rgb(0.1, 0.1, 0.12)));
    app.update();

    let handle = app
        .world()
        .resource::<AssetServer>()
        .load::<Gltf>("models/khronos/Fox/Fox.glb");
    let world = app.world_mut();
    let left = world
        .spawn((
            SceneRoot(handle.clone()),
            Transform::from_xyz(-40.0, 0.0, 0.0),
        ))
        .id();
    let right = world
        .spawn((SceneRoot(handle), Transform::from_xyz(40.0, 0.0, 0.0)))
        .id();
    if let Some(outline) = outline {
        world.entity_mut(left).insert(outline);
        world.entity_mut(right).insert(outline);
    }
    // Подсветка — только у левой: экземпляры одного вызова разные
    if let Some(highlight) = highlight {
        world.entity_mut(left).insert(highlight);
    }
    world.spawn((
        Camera::default(),
        Transform::from_xyz(0.0, 60.0, 220.0).looking_at(Vec3::new(0.0, 40.0, 0.0), Vec3::Y),
    ));
    world.spawn((
        DirectionalLight::default(),
        Transform::from_xyz(2.0, 4.0, 3.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    for _ in 0..2000 {
        app.update();
        let stats = *app.world().resource::<engine_render::RenderStats>();
        if stats.drawn >= 2 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    if app
        .world()
        .resource::<engine_render::RenderStats>()
        .frames_rendered
        == 0
    {
        eprintln!("Пропуск: нет GPU (кадр не нарисован)");
        return None;
    }
    let stats = *app.world().resource::<engine_render::RenderStats>();
    let receiver = request_screenshot(app.world_mut());
    for _ in 0..100 {
        app.update();
        if let Some(result) = receiver.try_get() {
            return Some((stats, result.expect("скриншот")));
        }
    }
    panic!("скриншот не получен");
}

fn render_copies(model: &str) -> Option<engine_render::RenderStats> {
    let mut app = App::new();
    {
        let mut cvars = app.world_mut().resource_mut::<CVars>();
        for (name, value) in [
            ("render.headless", "true"),
            ("render.headless_width", &WIDTH.to_string()),
            ("render.headless_height", &HEIGHT.to_string()),
            ("assets.root", "../../assets"),
            ("assets.strict", "true"),
        ] {
            cvars.set(name, value, CVarSource::LaunchArguments).unwrap();
        }
    }
    app.add_plugin(engine_net::NetPlugin)
        .add_plugin(AssetPlugin)
        .add_plugin(ScenePlugin)
        .add_plugin(RenderPlugin)
        .insert_resource(ClearColor(Color::rgb(0.1, 0.1, 0.12)));
    app.update();

    let handle = app.world().resource::<AssetServer>().load::<Gltf>(model);
    let world = app.world_mut();
    world.spawn((
        SceneRoot(handle.clone()),
        Transform::from_xyz(-1.5, 0.0, 0.0),
    ));
    world.spawn((SceneRoot(handle), Transform::from_xyz(1.5, 0.0, 0.0)));
    world.spawn((
        Camera::default(),
        Transform::from_xyz(4.0, 2.5, 6.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    world.spawn((
        DirectionalLight::default(),
        Transform::from_xyz(2.0, 4.0, 3.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    for _ in 0..2000 {
        app.update();
        let stats = *app.world().resource::<engine_render::RenderStats>();
        if stats.drawn >= 2 {
            return Some(stats);
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    if app
        .world()
        .resource::<engine_render::RenderStats>()
        .frames_rendered
        == 0
    {
        eprintln!("Пропуск: нет GPU (кадр не нарисован)");
        return None;
    }
    Some(*app.world().resource::<engine_render::RenderStats>())
}

/// АН-15: формы морфов меняют картинку. Куб из glTF без скелета — его формы считает compute.
#[test]
fn morph_targets_change_the_cube() {
    let _compute = SKIN_COMPUTE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(mut app) = scene_app("models/khronos/AnimatedMorphCube/AnimatedMorphCube.glb") else {
        return;
    };
    let shot_with = |app: &mut App, weights: [f32; 2]| {
        let world = app.world_mut();
        for mut morphs in world
            .query::<&mut engine_scene::MorphWeights>()
            .iter_mut(world)
        {
            morphs.0 = weights.to_vec();
        }
        // Несколько шагов логики: веса смешиваются между шагами, ждём, пока устоятся
        for _ in 0..20 {
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        screenshot(app)
    };
    let rest = shot_with(&mut app, [0.0, 0.0]);
    let first = shot_with(&mut app, [1.0, 0.0]);
    let second = shot_with(&mut app, [0.0, 1.0]);
    let again = shot_with(&mut app, [0.0, 0.0]);
    let stats = *app.world().resource::<RenderStats>();
    if stats.gpu_tier != engine_render::GpuTier::Compute {
        eprintln!("Пропуск: без compute морфы не считаются");
        return;
    }
    assert!(stats.skin_compute >= 1, "куб с морфами — на compute");
    for (name, shot) in [("первая", &first), ("вторая", &second)] {
        let share = difference_share(&rest, shot);
        assert!(
            share > 0.01,
            "{name} форма меняет {:.2}% пикселей",
            share * 100.0
        );
    }
    assert!(
        difference_share(&rest, &again) < 0.002,
        "без форм — как было"
    );
}
