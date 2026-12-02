//! Сцены sandbox.

use std::borrow::Cow;

use engine::CVarString;
use engine::assets::formats::{
    AnimationClip, ColorSpace, Curve, Gltf, Image, Keys, Material, Mesh, Skeleton, SpriteTrack,
};
use engine::math::{Aabb, Vec2, Vec3};
use engine::prelude::*;
use engine::scene::{
    AdditiveReference, AnimEvent, AnimGraph, AnimationPlayer, Animator, BlendSpace, BoneMask,
    HumanBone, Humanoid, Ik, IkGoal, LayerBlend, SkeletonBones, retarget,
};

use crate::camera::OrbitCamera;

pub static SCENE: CVar<CVarString> = CVar::new(
    "sandbox.scene",
    Cow::Borrowed("showcase"),
    "Сцена: showcase, ui, character, orcs, overlays, sponza, helmet, sprites, fx или файл scenes/<имя>.scene",
);

pub static ORCS: CVar<u32> = CVar::new(
    "sandbox.orcs",
    1000,
    "Сколько орков в сцене orcs (замер нагрузки ИГ-14: 10000)",
);

/// Колонок в поле орков: 40 у тысячи, пропорции поля те же при любом числе
/// (√(n · 1600 / 1000)).
fn crowd_columns() -> usize {
    (ORCS.get().max(1) as usize * 8 / 5).isqrt().max(1)
}

/// Во сколько раз сторона поля орков больше, чем у тысячи: площадь растёт с числом орков.
fn crowd_scale() -> f32 {
    f32::from(u16::try_from(crowd_columns()).unwrap_or(u16::MAX)) / 40.0
}

/// Доля клипа `0..1`, с которой стартует анимация. Без неё все копии начинают с нуля.
#[derive(Component)]
pub(crate) struct AnimationPhase(f32);

/// Вписать модель: высота и точка, куда поставить основание. Сохраняется в сцене: модель
/// из файла подгонится так же, даже если сохранили до подгонки.
#[derive(Component, Reflect)]
#[reflect(Component)]
pub struct FitTo {
    pub height: f32,
    pub position: Vec3,
}

// Система ECS: параметры — запрашиваемые данные; длина — один `match` по списку сцен
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub fn setup(
    mut commands: Commands,
    server: Res<AssetServer>,
    mut ambient: ResMut<AmbientLight>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<Material>>,
    mut clips: ResMut<Assets<AnimationClip>>,
    mut images: ResMut<Assets<Image>>,
    mut atlases: ResMut<Assets<Atlas>>,
) {
    let scene = SCENE.get();
    engine::log::info!("Сцена: {scene}");
    // Ресурсы, созданные кодом, — с именами: их находят и сохранённые сцены
    let (mut demo, bounce) = crate::physics::create_assets(&mut meshes, &mut materials, &server);
    if let Some(bounce) = bounce {
        commands.insert_resource(bounce);
    }
    // Плоские сцены: без моделей, пола и света
    if matches!(scene.as_ref(), "sprites" | "text") {
        if scene.as_ref() == "text" {
            spawn_text_scene(&mut commands, &server);
        } else {
            spawn_sprites(&mut commands, &mut images, &mut atlases, &mut clips);
        }
        commands.insert_resource(demo);
        return;
    }
    if scene.ends_with(".scene") {
        // Сцена из файла (`sandbox.scene=scenes/имя.scene`) — через сервер ресурсов,
        // поэтому работает на всех платформах
        commands.spawn(LoadScene(server.load(scene.as_ref())));
        commands.insert_resource(demo);
        return;
    }
    let mut model = |path: &str, height: f32, position: Vec3| {
        commands.spawn((
            SceneRoot(server.load(path)),
            FitTo { height, position },
            Transform::default(),
        ));
    };
    let (target, distance) = match scene.as_ref() {
        "sponza" => {
            model("models/khronos/Sponza/Sponza.gltf", 12.0, Vec3::ZERO);
            ambient.intensity = 0.3;
            (Vec3::new(0.0, 2.0, 0.0), 6.0)
        }
        "helmet" => {
            model(
                "models/khronos/DamagedHelmet/DamagedHelmet.glb",
                2.0,
                Vec3::ZERO,
            );
            (Vec3::new(0.0, 1.0, 0.0), 4.0)
        }
        "fx" => (Vec3::new(0.0, 0.4, 0.0), 3.5),
        // Наложения (ИГ-06): тысяча клеток с бегущей подсветкой, путь через холм, область
        "overlays" => {
            model("models/orc/orc.glb", 2.0, Vec3::new(-2.7, 0.0, 0.9));
            model("models/orc/orc.glb", 2.0, Vec3::new(0.9, 0.0, -2.7));
            crate::overlays::spawn(&mut commands, &mut meshes, &demo);
            (Vec3::new(0.0, 0.0, 0.0), 24.0)
        }
        // Персонаж по docs/animation.md: лиса ходит клавишами (АН-19)
        "character" => {
            crate::character::spawn(&mut commands, &server);
            (Vec3::new(0.0, 0.5, 0.0), 4.0)
        }
        "orcs" => {
            spawn_orc_crowd(&mut commands, &server);
            // Один направленный источник: рассеянный свет гасим, иначе это второй свет.
            ambient.intensity = 0.0;
            // Поле шире дальности теней по умолчанию (40 м) — иначе дальние ряды без тени.
            engine::render::RENDER_SHADOW_DISTANCE.set(250.0 * crowd_scale());
            (Vec3::new(0.0, 1.0, 0.0), 120.0 * crowd_scale())
        }
        _ => {
            model(
                "models/khronos/DamagedHelmet/DamagedHelmet.glb",
                1.6,
                Vec3::new(0.0, 0.0, 0.0),
            );
            model("models/orc/orc.glb", 2.0, Vec3::new(-2.2, 0.0, 0.0));
            model("models/khronos/Fox/Fox.glb", 1.0, Vec3::new(2.2, 0.0, 0.0));
            model(CESIUM_MAN, 1.5, Vec3::new(-3.4, 0.0, 0.8));
            // Куб с морфами (АН-15): клип двигает веса форм, грани выгибаются
            model(
                "models/khronos/AnimatedMorphCube/AnimatedMorphCube.glb",
                0.5,
                Vec3::new(-2.4, 0.0, 2.0),
            );
            model(
                "https://raw.githubusercontent.com/KhronosGroup/glTF-Sample-Assets/8f492390ddc7a2ae221a1369ef560589cf8c70fb/Models/Duck/glTF-Binary/Duck.glb",
                0.8,
                Vec3::new(1.2, 0.0, 1.6),
            );
            model(
                "models/khronos/BoxTextured/BoxTextured.glb",
                0.6,
                Vec3::new(-1.2, 0.0, 1.6),
            );
            spawn_texts(&mut commands, &server);
            (Vec3::new(0.0, 0.9, 0.0), 6.5)
        }
    };

    spawn_floor(&mut commands, &mut meshes, &demo, scene.as_ref());
    if !matches!(
        scene.as_ref(),
        "sponza" | "helmet" | "orcs" | "character" | "overlays"
    ) {
        let at = if scene.as_ref() == "fx" {
            Vec3::ZERO
        } else {
            Vec3::new(0.0, 0.0, 2.3)
        };
        spawn_effects(&mut commands, &mut images, at);
    }
    if scene.as_ref() == "character" {
        crate::character::spawn_course(&mut commands, &demo);
    } else if !matches!(
        scene.as_ref(),
        "sponza" | "helmet" | "fx" | "orcs" | "overlays"
    ) {
        crate::physics::spawn_pyramid(&mut commands, &mut demo);
        // Под передними лапами лисы: без IK они в ступеньке, с IK (клавиша I) — на ней
        crate::physics::spawn_step(&mut commands, &demo, FOX_STEP.0, FOX_STEP.1);
    }
    commands.insert_resource(demo);
    // Фоновая музыка: по кругу, шина Music (громкость — `audio.music_volume`). На Web
    // заиграет после первого клика или касания. Без audio.enabled плеер не запускается.
    if engine::audio::AUDIO_ENABLED.get() && scene.as_ref() != "orcs" {
        commands.spawn(AudioPlayer::music(server.load("audio/ambient_loop.wav")).with_volume(0.5));
    }

    spawn_camera_and_light(&mut commands, &mut clips, scene.as_ref(), target, distance);
}

