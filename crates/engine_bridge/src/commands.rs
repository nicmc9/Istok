//! Команды моста. Каждая — функция мира и аргументов JSON; описание — в [`COMMANDS`]
//! и `docs/bridge.md`.

use std::collections::HashSet;

use engine_core::{FixedTime, SIM_PAUSED, Time};
use engine_ecs::prelude::*;
use engine_render::ScreenshotReceiver;
use engine_serialize::live;
use serde_json::{Map, Value, json};

use crate::Request;

/// Команды: имя, аргументы, что делает. Отдаётся командой `help`.
pub const COMMANDS: &[(&str, &str, &str)] = &[
    ("help", "", "список команд"),
    (
        "ping",
        "",
        "жив ли движок: номер кадра, шагов логики, пауза",
    ),
    (
        "console",
        "line",
        "строка консоли: команда или CVar («render.bloom false», «help»)",
    ),
    (
        "types",
        "filter?",
        "компоненты и ресурсы с рефлексией: путь, короткое имя, вид",
    ),
    (
        "entities",
        "name?, component?, limit?",
        "сущности: id, имя, компоненты; фильтр по подстроке имени и компоненту",
    ),
    (
        "get",
        "entity",
        "значения компонентов сущности (RON) и имена компонентов без рефлексии",
    ),
    (
        "set",
        "entity, component, value",
        "добавить или заменить компонент: value — значение целиком в RON",
    ),
    ("remove", "entity, component", "убрать компонент"),
    (
        "spawn",
        "components?",
        "новая сущность: {\"Transform\": \"(...)\", ...} → id",
    ),
    ("despawn", "entity", "удалить сущность с потомками"),
    ("resources", "", "значения ресурсов с рефлексией (RON)"),
    (
        "set_resource",
        "resource, value",
        "записать ресурс: value — значение целиком в RON",
    ),
    (
        "scene_save",
        "path?",
        "сцена в RON: в файл или текстом в ответе",
    ),
    (
        "scene_load",
        "path? | text?",
        "добавить сущности сцены в мир (старые не удаляются)",
    ),
    (
        "screenshot",
        "path?",
        "снимок ближайшего кадра в PNG → путь, ширина, высота",
    ),
    ("shots", "", "кадры режиссёра сцены: имя, entity"),
    (
        "shot_add",
        "name, width?, height?",
        "запомнить ракурс главной камеры как кадр (1280×720 по умолчанию)",
    ),
    (
        "shot",
        "name, path?",
        "снять кадр режиссёра без окна и интерфейса → путь, ширина, высота",
    ),
    (
        "diff",
        "a, b, out?, tolerance?",
        "сравнить два PNG: доля отличающихся пикселей, картинка разницы в out",
    ),
    ("pause", "on?", "пауза логики (по умолчанию on = true)"),
    (
        "step",
        "count?",
        "в паузе выполнить count шагов логики (по умолчанию 1) и ответить",
    ),
];

/// Результат команды: сразу или через несколько кадров.
pub enum Outcome {
    Done(Result<Value, String>),
    Later(Wait),
}

/// Чего ждёт команда, отвечающая не сразу.
pub enum Wait {
    Screenshot {
        receiver: ScreenshotReceiver,
        path: String,
    },
    /// Шаги логики: ответ, когда счётчик шагов дойдёт до `target`.
    Steps { target: u64 },
}

impl std::fmt::Debug for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Done(result) => f.debug_tuple("Done").field(result).finish(),
            Self::Later(wait) => f.debug_tuple("Later").field(wait).finish(),
        }
    }
}

impl std::fmt::Debug for Wait {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Screenshot { path, .. } => f
                .debug_struct("Screenshot")
                .field("path", path)
                .finish_non_exhaustive(),
            Self::Steps { target } => f.debug_struct("Steps").field("target", target).finish(),
        }
    }
}

impl Wait {
    /// Готов ли ответ. Вызывается каждый кадр.
    pub fn poll(&self, world: &World) -> Option<Result<Value, String>> {
        match self {
            Self::Screenshot { receiver, path } => {
                let shot = receiver.try_get()?;
                Some(shot.and_then(|shot| {
                    save_png(&shot, path)?;
                    Ok(json!({"path": path, "width": shot.width, "height": shot.height}))
                }))
            }
            Self::Steps { target } => {
                let steps = world.resource::<FixedTime>().steps_total();
                (steps >= *target).then(|| Ok(json!({"steps": steps})))
            }
        }
    }
}

