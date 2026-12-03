use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use engine_core::sync::mailbox::{Mailbox, MailboxSender, mailbox};
use engine_core::sync::reply::{ReplyReceiver, reply};
use engine_core::sync::triple_buffer::{Producer, triple_buffer};
use engine_core::{
    App, AppControl, CVar, CVarFlags, CVarString, CVarValue, LifecycleHook, Plugin, Stage, Time,
};
use engine_ecs::prelude::*;
use engine_platform::{Duration, Instant, PlatformWindow, WindowSize};

use crate::Color;
use crate::command::{RenderCommand, Screenshot};
use crate::events::RenderEvent;
use crate::renderer::{Renderer, SharedStats};
use crate::snapshot::FrameSnapshot;

/// Где выполняется рендер.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderMode {
    /// В отдельном потоке. По умолчанию на native.
    Threaded,
    /// В главном потоке после логики. Единственный вариант на Web, на native — для отладки.
    Inline,
}

impl RenderMode {
    /// Режим по умолчанию для платформы.
    // [Rust] `cfg!(...)` — условие на этапе компиляции, но в виде обычного bool:
    // обе ветки должны компилироваться, лишняя выбрасывается оптимизатором.
    pub const PLATFORM_DEFAULT: Self = if cfg!(target_arch = "wasm32") {
        Self::Inline
    } else {
        Self::Threaded
    };
}

impl Default for RenderMode {
    fn default() -> Self {
        Self::PLATFORM_DEFAULT
    }
}

// Чтобы режим можно было хранить в CVar: разбор из строки и обратно
impl CVarValue for RenderMode {
    const TYPE_NAME: &'static str = "threaded | inline";
    fn parse(text: &str) -> Result<Self, String> {
        match text.trim() {
            "threaded" => Ok(Self::Threaded),
            "inline" => Ok(Self::Inline),
            other => Err(format!("ожидается threaded или inline, получено «{other}»")),
        }
    }
    fn format(&self) -> String {
        match self {
            Self::Threaded => "threaded",
            Self::Inline => "inline",
        }
        .to_owned()
    }
}

/// Режим рендера. Читается при добавлении `RenderPlugin`.
pub static RENDER_MODE: CVar<RenderMode> = CVar::new(
    "render.mode",
    RenderMode::PLATFORM_DEFAULT,
    "Где выполняется рендер: threaded (свой поток) или inline (главный поток)",
)
.with_flags(CVarFlags::STARTUP);

pub static RENDER_BACKEND: CVar<CVarString> = CVar::new(
    "render.backend",
    Cow::Borrowed("auto"),
    "Графический API: auto, vulkan, metal, dx12, gl, webgpu",
)
.with_flags(CVarFlags::STARTUP);

pub static RENDER_HEADLESS: CVar<bool> = CVar::new(
    "render.headless",
    false,
    "Рисовать без окна в текстуру (тесты, серверный рендер)",
)
.with_flags(CVarFlags::STARTUP);

pub static RENDER_HEADLESS_WIDTH: CVar<u32> =
    CVar::new("render.headless_width", 1280, "Ширина кадра без окна")
        .with_flags(CVarFlags::STARTUP);
pub static RENDER_HEADLESS_HEIGHT: CVar<u32> =
    CVar::new("render.headless_height", 720, "Высота кадра без окна")
        .with_flags(CVarFlags::STARTUP);

pub static SCREENSHOT_PATH: CVar<CVarString> = CVar::new(
    "render.screenshot",
    Cow::Borrowed(""),
    "Сохранить кадр в PNG по этому пути (пусто — не сохранять)",
);
pub static SCREENSHOT_FRAME: CVar<u64> = CVar::new(
    "render.screenshot_frame",
    120,
    "На каком кадре логики делать снимок",
);
pub static SCREENSHOT_EXIT: CVar<bool> = CVar::new(
    "render.screenshot_exit",
    false,
    "Выйти после сохранения снимка",
);

/// Подключает рендер. Требует `ScenePlugin` (а он — `AssetPlugin`).
#[derive(Debug, Default)]
pub struct RenderPlugin;

