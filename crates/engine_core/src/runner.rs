use engine_platform::{
    InputEvent, Instant, NextUpdate, PlatformHandler, PlatformWindow, WindowSize,
};

use crate::window::MainWindow;
use crate::{App, AppLifecycle, LifecycleHook, PlatformInput, Time, Window, WindowResized};

/// Связывает цикл событий платформы с [`App`]: события ОС превращаются в ресурсы
/// и сообщения ECS, а кадры выполняются с темпом фиксированного шага.
#[derive(Debug)]
pub(crate) struct AppRunner {
    app: App,
    /// Когда выполнять следующий кадр. `None` — сразу. На Web не используется.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    next_frame: Option<Instant>,
    /// Версия `window.safe_area`, о которой уже предупредили (см. `refresh_safe_area`).
    safe_area_warned: u64,
    /// Экранная клавиатура показана.
    text_input_shown: bool,
}

impl AppRunner {
    pub(crate) fn new(app: App) -> Self {
        Self {
            app,
            next_frame: None,
            safe_area_warned: 0,
            text_input_shown: false,
        }
    }

    fn exit_requested(&self) -> bool {
        self.app
            .world()
            .resource::<crate::AppControl>()
            .exit_requested()
    }

    fn set_window_state(&mut self, size: WindowSize, scale_factor: f64) {
        let world = self.app.world_mut();
        let mut window = world.resource_mut::<Window>();
        window.size = size;
        window.scale_factor = scale_factor;
        world.write_message(WindowResized { size, scale_factor });
    }
}

impl PlatformHandler for AppRunner {
    fn resumed(&mut self, window: &PlatformWindow) {
        self.next_frame = None; // после фона — сразу кадр
        self.app.world_mut().resource_mut::<Time>().skip_gap();
        self.app.set_main_window(MainWindow(window.clone()));
        self.set_window_state(window.size(), window.scale_factor());
        self.app.world_mut().write_message(AppLifecycle::Resumed);
        self.app
            .run_lifecycle_hooks(&LifecycleHook::Resumed(window));
    }

    fn headless(&mut self, size: WindowSize) {
        self.next_frame = None;
        self.app.world_mut().resource_mut::<Time>().skip_gap();
        let scale = crate::window::WINDOW_HEADLESS_SCALE.get();
        self.set_window_state(size, if scale > 0.0 { scale } else { 1.0 });
        self.app.world_mut().write_message(AppLifecycle::Resumed);
    }

    fn suspended(&mut self) {
        self.app.world_mut().write_message(AppLifecycle::Suspended);
        self.app.run_lifecycle_hooks(&LifecycleHook::Suspended);
    }

    fn resized(&mut self, size: WindowSize, scale_factor: f64) {
        self.set_window_state(size, scale_factor);
        self.app
            .run_lifecycle_hooks(&LifecycleHook::Resized { size, scale_factor });
    }

    /// На Web кадр выполняется на каждое обновление экрана: рендер там работает в главном
    /// потоке, и так он рисует с частотой экрана, а логика копит шаги как обычно.
    #[cfg(target_arch = "wasm32")]
    fn update(&mut self) -> NextUpdate {
        // Главный поток, до систем кадра: см. refresh_safe_area
        crate::window::refresh_safe_area(self.app.world_mut(), &mut self.safe_area_warned);
        crate::window::poll_text_input(self.app.world_mut());
        self.app.update_at(Instant::now());
        crate::window::sync_text_input(self.app.world_mut(), &mut self.text_input_shown);
        engine_platform::profiling::frame_mark();
        if self.exit_requested() {
            return NextUpdate::Exit;
        }
        NextUpdate::NextDisplayFrame
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn update(&mut self) -> NextUpdate {
        // Цикл ОС просыпается не только по нашему таймеру, но и на каждое событие
        // (движение мыши, перерисовка). Кадр выполняем только когда подошло время,
        // иначе частота кадров зависела бы от активности пользователя.
        let now = Instant::now();
        if let Some(next) = self.next_frame
            && now < next
        {
            return NextUpdate::At(next);
        }
        // Главный поток, до систем кадра: см. refresh_safe_area
        crate::window::refresh_safe_area(self.app.world_mut(), &mut self.safe_area_warned);
        crate::window::poll_text_input(self.app.world_mut());
        self.app.update_at(now);
        crate::window::sync_text_input(self.app.world_mut(), &mut self.text_input_shown);
        engine_platform::profiling::frame_mark();
        if self.exit_requested() {
            return NextUpdate::Exit;
        }
        let next = self.app.next_update_time(now);
        self.next_frame = Some(next);
        NextUpdate::At(next)
    }

    fn input(&mut self, event: InputEvent) {
        // Диагностика: --cvar log.filter=info,engine_core::runner=trace
        tracing::trace!("Ввод: {event:?}");
        self.app.world_mut().write_message(PlatformInput(event));
    }

    fn exiting(&mut self) {
        tracing::info!("Остановка приложения");
        self.app.run_lifecycle_hooks(&LifecycleHook::Exiting);
    }
}