/// Выполняет запрос в мире.
pub fn handle(world: &mut World, request: &Request) -> Outcome {
    let args = &request.args;
    let done = |result| Outcome::Done(result);
    match request.cmd.as_str() {
        "help" => done(Ok(help())),
        "ping" => done(Ok(ping(world))),
        "console" => done(console(world, args)),
        "types" => done(Ok(types(world, args))),
        "entities" => done(Ok(entities(world, args))),
        "get" => done(get(world, args)),
        "set" => done(set(world, args)),
        "remove" => done(remove(world, args)),
        "spawn" => done(spawn(world, args)),
        "despawn" => done(despawn(world, args)),
        "resources" => done(resources(world)),
        "set_resource" => done(set_resource(world, args)),
        "scene_save" => done(scene_save(world, args)),
        "scene_load" => done(scene_load(world, args)),
        "screenshot" => match screenshot(world, args) {
            Ok(wait) => Outcome::Later(wait),
            Err(error) => done(Err(error)),
        },
        "shots" => done(Ok(shots(world))),
        "shot_add" => done(shot_add(world, args)),
        "shot" => match shot(world, args) {
            Ok(wait) => Outcome::Later(wait),
            Err(error) => done(Err(error)),
        },
        "diff" => done(diff(args)),
        "pause" => done(Ok(pause(world, args))),
        "step" => Outcome::Later(step(world, args)),
        other => done(Err(format!("неизвестная команда «{other}» — список: help"))),
    }
}

fn help() -> Value {
    Value::Array(
        COMMANDS
            .iter()
            .map(|(name, args, about)| json!({"cmd": name, "args": args, "about": about}))
            .collect(),
    )
}

fn ping(world: &World) -> Value {
    let fixed = world.resource::<FixedTime>();
    json!({
        "engine": "istok",
        "frame": world.get_resource::<Time>().map_or(0, Time::frame),
        "steps": fixed.steps_total(),
        "paused": fixed.is_paused(),
    })
}

fn console(world: &mut World, args: &Value) -> Result<Value, String> {
    let line = text(args, "line")?;
    if !world.contains_resource::<engine_console::Console>() {
        return Err("консоль не подключена (ConsolePlugin)".into());
    }
    let lines: Vec<Value> = engine_console::execute(world, line)
        .into_iter()
        .map(|line| {
            let kind = match line.kind {
                engine_console::LineKind::Error => "error",
                _ => "output",
            };
            json!({"kind": kind, "text": line.text})
        })
        .collect();
    Ok(json!({"lines": lines}))
}

fn types(world: &World, args: &Value) -> Value {
    let filter = optional_text(args, "filter").map(str::to_lowercase);
    Value::Array(
        live::reflected_types(world)
            .into_iter()
            .filter(|ty| {
                filter
                    .as_ref()
                    .is_none_or(|f| ty.path.to_lowercase().contains(f))
            })
            .map(|ty| {
                let kind = match ty.kind {
                    live::ReflectedKind::Component => "component",
                    live::ReflectedKind::Resource => "resource",
                };
                json!({"path": ty.path, "short": ty.short, "kind": kind})
            })
            .collect(),
    )
}

/// Список сущностей по умолчанию не длиннее этого: в толпе их сотни тысяч.
const DEFAULT_LIMIT: u64 = 100;

fn entities(world: &mut World, args: &Value) -> Value {
    let name = optional_text(args, "name").map(str::to_lowercase);
    let component = optional_text(args, "component");
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_LIMIT);
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    // Служебные сущности ресурсов (bevy_ecs 0.20) — не сущности мира
    let resources: HashSet<Entity> = world
        .resource_entities()
        .iter()
        .map(|(_, entity)| entity)
        .collect();
    let mut query = world.query::<(Entity, Option<&Name>)>();
    let mut all: Vec<(Entity, Option<String>)> = query
        .iter(world)
        .filter(|(entity, _)| !resources.contains(entity))
        .map(|(entity, name)| (entity, name.map(|n| n.as_str().to_owned())))
        .filter(|(_, n)| {
            name.as_ref().is_none_or(|filter| {
                n.as_ref()
                    .is_some_and(|n| n.to_lowercase().contains(filter))
            })
        })
        .collect();
    all.sort_by_key(|(entity, _)| entity.index());
    let mut found = Vec::new();
    let mut total = 0usize;
    for (entity, entity_name) in all {
        let components = live::component_names(world, entity).unwrap_or_default();
        if let Some(component) = component
            && !components.iter().any(|c| c == component)
        {
            continue;
        }
        total += 1;
        if found.len() < limit {
            found.push(json!({
                "entity": entity.to_bits(),
                "name": entity_name,
                "components": components,
            }));
        }
    }
    json!({"total": total, "entities": found})
}

