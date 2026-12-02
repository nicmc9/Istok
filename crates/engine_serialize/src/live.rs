//! Живые значения (ИГ-17): компоненты и ресурсы мира ↔ текст RON через рефлексию.
//!
//! Для моста агентов, консоли и будущего инспектора. Значение пишется так же, как в файле
//! сцены (хэндл — путём, `Some("models/orc/orc.glb")`), с одним отличием: ссылка на сущность —
//! её id в мире ([`Entity::to_bits`]), а не номер в файле. Читается и пишется одно значение,
//! а не сцена целиком.
//!
//! ```ignore
//! let text = live::component(world, orc, "Transform")?;   // короткое имя или полный путь
//! live::set_component(world, orc, "Transform", "(translation: (x: 1.0, y: 0.0, z: 0.0), ...)")?;
//! ```
//!
//! Значение пишется целиком: поля, которых нет в тексте, — ошибка. Сначала прочитать, потом
//! поменять нужное и записать.

use std::fmt;

use engine_assets::{AssetServer, ReflectHandle};
use engine_ecs::prelude::*;
use engine_ecs::reflect::{
    AppTypeRegistry, PartialReflect, ReflectComponent, ReflectDeserializerProcessor,
    ReflectResource, ReflectSerializerProcessor, TypeRegistration, TypeRegistry,
    TypedReflectDeserializer, TypedReflectSerializer,
};
use serde::de::{DeserializeSeed, Deserializer, Error as _, SeqAccess, Visitor};
use serde::{Deserialize, Serialize, Serializer};

use crate::component_type;

/// Что за тип с рефлексией.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReflectedKind {
    Component,
    /// Ресурс ECS (`#[reflect(Resource)]`).
    Resource,
}

/// Зарегистрированный тип, который можно читать и писать.
#[derive(Debug, Clone)]
pub struct ReflectedType {
    /// Полный путь: `engine_scene::components::Transform`.
    pub path: String,
    /// Короткое имя: `Transform`. Им можно называть тип, если оно не повторяется.
    pub short: String,
    pub kind: ReflectedKind,
}

/// Все компоненты и ресурсы с рефлексией, по пути.
pub fn reflected_types(world: &World) -> Vec<ReflectedType> {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let mut types: Vec<ReflectedType> = registry
        .iter()
        .filter_map(|registration| {
            let kind = if registration.data::<ReflectResource>().is_some() {
                ReflectedKind::Resource
            } else if registration.data::<ReflectComponent>().is_some() {
                ReflectedKind::Component
            } else {
                return None;
            };
            let table = registration.type_info().type_path_table();
            Some(ReflectedType {
                path: table.path().to_owned(),
                short: table.short_path().to_owned(),
                kind,
            })
        })
        .collect();
    types.sort_by(|a, b| a.path.cmp(&b.path));
    types
}

/// Короткие имена всех компонентов сущности, в том числе без рефлексии (их не прочитать,
/// но видно, что они есть). `None` — сущности нет. Имя без рефлексии видно, только если
/// у `engine_ecs` включена feature `debug` (её включает мост агентов).
pub fn component_names(world: &World, entity: Entity) -> Option<Vec<String>> {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let entity_ref = world.get_entity(entity).ok()?;
    let mut names: Vec<String> = entity_ref
        .archetype()
        .components()
        .iter()
        .filter_map(|id| world.components().get_info(*id))
        .map(|info| {
            info.type_id()
                .and_then(|type_id| registry.get(type_id))
                .map_or_else(
                    || info.name().shortname().to_string(),
                    |registration| {
                        registration
                            .type_info()
                            .type_path_table()
                            .short_path()
                            .to_owned()
                    },
                )
        })
        .collect();
    names.sort();
    Some(names)
}

/// Значения всех компонентов сущности с рефлексией: `(путь типа, RON)`, по пути.
pub fn components(world: &World, entity: Entity) -> Result<Vec<(String, String)>, String> {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let entity_ref = world.get_entity(entity).map_err(|_| no_entity(entity))?;
    let server = world.get_resource::<AssetServer>();
    let mut values = Vec::new();
    for id in entity_ref.archetype().components() {
        let Some(type_id) = component_type(world, *id) else {
            continue;
        };
        let Some(reflect) = registry.get_type_data::<ReflectComponent>(type_id) else {
            continue;
        };
        if let Some(value) = reflect.reflect(entity_ref) {
            let value = value.as_partial_reflect();
            values.push((
                value.reflect_type_path().to_owned(),
                to_ron(value, &registry, server)?,
            ));
        }
    }
    values.sort();
    Ok(values)
}