/// Цвет фона. Меняйте в `FixedUpdate` — рендер плавно интерполирует между шагами.
/// Сохраняется в файле сцены (Б-20).
#[derive(Resource, Debug, Clone, Copy, Default, PartialEq, Reflect)]
#[reflect(Resource, Default)]
pub struct ClearColor(pub Color);

/// Статистика рендера. Обновляется в начале кадра логики.
#[derive(Resource, Debug, Default, Clone, Copy)]
pub struct RenderStats {
    /// Всего нарисовано кадров.
    pub frames_rendered: u64,
    /// Снимков, которые рендер не успел увидеть (перезаписаны более новыми).
    pub snapshots_skipped: u64,
    /// Время работы последнего кадра рендера на CPU (без ожидания кадра экрана).
    pub frame_cpu_time: Duration,
    /// Нарисовано и отсечено примитивов в последнем кадре. `draw_calls` — вызовы прохода сцены.
    pub drawn: u64,
    pub draw_calls: u64,
    pub culled: u64,
    /// Скелетных примитивов, посчитанных compute-скиннингом. 0 — вершинный шейдер.
    pub skin_compute: u64,
    /// Время GPU проходов: сцена и интерфейс. `None` — нет данных (метки не поддерживаются
    /// или проход не выполнялся).
    /// Карты теней (все каскады).
    pub gpu_shadow_time: Option<Duration>,
    pub gpu_scene_time: Option<Duration>,
    /// Постэффекты целиком (bloom, тональная компрессия, FXAA).
    pub gpu_post_time: Option<Duration>,
    pub gpu_ui_time: Option<Duration>,
    /// Экранный контур (ИГ-03); вывернутая оболочка входит во время сцены.
    pub gpu_contour_time: Option<Duration>,
    /// Ресурсов в видеопамяти.
    pub gpu_meshes: u64,
    pub gpu_textures: u64,
    /// Байты мешей, текстур и карт теней.
    pub gpu_bytes: u64,
    /// Есть ли compute. `Unknown`, пока GPU не создан.
    pub gpu_tier: crate::caps::GpuTier,
    /// Сколько раз устройство GPU терялось и создавалось заново.
    pub device_losses: u64,
}

/// Сторона главного потока: отправляет команды и снимки рендеру.
///
/// Хранится как non-send ресурс: работает с ним только главный поток. Это нужно на Web,
/// где объекты `wgpu` нельзя передавать между потоками.
pub(crate) struct RenderFrontend {
    commands: MailboxSender<RenderCommand>,
    /// Отказы рендера (потеря устройства, GPU не создался).
    events: Mailbox<RenderEvent>,
    /// Поток рендера упал: ждать от него ответов бессмысленно.
    crashed: bool,
    pub(crate) snapshots: Producer<FrameSnapshot>,
    stats: Arc<SharedStats>,
    /// Создаётся при первом появлении окна: на Android для GLES нужен display окна.
    instance: Option<wgpu::Instance>,
    backend: Backend,
}

enum Backend {
    // [Rust] Вариант существует только на native: на wasm его нет даже в типе,
    // и случайно включить поток там невозможно.
    #[cfg(not(target_arch = "wasm32"))]
    Threaded(Option<std::thread::JoinHandle<()>>),
    Inline(Box<Renderer>),
}

/// Ожидание скриншота: опрашивайте `try_get()` в следующих кадрах.
pub type ScreenshotReceiver = ReplyReceiver<Result<Screenshot, String>>;

/// Запрашивает снимок ближайшего кадра рендера.
pub fn request_screenshot(world: &mut World) -> ScreenshotReceiver {
    let (tx, rx) = reply();
    world
        .non_send_mut::<RenderFrontend>()
        .send(RenderCommand::Screenshot { reply: tx });
    rx
}

/// То же, что [`request_screenshot`], но без рендера в приложении (тесты, сервер без
/// `RenderPlugin`) — `None` вместо паники.
pub fn try_request_screenshot(world: &mut World) -> Option<ScreenshotReceiver> {
    if !world.contains_non_send::<RenderFrontend>() {
        return None;
    }
    Some(request_screenshot(world))
}

