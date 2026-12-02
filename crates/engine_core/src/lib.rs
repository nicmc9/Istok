//! Ядро движка: [`App`], плагины, стадии кадра, время с фиксированным шагом.

mod alloc;
mod app;
mod cvar;
mod plugin;
mod runner;
mod settings;
mod stage;
mod time;
mod window;

pub mod memory;
pub mod sync;
pub mod tasks;

pub use app::App;
pub use cvar::{
    AnyCVar, CHEATS, CVar, CVarError, CVarFlags, CVarSource, CVarString, CVarValue, CVars,
};
pub use engine_platform::SafeArea;
/// Длительность (работает и на Web).
pub use engine_platform::{Duration, Instant};
pub use memory::{FrameArena, SlotKey, Slots};
pub use plugin::Plugin;
pub use settings::{LOG_FILTER, SIM_HZ, SIM_MAX_STEPS, SIM_PAUSED};
pub use stage::Stage;
pub use time::{FixedTime, Time};
pub use window::{
    AppControl, AppLifecycle, LifecycleHook, MainWindow, PlatformInput, WINDOW_HEADLESS_SCALE,
    WINDOW_SAFE_AREA, Window, WindowResized,
};
