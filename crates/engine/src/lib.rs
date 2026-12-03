//! Фасад движка. Проект зависит только от этого крейта.
//!
//! Обычно достаточно `use engine::prelude::*;`. Подсистемы доступны и по отдельности:
//! `engine::ecs`, `engine::math`, `engine::platform`, `engine::render`.

pub use engine_assets as assets;
pub use engine_console as console;
pub use engine_core::{
    AnyCVar, App, AppControl, AppLifecycle, CHEATS, CVar, CVarError, CVarFlags, CVarSource,
    CVarString, CVarValue, CVars, FixedTime, FrameArena, LOG_FILTER, MainWindow, Plugin, SIM_HZ,
    SIM_MAX_STEPS, SIM_PAUSED, SafeArea, SlotKey, Slots, Stage, Time, WINDOW_SAFE_AREA, Window,
    WindowResized,
};
pub use engine_debug as debug;
pub use engine_ecs as ecs;
pub use engine_input as input;
pub use engine_math as math;
pub use engine_net as net;
pub use engine_platform as platform;
/// Звук: фасад и бэкенд kira (`KiraAudioPlugin`). Feature `audio`.
#[cfg(feature = "audio")]
pub mod audio {
    pub use engine_audio::*;
    pub use engine_audio_kira::{KiraAudioPlugin, KiraBackend};
}
/// Физика: фасад и бэкенд rapier (`RapierPhysicsPlugin`). Feature `physics`.
#[cfg(feature = "physics")]
pub mod physics {
    pub use engine_physics::*;
    pub use engine_physics_rapier::{RapierBackend, RapierPhysicsPlugin};
}
pub use engine_2d as twod;
/// Мост для агентов (ИГ-17): `BridgePlugin`, CVar `dev.bridge`. Feature `bridge`.
#[cfg(feature = "bridge")]
pub use engine_bridge as bridge;
/// Управление камерой (ИГ-12): `CameraRig` — орбита, панорама, зум, следование, перелёт, тряска.
pub use engine_camera as camera;
/// Выбор объектов лучом из камеры (ИГ-05): `Pickable`, `Picked`, `Picking`.
pub use engine_pick as pick;
pub use engine_render as render;
/// Сохранения игры (ИГ-10): слоты, атомарная запись, IndexedDB на Web.
pub use engine_save as save;
pub use engine_scene as scene;
pub use engine_serialize as serialize;
/// Сервисы платформы (ИГ-15): достижения, статистика, облачные слоты, оверлей, язык.
pub use engine_services as services;
/// Бэкенд Steam для сервисов (ИГ-15). Feature `steam`, только desktop.
#[cfg(feature = "steam")]
pub use engine_steam as steam;
pub use engine_text as text;
/// Интерфейс игры (ИГ-09а): элементы, вёрстка, ввод. Отладочный egui — `engine::render::Ui`.
pub use engine_ui as ui;

/// Логи и зоны профайлера: `engine::log::info!("...")`, `engine::log::trace_span!("zone")`.
///
/// [Rust] Макросы реэкспортируются как обычные элементы. Внутри они ссылаются на свой крейт
/// через `$crate`, поэтому работают, даже если проект не зависит от `tracing` напрямую.
pub mod log {
    pub use tracing::{debug, debug_span, error, info, info_span, trace, trace_span, warn};
}

pub mod prelude {
    //! Всё, что нужно в большинстве файлов проекта.

    #[cfg(feature = "audio")]
    pub use crate::audio::{AudioClip, AudioListener, AudioPlayer, KiraAudioPlugin};
    #[cfg(feature = "physics")]
    pub use crate::physics::{
        Collider, CollisionEvent, Impulse, Physics, RapierPhysicsPlugin, RigidBody, Velocity,
    };
    pub use crate::{
        App, AppControl, AppLifecycle, CVar, CVarFlags, CVars, FixedTime, Plugin, Stage, Time,
        Window, WindowResized,
    };
    pub use engine_2d::{Atlas, Camera2d, Plugin2d, Sprite};
    pub use engine_assets::{
        AssetAppExt, AssetEvent, AssetPlugin, AssetServer, AssetStatus, Assets, Handle,
    };
    pub use engine_camera::{CameraPlugin, CameraRig};
    pub use engine_console::{
        CommandResult, Console, ConsoleAppExt, ConsoleCommand, ConsolePlugin,
    };
    pub use engine_debug::DebugPlugin;
    pub use engine_ecs::prelude::*;
    pub use engine_input::{
        Actions, Binding, Corner, GamepadAxis, GamepadButton, Input, InputPlugin, Key, MouseButton,
        Stick, TouchButton, TouchStick,
    };
    pub use engine_math::*;
    pub use engine_net::{NetPlugin, NetStats};
    pub use engine_pick::{
        HoverChanged, PickHit, PickHover, PickPlugin, Pickable, Picked, Picking,
    };
    pub use engine_render::{ClearColor, Color, DebugDraw, RenderPlugin, RenderStats, Ui};
    pub use engine_save::{SavePlugin, SaveTask, Saves};
    pub use engine_scene::{
        AmbientLight, Camera, Decal, DirectionalLight, FitAxis, GlobalTransform, Mesh3d,
        ParticleEffect, Particles, PointLight, ScenePlugin, SceneRoot, SceneSpawned, SpotLight,
        Transform, Visibility,
    };
    pub use engine_serialize::{LoadScene, SerializePlugin};
    pub use engine_services::{OverlayChanged, Services, ServicesPlugin};
    pub use engine_text::{Font, Localized, Strings, Text, TextAlign, TextMode, TextPlugin};
    pub use engine_ui::{UiButton, UiClicked, UiInteraction, UiNode, UiPanel, UiPlugin};
}