/// Потерять устройство GPU своего рендера (отладка и тесты). Рендер создаст новое,
/// придёт [`RenderEvent::DeviceLost`]. То же из консоли: `render.debug_lose_device true`.
pub fn debug_lose_device(world: &mut World) {
    world
        .non_send_mut::<RenderFrontend>()
        .send(RenderCommand::LoseDevice);
}

/// GL-контекст только GLES 3.2. Переменная окружения не может опустить его до 3.0.
fn with_gles32(mut desc: wgpu::InstanceDescriptor) -> wgpu::InstanceDescriptor {
    desc.backends = backends();
    let mut desc = desc.with_env();
    desc.backend_options.gl.gles_minor_version = wgpu::Gles3MinorVersion::Version2;
    desc
}

fn backends() -> wgpu::Backends {
    match RENDER_BACKEND.get().as_ref() {
        "vulkan" => wgpu::Backends::VULKAN,
        "metal" => wgpu::Backends::METAL,
        "dx12" => wgpu::Backends::DX12,
        "gl" => wgpu::Backends::GL,
        "webgpu" => wgpu::Backends::BROWSER_WEBGPU,
        other => {
            if other != "auto" {
                tracing::warn!("render.backend = «{other}» неизвестен, используется auto");
            }
            let mut backends =
                wgpu::Backends::VULKAN | wgpu::Backends::METAL | wgpu::Backends::BROWSER_WEBGPU;
            if cfg!(target_os = "android") {
                backends |= wgpu::Backends::GL; // GLES 3.2 (решение D3)
            }
            // Windows (D9): Vulkan — тот же путь, что на Linux и Android; DX12 — когда Vulkan
            // нет. При равном типе GPU wgpu берёт Vulkan: он раньше в его порядке бэкендов
            if cfg!(windows) {
                backends |= wgpu::Backends::DX12;
            }
            backends
        }
    }
}

/// CVar рендера.
fn register_cvars(app: &mut App) {
    app.register_cvar(&RENDER_MODE)
        .register_cvar(&RENDER_BACKEND)
        .register_cvar(&RENDER_HEADLESS)
        .register_cvar(&RENDER_HEADLESS_WIDTH)
        .register_cvar(&RENDER_HEADLESS_HEIGHT)
        .register_cvar(&SCREENSHOT_PATH)
        .register_cvar(&crate::style::RENDER_STYLE)
        .register_cvar(&SCREENSHOT_FRAME)
        .register_cvar(&SCREENSHOT_EXIT)
        .register_cvar(&crate::debug_draw::DEBUG_GRID)
        .register_cvar(&crate::debug_draw::DEBUG_BOUNDS)
        .register_cvar(&crate::debug_draw::DEBUG_AXES)
        .register_cvar(&crate::ui::DEBUG_UI)
        .register_cvar(&crate::post::RENDER_HDR)
        .register_cvar(&crate::post::RENDER_BLOOM)
        .register_cvar(&crate::post::RENDER_BLOOM_INTENSITY)
        .register_cvar(&crate::post::RENDER_BLOOM_THRESHOLD)
        .register_cvar(&crate::post::RENDER_EXPOSURE)
        .register_cvar(&crate::post::RENDER_FXAA)
        .register_cvar(&crate::post::RENDER_SMAA)
        .register_cvar(&crate::shadows::RENDER_SHADOWS)
        .register_cvar(&crate::shadows::RENDER_SHADOW_SIZE)
        .register_cvar(&crate::shadows::RENDER_SHADOW_DISTANCE)
        .register_cvar(&crate::shadows::RENDER_SHADOW_DEBUG)
        .register_cvar(&crate::lights::RENDER_LOCAL_SHADOW_SIZE)
        .register_cvar(&crate::skin::RENDER_SKIN_COMPUTE)
        .register_cvar(&crate::skin::RENDER_SKIN_BUDGET_MB)
        .register_cvar(&crate::upload::RENDER_UPLOAD_BUDGET_MB)
        .register_cvar(&crate::events::RENDER_DEBUG_LOSE_DEVICE);
}