/// Орбитальная камера и свет сцены. У орков одно солнце, у остальных — набор ламп.
fn spawn_camera_and_light(
    commands: &mut Commands,
    clips: &mut Assets<AnimationClip>,
    scene: &str,
    target: Vec3,
    distance: f32,
) {
    commands.spawn((
        Camera::default(),
        {
            let mut orbit = OrbitCamera::new(target, distance);
            // В `fx` камера смотрит круче вниз, иначе пятно на полу схлопывается в полоску.
            if scene == "fx" {
                orbit.pitch = -0.55;
            } else if scene == "character" {
                // За спиной лисы: «вперёд» — к лестнице
                orbit.yaw = 0.0;
            } else if scene == "orcs" {
                // Сверху и вдоль рядов, чтобы прямоугольник сетки был в кадре целиком.
                orbit.yaw = 0.0;
                orbit.pitch = -1.0;
            }
            orbit
        },
        Transform::default(),
    ));
    if scene == "orcs" {
        commands.spawn((
            DirectionalLight::default(),
            Transform::from_xyz(4.0, 8.0, 5.0).looking_at(Vec3::ZERO, Vec3::Y),
        ));
    } else {
        spawn_lights(commands, clips);
    }
}

/// Пол — чтобы было видно тени. В Sponza свой, у орков — шире.
fn spawn_floor(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    demo: &crate::physics::PhysicsDemo,
    scene: &str,
) {
    if scene == "orcs" {
        // Тысяча орков — прямоугольник 40×25 с шагом 3 м, около 117×72 м; больше — шире.
        let floor = Mesh::plane(160.0 * crowd_scale());
        commands.spawn((
            RigidBody::Fixed,
            Collider::trimesh(&floor),
            Mesh3d {
                mesh: meshes.add(floor),
                materials: vec![Some(demo.floor_material.clone())],
            },
            Transform::default(),
            // Клик по земле — точка на ней (ИГ-05)
            Pickable::default(),
            Name::new("Земля"),
        ));
    } else if scene != "sponza" {
        commands.spawn((
            // Неподвижное тело из треугольников того же меша, что рисуется
            RigidBody::Fixed,
            Collider::trimesh(&Mesh::plane(crate::physics::FLOOR_SIZE)),
            Mesh3d {
                mesh: demo.floor_mesh.clone(),
                materials: vec![Some(demo.floor_material.clone())],
            },
            Transform::default(),
        ));
    }
}