fn get(world: &World, args: &Value) -> Result<Value, String> {
    let entity = entity(args, "entity")?;
    let values = live::components(world, entity)?;
    let reflected: HashSet<String> = values
        .iter()
        .map(|(path, _)| short_name(path).to_owned())
        .collect();
    let other: Vec<String> = live::component_names(world, entity)
        .unwrap_or_default()
        .into_iter()
        .filter(|name| !reflected.contains(name))
        .collect();
    let components: Map<String, Value> = values
        .into_iter()
        .map(|(path, ron)| (path, Value::String(ron)))
        .collect();
    let name = world.get::<Name>(entity).map(|n| n.as_str().to_owned());
    Ok(json!({
        "entity": entity.to_bits(),
        "name": name,
        "components": components,
        "without_reflection": other,
    }))
}

fn set(world: &mut World, args: &Value) -> Result<Value, String> {
    let entity = entity(args, "entity")?;
    live::set_component(
        world,
        entity,
        text(args, "component")?,
        text(args, "value")?,
    )?;
    Ok(json!({}))
}

fn remove(world: &mut World, args: &Value) -> Result<Value, String> {
    let entity = entity(args, "entity")?;
    live::remove_component(world, entity, text(args, "component")?)?;
    Ok(json!({}))
}

fn spawn(world: &mut World, args: &Value) -> Result<Value, String> {
    let entity = world.spawn_empty().id();
    if let Some(components) = args.get("components").and_then(Value::as_object) {
        for (ty, value) in components {
            let value = value
                .as_str()
                .ok_or_else(|| format!("{ty}: значение — строка RON"));
            if let Err(error) =
                value.and_then(|value| live::set_component(world, entity, ty, value))
            {
                // Всё или ничего: недособранная сущность агенту не нужна
                world.despawn(entity);
                return Err(error);
            }
        }
    }
    Ok(json!({"entity": entity.to_bits()}))
}

fn despawn(world: &mut World, args: &Value) -> Result<Value, String> {
    let entity = entity(args, "entity")?;
    if world.despawn(entity) {
        Ok(json!({}))
    } else {
        Err(format!("сущности {} нет", entity.to_bits()))
    }
}

fn resources(world: &World) -> Result<Value, String> {
    let values: Map<String, Value> = live::resources(world)?
        .into_iter()
        .map(|(path, ron)| (path, Value::String(ron)))
        .collect();
    Ok(Value::Object(values))
}

fn set_resource(world: &mut World, args: &Value) -> Result<Value, String> {
    live::set_resource(world, text(args, "resource")?, text(args, "value")?)?;
    Ok(json!({}))
}

fn scene_save(world: &mut World, args: &Value) -> Result<Value, String> {
    let scene = engine_serialize::save_scene(world).map_err(|error| error.to_string())?;
    match optional_text(args, "path") {
        Some(path) => {
            std::fs::write(path, &scene).map_err(|error| format!("{path}: {error}"))?;
            Ok(json!({"path": path, "bytes": scene.len()}))
        }
        None => Ok(json!({"text": scene})),
    }
}

fn scene_load(world: &mut World, args: &Value) -> Result<Value, String> {
    let scene = match (optional_text(args, "text"), optional_text(args, "path")) {
        (Some(scene), _) => scene.to_owned(),
        (None, Some(path)) => {
            std::fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?
        }
        (None, None) => return Err("нужен path или text".into()),
    };
    let created = engine_serialize::load_scene(world, &scene).map_err(|error| error.to_string())?;
    let ids: Vec<u64> = created.iter().map(|entity| entity.to_bits()).collect();
    Ok(json!({"entities": ids}))
}