impl Plugin for RenderPlugin {
    fn build(&self, app: &mut App) {
        assert!(
            app.is_plugin_added::<engine_scene::ScenePlugin>(),
            "RenderPlugin требует ScenePlugin: добавьте его раньше"
        );
        register_cvars(app);
        // Пакеты стилей поверхности (ИГ-02) — данные проекта
        app.init_resource::<crate::style::StyleCache>();
        if app
            .world()
            .contains_resource::<engine_assets::AssetServer>()
        {
            engine_assets::AssetAppExt::add_data_asset::<crate::style::StylePack>(app);
        }
        let headless = RENDER_HEADLESS.get();
        // Без окна нет цикла событий платформы — кадры рисует главный поток
        let mode = if headless {
            RenderMode::Inline
        } else {
            RENDER_MODE.get()
        };
        let (commands_tx, commands_rx) = mailbox("render");
        let (events_tx, events_rx) = mailbox("render-events");
        let (producer, consumer) = triple_buffer(&FrameSnapshot::default());
        let stats = Arc::new(SharedStats::default());
        let renderer = Renderer::new(commands_rx, events_tx, consumer, Arc::clone(&stats));

        let backend = match mode {
            #[cfg(not(target_arch = "wasm32"))]
            RenderMode::Threaded => Backend::Threaded(Some(spawn_render_thread(renderer))),
            #[cfg(target_arch = "wasm32")]
            RenderMode::Threaded => {
                tracing::warn!("На Web нет потоков, рендер работает в главном потоке");
                Backend::Inline(Box::new(renderer))
            }
            RenderMode::Inline => Backend::Inline(Box::new(renderer)),
        };
        tracing::info!(
            "Рендер: режим {mode:?}{}",
            if headless { ", без окна" } else { "" }
        );

        let frontend = RenderFrontend {
            commands: commands_tx,
            events: events_rx,
            crashed: false,
            snapshots: producer,
            stats,
            instance: None,
            backend,
        };
        if headless {
            let instance = wgpu::Instance::new(with_gles32(
                wgpu::InstanceDescriptor::new_without_display_handle(),
            ));
            frontend.send(RenderCommand::InitHeadless {
                instance,
                size: WindowSize {
                    width: RENDER_HEADLESS_WIDTH.get(),
                    height: RENDER_HEADLESS_HEIGHT.get(),
                },
            });
        }
        app.world_mut().insert_non_send(frontend);
        // Шейдеры движка — ресурсы `engine://shaders/*.wgsl`: так их можно править на лету
        {
            let server = app.world().resource::<engine_assets::AssetServer>();
            for (name, source) in crate::shaders::EMBEDDED {
                server.register_embedded(&format!("engine://{name}"), source.as_bytes());
            }
        }
        add_frame_systems(app);
    }
}

