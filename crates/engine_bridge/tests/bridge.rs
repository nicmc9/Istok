//! Мост для агентов (ИГ-17): команды без окна и обмен через настоящий сокет.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use engine_assets::AssetPlugin;
use engine_bridge::{BridgePlugin, Outcome, Request, Response, handle};
use engine_core::{App, FixedTime};
use engine_ecs::prelude::*;
use engine_math::Vec3;
use engine_scene::{AmbientLight, ScenePlugin, Transform};
use engine_serialize::SerializePlugin;
use serde_json::{Value, json};

fn app() -> App {
    let mut app = App::new();
    app.add_plugin(engine_net::NetPlugin)
        .add_plugin(AssetPlugin)
        .add_plugin(ScenePlugin)
        .add_plugin(SerializePlugin)
        .add_plugin(BridgePlugin);
    app.world_mut().init_resource::<engine_console::Console>();
    app.update();
    app
}

/// Команда, отвечающая сразу.
fn run(world: &mut World, cmd: &str, args: Value) -> Result<Value, String> {
    match handle(world, &Request::new(cmd, args)) {
        Outcome::Done(result) => result,
        Outcome::Later(wait) => panic!("{cmd} ждёт: {wait:?}"),
    }
}

fn orc(world: &mut World) -> Entity {
    world
        .spawn((Name::new("Орк вожак"), Transform::from_xyz(1.0, 0.0, 2.0)))
        .id()
}

#[test]
fn find_read_and_move_entity() {
    let mut app = app();
    let world = app.world_mut();
    let orc = orc(world);
    world.spawn((Name::new("Камень"), Transform::default()));

    let found = run(world, "entities", json!({"name": "орк"})).unwrap();
    assert_eq!(found["total"], 1, "{found}");
    let id = found["entities"][0]["entity"].as_u64().unwrap();
    assert_eq!(id, orc.to_bits());
    assert!(
        found["entities"][0]["components"]
            .as_array()
            .unwrap()
            .contains(&json!("Transform")),
        "{found}"
    );
    let with_transform = run(world, "entities", json!({"component": "Transform"})).unwrap();
    assert_eq!(with_transform["total"], 2);

    let got = run(world, "get", json!({"entity": id})).unwrap();
    assert_eq!(got["name"], "Орк вожак");
    let transform = got["components"]
        .as_object()
        .unwrap()
        .iter()
        .find(|(path, _)| path.ends_with("::Transform"))
        .map(|(_, value)| value.as_str().unwrap().to_owned())
        .unwrap();
    let moved = transform.replace("translation:(1.0,0.0,2.0)", "translation:(7.0,0.0,2.0)");
    run(
        world,
        "set",
        json!({"entity": id, "component": "Transform", "value": moved}),
    )
    .unwrap();
    assert_eq!(
        world.get::<Transform>(orc).unwrap().translation,
        Vec3::new(7.0, 0.0, 2.0)
    );
}

#[test]
fn spawn_is_all_or_nothing() {
    let mut app = app();
    let world = app.world_mut();
    let before = world.query::<Entity>().iter(world).count();
    let bad = run(
        world,
        "spawn",
        json!({"components": {"Transform": "(translation:(0.0,1.0,0.0),rotation:(0.0,0.0,0.0,1.0),scale:(1.0,1.0,1.0))", "Нет": "()"}}),
    );
    assert!(bad.is_err());
    assert_eq!(world.query::<Entity>().iter(world).count(), before);

    let made = run(
        world,
        "spawn",
        json!({"components": {"Transform": "(translation:(0.0,1.0,0.0),rotation:(0.0,0.0,0.0,1.0),scale:(1.0,1.0,1.0))"}}),
    )
    .unwrap();
    let entity = Entity::from_bits(made["entity"].as_u64().unwrap());
    assert_eq!(world.get::<Transform>(entity).unwrap().translation.y, 1.0);
    run(world, "despawn", json!({"entity": entity.to_bits()})).unwrap();
    assert!(world.get_entity(entity).is_err());
    assert!(run(world, "despawn", json!({"entity": entity.to_bits()})).is_err());
}

#[test]
fn resources_types_console_and_errors() {
    let mut app = app();
    let world = app.world_mut();
    let resources = run(world, "resources", json!({})).unwrap();
    let (path, text) = resources
        .as_object()
        .unwrap()
        .iter()
        .find(|(path, _)| path.ends_with("AmbientLight"))
        .unwrap();
    let text = text.as_str().unwrap();
    let start = text.find("intensity:").unwrap() + "intensity:".len();
    let end = start + text[start..].find([',', ')']).unwrap();
    let value = format!("{}4.25{}", &text[..start], &text[end..]);
    run(
        world,
        "set_resource",
        json!({"resource": path, "value": value}),
    )
    .unwrap();
    assert!((world.resource::<AmbientLight>().intensity - 4.25).abs() < 1e-6);

    let types = run(world, "types", json!({"filter": "ambient"})).unwrap();
    assert_eq!(types[0]["kind"], "resource", "{types}");

    let console = run(world, "console", json!({"line": "sim.hz"})).unwrap();
    assert_eq!(console["lines"][0]["kind"], "output", "{console}");
    assert!(
        console["lines"][0]["text"]
            .as_str()
            .unwrap()
            .contains("sim.hz")
    );
    let unknown = run(world, "console", json!({"line": "нет_такого"})).unwrap();
    assert_eq!(unknown["lines"][0]["kind"], "error");

    assert!(run(world, "nope", json!({})).is_err());
    assert!(run(world, "get", json!({})).is_err());
    // Рендера в тесте нет — скриншот честно отказывает
    assert!(run(world, "screenshot", json!({})).is_err());
    let help = run(world, "help", json!({})).unwrap();
    assert!(help.as_array().unwrap().len() >= 15);
}