/// Значение одного компонента в RON. `ty` — короткое имя или полный путь.
pub fn component(world: &World, entity: Entity, ty: &str) -> Result<String, String> {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let registration = find_type(&registry, ty)?;
    let reflect = registration
        .data::<ReflectComponent>()
        .ok_or_else(|| format!("«{ty}» — не компонент"))?;
    let entity_ref = world.get_entity(entity).map_err(|_| no_entity(entity))?;
    let value = reflect
        .reflect(entity_ref)
        .ok_or_else(|| format!("у сущности {} нет «{ty}»", entity.to_bits()))?;
    to_ron(
        value.as_partial_reflect(),
        &registry,
        world.get_resource::<AssetServer>(),
    )
}

/// Добавить компонент или заменить его значение. `text` — значение целиком, в RON.
pub fn set_component(
    world: &mut World,
    entity: Entity,
    ty: &str,
    text: &str,
) -> Result<(), String> {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let registration = find_type(&registry, ty)?;
    if registration.data::<ReflectResource>().is_some() {
        return Err(format!("«{ty}» — ресурс, а не компонент"));
    }
    let reflect = registration
        .data::<ReflectComponent>()
        .ok_or_else(|| format!("«{ty}» — не компонент"))?
        .clone();
    let value = from_ron(world, registration, &registry, text)?;
    let mut entity_mut = world
        .get_entity_mut(entity)
        .map_err(|_| no_entity(entity))?;
    reflect.insert(&mut entity_mut, value.as_ref(), &registry);
    Ok(())
}

/// Убрать компонент с сущности.
pub fn remove_component(world: &mut World, entity: Entity, ty: &str) -> Result<(), String> {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let reflect = find_type(&registry, ty)?
        .data::<ReflectComponent>()
        .ok_or_else(|| format!("«{ty}» — не компонент"))?
        .clone();
    let mut entity_mut = world
        .get_entity_mut(entity)
        .map_err(|_| no_entity(entity))?;
    reflect.remove(&mut entity_mut);
    Ok(())
}

/// Значения всех ресурсов с `#[reflect(Resource)]`: `(путь типа, RON)`, по пути.
pub fn resources(world: &World) -> Result<Vec<(String, String)>, String> {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let server = world.get_resource::<AssetServer>();
    let mut values = Vec::new();
    for (component, entity) in world.resource_entities().iter() {
        let Some(type_id) = component_type(world, component) else {
            continue;
        };
        if registry.get_type_data::<ReflectResource>(type_id).is_none() {
            continue;
        }
        let Some(reflect) = registry.get_type_data::<ReflectComponent>(type_id) else {
            continue;
        };
        if let Some(value) = reflect.reflect(world.entity(entity)) {
            let value = value.as_partial_reflect();
            values.push((
                value.reflect_type_path().to_owned(),
                to_ron(value, &registry, server)?,
            ));
        }
    }
    values.sort();
    Ok(values)
}

/// Записать значение ресурса (целиком, в RON). Ресурс должен уже быть в мире.
pub fn set_resource(world: &mut World, ty: &str, text: &str) -> Result<(), String> {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let registration = find_type(&registry, ty)?;
    if registration.data::<ReflectResource>().is_none() {
        return Err(format!("«{ty}» — не ресурс"));
    }
    let reflect = registration
        .data::<ReflectComponent>()
        .ok_or_else(|| format!("«{ty}» — не ресурс"))?
        .clone();
    let value = from_ron(world, registration, &registry, text)?;
    let entity = world
        .components()
        .get_id(registration.type_id())
        .and_then(|id| world.resource_entities().get(id))
        .ok_or_else(|| format!("ресурса «{ty}» нет в мире (плагин не подключён)"))?;
    reflect.apply(world.entity_mut(entity), value.as_ref());
    Ok(())
}

/// Тип по полному пути или короткому имени.
fn find_type<'r>(registry: &'r TypeRegistry, ty: &str) -> Result<&'r TypeRegistration, String> {
    registry
        .get_with_type_path(ty)
        .or_else(|| registry.get_with_short_type_path(ty))
        .ok_or_else(|| {
            format!("тип «{ty}» не зарегистрирован или короткое имя неоднозначно — список: types")
        })
}