/// Типы, ресурсы и системы рендера на стороне логики: ввод egui, сбор кадра по стадиям.
fn add_frame_systems(app: &mut App) {
    app.add_message::<RenderEvent>();
    app.register_type::<ClearColor>()
        // Оформление моделей (ИГ-03, ИГ-07) — видно мосту и пишется в сцену
        .register_type::<crate::style::Outline>()
        .register_type::<crate::Highlight>()
        .init_resource::<ClearColor>()
        .init_resource::<RenderStats>()
        .init_resource::<crate::DebugDraw>()
        .init_resource::<crate::Ui>()
        // egui захватывает ввод игры, как игровой интерфейс (ИГ-12)
        .add_systems(
            Stage::PreUpdate,
            (
                crate::ui::ui_begin,
                crate::ui::block_input_for_ui.in_set(engine_input::PointerSystems),
            )
                .chain(),
        )
        // Экранные стик и кнопки (Б-04) — слоем egui поверх кадра
        .add_systems(Stage::Update, crate::touch::draw_touch_controls)
        .add_systems(Stage::PostUpdate, crate::debug_draw::builtin_debug_draw)
        // Вспышки подсветки (ИГ-07) гаснут по времени кадра
        .add_systems(Stage::PostUpdate, crate::highlight::fade_flashes)
        .add_systems(Stage::First, (receive_render_events, update_stats).chain())
        .add_systems(Stage::Startup, load_engine_shaders)
        .add_systems(
            Stage::Extract,
            (
                crate::ui::ui_end,
                crate::extract::sync_assets,
                sync_shaders,
                crate::text::extract_text,
                crate::game_ui::extract_game_ui,
                crate::sprites::extract_sprites,
                crate::decals::extract_decals,
                crate::overlays::extract_overlays,
                crate::particles::extract_particles,
                crate::style::extract_style,
                crate::extract::extract_frame,
            )
                .chain(),
        )
        .add_systems(Stage::Last, (render_inline, save_screenshot))
        .add_lifecycle_hook(|world, event| {
            world.non_send_mut::<RenderFrontend>().on_lifecycle(event);
        });
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn_render_thread(mut renderer: Renderer) -> std::thread::JoinHandle<()> {
    use crate::renderer::Flow;

    std::thread::Builder::new()
        .name("render".to_owned())
        // [Rust] `move` — замыкание забирает renderer себе (перемещение в новый поток).
        // Компилятор проверяет, что Renderer: Send, иначе не соберётся.
        .spawn(move || {
            engine_platform::profiling::set_thread_name("render");
            tracing::info!("Поток рендера запущен");
            loop {
                if renderer.is_idle() && renderer.wait_command() == Flow::Exit {
                    break;
                }
                // Снимок — до команд: см. `latch_snapshot`
                renderer.latch_snapshot();
                if renderer.process_commands() == Flow::Exit {
                    break;
                }
                renderer.poll_init();
                if !renderer.render_frame() {
                    // Нечего рисовать (окно скрыто, идёт инициализация): не крутим процессор
                    std::thread::sleep(Duration::from_millis(4));
                }
            }
            tracing::info!("Поток рендера остановлен");
        })
        .expect("не удалось создать поток рендера")
}

impl RenderFrontend {
    pub(crate) fn send(&self, command: RenderCommand) {
        self.commands.send(command);
    }

    fn on_lifecycle(&mut self, event: &LifecycleHook<'_>) {
        if RENDER_HEADLESS.get() {
            // Окно здесь не нужно: устройство уже создано без surface. Второй экземпляр
            // wgpu (от окна) и этот адаптер дают панику AdapterId.
            if matches!(event, LifecycleHook::Exiting) {
                self.shutdown();
            }
            return;
        }
        match event {
            LifecycleHook::Resumed(window) => self.create_surface(window),
            LifecycleHook::Suspended => self.release_surface(),
            LifecycleHook::Resized { size, .. } => self.send(RenderCommand::Resize(*size)),
            LifecycleHook::Exiting => self.shutdown(),
        }
    }

    /// Surface создаётся в главном потоке: на macOS и iOS работать со слоем окна
    /// можно только из него.
    fn create_surface(&mut self, window: &PlatformWindow) {
        let instance = self.instance.get_or_insert_with(|| {
            wgpu::Instance::new(with_gles32(
                wgpu::InstanceDescriptor::new_with_display_handle(Box::new(window.clone())),
            ))
        });
        // PlatformWindow владеет окном через Arc, поэтому surface может жить сколько угодно
        match instance.create_surface(window.clone()) {
            Ok(surface) => {
                let command = RenderCommand::SurfaceCreated {
                    instance: instance.clone(),
                    surface,
                    size: window.size(),
                };
                self.send(command);
            }
            Err(error) => tracing::error!("Не удалось создать surface: {error}"),
        }
        self.pump_inline();
    }

    /// Уход в фон: ждём, пока рендер отпустит surface. Только после этого
    /// можно вернуть управление ОС — она уничтожит окно.
    fn release_surface(&mut self) {
        if self.crashed {
            return;
        }
        let (reply_tx, reply_rx) = reply();
        self.send(RenderCommand::SurfaceLost { reply: reply_tx });
        // В режиме Inline рендер — это мы сами: выполняем команду прямо здесь
        self.pump_inline();
        let started = Instant::now();
        if reply_rx.wait(Duration::from_secs(2)).is_some() {
            tracing::info!("Surface отпущен за {:?}", started.elapsed());
        } else {
            tracing::error!("Рендер не отпустил surface за 2 с");
        }
    }

    fn shutdown(&mut self) {
        self.send(RenderCommand::Shutdown);
        match &mut self.backend {
            #[cfg(not(target_arch = "wasm32"))]
            Backend::Threaded(handle) => {
                // [Rust] `take()` забирает значение из Option, оставляя None:
                // join можно вызвать только один раз.
                if let Some(handle) = handle.take()
                    && handle.join().is_err()
                {
                    tracing::error!("Поток рендера завершился паникой");
                }
            }
            Backend::Inline(_) => {}
        }
    }

    /// Поток рендера завершился сам, без `Shutdown`: паника. `Some(причина)` — один раз.
    fn take_crash(&mut self) -> Option<String> {
        match &mut self.backend {
            #[cfg(not(target_arch = "wasm32"))]
            Backend::Threaded(handle) => {
                if !handle
                    .as_ref()
                    .is_some_and(std::thread::JoinHandle::is_finished)
                {
                    return None;
                }
                let result = handle.take()?.join();
                self.crashed = true;
                Some(match result {
                    Ok(()) => "поток рендера завершился без команды".to_owned(),
                    Err(payload) => panic_message(payload.as_ref()),
                })
            }
            Backend::Inline(_) => None,
        }
    }

    /// В режиме Inline сразу выполняет накопившиеся команды.
    // На Web у Backend единственный вариант Inline, и `if let` всегда срабатывает
    #[cfg_attr(target_arch = "wasm32", allow(irrefutable_let_patterns))]
    fn pump_inline(&mut self) {
        if let Backend::Inline(renderer) = &mut self.backend {
            renderer.process_commands();
            renderer.poll_init();
        }
    }
}

#[cfg_attr(target_arch = "wasm32", allow(irrefutable_let_patterns))]
fn render_inline(mut frontend: NonSendMut<RenderFrontend>) {
    if let Backend::Inline(renderer) = &mut frontend.backend {
        renderer.latch_snapshot();
        renderer.process_commands();
        renderer.poll_init();
        renderer.render_frame();
    }
}

/// Текст паники: `panic!("...")` кладёт `&str` или `String`.
#[cfg(not(target_arch = "wasm32"))]
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "паника без текста".to_owned())
}

