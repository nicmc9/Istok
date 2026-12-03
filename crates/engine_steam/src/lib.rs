//! Бэкенд Steam для сервисов платформы (ИГ-15). Только desktop; на остальных платформах
//! плагин ничего не делает — остаётся пустой бэкенд.
//!
//! ```ignore
//! app.add_plugin(ServicesPlugin).add_plugin(SteamPlugin);
//! // cargo run --features steam -- --cvar steam.app_id=480   (Spacewar, тестовый App ID)
//! ```
//!
//! - Клиент Steam должен быть запущен и войти в аккаунт; нет — в логе причина, игра работает
//!   с пустым бэкендом.
//! - App ID: CVar `steam.app_id` (0 — из `steam_appid.txt` рядом с программой или из запуска
//!   через Steam). Достижения и статистика — имена из настроек приложения в Steamworks.
//! - Облачные слоты — Steam Cloud (у приложения в Steamworks должна быть включена квота).
//! - Рядом с программой при раздаче — `libsteam_api.dylib` / `steam_api64.dll` /
//!   `libsteam_api.so` (`cargo run` находит её сам — в папке сборки).

use engine_core::{App, CVar, Plugin};

pub static STEAM_APP_ID: CVar<u32> = CVar::new(
    "steam.app_id",
    0,
    "App ID Steam (480 — тестовый Spacewar); 0 — из steam_appid.txt или запуска через Steam",
);

/// Подключает Steam, если он доступен. Добавлять после `ServicesPlugin`.
#[derive(Debug, Default)]
pub struct SteamPlugin;

impl Plugin for SteamPlugin {
    fn build(&self, app: &mut App) {
        app.register_cvar(&STEAM_APP_ID);
        #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
        desktop::install(app);
        #[cfg(any(target_arch = "wasm32", target_os = "android", target_os = "ios"))]
        tracing::info!("Steam: на этой платформе нет, сервисы — пустые");
    }
}

#[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
mod desktop {
    use std::io::{Read, Write};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use engine_core::App;
    use engine_services::{Services, ServicesBackend};
    use steamworks::{CallbackHandle, Client, GameOverlayActivated};

    use super::STEAM_APP_ID;

    pub(super) fn install(app: &mut App) {
        let app_id = STEAM_APP_ID.get();
        let client = if app_id == 0 {
            Client::init()
        } else {
            Client::init_app(app_id)
        };
        let client = match client {
            Ok(client) => client,
            Err(error) => {
                tracing::warn!("Steam недоступен (клиент не запущен или нет App ID): {error}");
                return;
            }
        };
        let overlay = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&overlay);
        let handle = client.register_callback(move |event: GameOverlayActivated| {
            flag.store(event.active, Ordering::Relaxed);
        });
        let backend = SteamBackend {
            client,
            overlay,
            _overlay_callback: handle,
        };
        let Some(mut services) = app.world_mut().get_resource_mut::<Services>() else {
            tracing::error!(
                "Steam: нет ресурса Services — добавьте ServicesPlugin раньше SteamPlugin"
            );
            return;
        };
        services.set_backend(Box::new(backend));
    }

    struct SteamBackend {
        client: Client,
        overlay: Arc<AtomicBool>,
        /// Пока жив — Steam зовёт обратный вызов оверлея.
        _overlay_callback: CallbackHandle,
    }

    /// Язык Steam («russian») → код ISO 639-1.
    pub(super) fn language_code(steam: &str) -> Option<&'static str> {
        Some(match steam {
            "russian" => "ru",
            "english" => "en",
            "ukrainian" => "uk",
            "german" => "de",
            "french" => "fr",
            "spanish" | "latam" => "es",
            "italian" => "it",
            "polish" => "pl",
            "portuguese" | "brazilian" => "pt",
            "japanese" => "ja",
            "koreana" => "ko",
            "schinese" | "tchinese" => "zh",
            "turkish" => "tr",
            _ => return None,
        })
    }

    fn failed(what: &str) -> String {
        format!("Steam отказал: {what}")
    }

    impl ServicesBackend for SteamBackend {
        fn name(&self) -> &'static str {
            "Steam"
        }

        fn update(&mut self) -> bool {
            self.client.run_callbacks();
            self.overlay.load(Ordering::Relaxed)
        }

        fn unlock_achievement(&mut self, id: &str) -> Result<(), String> {
            let stats = self.client.user_stats();
            stats.achievement(id).set().map_err(|()| failed(id))
        }

        fn clear_achievement(&mut self, id: &str) -> Result<(), String> {
            let stats = self.client.user_stats();
            stats.achievement(id).clear().map_err(|()| failed(id))
        }

        fn achievement(&self, id: &str) -> Option<bool> {
            self.client.user_stats().achievement(id).get().ok()
        }

        fn set_stat(&mut self, name: &str, value: i32) -> Result<(), String> {
            let stats = self.client.user_stats();
            stats.set_stat_i32(name, value).map_err(|()| failed(name))
        }

        fn stat(&self, name: &str) -> Option<i32> {
            self.client.user_stats().get_stat_i32(name).ok()
        }

        fn store(&mut self) -> Result<(), String> {
            self.client
                .user_stats()
                .store_stats()
                .map_err(|()| failed("отправка статистики"))
        }

        fn cloud_write(&mut self, name: &str, bytes: &[u8]) -> Result<(), String> {
            let storage = self.client.remote_storage();
            let mut writer = storage.file(name).write();
            writer
                .write_all(bytes)
                .and_then(|()| writer.flush())
                .map_err(|e| format!("Steam Cloud «{name}»: {e}"))
        }

        fn cloud_read(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
            let storage = self.client.remote_storage();
            let file = storage.file(name);
            if !file.exists() {
                return Ok(None);
            }
            let mut bytes = Vec::new();
            file.read()
                .read_to_end(&mut bytes)
                .map_err(|e| format!("Steam Cloud «{name}»: {e}"))?;
            Ok(Some(bytes))
        }

        fn cloud_delete(&mut self, name: &str) -> Result<(), String> {
            let storage = self.client.remote_storage();
            let file = storage.file(name);
            if file.exists() && !file.delete() {
                return Err(failed(name));
            }
            Ok(())
        }

        fn cloud_list(&self) -> Vec<(String, u64)> {
            self.client
                .remote_storage()
                .files()
                .into_iter()
                .map(|f| (f.name, f.size))
                .collect()
        }

        fn language(&self) -> Option<String> {
            let steam = self.client.apps().current_game_language();
            language_code(&steam).map(str::to_owned)
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn steam_languages_map_to_iso() {
            assert_eq!(super::language_code("russian"), Some("ru"));
            assert_eq!(super::language_code("schinese"), Some("zh"));
            assert_eq!(super::language_code("klingon"), None);
        }
    }
}