fn screenshot(world: &mut World, args: &Value) -> Result<Wait, String> {
    let path = optional_text(args, "path").map_or_else(
        || {
            let frame = world.get_resource::<Time>().map_or(0, Time::frame);
            temp_png(&format!("istok-screen-{frame}"))
        },
        str::to_owned,
    );
    let receiver = engine_render::try_request_screenshot(world)
        .ok_or("рендера нет: приложение без RenderPlugin")?;
    Ok(Wait::Screenshot { receiver, path })
}

fn shots(world: &mut World) -> Value {
    Value::Array(
        engine_render::shots(world)
            .into_iter()
            .map(|(name, entity)| json!({"name": name, "entity": entity.to_bits()}))
            .collect(),
    )
}

fn shot_add(world: &mut World, args: &Value) -> Result<Value, String> {
    let name = text(args, "name")?;
    let size = |key: &str, default: u32| {
        args.get(key)
            .and_then(Value::as_u64)
            .map_or(Ok(default), |v| {
                u32::try_from(v).map_err(|_| format!("{key}: {v}"))
            })
    };
    let entity = engine_render::add_shot_from_camera(
        world,
        name,
        size("width", 1280)?,
        size("height", 720)?,
    )?;
    Ok(json!({"name": name, "entity": entity.to_bits()}))
}

fn shot(world: &mut World, args: &Value) -> Result<Wait, String> {
    let name = text(args, "name")?;
    let path = optional_text(args, "path")
        .map_or_else(|| temp_png(&format!("istok-shot-{name}")), str::to_owned);
    let receiver = engine_render::request_shot(world, name)?;
    Ok(Wait::Screenshot { receiver, path })
}

fn diff(args: &Value) -> Result<Value, String> {
    let tolerance = args
        .get("tolerance")
        .and_then(Value::as_u64)
        .map_or(8, |t| u8::try_from(t).unwrap_or(u8::MAX));
    let a = engine_render::load_png(text(args, "a")?)?;
    let b = engine_render::load_png(text(args, "b")?)?;
    let diff = engine_render::diff_images(&a, &b, tolerance)?;
    let out = optional_text(args, "out").map(str::to_owned);
    if let Some(out) = &out {
        save_png(&diff.image, out)?;
    }
    Ok(json!({
        "different": diff.different,
        "total": diff.total,
        "share": diff.share(),
        "max_delta": diff.max_delta,
        "out": out,
    }))
}

/// PNG во временной папке.
fn temp_png(stem: &str) -> String {
    std::env::temp_dir()
        .join(format!("{stem}.png"))
        .to_string_lossy()
        .into_owned()
}

/// Сохранить PNG, создав папку.
fn save_png(shot: &engine_render::Screenshot, path: &str) -> Result<(), String> {
    if let Some(parent) = std::path::Path::new(path).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    engine_render::save_png(shot, path)
}

fn pause(world: &mut World, args: &Value) -> Value {
    let on = args.get("on").and_then(Value::as_bool).unwrap_or(true);
    set_paused(world, on);
    json!({"paused": on})
}

fn step(world: &mut World, args: &Value) -> Wait {
    let count = args.get("count").and_then(Value::as_u64).unwrap_or(1);
    let count = u32::try_from(count).unwrap_or(u32::MAX);
    set_paused(world, true);
    let mut fixed = world.resource_mut::<FixedTime>();
    let target = fixed.steps_total() + u64::from(count);
    fixed.queue_steps(count);
    Wait::Steps { target }
}

/// Пауза и в CVar (её видит консоль и окно CVar), и сразу в `FixedTime`: CVar применяется
/// только в следующем кадре.
fn set_paused(world: &mut World, on: bool) {
    SIM_PAUSED.set(on);
    world.resource_mut::<FixedTime>().set_paused(on);
}

fn text<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    optional_text(args, key).ok_or_else(|| format!("нужен аргумент «{key}» (строка)"))
}

fn optional_text<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn entity(args: &Value, key: &str) -> Result<Entity, String> {
    let bits = args
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("нужен аргумент «{key}» — id сущности (число из entities)"))?;
    Entity::try_from_bits(bits).ok_or_else(|| format!("{bits} — не id сущности"))
}

/// `engine_scene::components::Transform` → `Transform` (как в именах компонентов).
fn short_name(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}