#[test]
fn scene_save_and_load_through_bridge() {
    let mut app = app();
    let world = app.world_mut();
    orc(world);
    let saved = run(world, "scene_save", json!({})).unwrap();
    let text = saved["text"].as_str().unwrap().to_owned();
    assert!(text.contains("Орк вожак"), "{text}");
    let loaded = run(world, "scene_load", json!({"text": text})).unwrap();
    assert_eq!(loaded["entities"].as_array().unwrap().len(), 1);
    let found = run(world, "entities", json!({"name": "орк"})).unwrap();
    assert_eq!(found["total"], 2);
}

#[test]
fn step_runs_exact_logic_steps_in_pause() {
    let mut app = app();
    let world = app.world_mut();
    let paused = run(world, "pause", json!({})).unwrap();
    assert_eq!(paused["paused"], true);
    let start = world.resource::<FixedTime>().steps_total();
    // В паузе кадры идут, шаги — нет
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(20));
        app.update();
    }
    let world = app.world_mut();
    assert_eq!(world.resource::<FixedTime>().steps_total(), start);

    let Outcome::Later(wait) = handle(world, &Request::new("step", json!({"count": 12}))) else {
        panic!("step отвечает после шагов");
    };
    assert!(wait.poll(world).is_none());
    let mut result = None;
    for _ in 0..10 {
        app.update();
        result = wait.poll(app.world());
        if result.is_some() {
            break;
        }
    }
    let steps = result.expect("шаги выполнены").unwrap()["steps"]
        .as_u64()
        .unwrap();
    assert_eq!(steps, start + 12);
    let world = app.world_mut();
    assert_eq!(world.resource::<FixedTime>().steps_total(), start + 12);
    run(world, "pause", json!({"on": false})).unwrap();
    assert!(!world.resource::<FixedTime>().is_paused());
}

#[test]
fn socket_roundtrip() {
    let mut app = app();
    let address = engine_bridge::start(app.world_mut(), 0).unwrap();
    let orc = orc(app.world_mut());

    let client = std::thread::spawn(move || {
        let stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        let mut ask = |line: &str| -> Response {
            writeln!(writer, "{line}").unwrap();
            let mut reply = String::new();
            reader.read_line(&mut reply).unwrap();
            serde_json::from_str(&reply).unwrap()
        };
        let ping = ask(r#"{"id": 1, "cmd": "ping"}"#);
        let got = ask(&format!(
            r#"{{"id": "два", "cmd": "get", "args": {{"entity": {}}}}}"#,
            orc.to_bits()
        ));
        let broken = ask("не json");
        (ping, got, broken)
    });

    let deadline = Instant::now() + Duration::from_secs(10);
    while !client.is_finished() {
        assert!(Instant::now() < deadline, "клиент не дождался ответа");
        app.update();
        std::thread::sleep(Duration::from_millis(2));
    }
    let (ping, got, broken) = client.join().unwrap();
    assert!(ping.ok && ping.id == json!(1), "{ping:?}");
    assert_eq!(ping.result.unwrap()["engine"], "istok");
    assert!(got.ok && got.id == json!("два"), "{got:?}");
    assert_eq!(got.result.unwrap()["name"], "Орк вожак");
    assert!(!broken.ok && broken.error.is_some());
}

#[test]
fn shots_and_diff_without_render() {
    let mut app = app();
    let world = app.world_mut();
    assert!(
        run(world, "shot_add", json!({"name": "общий"})).is_err(),
        "камеры нет"
    );
    world.spawn((
        engine_scene::Camera::default(),
        Transform::from_xyz(0.0, 2.0, 5.0),
    ));
    app.update();
    let world = app.world_mut();
    let added = run(world, "shot_add", json!({"name": "общий", "width": 64})).unwrap();
    // Тот же кадр ещё раз — переписывается, а не дублируется
    run(world, "shot_add", json!({"name": "общий"})).unwrap();
    let shots = run(world, "shots", json!({})).unwrap();
    assert_eq!(shots.as_array().unwrap().len(), 1, "{shots}");
    assert_eq!(shots[0]["entity"], added["entity"]);
    // Рендера в тесте нет — снять нельзя, ошибка сразу, а не ожидание
    assert!(run(world, "shot", json!({"name": "общий"})).is_err());

    let dir = std::env::temp_dir().join(format!("istok-bridge-diff-{}", std::process::id()));
    let a = dir.join("a.png").to_string_lossy().into_owned();
    let b = dir.join("b.png").to_string_lossy().into_owned();
    let out = dir.join("out/diff.png").to_string_lossy().into_owned();
    std::fs::create_dir_all(&dir).unwrap();
    let mut image = engine_render::Screenshot {
        width: 4,
        height: 4,
        data: [10u8, 20, 30, 255].repeat(16),
    };
    engine_render::save_png(&image, &a).unwrap();
    image.data[0] = 200;
    engine_render::save_png(&image, &b).unwrap();
    let diff = run(world, "diff", json!({"a": a, "b": b, "out": out})).unwrap();
    assert_eq!(diff["different"], 1, "{diff}");
    assert_eq!(diff["total"], 16);
    assert!(std::path::Path::new(&out).exists());
    let _ = std::fs::remove_dir_all(&dir);
}