/// Толпа копий одного орка (`sandbox.orcs`, по умолчанию тысяча). Файл грузится один раз,
/// каждый экземпляр — своё дерево узлов.
fn spawn_orc_crowd(commands: &mut Commands, server: &AssetServer) {
    // Шире силуэта орка (~0.8 м при росте 2 м), иначе ряды сливаются.
    const SPACING: f32 = 3.0;
    const HEIGHT: f32 = 2.0;
    let count = ORCS.get().max(1) as usize;
    let columns = crowd_columns();

    let rows = count.div_ceil(columns);
    let width = f32::from(u16::try_from(columns - 1).unwrap_or(0)) * SPACING;
    let depth = f32::from(u16::try_from(rows - 1).unwrap_or(0)) * SPACING;
    let origin = Vec3::new(-width * 0.5, 0.0, -depth * 0.5);
    let orc = server.load("models/orc/orc.glb");
    for index in 0..count {
        let column = index % columns;
        let row = index / columns;
        let position = origin
            + Vec3::new(
                f32::from(u16::try_from(column).unwrap_or(0)) * SPACING,
                0.0,
                f32::from(u16::try_from(row).unwrap_or(0)) * SPACING,
            );
        let step = f32::from(u16::try_from(index).unwrap_or(0));
        commands.spawn((
            SceneRoot(orc.clone()),
            FitTo {
                height: HEIGHT,
                position,
            },
            // Соседи по сетке идут подряд, шаг 0.618 разводит их по циклу.
            AnimationPhase((step * 0.618_034).fract()),
            Transform::default(),
            // Клик и касание выбирают орка (ИГ-05): по рамкам костей, в текущей позе
            Pickable::default(),
        ));
    }
}

/// Фонтан и пятно на полу. `at` — куда поставить: в `fx` в начало координат,
/// в витрине — перед камерой, чтобы не пряталось в моделях.
fn spawn_effects(commands: &mut Commands, images: &mut Assets<Image>, at: Vec3) {
    let spark = images.add_named("sandbox://fx/spark", soft_disc(64));
    let stamp = images.add_named("sandbox://fx/stamp", ring(64));
    let mut emitter = ParticleEmitter::new(spark);
    emitter.rate = 36.0;
    emitter.lifetime = 1.3;
    emitter.speed = 2.2;
    emitter.size = 0.28;
    // Выше 1: после тональной компрессии они ярче освещённого пола, иначе тонут в нём.
    emitter.color = [6.0, 2.2, 0.5, 1.0];
    emitter.gravity = 3.2;
    emitter.max = 160;
    commands.spawn((emitter, Transform::from_translation(at + Vec3::Y * 0.15)));
    // Локальный Z смотрит вверх: XY ложатся на пол, толщина — по вертикали.
    let mut decal = Decal::new(stamp);
    decal.color = [4.0, 0.25, 0.15, 1.0];
    let place = at + Vec3::new(0.55, 0.0, 0.15);
    commands.spawn((
        decal,
        Transform::from_translation(place)
            .looking_at(place + Vec3::NEG_Y, Vec3::Z)
            .with_scale(Vec3::new(1.1, 1.1, 0.3)),
    ));
}

fn soft_disc(size: u32) -> Image {
    let mut data = vec![0u8; (size * size * 4) as usize];
    let center = f32::from(u16::try_from(size / 2).unwrap_or(0));
    let radius = center.max(1.0);
    for y in 0..size {
        for x in 0..size {
            let dx = f32::from(u16::try_from(x).unwrap_or(0)) - center;
            let dy = f32::from(u16::try_from(y).unwrap_or(0)) - center;
            let t = 1.0 - (dx * dx + dy * dy).sqrt() / radius;
            let alpha = byte(t.max(0.0) * t.max(0.0));
            let offset = ((y * size + x) * 4) as usize;
            data[offset..offset + 4].copy_from_slice(&[255, 255, 255, alpha]);
        }
    }
    image_with_mips(size, data)
}

fn ring(size: u32) -> Image {
    let mut data = vec![0u8; (size * size * 4) as usize];
    let center = f32::from(u16::try_from(size / 2).unwrap_or(0));
    let radius = center.max(1.0);
    for y in 0..size {
        for x in 0..size {
            let dx = f32::from(u16::try_from(x).unwrap_or(0)) - center;
            let dy = f32::from(u16::try_from(y).unwrap_or(0)) - center;
            let t = (dx * dx + dy * dy).sqrt() / radius;
            let alpha = if (0.2..0.8).contains(&t) { 255 } else { 0 };
            let offset = ((y * size + x) * 4) as usize;
            data[offset..offset + 4].copy_from_slice(&[255, 255, 255, alpha]);
        }
    }
    // Без мипов: дальние уровни усредняют кольцо в пятно.
    Image {
        width: size,
        height: size,
        color_space: ColorSpace::Srgb,
        data,
        mips: Vec::new(),
        basis: Vec::new(),
    }
}

