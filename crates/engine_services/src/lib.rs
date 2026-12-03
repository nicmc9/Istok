//! Сервисы платформы (ИГ-15): достижения, статистика, облачные слоты сохранений, оверлей
//! платформы, язык. Фасад — ресурс [`Services`], за ним бэкенд ([`ServicesBackend`]): Steam
//! (`engine_steam`, feature `steam` у `engine`) или пустой — всё в памяти, игра работает и без
//! платформы, ничего не проверяя.
//!
//! ```ignore
//! fn win(mut services: ResMut<Services>) {
//!     services.unlock("FIRST_BLOOD");
//!     services.add_stat("orcs_killed", 1);
//!     services.cloud_write("slot1", &bytes);
//! }
//! ```
//!
//! - Оверлей платформы открыт — сообщение [`OverlayChanged`] и пауза шага логики (CVar
//!   `services.pause_on_overlay`); закрыли — пауза снимается, если её поставили мы.
//! - Язык платформы → CVar `locale` при запуске, если `locale` никто не задал (файл, аргументы).
//! - Ошибки бэкенда не роняют игру: в лог и `false` / `None`.

use std::collections::BTreeMap;

use engine_core::{App, CVar, FixedTime, Plugin, Stage};
use engine_ecs::prelude::*;

pub static SERVICES_PAUSE_ON_OVERLAY: CVar<bool> = CVar::new(
    "services.pause_on_overlay",
    true,
    "Пауза шага логики, пока открыт оверлей платформы (Steam)",
);

/// Бэкенд сервисов. Вызовы синхронные и быстрые: платформа сама отправляет данные в фоне.
pub trait ServicesBackend: Send + Sync + 'static {
    /// Имя для лога: «Steam», «нет».
    fn name(&self) -> &'static str;
    /// Раз в кадр: обработать события платформы, вернуть, открыт ли оверлей.
    fn update(&mut self) -> bool {
        false
    }
    fn unlock_achievement(&mut self, id: &str) -> Result<(), String>;
    fn clear_achievement(&mut self, id: &str) -> Result<(), String>;
    fn achievement(&self, id: &str) -> Option<bool>;
    fn set_stat(&mut self, name: &str, value: i32) -> Result<(), String>;
    fn stat(&self, name: &str) -> Option<i32>;
    /// Отправить изменения достижений и статистики (у Steam — `StoreStats`).
    fn store(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn cloud_write(&mut self, name: &str, bytes: &[u8]) -> Result<(), String>;
    fn cloud_read(&self, name: &str) -> Result<Option<Vec<u8>>, String>;
    fn cloud_delete(&mut self, name: &str) -> Result<(), String>;
    /// Файлы облака: имя и размер.
    fn cloud_list(&self) -> Vec<(String, u64)>;
    /// Язык платформы кодом ISO 639-1 («ru», «en»); `None` — неизвестен.
    fn language(&self) -> Option<String> {
        None
    }
}

/// Пустой бэкенд: без платформы. Достижения, статистика и облако — в памяти процесса (игра
/// ведёт себя так же; тесты проверяют логику без Steam).
#[derive(Debug, Default)]
pub struct NullBackend {
    achievements: BTreeMap<String, bool>,
    stats: BTreeMap<String, i32>,
    cloud: BTreeMap<String, Vec<u8>>,
}

impl ServicesBackend for NullBackend {
    fn name(&self) -> &'static str {
        "нет"
    }
    fn unlock_achievement(&mut self, id: &str) -> Result<(), String> {
        self.achievements.insert(id.to_owned(), true);
        Ok(())
    }
    fn clear_achievement(&mut self, id: &str) -> Result<(), String> {
        self.achievements.insert(id.to_owned(), false);
        Ok(())
    }
    fn achievement(&self, id: &str) -> Option<bool> {
        Some(self.achievements.get(id).copied().unwrap_or(false))
    }
    fn set_stat(&mut self, name: &str, value: i32) -> Result<(), String> {
        self.stats.insert(name.to_owned(), value);
        Ok(())
    }
    fn stat(&self, name: &str) -> Option<i32> {
        Some(self.stats.get(name).copied().unwrap_or(0))
    }
    fn cloud_write(&mut self, name: &str, bytes: &[u8]) -> Result<(), String> {
        self.cloud.insert(name.to_owned(), bytes.to_vec());
        Ok(())
    }
    fn cloud_read(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(self.cloud.get(name).cloned())
    }
    fn cloud_delete(&mut self, name: &str) -> Result<(), String> {
        self.cloud.remove(name);
        Ok(())
    }
    fn cloud_list(&self) -> Vec<(String, u64)> {
        self.cloud
            .iter()
            .map(|(name, bytes)| (name.clone(), bytes.len() as u64))
            .collect()
    }
}