/// Отказы рендера → сообщения ECS. После потери устройства всё, что рендер держал на GPU,
/// отправляется заново. Упавший поток рендера завершает приложение: иначе логика
/// крутилась бы дальше под застывшей картинкой.
#[allow(clippy::too_many_arguments)] // система ECS: параметры — запрашиваемые данные
fn receive_render_events(
    mut frontend: NonSendMut<RenderFrontend>,
    meshes: Res<engine_assets::Assets<engine_assets::formats::Mesh>>,
    images: Res<engine_assets::Assets<engine_assets::formats::Image>>,
    materials: Res<engine_assets::Assets<engine_assets::formats::Material>>,
    atlas: Option<ResMut<engine_text::GlyphAtlas>>,
    mut out: MessageWriter<RenderEvent>,
    mut control: ResMut<AppControl>,
    mut stats: ResMut<RenderStats>,
) {
    if crate::events::RENDER_DEBUG_LOSE_DEVICE.get() {
        crate::events::RENDER_DEBUG_LOSE_DEVICE.set(false);
        frontend.send(RenderCommand::LoseDevice);
    }
    let mut events = Vec::new();
    while let Some(event) = frontend.events.try_recv() {
        events.push(event);
    }
    if let Some(reason) = frontend.take_crash() {
        tracing::error!("Поток рендера упал: {reason}. Приложение завершается");
        control.request_exit();
        events.push(RenderEvent::Crashed(reason));
    }
    let losses = events
        .iter()
        .filter(|event| matches!(event, RenderEvent::DeviceLost(_)))
        .count();
    if losses > 0 {
        stats.device_losses += u64::try_from(losses).unwrap_or(u64::MAX);
        crate::extract::resend_assets(&frontend, &meshes, &images, &materials);
        if let Some(mut atlas) = atlas {
            atlas.invalidate();
        }
    }
    out.write_batch(events);
}

