//! Живые значения (ИГ-17): чтение и запись отдельных компонентов и ресурсов в RON.

use engine_assets::AssetPlugin;
use engine_core::App;
use engine_ecs::prelude::*;
use engine_math::Vec3;
use engine_scene::{AmbientLight, PointLight, ScenePlugin, Transform};
use engine_serialize::SerializePlugin;
use engine_serialize::live::{self, ReflectedKind};

fn app() -> App {
    let mut app = App::new();
    app.add_plugin(engine_net::NetPlugin)
        .add_plugin(AssetPlugin)
        .add_plugin(ScenePlugin)
        .add_plugin(SerializePlugin);
    app.update();
    app
}

/// `поле:значение` в RON-тексте → новое значение.
fn replace_field(text: &str, field: &str, value: &str) -> String {
    let key = format!("{field}:");
    let start = text.find(&key).expect("поле в тексте") + key.len();
    let end = start + text[start..].find([',', ')']).expect("конец значения");
    format!("{}{value}{}", &text[..start], &text[end..])
}

#[test]
fn component_roundtrip_by_short_name() {
    let mut app = app();
    let world = app.world_mut();
    let entity = world.spawn(Transform::from_xyz(1.0, 2.0, 3.0)).id();

    let text = live::component(world, entity, "Transform").unwrap();
    assert!(text.contains("translation:(1.0,2.0,3.0)"), "{text}");
    let moved = text.replace("translation:(1.0,", "translation:(5.0,");
    live::set_component(world, entity, "Transform", &moved).unwrap();
    assert_eq!(
        world.get::<Transform>(entity).unwrap().translation,
        Vec3::new(5.0, 2.0, 3.0)
    );
    // Полный путь тоже работает
    let path = std::any::type_name::<Transform>();
    assert_eq!(live::component(world, entity, path).unwrap(), moved);
}

#[test]
fn add_and_remove_component() {
    let mut app = app();
    let world = app.world_mut();
    let entity = world.spawn(Transform::default()).id();
    let source = world.spawn(PointLight::default()).id();
    let good = live::component(world, source, "PointLight").unwrap();
    let light = good.replace("intensity:", "_old:1.0,intensity:");
    // Лишнее поле — ошибка, мир не меняется
    assert!(live::set_component(world, entity, "PointLight", &light).is_err());
    assert!(world.get::<PointLight>(entity).is_none());

    live::set_component(world, entity, "PointLight", &good).unwrap();
    assert!(world.get::<PointLight>(entity).is_some());
    live::remove_component(world, entity, "PointLight").unwrap();
    assert!(world.get::<PointLight>(entity).is_none());
}

#[test]
fn entity_reference_is_world_id() {
    let mut app = app();
    let world = app.world_mut();
    let parent = world.spawn(Transform::default()).id();
    let child = world.spawn((Transform::default(), ChildOf(parent))).id();
    let text = live::component(world, child, "ChildOf").unwrap();
    assert!(text.contains(&parent.to_bits().to_string()), "{text}");

    let other = world.spawn(Transform::default()).id();
    let reparent = format!("({})", other.to_bits());
    live::set_component(world, child, "ChildOf", &reparent).unwrap();
    assert_eq!(world.get::<ChildOf>(child).unwrap().parent(), other);
}

#[test]
fn resources_read_and_write() {
    let mut app = app();
    let world = app.world_mut();
    let all = live::resources(world).unwrap();
    let (path, text) = all
        .iter()
        .find(|(path, _)| path.ends_with("AmbientLight"))
        .expect("AmbientLight среди ресурсов");
    let broken = text.replacen("intensity:", "_x:1.0,intensity:", 1);
    assert!(live::set_resource(world, path, &broken).is_err());

    let current = world.resource::<AmbientLight>().intensity;
    let target = if (current - 2.5).abs() < 1e-6 {
        3.5
    } else {
        2.5
    };
    let value = replace_field(text, "intensity", &target.to_string());
    live::set_resource(world, "AmbientLight", &value).unwrap();
    assert!((world.resource::<AmbientLight>().intensity - target).abs() < 1e-6);
    // Ресурс — не компонент
    let entity = world.spawn_empty().id();
    assert!(live::set_component(world, entity, "AmbientLight", &value).is_err());
}

#[test]
fn types_and_errors() {
    let mut app = app();
    let world = app.world_mut();
    let types = live::reflected_types(world);
    assert!(
        types
            .iter()
            .any(|t| t.short == "Transform" && t.kind == ReflectedKind::Component)
    );
    assert!(
        types
            .iter()
            .any(|t| t.short == "AmbientLight" && t.kind == ReflectedKind::Resource)
    );

    let entity = world.spawn(Transform::default()).id();
    assert!(live::component(world, entity, "НетТакого").is_err());
    assert!(live::set_component(world, entity, "Transform", "(oops").is_err());
    world.despawn(entity);
    assert!(live::components(world, entity).is_err());
    assert!(live::component_names(world, entity).is_none());
}
