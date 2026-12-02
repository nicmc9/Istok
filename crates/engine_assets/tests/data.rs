//! Данные проекта как ресурсы (ИГ-11): RON и JSON, ошибки с местом, перезагрузка.

use std::path::PathBuf;

use engine_assets::{Asset, AssetAppExt, AssetPlugin, AssetServer, AssetStatus, Assets, Handle};
use engine_core::{App, CVarSource, CVars};
use engine_ecs::prelude::*;
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize, TypePath)]
struct Unit {
    name: String,
    hp: u32,
}

#[derive(Debug, Clone, PartialEq, Deserialize, TypePath)]
struct Units {
    units: Vec<Unit>,
}

impl Asset for Units {}

/// Второй тип данных на тех же расширениях: загрузчик выбирается по запрошенному типу.
#[derive(Debug, Clone, PartialEq, Deserialize, TypePath)]
struct Balance {
    damage_scale: f32,
}

impl Asset for Balance {}

const UNITS_RON: &str = r#"(units: [(name: "Рук", hp: 12), (name: "Алетта", hp: 9)])"#;
const UNITS_JSON: &str = r#"{"units": [{"name": "Рук", "hp": 12}, {"name": "Алетта", "hp": 9}]}"#;

/// Папка ресурсов: одна на процесс. `assets.root` — глобальная CVar, а тесты идут
/// параллельно, поэтому у всех тестов общий корень и свои подпапки.
struct Root(PathBuf);

impl Root {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("istok-data-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(name)).unwrap();
        Self(dir)
    }

    fn write(&self, file: &str, text: &str) {
        std::fs::write(self.0.join(file), text).unwrap();
    }
}

fn app(root: &Root) -> App {
    let mut app = App::new();
    app.world_mut()
        .resource_mut::<CVars>()
        .set(
            "assets.root",
            &root.0.to_string_lossy(),
            CVarSource::LaunchArguments,
        )
        .unwrap();
    app.add_plugin(engine_net::NetPlugin)
        .add_plugin(AssetPlugin)
        .add_data_asset::<Units>()
        .add_data_asset::<Balance>();
    app.update();
    app
}

/// Крутит кадры, пока ресурс не загрузится или не упадёт.
fn wait<T: Asset>(app: &mut App, handle: &Handle<T>) -> AssetStatus {
    for _ in 0..500 {
        app.update();
        let status = app.world().resource::<Assets<T>>().status(handle);
        if !matches!(status, AssetStatus::Loading) {
            return status;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    panic!("ресурс не загрузился");
}

fn units<'a>(app: &'a App, handle: &Handle<Units>) -> &'a Units {
    app.world()
        .resource::<Assets<Units>>()
        .get_loaded(handle)
        .expect("данные загружены")
}

#[test]
fn ron_and_json_and_two_types_on_one_extension() {
    let root = Root::new("formats");
    let d = "formats";
    root.write(&format!("{d}/units.ron"), UNITS_RON);
    root.write(&format!("{d}/units.json"), UNITS_JSON);
    root.write(&format!("{d}/balance.ron"), "(damage_scale: 1.5)");
    let mut app = app(&root);
    let server = app.world().resource::<AssetServer>().clone();

    let from_ron: Handle<Units> = server.load(&format!("{d}/units.ron"));
    let from_json: Handle<Units> = server.load(&format!("{d}/units.json"));
    let balance: Handle<Balance> = server.load(&format!("{d}/balance.ron"));
    assert!(wait(&mut app, &from_ron).is_ready());
    assert!(wait(&mut app, &from_json).is_ready());
    assert!(wait(&mut app, &balance).is_ready());

    assert_eq!(units(&app, &from_ron), units(&app, &from_json));
    assert_eq!(units(&app, &from_ron).units[1].name, "Алетта");
    let scale = app
        .world()
        .resource::<Assets<Balance>>()
        .get_loaded(&balance)
        .unwrap()
        .damage_scale;
    assert!((scale - 1.5).abs() < 1e-6);
}

#[test]
fn broken_file_names_file_line_and_column() {
    let root = Root::new("broken");
    let d = "broken";
    root.write(
        &format!("{d}/broken.ron"),
        "(units: [\n    (name: \"Рук\", hp: 12),\n    (name: \"Алетта\", hp: \"девять\"),\n])",
    );
    let mut app = app(&root);
    let server = app.world().resource::<AssetServer>().clone();
    let handle: Handle<Units> = server.load(&format!("{d}/broken.ron"));
    let AssetStatus::Failed(error) = wait(&mut app, &handle) else {
        panic!("битый файл должен не загрузиться");
    };
    let text = error.to_string();
    assert!(
        text.contains(&format!("{d}/broken.ron")) && text.contains("строка 3, колонка"),
        "{text}"
    );
}

#[test]
fn reload_updates_and_broken_reload_keeps_old_value() {
    let root = Root::new("reload");
    let d = "reload";
    root.write(&format!("{d}/units.ron"), UNITS_RON);
    let mut app = app(&root);
    let server = app.world().resource::<AssetServer>().clone();
    let handle: Handle<Units> = server.load(&format!("{d}/units.ron"));
    assert!(wait(&mut app, &handle).is_ready());

    // Правка файла → тот же хэндл, новое значение (как при `assets.watch`)
    root.write(
        &format!("{d}/units.ron"),
        &UNITS_RON.replace("hp: 12", "hp: 20"),
    );
    server.reload(&format!("{d}/units.ron"));
    for _ in 0..500 {
        app.update();
        if units(&app, &handle).units[0].hp == 20 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(units(&app, &handle).units[0].hp, 20);

    // Правка с опечаткой: ошибка видна, но игра продолжает с прежними данными
    root.write(
        &format!("{d}/units.ron"),
        "(units: [(name: \"Рук\", hp: )])",
    );
    server.reload(&format!("{d}/units.ron"));
    let mut failed = false;
    for _ in 0..500 {
        app.update();
        if let AssetStatus::Failed(_) = server.status(handle.untyped_id()) {
            failed = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(
        failed,
        "ошибка перезагрузки должна быть видна в статусе сервера"
    );
    assert_eq!(
        units(&app, &handle).units[0].hp,
        20,
        "прежнее значение в силе"
    );
}