fn update_stats(frontend: NonSend<RenderFrontend>, mut stats: ResMut<RenderStats>) {
    let s = &frontend.stats;
    stats.frames_rendered = s.frames_rendered.load(Ordering::Relaxed);
    stats.snapshots_skipped = s.snapshots_skipped.load(Ordering::Relaxed);
    stats.frame_cpu_time = Duration::from_nanos(s.frame_cpu_nanos.load(Ordering::Relaxed));
    stats.drawn = s.drawn.load(Ordering::Relaxed);
    stats.draw_calls = s.draw_calls.load(Ordering::Relaxed);
    let micros =
        |value: u64| (value != u64::MAX && value != 0).then(|| Duration::from_micros(value));
    stats.gpu_shadow_time = micros(s.gpu_shadow_us.load(Ordering::Relaxed));
    stats.gpu_scene_time = micros(s.gpu_scene_us.load(Ordering::Relaxed));
    stats.gpu_post_time = micros(s.gpu_post_us.load(Ordering::Relaxed));
    stats.gpu_ui_time = micros(s.gpu_ui_us.load(Ordering::Relaxed));
    stats.gpu_contour_time = micros(s.gpu_contour_us.load(Ordering::Relaxed));
    stats.culled = s.culled.load(Ordering::Relaxed);
    stats.skin_compute = s.skin_compute.load(Ordering::Relaxed);
    stats.gpu_meshes = s.gpu_meshes.load(Ordering::Relaxed);
    stats.gpu_textures = s.gpu_textures.load(Ordering::Relaxed);
    stats.gpu_bytes = s.gpu_bytes.load(Ordering::Relaxed);
    stats.gpu_tier = crate::caps::GpuTier::from_code(s.gpu_tier.load(Ordering::Relaxed));
}

/// CVar `render.screenshot`: на кадре `render.screenshot_frame` снимает кадр и сохраняет PNG.
fn save_screenshot(world: &mut World, mut pending: Local<Option<ScreenshotReceiver>>) {
    let path = SCREENSHOT_PATH.get();
    if path.is_empty() {
        return;
    }
    if pending.is_none() && world.resource::<Time>().frame() == SCREENSHOT_FRAME.get() {
        *pending = Some(request_screenshot(world));
        return;
    }
    let Some(result) = pending.as_ref().and_then(ReplyReceiver::try_get) else {
        return;
    };
    *pending = None;
    match result.and_then(|shot| crate::save_png(&shot, &path)) {
        Ok(()) => tracing::info!("Скриншот сохранён: {path}"),
        Err(error) => tracing::error!("Скриншот не сохранён: {error}"),
    }
    if SCREENSHOT_EXIT.get() {
        world.resource_mut::<AppControl>().request_exit();
    }
}

/// Хэндлы шейдеров движка: имя (`shaders/pbr.wgsl`) → ресурс.
#[derive(Resource)]
struct EngineShaders(
    Vec<(
        &'static str,
        engine_assets::Handle<engine_assets::formats::Shader>,
    )>,
);

fn load_engine_shaders(mut commands: Commands, server: Res<engine_assets::AssetServer>) {
    let handles = crate::shaders::EMBEDDED
        .iter()
        .map(|(name, _)| (*name, server.load(&format!("engine://{name}"))))
        .collect();
    commands.insert_resource(EngineShaders(handles));
}

/// Загруженный (или перезагруженный) шейдер движка → рендеру.
fn sync_shaders(
    shaders: Option<Res<EngineShaders>>,
    assets: Res<engine_assets::Assets<engine_assets::formats::Shader>>,
    mut events: MessageReader<engine_assets::AssetEvent<engine_assets::formats::Shader>>,
    frontend: NonSend<RenderFrontend>,
) {
    let Some(shaders) = shaders else { return };
    for event in events.read() {
        let engine_assets::AssetEvent::Loaded(id) = event else {
            continue;
        };
        let Some((name, handle)) = shaders.0.iter().find(|(_, h)| h.id() == *id) else {
            continue;
        };
        if let Some(shader) = assets.get_loaded(handle) {
            frontend.send(RenderCommand::UpdateShader {
                name: (*name).to_owned(),
                source: shader.source.clone(),
            });
        }
    }
}