/// Сервисы платформы. Бэкенд ставит плагин платформы (`SteamPlugin`), иначе — пустой.
#[derive(Resource)]
pub struct Services {
    backend: Box<dyn ServicesBackend>,
    overlay: bool,
    /// Паузу поставили мы (оверлей) — мы и снимем; паузу игры не трогаем.
    paused_by_overlay: bool,
}

impl std::fmt::Debug for Services {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Services")
            .field("backend", &self.backend.name())
            .field("overlay", &self.overlay)
            .finish_non_exhaustive()
    }
}

impl Default for Services {
    fn default() -> Self {
        Self::new(Box::new(NullBackend::default()))
    }
}

/// Ошибка бэкенда — в лог, игре — простой ответ.
fn logged<T>(what: &str, result: Result<T, String>) -> Option<T> {
    result
        .inspect_err(|error| tracing::warn!("Сервисы: {what}: {error}"))
        .ok()
}

impl Services {
    pub fn new(backend: Box<dyn ServicesBackend>) -> Self {
        Self {
            backend,
            overlay: false,
            paused_by_overlay: false,
        }
    }

    /// Сменить бэкенд (плагин платформы при запуске).
    pub fn set_backend(&mut self, backend: Box<dyn ServicesBackend>) {
        tracing::info!("Сервисы платформы: {}", backend.name());
        self.backend = backend;
    }

    /// «Steam», «нет».
    pub fn backend_name(&self) -> &str {
        self.backend.name()
    }

    /// Открыто достижение (и отправлено на платформу). `false` — платформа отказала.
    pub fn unlock(&mut self, id: &str) -> bool {
        let unlocked = logged(id, self.backend.unlock_achievement(id)).is_some();
        unlocked && logged("отправка", self.backend.store()).is_some()
    }

    /// Закрыть достижение обратно (отладка).
    pub fn clear(&mut self, id: &str) -> bool {
        logged(id, self.backend.clear_achievement(id)).is_some()
            && logged("отправка", self.backend.store()).is_some()
    }

    /// Открыто ли достижение; `None` — платформа не знает такого.
    pub fn achieved(&self, id: &str) -> Option<bool> {
        self.backend.achievement(id)
    }

    pub fn stat(&self, name: &str) -> Option<i32> {
        self.backend.stat(name)
    }

    pub fn set_stat(&mut self, name: &str, value: i32) -> bool {
        logged(name, self.backend.set_stat(name, value)).is_some()
            && logged("отправка", self.backend.store()).is_some()
    }

    /// Прибавить к статистике.
    pub fn add_stat(&mut self, name: &str, delta: i32) -> bool {
        let value = self.stat(name).unwrap_or(0).saturating_add(delta);
        self.set_stat(name, value)
    }

    /// Облачный слот: файл в облаке платформы (у Steam — Steam Cloud).
    pub fn cloud_write(&mut self, name: &str, bytes: &[u8]) -> bool {
        logged(name, self.backend.cloud_write(name, bytes)).is_some()
    }

    pub fn cloud_read(&self, name: &str) -> Option<Vec<u8>> {
        logged(name, self.backend.cloud_read(name)).flatten()
    }

    pub fn cloud_delete(&mut self, name: &str) -> bool {
        logged(name, self.backend.cloud_delete(name)).is_some()
    }

    pub fn cloud_list(&self) -> Vec<(String, u64)> {
        self.backend.cloud_list()
    }

    /// Язык платформы («ru», «en»).
    pub fn language(&self) -> Option<String> {
        self.backend.language()
    }

    /// Открыт ли оверлей платформы.
    pub fn overlay_active(&self) -> bool {
        self.overlay
    }
}

/// Оверлей платформы открылся или закрылся.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayChanged {
    pub active: bool,
}

/// Подключает сервисы с пустым бэкендом. Плагин платформы (`SteamPlugin`) — после него.
#[derive(Debug, Default)]
pub struct ServicesPlugin;

impl Plugin for ServicesPlugin {
    fn build(&self, app: &mut App) {
        app.register_cvar(&SERVICES_PAUSE_ON_OVERLAY)
            .init_resource::<Services>()
            .add_message::<OverlayChanged>()
            .add_systems(Stage::Startup, apply_platform_language)
            .add_systems(Stage::First, update_services);
    }
}

