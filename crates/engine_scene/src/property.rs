//! Дорожки свойств клипа (АН-03): кривые пишут в поля отражённых компонентов сущности
//! проигрывателя.
//!
//! Имя компонента — короткое (`PointLight`) или полный путь типа. Поле — путь рефлексии:
//! `intensity`, `translation`, `translation.x`. Тип кривой должен совпадать с типом поля
//! (`Vec3` и `[f32; 3]` — разные кривые).

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock, PoisonError};

use engine_assets::formats::{AnimationClip, PropertyTrack, Value};
use engine_assets::{Assets, Handle};
use engine_ecs::prelude::bevy_ecs::prelude::Mut;
use engine_ecs::prelude::bevy_reflect::GetPath;
use engine_ecs::prelude::*;
use engine_ecs::reflect::{AppTypeRegistry, PartialReflect, ReflectComponent, TypeRegistry};

use crate::AnimationPlayer;

/// Кривые пишут в любые компоненты, поэтому системе нужен весь мир, а не один запрос.
/// Выполняется после `animate`: время клипа на этом шаге уже известно.
pub(crate) fn apply_properties(
    world: &mut World,
    players: &mut bevy_ecs::query::QueryState<(Entity, &AnimationPlayer)>,
    mut playing: Local<Vec<(Entity, Handle<AnimationClip>, f32)>>,
) {
    let _zone = tracing::trace_span!("apply_properties").entered();
    // Список проигрывателей копируем: писать в компоненты, пока идёт запрос, нельзя.
    // [Rust] `Local` и `&mut QueryState` — состояние системы между вызовами: ёмкость
    // вектора и разобранный запрос не создаются заново каждый шаг
    playing.clear();
    let clips = world.resource::<Assets<AnimationClip>>();
    playing.extend(players.iter(world).filter_map(|(entity, player)| {
        let current = player.current.as_ref()?;
        let has_properties = clips
            .get_loaded(&current.clip)
            .is_some_and(|clip| !clip.properties.is_empty());
        has_properties.then(|| (entity, current.clip.clone(), current.time))
    }));
    if playing.is_empty() {
        return;
    }
    let registry = world.resource::<AppTypeRegistry>().0.clone();
    let registry = registry.read();
    // Клипы забираем из мира на время прохода: иначе нельзя одновременно менять компоненты
    world.resource_scope(|world, clips: Mut<Assets<AnimationClip>>| {
        for (entity, clip, time) in &*playing {
            let Some(clip) = clips.get_loaded(clip) else {
                continue;
            };
            for track in &clip.properties {
                if let Some(value) = track.curve.sample(*time) {
                    write(world, &registry, *entity, track, value);
                }
            }
        }
    });
}

fn write(
    world: &mut World,
    registry: &TypeRegistry,
    entity: Entity,
    track: &PropertyTrack,
    value: Value,
) {
    let name = track.component.as_str();
    let Some(registration) = registry
        .get_with_type_path(name)
        .or_else(|| registry.get_with_short_type_path(name))
    else {
        warn_once(name, &format!("Анимация: нет типа «{name}»"));
        return;
    };
    let Some(component) = registration.data::<ReflectComponent>() else {
        warn_once(name, &format!("«{name}» не компонент"));
        return;
    };
    let Ok(entity) = world.get_entity_mut(entity) else {
        return;
    };
    let Some(mut reflected) = component.reflect_mut(entity) else {
        warn_once(
            &format!("missing:{name}"),
            &format!("Анимация: у сущности нет компонента «{name}»"),
        );
        return;
    };
    let field = track.field.as_str();
    match reflected.reflect_path_mut(field) {
        Ok(slot) => {
            if !apply(value, slot) {
                warn_once(
                    &format!("{name}.{field}:type"),
                    &format!("Анимация: тип кривой не совпал с {name}.{field}"),
                );
            }
        }
        Err(_) => warn_once(
            &format!("{name}.{field}"),
            &format!("Анимация: нет поля {name}.{field}"),
        ),
    }
}

fn apply(value: Value, slot: &mut dyn PartialReflect) -> bool {
    let result = match &value {
        Value::Float(v) => slot.try_apply(v),
        Value::Vec2(v) => slot.try_apply(v),
        Value::Vec3(v) => slot.try_apply(v),
        Value::Vec4(v) => slot.try_apply(v),
        Value::Quat(v) => slot.try_apply(v),
        Value::Float3(v) => slot.try_apply(v),
        Value::Float4(v) => slot.try_apply(v),
    };
    result.is_ok()
}

fn warn_once(key: &str, message: &str) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let mut seen = SEEN
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if seen.insert(key.to_owned()) {
        tracing::warn!("{message}");
    }
}

#[cfg(test)]
mod tests {
    use engine_assets::formats::{AnimationClip, Curve, Keys};
    use engine_assets::{AssetPlugin, Assets};
    use engine_core::{App, Duration, FixedTime, Instant};
    use engine_math::{Quat, Vec3};

    use crate::{AnimationPlayer, PointLight, ScenePlugin, Transform};

    #[test]
    fn writes_reflected_fields_and_skips_unknown() {
        let mut app = App::new();
        app.add_plugin(engine_net::NetPlugin)
            .add_plugin(AssetPlugin)
            .add_plugin(ScenePlugin);
        let end = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let clip = AnimationClip::new("move")
            .with_property(
                "Transform",
                "no_such_field",
                Curve::Float(Keys::linear(vec![0.0, 1.0], vec![0.0, 1.0])),
            )
            .with_property(
                "Transform",
                "translation",
                Curve::Vec3(Keys::linear(
                    vec![0.0, 1.0],
                    vec![Vec3::ZERO, Vec3::X * 10.0],
                )),
            )
            .with_property(
                "Transform",
                "rotation",
                Curve::Quat(Keys::linear(vec![0.0, 1.0], vec![Quat::IDENTITY, end])),
            )
            .with_property(
                "PointLight",
                "intensity",
                Curve::Float(Keys::step(vec![0.0, 0.8], vec![1.0, 9.0])),
            )
            .with_property(
                "PointLight",
                "color",
                Curve::Float3(Keys::linear(
                    vec![0.0, 1.0],
                    vec![[0.0; 3], [0.0, 0.0, 1.0]],
                )),
            );
        let clip = app
            .world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(clip);
        let entity = app
            .world_mut()
            .spawn((
                Transform::default(),
                PointLight::default(),
                AnimationPlayer::new(clip),
            ))
            .id();
        app.world_mut()
            .insert_resource(FixedTime::new(Duration::from_secs_f64(0.5), 4));
        let start = Instant::now();
        app.update_at(start);
        app.update_at(start + Duration::from_secs_f64(0.5));

        let world = app.world();
        let transform = world.get::<Transform>(entity).unwrap();
        assert!((transform.translation.x - 5.0).abs() < 1e-3);
        let half = Quat::IDENTITY.slerp(end, 0.5);
        assert!(
            transform.rotation.dot(half).abs() > 0.999,
            "поворот по дуге"
        );
        let light = world.get::<PointLight>(entity).unwrap();
        assert!(
            (light.intensity - 1.0).abs() < 1e-3,
            "шаг ещё держит первый ключ"
        );
        assert!((light.color[2] - 0.5).abs() < 1e-3);
    }
}