fn no_entity(entity: Entity) -> String {
    format!("сущности {} нет", entity.to_bits())
}

fn to_ron(
    value: &dyn PartialReflect,
    registry: &TypeRegistry,
    server: Option<&AssetServer>,
) -> Result<String, String> {
    let processor = LiveSave { server };
    ron::ser::to_string(&TypedReflectSerializer::with_processor(
        value, registry, &processor,
    ))
    .map_err(|error| format!("{}: {error}", value.reflect_type_path()))
}

fn from_ron(
    world: &World,
    registration: &TypeRegistration,
    registry: &TypeRegistry,
    text: &str,
) -> Result<Box<dyn PartialReflect>, String> {
    let mut processor = LiveLoad {
        server: world.get_resource::<AssetServer>().cloned(),
    };
    let path = registration.type_info().type_path();
    let mut deserializer =
        ron::Deserializer::from_str(text).map_err(|error| format!("{path}: {error}"))?;
    let value = TypedReflectDeserializer::with_processor(registration, registry, &mut processor)
        .deserialize(&mut deserializer)
        .map_err(|error| format!("{path}: {error}"))?;
    deserializer
        .end()
        .map_err(|error| format!("{path}: лишний текст после значения: {error}"))?;
    Ok(value)
}

/// Запись: сущность → id в мире, хэндл → путь.
struct LiveSave<'a> {
    server: Option<&'a AssetServer>,
}

impl ReflectSerializerProcessor for LiveSave<'_> {
    fn try_serialize<S: Serializer>(
        &self,
        value: &dyn PartialReflect,
        registry: &TypeRegistry,
        serializer: S,
    ) -> Result<Result<S::Ok, S>, S::Error> {
        if let Some(entity) = value.try_downcast_ref::<Entity>() {
            return serializer.serialize_u64(entity.to_bits()).map(Ok);
        }
        if let Some(child_of) = value.try_downcast_ref::<ChildOf>() {
            return serializer
                .serialize_newtype_struct("ChildOf", &child_of.parent().to_bits())
                .map(Ok);
        }
        let handle = value
            .get_represented_type_info()
            .and_then(|info| registry.get_type_data::<ReflectHandle>(info.type_id()));
        let Some(handle) = handle else {
            return Ok(Err(serializer));
        };
        let path = self.server.and_then(|server| (handle.path)(value, server));
        path.serialize(serializer).map(Ok)
    }
}

/// Чтение: id в мире → сущность, путь → хэндл (`server.load`).
struct LiveLoad {
    server: Option<AssetServer>,
}

impl ReflectDeserializerProcessor for LiveLoad {
    fn try_deserialize<'de, D: Deserializer<'de>>(
        &mut self,
        registration: &TypeRegistration,
        _registry: &TypeRegistry,
        deserializer: D,
    ) -> Result<Result<Box<dyn PartialReflect>, D>, D::Error> {
        if registration.type_id() == std::any::TypeId::of::<Entity>() {
            let bits = u64::deserialize(deserializer)?;
            return entity_from_bits::<D>(bits).map(|entity| Ok(Box::new(entity) as _));
        }
        if registration.type_id() == std::any::TypeId::of::<ChildOf>() {
            let bits = deserializer.deserialize_newtype_struct("ChildOf", ParentBits)?;
            return entity_from_bits::<D>(bits).map(|entity| Ok(Box::new(ChildOf(entity)) as _));
        }
        let Some(handle) = registration.data::<ReflectHandle>() else {
            return Ok(Err(deserializer));
        };
        let path = Option::<String>::deserialize(deserializer)?;
        Ok(Ok(match (path, &self.server) {
            (Some(path), Some(server)) => (handle.load)(server, &path),
            _ => (handle.missing)(),
        }))
    }
}

fn entity_from_bits<'de, D: Deserializer<'de>>(bits: u64) -> Result<Entity, D::Error> {
    Entity::try_from_bits(bits).ok_or_else(|| D::Error::custom(format!("{bits} — не id сущности")))
}

/// `ChildOf(id)` → id родителя в мире.
struct ParentBits;

impl<'de> Visitor<'de> for ParentBits {
    type Value = u64;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("id родителя: ChildOf(N)")
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(self, deserializer: D) -> Result<u64, D::Error> {
        u64::deserialize(deserializer)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<u64, A::Error> {
        seq.next_element()?
            .ok_or_else(|| A::Error::invalid_length(0, &self))
    }
}