/// Язык платформы → `locale`, если его никто не задавал.
fn apply_platform_language(services: Res<Services>) {
    let Some(language) = services.language() else {
        return;
    };
    if engine_text::LOCALE.version() == 0 {
        tracing::info!("Язык платформы: {language}");
        engine_text::LOCALE.set(language.into());
    }
}

fn update_services(
    mut services: ResMut<Services>,
    fixed: Option<ResMut<FixedTime>>,
    mut changed: MessageWriter<OverlayChanged>,
) {
    let active = services.backend.update();
    if active == services.overlay {
        return;
    }
    services.overlay = active;
    changed.write(OverlayChanged { active });
    let Some(mut fixed) = fixed else {
        return;
    };
    if active && SERVICES_PAUSE_ON_OVERLAY.get() && !fixed.is_paused() {
        fixed.set_paused(true);
        services.paused_by_overlay = true;
    } else if !active && services.paused_by_overlay {
        fixed.set_paused(false);
        services.paused_by_overlay = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn null_backend_keeps_everything_in_memory() {
        let mut services = Services::default();
        assert_eq!(services.backend_name(), "нет");
        assert_eq!(services.achieved("WIN"), Some(false));
        assert!(services.unlock("WIN"));
        assert_eq!(services.achieved("WIN"), Some(true));
        assert!(services.add_stat("kills", 3) && services.add_stat("kills", 2));
        assert_eq!(services.stat("kills"), Some(5));
        assert!(services.cloud_write("slot1", b"save"));
        assert_eq!(services.cloud_read("slot1").as_deref(), Some(&b"save"[..]));
        assert_eq!(services.cloud_list(), [("slot1".to_owned(), 4)]);
        assert!(services.cloud_delete("slot1"));
        assert_eq!(services.cloud_read("slot1"), None);
    }

    /// Поддельная платформа: оверлей переключается снаружи, язык — русский.
    struct Fake(Arc<AtomicBool>);

    impl ServicesBackend for Fake {
        fn name(&self) -> &'static str {
            "проба"
        }
        fn update(&mut self) -> bool {
            self.0.load(Ordering::Relaxed)
        }
        fn unlock_achievement(&mut self, _: &str) -> Result<(), String> {
            Err("нет связи".to_owned())
        }
        fn clear_achievement(&mut self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn achievement(&self, _: &str) -> Option<bool> {
            None
        }
        fn set_stat(&mut self, _: &str, _: i32) -> Result<(), String> {
            Ok(())
        }
        fn stat(&self, _: &str) -> Option<i32> {
            None
        }
        fn cloud_write(&mut self, _: &str, _: &[u8]) -> Result<(), String> {
            Ok(())
        }
        fn cloud_read(&self, _: &str) -> Result<Option<Vec<u8>>, String> {
            Ok(None)
        }
        fn cloud_delete(&mut self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn cloud_list(&self) -> Vec<(String, u64)> {
            Vec::new()
        }
        fn language(&self) -> Option<String> {
            Some("en".to_owned())
        }
    }

    #[test]
    fn overlay_pauses_only_what_it_paused_and_errors_are_soft() {
        let overlay = Arc::new(AtomicBool::new(false));
        let mut app = App::new();
        app.add_plugin(ServicesPlugin);
        app.world_mut()
            .resource_mut::<Services>()
            .set_backend(Box::new(Fake(Arc::clone(&overlay))));
        app.update();
        assert!(!app.world().resource::<FixedTime>().is_paused());

        overlay.store(true, Ordering::Relaxed);
        app.update();
        assert!(
            app.world().resource::<FixedTime>().is_paused(),
            "оверлей — пауза"
        );
        assert!(app.world().resource::<Services>().overlay_active());
        overlay.store(false, Ordering::Relaxed);
        app.update();
        assert!(
            !app.world().resource::<FixedTime>().is_paused(),
            "закрыли — дальше"
        );

        // Игра сама на паузе: оверлей её не снимет
        app.world_mut().resource_mut::<FixedTime>().set_paused(true);
        overlay.store(true, Ordering::Relaxed);
        app.update();
        overlay.store(false, Ordering::Relaxed);
        app.update();
        assert!(
            app.world().resource::<FixedTime>().is_paused(),
            "пауза игры осталась"
        );

        // Отказ платформы — не паника, а `false`
        assert!(!app.world_mut().resource_mut::<Services>().unlock("X"));
    }
}