fn image_with_mips(size: u32, data: Vec<u8>) -> Image {
    let mut image = Image {
        width: size,
        height: size,
        color_space: ColorSpace::Srgb,
        data,
        mips: Vec::new(),
        basis: Vec::new(),
    };
    image.generate_mips();
    image
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
fn byte(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Плоская сцена: атлас 2×2, четыре кадра и один спрайт, который их перебирает.
fn spawn_sprites(
    commands: &mut Commands,
    images: &mut Assets<Image>,
    atlases: &mut Assets<Atlas>,
    clips: &mut Assets<AnimationClip>,
) {
    let image = images.add_named("sandbox://sprites", quadrants(64));
    let mut white_image = Image {
        width: 1,
        height: 1,
        color_space: ColorSpace::Srgb,
        data: vec![255, 255, 255, 255],
        mips: Vec::new(),
        basis: Vec::new(),
    };
    white_image.generate_mips();
    let white = images.add(white_image);
    let atlas = Atlas::grid(image.clone(), 2, 2);
    // Фон закрывает вид камеры высотой 10 при широком окне
    commands.spawn((
        Sprite::new(white, Vec2::new(40.0, 24.0))
            .with_color([0.15, 0.16, 0.2, 1.0])
            .with_layer(-10),
        Transform::from_xyz(0.0, 0.0, 0.0),
    ));
    let places = [(-2.2, 1.6), (2.2, 1.6), (-2.2, -1.6), (2.2, -1.6)];
    for (frame, (x, y)) in places.into_iter().enumerate() {
        let sprite = atlas
            .sprite(frame, Vec2::splat(1.5))
            .expect("кадр сетки 2×2");
        commands.spawn((sprite, Transform::from_xyz(x, y, 0.0)));
    }
    let clip = clips.add(AnimationClip::new("frames").with_sprite(SpriteTrack::grid(2, 2, 0.35)));
    commands.spawn((
        Sprite::new(image, Vec2::splat(2.2))
            .with_uv(atlas.frames[0])
            .with_layer(1),
        AnimationPlayer::new(clip),
        Transform::from_xyz(0.0, 0.0, 0.0),
    ));
    atlases.add_named("sandbox://sprites.atlas", atlas);
    commands.spawn((
        Camera2d {
            size: 10.0,
            ..Camera2d::default()
        },
        Transform::from_xyz(0.0, 0.0, 10.0),
    ));
}

/// Четыре цветных квадрата: слева направо, сверху вниз.
fn quadrants(size: u32) -> Image {
    let mut data = vec![0u8; (size * size * 4) as usize];
    let half = size / 2;
    for y in 0..size {
        for x in 0..size {
            let color: [u8; 4] = match (x < half, y < half) {
                (true, true) => [220, 40, 40, 255],
                (false, true) => [40, 180, 60, 255],
                (true, false) => [40, 80, 220, 255],
                (false, false) => [230, 190, 40, 255],
            };
            let offset = ((y * size + x) * 4) as usize;
            data[offset..offset + 4].copy_from_slice(&color);
        }
    }
    let mut image = Image {
        width: size,
        height: size,
        color_space: ColorSpace::Srgb,
        data,
        mips: Vec::new(),
        basis: Vec::new(),
    };
    image.generate_mips();
    image
}

/// Вывеска в мире — её текст меняет команда консоли `sign`.
#[derive(Component, Reflect, Default)]
#[reflect(Component, Default)]
pub struct Sign;

/// Команды консоли sandbox — примеры для своих команд.
pub fn console_commands() -> [ConsoleCommand; 2] {
    [
        ConsoleCommand::new(
            "sign",
            "Текст вывески в витрине",
            |world, args| {
                if args.is_empty() {
                    return Err("использование: sign <текст>".to_owned());
                }
                let content = args.join(" ");
                // [Rust] Запрос к миру напрямую (вне системы): `query_filtered` + `iter_mut`
                let mut signs = world.query_filtered::<&mut Text, With<Sign>>();
                let mut count = 0;
                for mut text in signs.iter_mut(world) {
                    text.content.clone_from(&content);
                    count += 1;
                }
                if count == 0 {
                    return Err("вывески нет (она только в сцене showcase)".to_owned());
                }
                Ok(format!("вывеска: {content}"))
            },
        )
        .with_usage("sign <текст>"),
        ConsoleCommand::new(
            "sun",
            "Яркость солнца (пример чит-команды)",
            |world, args| {
                let [value] = args else {
                    return Err("использование: sun <яркость>".to_owned());
                };
                let intensity: f32 = value.parse().map_err(|_| format!("«{value}» — не число"))?;
                let mut suns = world.query::<&mut DirectionalLight>();
                for mut sun in suns.iter_mut(world) {
                    sun.intensity = intensity;
                }
                Ok(format!("солнце: {intensity}"))
            },
        )
        .with_usage("sun <яркость>")
        .cheat(),
    ]
}

/// Шрифт с эмодзи: пока ресурс жив, `TextSystem` берёт из него недостающие символы.
#[derive(Resource)]
pub struct EmojiFont(#[allow(dead_code)] Handle<Font>);

/// Сцена `text` (Б-15): крупный заголовок — острые углы MSDF, эмодзи рядом с кириллицей
/// (шрифт Twemoji как запасной), обводка, мелкий текст.
fn spawn_text_scene(commands: &mut Commands, server: &AssetServer) {
    let noto = server.load::<Font>("fonts/NotoSans-Regular.ttf");
    commands.insert_resource(EmojiFont(server.load("fonts/Twemoji.Mozilla.ttf")));
    commands.spawn(Camera2d::default());
    let white = [0.95, 0.95, 0.95, 1.0];
    let lines: [(&str, f32, f32, bool); 5] = [
        ("Istok ЖМ", 200.0, 40.0, false),
        ("Привет 👋 🦊 🚀 мир", 64.0, 290.0, false),
        ("Обводка 😀 без размытия", 56.0, 390.0, true),
        (
            "Мелкий текст: съешь же ещё этих мягких французских булок 🍞",
            16.0,
            480.0,
            false,
        ),
        (
            "Средний текст: 0123456789 ¿¡ «ёлки» — WAVY & AV",
            28.0,
            520.0,
            false,
        ),
    ];
    for (content, size, y, outline) in lines {
        let mut text = Text::screen(content, size, Vec2::new(40.0, y))
            .with_font(noto.clone())
            .with_color(white);
        if outline {
            text = text
                .with_color([1.0, 0.85, 0.3, 1.0])
                .with_outline(0.08, [0.1, 0.05, 0.3, 1.0]);
        }
        commands.spawn(text);
    }
}

/// Текст витрины: вывеска в мире и подписи над моделями.
fn spawn_texts(commands: &mut Commands, server: &AssetServer) {
    // В мире: закрывается моделями, освещения нет, но проходит тональную компрессию
    let noto = server.load("fonts/NotoSans-Regular.ttf");
    commands.spawn((
        Sign,
        Text::new("Istok — текст в мире", 0.35)
            .with_font(noto)
            .with_color([1.0, 0.85, 0.4, 1.0]),
        Transform::from_xyz(0.0, 2.3, -1.0),
    ));
    // Подписи: размер в точках экрана, всегда лицом к камере, поверх сцены
    for (name, position) in [
        ("Шлем", Vec3::new(0.0, 1.8, 0.0)),
        ("Орк", Vec3::new(-2.2, 2.2, 0.0)),
        ("Лиса", Vec3::new(2.2, 1.2, 0.0)),
        ("Утка (из сети)", Vec3::new(1.2, 1.0, 1.6)),
    ] {
        commands.spawn((
            Text::label(name, 16.0).with_outline(0.1, [0.0, 0.0, 0.0, 1.0]),
            Transform::from_translation(position),
        ));
    }
}

/// Солнце, точечные источники и прожекторы витрины.
fn spawn_lights(commands: &mut Commands, clips: &mut Assets<AnimationClip>) {
    commands.spawn((
        DirectionalLight::default(),
        Transform::from_xyz(4.0, 8.0, 5.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    // Тёплый точечный с тенями (6 граней куба) и холодный без
    commands.spawn((
        PointLight {
            color: [1.0, 0.6, 0.3],
            intensity: 30.0,
            range: 12.0,
            shadows: true,
        },
        Transform::from_xyz(-3.0, 2.5, 2.0),
    ));
    // Холодный свет дышит: дорожка клипа пишет в поле компонента (АН-03)
    let pulse = clips.add(AnimationClip::new("pulse").with_property(
        "PointLight",
        "intensity",
        Curve::Float(Keys::linear(vec![0.0, 1.0, 2.0], vec![8.0, 40.0, 8.0])),
    ));
    commands.spawn((
        PointLight {
            color: [0.3, 0.6, 1.0],
            intensity: 8.0,
            range: 12.0,
            ..PointLight::default()
        },
        AnimationPlayer::new(pulse),
        Transform::from_xyz(3.0, 2.0, 3.0),
    ));
    // Прожекторы сверху на шлем и на лису
    commands.spawn((
        SpotLight {
            color: [1.0, 0.95, 0.8],
            intensity: 60.0,
            range: 15.0,
            ..SpotLight::default()
        },
        Transform::from_xyz(0.5, 5.0, 2.5).looking_at(Vec3::new(0.0, 0.5, 0.0), Vec3::Y),
    ));
    commands.spawn((
        SpotLight {
            color: [0.4, 1.0, 0.5],
            intensity: 40.0,
            range: 12.0,
            inner_angle: 0.15,
            outer_angle: 0.3,
            ..SpotLight::default()
        },
        Transform::from_xyz(3.5, 4.0, 1.5).looking_at(Vec3::new(2.2, 0.0, 0.0), Vec3::Y),
    ));
}

/// Когда сцена модели развернулась, считает её границы и масштабирует корень так,
/// чтобы модель стояла основанием на точке `position` и имела высоту `height`.
pub fn fit_models(
    mut commands: Commands,
    mut roots: Query<(Entity, &FitTo, &mut Transform, Ref<SceneSpawned>)>,
    children: Query<&Children>,
    objects: Query<(&Mesh3d, &GlobalTransform)>,
    meshes: Res<Assets<Mesh>>,
) {
    for (root, fit, mut transform, spawned) in &mut roots {
        // [Rust] `Ref<T>` — доступ на чтение с флагами изменений. В кадре, когда сцену
        // развернули, мировые трансформы потомков ещё не посчитаны — ждём следующий.
        if spawned.is_added() {
            continue;
        }
        // Границы в мире при текущем (единичном) трансформе корня
        let mut bounds = Aabb::EMPTY;
        let mut stack = vec![root];
        while let Some(entity) = stack.pop() {
            if let Ok((mesh3d, global)) = objects.get(entity)
                && let Some(mesh) = meshes.get_loaded(&mesh3d.mesh)
            {
                for primitive in &mesh.primitives {
                    bounds = bounds.union(&primitive.bounds.transformed(&global.0));
                }
            }
            if let Ok(kids) = children.get(entity) {
                stack.extend(kids.iter());
            }
        }
        if bounds.is_empty() {
            continue;
        }
        let size = bounds.max - bounds.min;
        let scale = fit.height / size.y.max(1e-4);
        let base = Vec3::new(bounds.center().x, bounds.min.y, bounds.center().z);
        transform.scale = Vec3::splat(scale);
        transform.translation = fit.position - base * scale;
        engine::log::debug!(
            "Модель вписана: размер {:.2?} → масштаб {scale:.4}",
            size.to_array()
        );
        commands.entity(root).remove::<FitTo>();
    }
}

/// Развёрнутые сцены, у которых ещё нет проигрывателя.
// [Rust] Псевдоним типа для длинного фильтра запроса — как `using` в C++
type WithoutPlayer = (With<SkeletonBones>, Without<AnimationPlayer>);

/// Как только сцена с анимациями развернулась — запускаем первый клип.
pub fn autoplay(
    mut commands: Commands,
    roots: Query<(Entity, &SceneRoot, Option<&AnimationPhase>), WithoutPlayer>,
    gltfs: Res<Assets<Gltf>>,
    clips: Res<Assets<AnimationClip>>,
) {
    for (entity, root, phase) in &roots {
        let Some(clip) = gltfs.get_loaded(&root.0).and_then(|g| g.animations.first()) else {
            continue;
        };
        let mut player = AnimationPlayer::default();
        player.play(clip.clone());
        if let Some(phase) = phase
            && let Some(asset) = clips.get_loaded(clip)
            && asset.duration > 0.0
        {
            player.seek(phase.0 * asset.duration);
        }
        commands.entity(entity).insert(player);
    }
}

/// N — переход на следующий клип у всех моделей инерциализацией (АН-09).
pub fn next_clip(
    input: Res<Input>,
    gltfs: Res<Assets<Gltf>>,
    clips: Res<Assets<AnimationClip>>,
    mut players: Query<
        (&SceneRoot, &mut AnimationPlayer, Option<&AnimationPhase>),
        Without<Animator>,
    >,
) {
    if !input.key_pressed(Key::N) {
        return;
    }
    for (root, mut player, phase) in &mut players {
        let Some(gltf) = gltfs.get_loaded(&root.0) else {
            continue;
        };
        let current = player
            .current_clip()
            .and_then(|c| gltf.animations.iter().position(|h| h == c))
            .unwrap_or(0);
        let next = gltf.animations[(current + 1) % gltf.animations.len()].clone();
        if let Some(clip) = clips.get_loaded(&next) {
            engine::log::info!("Анимация: {}", clip.name);
        }
        player.inertialize(next.clone(), 0.4);
        if let Some(phase) = phase
            && let Some(clip) = clips.get_loaded(&next)
            && clip.duration > 0.0
        {
            player.seek(phase.0 * clip.duration);
        }
    }
}

/// L — второй слой из первого клипа файла по кругу: верх тела поверх базового клипа
/// (маска, АН-06) → аддитив на всё тело (АН-07) → выключен.
/// Видно у лисы: N до бега, потом L — ноги бегут, спина и голова осматриваются (Survey);
/// второе L — бег с покачиванием Survey поверх.
pub fn toggle_upper_layer(
    input: Res<Input>,
    gltfs: Res<Assets<Gltf>>,
    mut players: Query<(&SceneRoot, &mut AnimationPlayer), Without<Animator>>,
) {
    if !input.key_pressed(Key::L) {
        return;
    }
    for (root, mut player) in &mut players {
        let Some(clip) = gltfs.get_loaded(&root.0).and_then(|g| g.animations.first()) else {
            continue;
        };
        let layer = player.layer_mut(1);
        let additive = LayerBlend::Additive(AdditiveReference::FirstFrame);
        if layer.current_clip().is_none() {
            // Корни верха тела у лисы и у орка (Mixamo)
            let upper = BoneMask::subtree("b_Spine01_02").and_subtree("mixamorig:Spine");
            layer
                .play(clip.clone())
                .set_blend(LayerBlend::Override)
                .set_mask(Some(upper));
            engine::log::info!("Слой: верх тела");
        } else if layer.blend() == LayerBlend::Override {
            layer.set_blend(additive).set_mask(None);
            engine::log::info!("Слой: аддитив на всё тело");
        } else {
            layer.stop();
            engine::log::info!("Слой выключен");
        }
    }
}

/// Модель ходит по своим клипам как по blend space: клип `i` — скорость `i` (АН-08).
#[derive(Component)]
pub(crate) struct Locomotion {
    top_speed: f32,
}

/// B — клипы модели становятся одномерным blend space по скорости. У лисы: Survey (стоит),
/// Walk, Run — скорость плавно растёт и падает, ноги не проскальзывают на переходе.
/// Второе B возвращает первый клип.
pub fn toggle_locomotion(
    mut commands: Commands,
    input: Res<Input>,
    gltfs: Res<Assets<Gltf>>,
    mut players: Query<
        (Entity, &SceneRoot, &mut AnimationPlayer, Has<Locomotion>),
        Without<Animator>,
    >,
) {
    if !input.key_pressed(Key::B) {
        return;
    }
    for (entity, root, mut player, moving) in &mut players {
        let Some(gltf) = gltfs.get_loaded(&root.0) else {
            continue;
        };
        if moving {
            commands.entity(entity).remove::<Locomotion>();
            player.crossfade(gltf.animations[0].clone(), 0.4);
            engine::log::info!("Blend space выключен");
        } else if gltf.animations.len() >= 2 {
            let speeds = (0_u8..).map(f32::from);
            let space = BlendSpace::line(speeds.zip(gltf.animations.iter().cloned()));
            player.layer_mut(0).crossfade_space(space, 0.4);
            let top_speed = f32::from(u8::try_from(gltf.animations.len() - 1).unwrap_or(1));
            commands.entity(entity).insert(Locomotion { top_speed });
            engine::log::info!("Blend space: скорость от 0 до {top_speed}");
        }
    }
}

/// Скорость в blend space плавно ходит от нуля до максимума и обратно за 12 с.
pub fn drive_locomotion(time: Res<Time>, mut players: Query<(&mut AnimationPlayer, &Locomotion)>) {
    let cycle = (time.elapsed().as_secs_f32() * std::f32::consts::TAU / 12.0).cos();
    for (mut player, locomotion) in &mut players {
        let speed = (1.0 - cycle) * 0.5 * locomotion.top_speed;
        player.layer_mut(0).set_space_position(Vec2::X * speed);
    }
}

/// Граф лисы (АН-10): `assets/anim/fox.animgraph.ron`. Правка файла видна без перезапуска.
const FOX_GRAPH: &str = "anim/fox.animgraph.ron";

/// G — у лисы клипы ведёт граф анимаций: стоит → идёт → бежит по скорости, L поднимает
/// триггер «look» (оглядеться верхом тела). Второе G возвращает ручное управление.
pub fn toggle_graph(
    mut commands: Commands,
    input: Res<Input>,
    server: Res<AssetServer>,
    gltfs: Res<Assets<Gltf>>,
    mut players: Query<
        (Entity, &SceneRoot, &mut AnimationPlayer, Has<Animator>),
        Without<crate::character::Character>,
    >,
) {
    if !input.key_pressed(Key::G) {
        return;
    }
    for (entity, root, mut player, driven) in &mut players {
        let is_fox = server
            .path(root.0.untyped_id())
            .is_some_and(|path| path.ends_with("Fox.glb"));
        if !is_fox {
            continue;
        }
        if driven {
            commands.entity(entity).remove::<Animator>();
            if let Some(first) = gltfs.get_loaded(&root.0).and_then(|g| g.animations.first()) {
                player.inertialize(first.clone(), 0.4);
            }
            player.layer_mut(1).stop();
            engine::log::info!("Граф анимаций выключен");
        } else {
            commands
                .entity(entity)
                .remove::<Locomotion>()
                .insert(Animator::new(server.load::<AnimGraph>(FOX_GRAPH)));
            engine::log::info!("Граф анимаций: {FOX_GRAPH}");
        }
    }
}

/// Параметры графа: скорость ходит от 0 до 4 и обратно за 12 с, L — триггер «look».
pub fn drive_graph(
    time: Res<Time>,
    input: Res<Input>,
    mut animators: Query<&mut Animator, Without<crate::character::Character>>,
) {
    let cycle = (time.elapsed().as_secs_f32() * std::f32::consts::TAU / 12.0).cos();
    let look = input.key_pressed(Key::L);
    for mut animator in &mut animators {
        animator.set_float("speed", (1.0 - cycle) * 2.0);
        if look {
            animator.trigger("look");
        }
    }
}

/// Касания задних лап у клипов лисы, доля цикла (АН-11): Walk — по очереди, Run — галоп.
/// Найдены по минимуму высоты костей `b_*Foot02` в клипе.
const FOX_STEPS: [(&str, [f32; 2]); 2] = [("Walk", [0.425, 0.917]), ("Run", [0.058, 0.175])];

/// Клипам лисы — метки «step». В glTF событий нет, поэтому их ставит приложение,
/// один раз после загрузки.
pub fn add_fox_steps(
    server: Res<AssetServer>,
    roots: Query<&SceneRoot, Added<AnimationPlayer>>,
    gltfs: Res<Assets<Gltf>>,
    mut clips: ResMut<Assets<AnimationClip>>,
) {
    for root in &roots {
        let is_fox = server
            .path(root.0.untyped_id())
            .is_some_and(|path| path.ends_with("Fox.glb"));
        let Some(gltf) = gltfs.get_loaded(&root.0).filter(|_| is_fox) else {
            continue;
        };
        for handle in &gltf.animations {
            let Some(clip) = clips.get_mut(handle) else {
                continue;
            };
            let Some((_, phases)) = FOX_STEPS.iter().find(|(name, _)| *name == clip.name) else {
                continue;
            };
            if clip.events.iter().any(|e| e.name == "step") {
                continue;
            }
            let duration = clip.duration;
            for phase in phases {
                clip.add_event(phase * duration, "step");
            }
        }
    }
}

/// Звук шага на каждое событие «step» (со звуком: `--cvar audio.enabled=true`).
pub fn footsteps(
    mut commands: Commands,
    mut events: MessageReader<AnimEvent>,
    places: Query<&GlobalTransform>,
    sound: Option<Res<crate::physics::BounceSound>>,
) {
    for event in events.read().filter(|e| e.name == "step") {
        engine::log::debug!("Шаг: {:?}", event.entity);
        let (Some(sound), Ok(place)) = (sound.as_ref(), places.get(event.entity)) else {
            continue;
        };
        commands.spawn((
            AudioPlayer::once(sound.0.clone())
                .spatial()
                .with_volume(0.25)
                .with_speed(0.6),
            Transform::from_translation(place.0.w_axis.truncate()),
        ));
    }
}

/// Ступенька под передними лапами лисы: центр и половины размеров, м.
const FOX_STEP: (Vec3, Vec3) = (Vec3::new(2.2, 0.06, 0.45), Vec3::new(0.3, 0.06, 0.25));

/// IK лисы (АН-13): четыре лапы на землю (таз опускается к нижней) и голова на камеру.
/// Задние ноги: бедро → голень → скакательный сустав, касается подушка; передние —
/// плечо → предплечье → кисть.
pub(crate) fn fox_ik() -> Ik {
    let hind = |side: &str, n: [u8; 4]| {
        IkGoal::foot(
            format!("{side} hind"),
            format!("b_{side}Leg01_0{}", n[0]),
            format!("b_{side}Leg02_0{}", n[1]),
            format!("b_{side}Foot01_0{}", n[2]),
            format!("b_{side}Foot02_0{}", n[3]),
        )
    };
    let front = |side: &str, n: [&str; 3]| {
        let paw = format!("b_{side}Hand_{}", n[2]);
        IkGoal::foot(
            format!("{side} front"),
            format!("b_{side}UpperArm_{}", n[0]),
            format!("b_{side}ForeArm_{}", n[1]),
            paw.clone(),
            paw,
        )
    };
    Ik::default()
        .with_pelvis("b_Hip_01")
        .with_goal(hind("Left", [15, 16, 17, 18]))
        .with_goal(hind("Right", [19, 20, 21, 22]))
        .with_goal(front("Left", ["09", "010", "011"]))
        .with_goal(front("Right", ["06", "07", "08"]))
        // Морда лисы — ось (0.97, 0.23, 0) кости головы; не дальше 1 рад от анимации
        .with_goal(
            IkGoal::look_at("look", "b_Head_05", Vec3::new(0.974, 0.226, 0.0), 1.0)
                .with_weight(1.0),
        )
}

/// Проигрыватель витрины: не персонаж сцены `character` — тот управляется сам.
type ShowcasePlayer = (With<AnimationPlayer>, Without<crate::character::Character>);

/// I — у лисы IK включается и выключается.
pub fn toggle_ik(
    mut commands: Commands,
    input: Res<Input>,
    server: Res<AssetServer>,
    roots: Query<(Entity, &SceneRoot, Has<Ik>), ShowcasePlayer>,
) {
    if !input.key_pressed(Key::I) {
        return;
    }
    for (entity, root, has_ik) in &roots {
        let is_fox = server
            .path(root.0.untyped_id())
            .is_some_and(|path| path.ends_with("Fox.glb"));
        if !is_fox {
            continue;
        }
        if has_ik {
            commands.entity(entity).remove::<Ik>();
            engine::log::info!("IK выключен");
        } else {
            commands.entity(entity).insert(fox_ik());
            engine::log::info!("IK: лапы на землю, взгляд на камеру");
        }
    }
}

/// Цель взгляда — камера.
pub fn look_at_camera(
    cameras: Query<&GlobalTransform, With<OrbitCamera>>,
    mut iks: Query<&mut Ik>,
) {
    let Some(camera) = cameras.iter().next() else {
        return;
    };
    for mut ik in &mut iks {
        ik.set_target("look", camera.translation());
    }
}

const CESIUM_MAN: &str = "models/khronos/CesiumMan/CesiumMan.glb";
const ORC: &str = "models/orc/orc.glb";

/// Кости `CesiumMan` как гуманоид (АН-14): свои имена, ключиц нет, кисть — последняя кость руки.
fn cesium_man() -> Humanoid {
    #[allow(clippy::enum_glob_use)] // перечисляются кости гуманоида
    use HumanBone::*;
    Humanoid::new([
        (Hips, "Skeleton_torso_joint_1"),
        (Spine, "Skeleton_torso_joint_2"),
        (Chest, "torso_joint_3"),
        (Neck, "Skeleton_neck_joint_1"),
        (Head, "Skeleton_neck_joint_2"),
        (LeftUpperArm, "Skeleton_arm_joint_L__4_"),
        (LeftLowerArm, "Skeleton_arm_joint_L__3_"),
        (LeftHand, "Skeleton_arm_joint_L__2_"),
        (RightUpperArm, "Skeleton_arm_joint_R"),
        (RightLowerArm, "Skeleton_arm_joint_R__2_"),
        (RightHand, "Skeleton_arm_joint_R__3_"),
        (LeftUpperLeg, "leg_joint_L_1"),
        (LeftLowerLeg, "leg_joint_L_2"),
        (LeftFoot, "leg_joint_L_3"),
        (LeftToes, "leg_joint_L_5"),
        (RightUpperLeg, "leg_joint_R_1"),
        (RightLowerLeg, "leg_joint_R_2"),
        (RightFoot, "leg_joint_R_3"),
        (RightToes, "leg_joint_R_5"),
    ])
}

/// Клип орка, пересчитанный для `CesiumMan`: считается один раз, по первому R.
#[derive(Resource)]
pub(crate) struct RetargetedOrc(Handle<AnimationClip>);

/// R — `CesiumMan` играет клип орка (ретаргетинг) в такт с орком; второе R — свой клип.
#[allow(clippy::too_many_arguments)] // система ECS: параметры — запрашиваемые данные
pub fn toggle_retarget(
    mut commands: Commands,
    input: Res<Input>,
    server: Res<AssetServer>,
    gltfs: Res<Assets<Gltf>>,
    skeletons: Res<Assets<Skeleton>>,
    mut clips: ResMut<Assets<AnimationClip>>,
    retargeted: Option<Res<RetargetedOrc>>,
    mut players: Query<(&SceneRoot, &SkeletonBones, &mut AnimationPlayer)>,
) {
    if !input.key_pressed(Key::R) {
        return;
    }
    let path_of = |root: &SceneRoot| server.path(root.0.untyped_id()).unwrap_or_default();
    let find = |name: &str| {
        players
            .iter()
            .find(|(root, _, _)| path_of(root).ends_with(name))
            .map(|(root, bones, player)| (root.0.clone(), bones.skeleton.clone(), player.time()))
    };
    let (Some((orc_gltf, orc_skeleton, orc_time)), Some((man_gltf, man_skeleton, _))) =
        (find(ORC), find(CESIUM_MAN))
    else {
        return;
    };
    let clip = if let Some(clip) = retargeted {
        clip.0.clone()
    } else {
        let (Some(orc), Some(man), Some(source)) = (
            skeletons.get_loaded(&orc_skeleton),
            skeletons.get_loaded(&man_skeleton),
            gltfs
                .get_loaded(&orc_gltf)
                .and_then(|g| g.animations.first())
                .and_then(|c| clips.get_loaded(c)),
        ) else {
            return;
        };
        match retarget(
            source,
            (orc, &Humanoid::mixamo()),
            (man, &cesium_man()),
            30.0,
        ) {
            Ok(clip) => {
                let handle = clips.add(clip);
                commands.insert_resource(RetargetedOrc(handle.clone()));
                handle
            }
            Err(error) => {
                engine::log::warn!("{error}");
                return;
            }
        }
    };
    let own = gltfs
        .get_loaded(&man_gltf)
        .and_then(|g| g.animations.first())
        .cloned();
    for (root, _, mut player) in &mut players {
        if !path_of(root).ends_with(CESIUM_MAN) {
            continue;
        }
        if player.current_clip() == Some(&clip) {
            if let Some(own) = &own {
                player.inertialize(own.clone(), 0.4);
            }
            engine::log::info!("CesiumMan: свой клип");
        } else {
            player.inertialize(clip.clone(), 0.4);
            player.seek(orc_time);
            engine::log::info!("CesiumMan: клип орка (ретаргетинг)");
        }
    }
}
