use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use engine_core::sync::mailbox::{Mailbox, MailboxSender};
use engine_core::sync::reply::ReplySender;
use engine_core::sync::triple_buffer::Consumer;
use engine_platform::{Instant, WindowSize};

use crate::caps::GpuCaps;
use crate::command::{Capture, RenderCommand, Screenshot};
use crate::events::RenderEvent;
use crate::gpu::{Gpu, GpuInit};
use crate::graph::{PassKind, RenderGraph, TextureDesc};
use crate::post::{
    BLOOM_LEVELS, BLOOM_NAMES, BLOOM_UP_NAMES, HDR_FORMAT, LDR_FORMAT, PostPass, PostRenderer,
};
use crate::scene::{DEPTH_FORMAT, SceneRenderer};
use crate::snapshot::FrameSnapshot;
use crate::text::{TextLayer, TextRenderer};

/// Счётчики, которые рендер пишет, а главный поток читает для статистики.
#[derive(Debug, Default)]
pub(crate) struct SharedStats {
    pub frames_rendered: AtomicU64,
    pub snapshots_skipped: AtomicU64,
    pub frame_cpu_nanos: AtomicU64,
    pub drawn: AtomicU64,
    pub draw_calls: AtomicU64,
    /// Время GPU проходов, мкс; 0 или `u64::MAX` — нет данных.
    pub gpu_shadow_us: AtomicU64,
    pub gpu_scene_us: AtomicU64,
    pub gpu_post_us: AtomicU64,
    pub gpu_ui_us: AtomicU64,
    /// Экранный контур (ИГ-03).
    pub gpu_contour_us: AtomicU64,
    pub culled: AtomicU64,
    /// Скелетных примитивов на compute-скиннинге.
    pub skin_compute: AtomicU64,
    pub gpu_meshes: AtomicU64,
    pub gpu_textures: AtomicU64,
    pub gpu_bytes: AtomicU64,
    /// 0 — GPU ещё нет, 1 — compute есть, 2 — compute нет.
    pub gpu_tier: AtomicU8,
}

/// Продолжать работу или завершиться.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Flow {
    Continue,
    Exit,
}

/// Куда рисуем: окно или текстура в памяти (offscreen).
enum TargetKind {
    Surface {
        surface: wgpu::Surface<'static>,
        /// `None` — ещё не настроен (нет GPU или окно нулевого размера).
        config: Option<wgpu::SurfaceConfiguration>,
    },
    Offscreen {
        texture: Option<wgpu::Texture>,
    },
}

struct Target {
    kind: TargetKind,
    size: WindowSize,
    /// Формат, в котором рисуют пайплайны (для окна — sRGB-вариант, если есть).
    view_format: Option<wgpu::TextureFormat>,
}

/// Рендер: владеет GPU и целью отрисовки. Работает в своём потоке или в главном —
/// код одинаковый, отличается только то, кто вызывает методы.
pub(crate) struct Renderer {
    commands: Mailbox<RenderCommand>,
    /// Отказы, о которых рендер сообщает главному потоку сам.
    events: MailboxSender<RenderEvent>,
    /// Нужен, чтобы создать устройство заново после потери.
    instance: Option<wgpu::Instance>,
    snapshots: Consumer<FrameSnapshot>,
    stats: Arc<SharedStats>,
    gpu: Option<Gpu>,
    /// Возможности GPU. До готовности compute выключен.
    caps: GpuCaps,
    init: Option<GpuInit>,
    target: Option<Target>,
    scene: Option<SceneRenderer>,
    /// Постэффекты; `None` — HDR недоступен или выключен (`render.hdr`), сцена рисуется
    /// прямо в цель с тональной компрессией в шейдере.
    post: Option<PostRenderer>,
    /// Ресурсы, пришедшие до готовности GPU, — применятся после инициализации.
    pending: Vec<RenderCommand>,
    screenshots: Vec<ReplySender<Result<Screenshot, String>>>,
    /// Снимки с камер в свои текстуры (ИГ-18).
    captures: Vec<Capture>,
    ui: Option<egui_wgpu::Renderer>,
    /// Текст; `None` — шейдер текста не собрался (ошибка в логе).
    text: Option<TextRenderer>,
    /// Спрайты; `None` — шейдер не собрался (ошибка в логе).
    sprites: Option<crate::sprites::SpriteRenderer>,
    /// Интерфейс игры (ИГ-09а).
    game_ui: Option<crate::game_ui::GameUiRenderer>,
    /// Частицы; `None` — шейдер не собрался.
    particles: Option<crate::particles::ParticleRenderer>,
    /// Декали; `None` — шейдер не собрался.
    decals: Option<crate::decals::DecalRenderer>,
    /// Наложения на поверхность (ИГ-06); `None` — шейдер не собрался.
    overlays: Option<crate::overlays::OverlayRenderer>,
    /// Временные текстуры render graph, переиспользуемые между кадрами.
    pool: crate::graph::TexturePool,
    timer: Option<crate::gpu_timer::GpuTimer>,
    /// Отправленные кадры, которые GPU, возможно, ещё рисует. Больше [`FRAMES_IN_FLIGHT`] —
    /// ждём самый старый: без окна (и под нагрузкой) процессор иначе убегает вперёд, а очередь
    /// GPU и промежуточные буферы `write_buffer` копятся гигабайтами.
    in_flight: std::collections::VecDeque<wgpu::SubmissionIndex>,
    /// Исходники шейдеров по имени (`shaders/pbr.wgsl`): встроенные, затем обновления.
    shader_sources: std::collections::HashMap<String, String>,
    /// Текстуры интерфейса, которые нужно освободить после отрисовки кадра.
    ui_free: Vec<egui::TextureId>,
    /// Копия текстур интерфейса целиком. egui присылает только изменения, а после потери
    /// устройства атлас шрифта нужно залить заново.
    ui_images: std::collections::HashMap<egui::TextureId, egui::epaint::ImageDelta>,
}

fn publish_gpu(stats: &SharedStats, scene: &SceneRenderer) {
    let (meshes, textures, _) = scene.counts();
    stats
        .gpu_meshes
        .store(u64::try_from(meshes).unwrap_or(u64::MAX), Ordering::Relaxed);
    stats.gpu_textures.store(
        u64::try_from(textures).unwrap_or(u64::MAX),
        Ordering::Relaxed,
    );
    stats.gpu_bytes.store(scene.gpu_bytes(), Ordering::Relaxed);
}

impl Renderer {
    pub fn new(
        commands: Mailbox<RenderCommand>,
        events: MailboxSender<RenderEvent>,
        snapshots: Consumer<FrameSnapshot>,
        stats: Arc<SharedStats>,
    ) -> Self {
        Self {
            commands,
            events,
            instance: None,
            snapshots,
            stats,
            gpu: None,
            caps: GpuCaps::default(),
            init: None,
            target: None,
            scene: None,
            post: None,
            pending: Vec::new(),
            screenshots: Vec::new(),
            captures: Vec::new(),
            ui: None,
            text: None,
            sprites: None,
            game_ui: None,
            particles: None,
            decals: None,
            overlays: None,
            ui_free: Vec::new(),
            ui_images: std::collections::HashMap::new(),
            pool: crate::graph::TexturePool::default(),
            timer: None,
            in_flight: std::collections::VecDeque::new(),
            shader_sources: crate::shaders::embedded_sources(),
        }
    }

    /// Можно ли рисовать прямо сейчас.
    pub fn can_render(&self) -> bool {
        self.gpu.is_some()
            && self.scene.is_some()
            && self
                .target
                .as_ref()
                .is_some_and(|t| t.view_format.is_some())
    }

    /// Нечего делать, пока не придёт команда: нет окна или GPU и инициализация не идёт.
    #[cfg(not(target_arch = "wasm32"))] // нужен только потоку рендера
    pub fn is_idle(&self) -> bool {
        !self.can_render() && self.init.is_none()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn wait_command(&mut self) -> Flow {
        match self.commands.recv() {
            Some(command) => self.handle(command),
            // Все отправители уничтожены — главный поток завершился
            None => Flow::Exit,
        }
    }

    /// Выполняет все накопившиеся команды без ожидания.
    pub fn process_commands(&mut self) -> Flow {
        while let Some(command) = self.commands.try_recv() {
            if self.handle(command) == Flow::Exit {
                return Flow::Exit;
            }
        }
        Flow::Continue
    }

    fn handle(&mut self, command: RenderCommand) -> Flow {
        tracing::trace!("Рендер: команда {command:?}");
        match command {
            RenderCommand::SurfaceCreated {
                instance,
                surface,
                size,
            } => {
                if self.gpu.is_none() && self.init.is_none() {
                    self.init = Some(GpuInit::start(&instance, Some(&surface)));
                }
                self.instance = Some(instance);
                self.target = Some(Target {
                    kind: TargetKind::Surface {
                        surface,
                        config: None,
                    },
                    size,
                    view_format: None,
                });
                self.configure();
            }
            RenderCommand::InitHeadless { instance, size } => {
                self.init = Some(GpuInit::start(&instance, None));
                self.instance = Some(instance);
                self.target = Some(Target {
                    kind: TargetKind::Offscreen { texture: None },
                    size,
                    view_format: None,
                });
            }
            RenderCommand::SurfaceLost { reply } => {
                // Surface уничтожается здесь — до ответа главному потоку
                self.target = None;
                reply.send(());
                tracing::info!("Рендер: surface отпущен");
            }
            RenderCommand::Resize(size) => {
                if let Some(target) = &mut self.target {
                    // При переносе окна между экранами winit присылает и смену размера,
                    // и смену масштаба — второй раз перенастраивать незачем
                    if target.size == size && target.view_format.is_some() {
                        return Flow::Continue;
                    }
                    target.size = size;
                }
                self.configure();
            }
            RenderCommand::Screenshot { reply } => self.screenshots.push(reply),
            RenderCommand::Capture(capture) => self.captures.push(capture),
            RenderCommand::LoseDevice => {
                if let Some(gpu) = &self.gpu {
                    // Флаг раньше destroy: ошибки вызовов до проверки в начале кадра — ожидаемые
                    gpu.lost.set("отладка: render.debug_lose_device".to_owned());
                    gpu.device.destroy();
                }
            }
            RenderCommand::UpdateShader { name, source } => self.update_shader(name, source),
            RenderCommand::Shutdown => return Flow::Exit,
            resource => self.apply_resource(resource),
        }
        Flow::Continue
    }

    fn apply_resource(&mut self, command: RenderCommand) {
        let (Some(gpu), Some(scene)) = (&self.gpu, &mut self.scene) else {
            self.pending.push(command);
            return;
        };
        match command {
            RenderCommand::UploadMesh(id, mesh) => scene.upload_mesh(id, mesh),
            RenderCommand::UploadImage(id, image) => scene.upload_image(id, image),
            RenderCommand::UploadMaterial(id, data) => scene.upload_material(&gpu.device, id, data),
            RenderCommand::RemoveMesh(id) => scene.remove_mesh(id),
            RenderCommand::RemoveImage(id) => scene.remove_image(id),
            RenderCommand::RemoveMaterial(id) => scene.remove_material(id),
            RenderCommand::UiTextures(delta) => {
                let delta = &delta.0;
                for (id, images) in &delta.set {
                    for image in images {
                        if let Some(ui) = &mut self.ui {
                            ui.update_texture(&gpu.device, &gpu.queue, *id, image);
                        }
                        remember_ui_texture(&mut self.ui_images, *id, image);
                    }
                }
                for id in &delta.free {
                    self.ui_images.remove(id);
                }
                // Обёртка UiTextures пометит изменения обработанными при уничтожении
                self.ui_free.extend(delta.free.iter().copied());
            }
            RenderCommand::TextAtlas(changes) => {
                if let Some(text) = &mut self.text {
                    text.apply_atlas(&gpu.device, &gpu.queue, &changes);
                }
            }
            _ => {}
        }
        publish_gpu(&self.stats, scene);
    }

    /// Новый исходник шейдера (горячая перезагрузка). Пайплайны пересобираются; при ошибке
    /// в шейдере рендер продолжает работать со старыми — приложение не падает.
    fn update_shader(&mut self, name: String, source: String) {
        if self.shader_sources.get(&name) == Some(&source) {
            return; // первая загрузка совпадает со встроенным — пересобирать нечего
        }
        let previous = self.shader_sources.insert(name.clone(), source);
        let (Some(gpu), Some(scene)) = (&self.gpu, &mut self.scene) else {
            return;
        };
        // [Rust] `and_then` на Option<&mut _>: пересобрать постэффекты, если они есть
        let result = scene
            .rebuild_shaders(&gpu.device, &self.shader_sources)
            .and_then(|()| {
                self.post.as_mut().map_or(Ok(()), |post| {
                    post.rebuild(&gpu.device, &self.shader_sources)
                })
            })
            .and_then(|()| {
                self.text.as_mut().map_or(Ok(()), |text| {
                    text.rebuild(&gpu.device, &self.shader_sources)
                })
            });
        match result {
            Ok(()) => tracing::info!("Шейдер обновлён: {name}"),
            Err(error) => {
                tracing::error!("Ошибка в шейдере, остаются прежние пайплайны:\n{error}");
                // Откатываем исходник: следующая правка другого файла не должна
                // подхватить сломанный
                if let Some(previous) = previous {
                    self.shader_sources.insert(name, previous);
                }
            }
        }
    }

    /// Проверяет асинхронную инициализацию GPU и не потеряно ли готовое устройство.
    pub fn poll_init(&mut self) {
        self.check_device();
        let Some(init) = &mut self.init else { return };
        match init.poll() {
            None => {}
            Some(Ok(gpu)) => {
                let info = gpu.adapter.get_info();
                tracing::info!(
                    "GPU: {} ({:?}, драйвер {})",
                    info.name,
                    info.backend,
                    info.driver_info
                );
                let caps = GpuCaps::from_probe(crate::caps::Probe::from_adapter(&gpu.adapter));
                tracing::info!("{}", caps.report());
                self.stats
                    .gpu_tier
                    .store(caps.tier_code(), Ordering::Relaxed);
                self.caps = caps;
                self.gpu = Some(gpu);
                self.init = None;
                self.configure();
            }
            Some(Err(error)) => {
                tracing::error!("Не удалось инициализировать GPU: {error}");
                self.init = None;
                self.events.send(RenderEvent::GpuFailed(error));
            }
        }
    }

    /// Устройство потеряно — сносим всё, что на нём создано, и создаём новое. Главный поток
    /// по [`RenderEvent::DeviceLost`] пришлёт ресурсы заново, а до тех пор они копятся в
    /// `pending`, как при первом запуске.
    fn check_device(&mut self) {
        let Some(gpu) = &self.gpu else { return };
        let Some(reason) = gpu.lost.reason() else {
            return;
        };
        tracing::error!("Устройство GPU потеряно ({reason}), создаём новое");
        self.scene = None;
        self.post = None;
        self.text = None;
        self.sprites = None;
        self.game_ui = None;
        self.particles = None;
        self.decals = None;
        self.overlays = None;
        self.ui = None;
        self.timer = None;
        self.in_flight.clear();
        self.pool = crate::graph::TexturePool::default();
        self.ui_free.clear();
        for reply in self.screenshots.drain(..) {
            reply.send(Err("устройство GPU потеряно".to_owned()));
        }
        for capture in self.captures.drain(..) {
            capture
                .reply
                .send(Err("устройство GPU потеряно".to_owned()));
        }
        self.gpu = None;
        self.caps = GpuCaps::default();
        for counter in [
            &self.stats.gpu_meshes,
            &self.stats.gpu_textures,
            &self.stats.gpu_bytes,
        ] {
            counter.store(0, Ordering::Relaxed);
        }
        self.stats.gpu_tier.store(0, Ordering::Relaxed);
        let surface = self.target.as_mut().and_then(|target| {
            target.view_format = None;
            match &mut target.kind {
                TargetKind::Surface { surface, config } => {
                    *config = None;
                    Some(&*surface)
                }
                TargetKind::Offscreen { texture } => {
                    *texture = None;
                    None
                }
            }
        });
        if let Some(instance) = &self.instance {
            self.init = Some(GpuInit::start(instance, surface));
        }
        self.events.send(RenderEvent::DeviceLost(reason));
    }

    /// (Пере)настраивает цель отрисовки под текущий размер.
    fn configure(&mut self) {
        // Копируем до заимствования `gpu`: иначе `self.caps` и `self.gpu` спорят.
        let surface_view_formats = self.caps.surface_view_formats();
        let (Some(gpu), Some(target)) = (&self.gpu, &mut self.target) else {
            return;
        };
        let WindowSize { width, height } = target.size;
        if width == 0 || height == 0 {
            // Свёрнутое окно: настраивать цель нулевого размера нельзя
            target.view_format = None;
            return;
        }
        let view_format = match &mut target.kind {
            TargetKind::Surface { surface, config } => {
                let Some(mut new_config) = surface.get_default_config(&gpu.adapter, width, height)
                else {
                    tracing::error!("Surface несовместим с адаптером");
                    return;
                };
                // Fifo = вертикальная синхронизация: get_current_texture ждёт свободный кадр
                // экрана, и это задаёт темп потока рендера. Поддерживается везде.
                new_config.present_mode = wgpu::PresentMode::Fifo;
                new_config.desired_maximum_frame_latency = 2;
                let capabilities = surface.get_capabilities(&gpu.adapter);
                if capabilities.usages.contains(wgpu::TextureUsages::COPY_SRC) {
                    new_config.usage |= wgpu::TextureUsages::COPY_SRC; // для скриншотов
                }
                // На Web формат окна не sRGB. Рисуем через sRGB-«вид» той же текстуры, если
                // GPU умеет; иначе шейдер кодирует sRGB сам (флаг в uniform)
                let srgb = new_config.format.add_srgb_suffix();
                let format = if srgb != new_config.format && surface_view_formats {
                    new_config.view_formats.push(srgb);
                    srgb
                } else {
                    new_config.format
                };
                surface.configure(&gpu.device, &new_config);
                tracing::info!(
                    "Surface: {width}x{height}, {:?} (рисуем в {format:?})",
                    new_config.format
                );
                *config = Some(new_config);
                format
            }
            TargetKind::Offscreen { texture } => {
                let format = wgpu::TextureFormat::Rgba8UnormSrgb;
                *texture = Some(gpu.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("offscreen"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                }));
                tracing::info!("Offscreen: {width}x{height}, {format:?}");
                format
            }
        };
        target.view_format = Some(view_format);
        // Временные текстуры графа (глубина и т.п.) старого размера больше не нужны
        self.pool.retain_size((width, height));

        if self.scene.is_none() {
            self.create_renderers(view_format);
        }
        // Рендер (снова) готов рисовать: пропуски за время простоя не считаем
        self.snapshots.resync();
    }

    /// Первая настройка цели: рендеры сцены, постэффектов, текста и интерфейса под её формат.
    fn create_renderers(&mut self, view_format: wgpu::TextureFormat) {
        // HDR уже решён в `GpuCaps`: формат Rgba16Float, не тир compute.
        let hdr_ok = self.caps.hdr();
        let timestamps = self.caps.timestamps();
        let Some(gpu) = &self.gpu else { return };
        self.timer = crate::gpu_timer::GpuTimer::new(&gpu.device, &gpu.queue, timestamps);
        // HDR: сцена пишет линейный цвет в Rgba16Float, постэффекты сводят его в цель.
        // Без поддержки (часть GLES) — прежний путь: тональная компрессия в PBR-шейдере.
        self.post = if crate::post::RENDER_HDR.get() && hdr_ok {
            PostRenderer::new(&gpu.device, &gpu.queue, &self.shader_sources)
                .inspect_err(|error| tracing::error!("Постэффекты недоступны: {error}"))
                .ok()
        } else {
            None
        };
        let hdr = self.post.is_some();
        tracing::info!(
            "Рендер: HDR и постэффекты {}",
            if hdr {
                "включены"
            } else {
                "выключены"
            }
        );
        self.scene = Some(SceneRenderer::new(
            &gpu.device,
            &gpu.queue,
            if hdr { HDR_FORMAT } else { view_format },
            hdr,
            self.caps.vertex_storage(),
            self.caps.compute(),
            &self.shader_sources,
        ));
        self.text = TextRenderer::new(
            &gpu.device,
            &self.shader_sources,
            if hdr { HDR_FORMAT } else { view_format },
            hdr,
            view_format,
        )
        .inspect_err(|error| tracing::error!("Текст недоступен: {error}"))
        .ok();
        self.game_ui =
            crate::game_ui::GameUiRenderer::new(&gpu.device, &self.shader_sources, view_format)
                .inspect_err(|error| tracing::error!("Интерфейс игры недоступен: {error}"))
                .ok();
        self.sprites = crate::sprites::SpriteRenderer::new(
            &gpu.device,
            &self.shader_sources,
            if hdr { HDR_FORMAT } else { view_format },
            hdr,
        )
        .inspect_err(|error| tracing::error!("Спрайты недоступны: {error}"))
        .ok();
        self.particles = crate::particles::ParticleRenderer::new(
            &gpu.device,
            &self.shader_sources,
            if hdr { HDR_FORMAT } else { view_format },
            hdr,
        )
        .inspect_err(|error| tracing::error!("Частицы недоступны: {error}"))
        .ok();
        self.decals = crate::decals::DecalRenderer::new(
            &gpu.device,
            &self.shader_sources,
            if hdr { HDR_FORMAT } else { view_format },
            hdr,
        )
        .inspect_err(|error| tracing::error!("Декали недоступны: {error}"))
        .ok();
        self.overlays = crate::overlays::OverlayRenderer::new(
            &gpu.device,
            &self.shader_sources,
            if hdr { HDR_FORMAT } else { view_format },
            hdr,
        )
        .inspect_err(|error| tracing::error!("Наложения недоступны: {error}"))
        .ok();
        self.ui = Some(egui_wgpu::Renderer::new(
            &gpu.device,
            view_format,
            egui_wgpu::RendererOptions::default(),
        ));
        // Интерфейс после потери устройства: egui не пришлёт атлас шрифта заново
        if let (Some(ui), Some(gpu)) = (&mut self.ui, &self.gpu) {
            for (id, image) in &self.ui_images {
                ui.update_texture(&gpu.device, &gpu.queue, *id, image);
            }
        }
        // Ресурсы, пришедшие до готовности GPU
        for command in std::mem::take(&mut self.pending) {
            self.apply_resource(command);
        }
    }

    /// После отправки кадра: освобождение текстур интерфейса и статистика.
    fn finish_frame(&mut self, work_started: Instant, draw: crate::scene::DrawStats) {
        if let Some(ui) = &mut self.ui {
            for id in self.ui_free.drain(..) {
                ui.free_texture(&id);
            }
        }
        let work = u64::try_from(work_started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.stats.frame_cpu_nanos.store(work, Ordering::Relaxed);
        self.stats
            .drawn
            .store(u64::from(draw.drawn), Ordering::Relaxed);
        self.stats
            .draw_calls
            .store(u64::from(draw.draw_calls), Ordering::Relaxed);
        self.stats
            .culled
            .store(u64::from(draw.culled), Ordering::Relaxed);
        self.stats
            .skin_compute
            .store(u64::from(draw.skin_compute), Ordering::Relaxed);
        self.stats.frames_rendered.fetch_add(1, Ordering::Relaxed);
        if let Some(timer) = &self.timer {
            let [shadow, scene, post, ui, contour] = timer.results;
            self.stats
                .gpu_contour_us
                .store(contour.unwrap_or(u64::MAX), Ordering::Relaxed);
            self.stats
                .gpu_shadow_us
                .store(shadow.unwrap_or(u64::MAX), Ordering::Relaxed);
            self.stats
                .gpu_scene_us
                .store(scene.unwrap_or(u64::MAX), Ordering::Relaxed);
            self.stats
                .gpu_post_us
                .store(post.unwrap_or(u64::MAX), Ordering::Relaxed);
            self.stats
                .gpu_ui_us
                .store(ui.unwrap_or(u64::MAX), Ordering::Relaxed);
        }
    }

    /// Рисует кадр. `false` — кадр не нарисован (не готово, окно скрыто и т.п.).
    /// Взять последний опубликованный снимок кадра. Вызывать **до** `process_commands`:
    /// логика шлёт команды (новые меши, атлас шрифта интерфейса) раньше, чем публикует
    /// снимок, который на них ссылается, — тогда к разбору команд всё нужное снимку уже в
    /// очереди. В обратном порядке снимок мог обогнать команды, и кадр рисовался без
    /// ресурсов (`Missing texture` у egui в первых кадрах на Android).
    pub fn latch_snapshot(&mut self) {
        self.snapshots.take();
        self.stats
            .snapshots_skipped
            .store(self.snapshots.skipped(), Ordering::Relaxed);
    }

    /// Кадр окна (или offscreen-цели) и снимки с камер (ИГ-18). `false` — кадр окна не
    /// нарисован (окно скрыто, инициализация): потоку незачем крутиться.
    pub fn render_frame(&mut self) -> bool {
        let drawn = self.render_target_frame();
        if !drawn && !self.screenshots.is_empty() && self.gpu.is_some() {
            // Окно скрыто (свёрнуто, перекрыто): кадра экрана не будет, ждать его скриншоту
            // бесполезно. Снимаем без окна — с камеры кадра, но без интерфейса
            if let Some(size) = self.target.as_ref().map(|target| target.size) {
                for reply in self.screenshots.drain(..) {
                    self.captures.push(Capture {
                        camera: None,
                        size,
                        reply,
                    });
                }
            }
        }
        if !self.captures.is_empty() {
            self.render_captures();
        }
        drawn
    }

    /// Снимки с камер: каждый — свой проход графа в свою текстуру и своя отправка GPU.
    /// Отдельная отправка обязательна: буферы кадра (камера, экземпляры) пишутся через
    /// очередь, и второй проход в том же энкодере затёр бы данные первого.
    fn render_captures(&mut self) {
        let captures = std::mem::take(&mut self.captures);
        let format = self.target.as_ref().and_then(|target| target.view_format);
        let (Some(gpu), Some(scene), Some(format)) = (&self.gpu, &mut self.scene, format) else {
            for capture in captures {
                capture
                    .reply
                    .send(Err("рендер ещё не готов: нет GPU или цели".to_owned()));
            }
            return;
        };
        let snapshot = self.snapshots.current();
        for capture in captures {
            let _zone = tracing::trace_span!("capture").entered();
            let max = gpu.device.limits().max_texture_dimension_2d;
            let WindowSize { width, height } = capture.size;
            if width == 0 || height == 0 || width > max || height > max {
                capture.reply.send(Err(format!(
                    "размер снимка {width}×{height}: нужно от 1 до {max}"
                )));
                continue;
            }
            // Своя камера — копия снимка кадра с другой камерой. Снимки редки, копия дешевле
            // переделки графа под несколько камер (Б-09)
            let replaced;
            let shot_snapshot = match capture.camera {
                Some(camera) => {
                    let mut copy = snapshot.clone();
                    copy.camera = Some(camera);
                    // Экранный текст и подписи над точками посчитаны для главной камеры:
                    // в кадре со своего ракурса они встали бы мимо и дали ложную разницу
                    copy.text.overlay.clear();
                    // И интерфейс игры: кадр — сцена для «было / стало», не экран
                    copy.game_ui.clear();
                    replaced = copy;
                    &replaced
                }
                None => snapshot,
            };
            let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("capture"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let mut encoder = gpu
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("capture"),
                });
            scene.flush_uploads(&gpu.device, &mut encoder);
            let inputs = FrameInputs {
                gpu,
                view: &view,
                view_format: format,
                size: capture.size,
                snapshot: shot_snapshot,
                alpha: shot_snapshot.alpha(Instant::now()),
                timer: None,
            };
            let (_, ui_commands) = execute_graph(
                &inputs,
                &mut encoder,
                scene,
                self.post.as_mut(),
                self.text.as_mut(),
                self.sprites.as_mut(),
                self.particles.as_mut(),
                (self.decals.as_mut(), self.overlays.as_mut()),
                self.game_ui.as_mut(),
                None, // интерфейс не снимаем: кадр сцены, а не экрана
                &mut self.pool,
            );
            let readback = crate::screenshot::copy_to_buffer(&gpu.device, &mut encoder, &texture);
            scene.finish_uploads(&encoder);
            gpu.queue
                .submit(ui_commands.into_iter().chain([encoder.finish()]));
            capture.reply.send(readback.read(&gpu.device));
        }
    }

    /// Кадр цели: окна или offscreen-текстуры.
    fn render_target_frame(&mut self) -> bool {
        if !self.can_render() {
            return false;
        }
        let _zone = tracing::trace_span!("render_frame").entered();

        // [Rust] Выше проверено, что всё есть, но компилятор об этом не знает:
        // `let ... else` достаёт значения или выходит из функции.
        let (Some(gpu), Some(target), Some(scene)) = (&self.gpu, &self.target, &mut self.scene)
        else {
            return false;
        };
        let Some(view_format) = target.view_format else {
            return false;
        };

        // Цель: кадр окна или offscreen-текстура
        let acquire_started = Instant::now();
        let surface_frame = match &target.kind {
            TargetKind::Surface { surface, .. } => match acquire(surface) {
                Acquired::Frame(frame) => Some(frame),
                Acquired::Skip => return false,
                Acquired::Reconfigure => {
                    self.configure();
                    return false;
                }
            },
            TargetKind::Offscreen { .. } => None,
        };
        let waited = acquire_started.elapsed();
        if waited.as_millis() > 100 {
            tracing::debug!("Рендер: ожидание кадра экрана {waited:?}");
        }
        let work_started = Instant::now();
        let texture = match (&surface_frame, &target.kind) {
            (Some(frame), _) => &frame.texture,
            (
                None,
                TargetKind::Offscreen {
                    texture: Some(texture),
                },
            ) => texture,
            _ => return false,
        };
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(view_format),
            ..Default::default()
        });

        let snapshot = self.snapshots.current();
        let alpha = snapshot.alpha(Instant::now());
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });
        scene.flush_uploads(&gpu.device, &mut encoder);
        publish_gpu(&self.stats, scene);
        if let Some(timer) = &mut self.timer {
            timer.collect(&gpu.device);
        }
        let inputs = FrameInputs {
            gpu,
            view: &view,
            view_format,
            size: target.size,
            snapshot,
            alpha,
            timer: self.timer.as_ref(),
        };
        let (draw, ui_commands) = execute_graph(
            &inputs,
            &mut encoder,
            scene,
            self.post.as_mut(),
            self.text.as_mut(),
            self.sprites.as_mut(),
            self.particles.as_mut(),
            (self.decals.as_mut(), self.overlays.as_mut()),
            self.game_ui.as_mut(),
            self.ui.as_mut(),
            &mut self.pool,
        );
        let timer_slot = self.timer.as_ref().and_then(|t| t.resolve(&mut encoder));
        let readback = (!self.screenshots.is_empty())
            .then(|| crate::screenshot::copy_to_buffer(&gpu.device, &mut encoder, texture));
        submit_present(
            gpu,
            scene,
            &mut self.screenshots,
            self.timer.as_ref(),
            &mut self.in_flight,
            Present {
                encoder,
                ui_commands,
                readback,
                surface_frame,
                timer_slot,
            },
        );
        self.finish_frame(work_started, draw);
        engine_platform::profiling::render_frame_mark();
        true
    }
}

struct Present {
    encoder: wgpu::CommandEncoder,
    ui_commands: Vec<wgpu::CommandBuffer>,
    readback: Option<crate::screenshot::Readback>,
    surface_frame: Option<wgpu::SurfaceTexture>,
    timer_slot: Option<usize>,
}

/// Сколько кадров GPU может отставать от процессора: третий ждёт, пока GPU закончит первый.
const FRAMES_IN_FLIGHT: usize = 2;

/// Отправка кадра. Пояс заливки закрывается здесь: копии уже записаны в энкодер.
fn submit_present(
    gpu: &Gpu,
    scene: &mut SceneRenderer,
    screenshots: &mut Vec<ReplySender<Result<Screenshot, String>>>,
    timer: Option<&crate::gpu_timer::GpuTimer>,
    in_flight: &mut std::collections::VecDeque<wgpu::SubmissionIndex>,
    present: Present,
) {
    let _zone = tracing::trace_span!("submit_present").entered();
    let Present {
        encoder,
        ui_commands,
        readback,
        surface_frame,
        timer_slot,
    } = present;
    scene.finish_uploads(&encoder);
    let index = gpu
        .queue
        .submit(ui_commands.into_iter().chain([encoder.finish()]));
    in_flight.push_back(index);
    // Не больше FRAMES_IN_FLIGHT кадров в очереди GPU (с окном так держит и показ на экране)
    while in_flight.len() > FRAMES_IN_FLIGHT {
        if let Some(oldest) = in_flight.pop_front() {
            let _zone = tracing::trace_span!("wait_gpu").entered();
            let _ = gpu.device.poll(wgpu::PollType::Wait {
                submission_index: Some(oldest),
                timeout: None,
            });
        }
    }
    if let Some(readback) = readback {
        let result = readback.read(&gpu.device);
        for reply in screenshots.drain(..) {
            reply.send(result.clone());
        }
    }
    if let Some(frame) = surface_frame {
        gpu.queue.present(frame);
    }
    if let (Some(timer), Some(slot)) = (timer, timer_slot) {
        timer.after_submit(slot);
    }
}

/// Обновить копию текстуры интерфейса: целиком или прямоугольником внутри.
fn remember_ui_texture(
    images: &mut std::collections::HashMap<egui::TextureId, egui::epaint::ImageDelta>,
    id: egui::TextureId,
    delta: &egui::epaint::ImageDelta,
) {
    let Some([x, y]) = delta.pos else {
        images.insert(id, delta.clone());
        return;
    };
    let Some(full) = images.get_mut(&id) else {
        return;
    };
    let egui::ImageData::Color(target) = &mut full.image;
    let egui::ImageData::Color(patch) = &delta.image;
    let target = Arc::make_mut(target);
    let [width, _] = target.size;
    let [patch_width, patch_height] = patch.size;
    for row in 0..patch_height {
        let dst = (y + row) * width + x;
        let src = row * patch_width;
        if let (Some(dst), Some(src)) = (
            target.pixels.get_mut(dst..dst + patch_width),
            patch.pixels.get(src..src + patch_width),
        ) {
            dst.copy_from_slice(src);
        }
    }
}

enum Acquired {
    Frame(wgpu::SurfaceTexture),
    Skip,
    Reconfigure,
}

/// Следующий кадр окна. Здесь поток ждёт свободный кадр экрана (vsync).
fn acquire(surface: &wgpu::Surface<'static>) -> Acquired {
    let acquired = {
        let _zone = tracing::trace_span!("acquire_frame").entered();
        surface.get_current_texture()
    };
    match acquired {
        wgpu::CurrentSurfaceTexture::Success(frame)
        | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => Acquired::Frame(frame),
        wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
            tracing::debug!("Рендер: кадр экрана недоступен (окно скрыто или таймаут)");
            Acquired::Skip
        }
        wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
            tracing::warn!("Surface устарел, перенастраиваем");
            Acquired::Reconfigure
        }
        wgpu::CurrentSurfaceTexture::Validation => {
            tracing::error!("Ошибка валидации при получении кадра");
            Acquired::Skip
        }
    }
}

/// Интерфейс поверх сцены. Возвращает командные буферы egui (загрузка вершин),
/// которые нужно отправить раньше основного.
fn render_ui(
    ui: &mut egui_wgpu::Renderer,
    gpu: &Gpu,
    encoder: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    size: WindowSize,
    frame: &crate::ui::UiFrame,
    timestamps: Option<wgpu::RenderPassTimestampWrites<'_>>,
) -> Vec<wgpu::CommandBuffer> {
    if frame.primitives.is_empty() {
        return Vec::new();
    }
    let _zone = tracing::trace_span!("render_ui").entered();
    let screen = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [size.width, size.height],
        pixels_per_point: frame.pixels_per_point,
    };
    let commands = ui.update_buffers(&gpu.device, &gpu.queue, encoder, &frame.primitives, &screen);
    let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("ui"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load, // поверх сцены
                store: wgpu::StoreOp::Store,
            },
        })],
        timestamp_writes: timestamps,
        ..Default::default()
    });
    // [Rust] egui-wgpu требует проход с временем жизни 'static. `forget_lifetime` снимает
    // привязку прохода к encoder — wgpu сам проверит порядок во время выполнения.
    let mut pass = pass.forget_lifetime();
    ui.render(&mut pass, &frame.primitives, &screen);
    commands
}

/// Всё, что нужно проходам кадра, кроме изменяемых частей рендера.
struct FrameInputs<'a> {
    gpu: &'a Gpu,
    view: &'a wgpu::TextureView,
    view_format: wgpu::TextureFormat,
    size: WindowSize,
    snapshot: &'a FrameSnapshot,
    alpha: f32,
    timer: Option<&'a crate::gpu_timer::GpuTimer>,
}

/// Строит граф кадра и выполняет проходы по порядку. Сюда добавляются новые проходы
/// (тени и т.п.): ресурс + проход в графе + ветка в `match`.
///
/// С HDR: сцена → декали → частицы → спрайты → текст в мире → `hdr` → bloom →
/// тональная компрессия → (`ldr` → FXAA или SMAA: края → веса → смешивание) → подписи →
/// интерфейс.
/// Без HDR: сцена → декали → частицы → спрайты → текст в мире → подписи → интерфейс.
#[allow(clippy::too_many_lines, clippy::too_many_arguments)] // один `match` по проходам — читается целиком
fn execute_graph(
    frame: &FrameInputs<'_>,
    encoder: &mut wgpu::CommandEncoder,
    scene: &mut SceneRenderer,
    mut post: Option<&mut PostRenderer>,
    mut text: Option<&mut TextRenderer>,
    mut sprites: Option<&mut crate::sprites::SpriteRenderer>,
    mut particles: Option<&mut crate::particles::ParticleRenderer>,
    // Проекции на кадр: декали и наложения (ИГ-06)
    (mut decals, mut overlays): (
        Option<&mut crate::decals::DecalRenderer>,
        Option<&mut crate::overlays::OverlayRenderer>,
    ),
    mut game_ui: Option<&mut crate::game_ui::GameUiRenderer>,
    mut ui: Option<&mut egui_wgpu::Renderer>,
    pool: &mut crate::graph::TexturePool,
) -> (crate::scene::DrawStats, Vec<wgpu::CommandBuffer>) {
    let gpu = frame.gpu;
    let mut settings = frame.snapshot.post;
    // Тональную компрессию задаёт стиль кадра (ИГ-02): для полос — мягче ACES
    settings.tonemap = frame.snapshot.style.tonemap;
    // SMAA не создался — сглаживает FXAA
    if settings.smaa && post.as_ref().is_none_or(|p| p.smaa.is_none()) {
        settings.smaa = false;
        settings.fxaa = true;
    }
    let sampled = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    let desc = |format, scale| TextureDesc {
        format,
        usage: sampled,
        scale,
    };

    let mut graph = RenderGraph::default();
    let target = graph.import("target");
    // Декаль читает глубину как текстуру. Без декалей вложение только для теста глубины:
    // лишняя возможность чтения заставляет мобильный GPU сбросить тайловую память.
    // Экранный контур (ИГ-03) тоже читает глубину — только с HDR, где есть его проход
    let contour = frame.snapshot.style.contour.is_some()
        && post.as_ref().is_some_and(|p| p.contour.is_some());
    let projected =
        !frame.snapshot.decals.items.is_empty() || !frame.snapshot.overlays.items.is_empty();
    let depth_usage = if !projected && !contour {
        wgpu::TextureUsages::RENDER_ATTACHMENT
    } else {
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING
    };
    let depth = graph.transient(
        "depth",
        TextureDesc {
            format: DEPTH_FORMAT,
            usage: depth_usage,
            scale: 0,
        },
    );
    // [Rust] Ресурсы постэффектов есть только с HDR — `Option` вместо «пустых» id
    let hdr = post
        .is_some()
        .then(|| graph.transient("hdr", desc(HDR_FORMAT, 0)));
    let mut bloom = [None; BLOOM_LEVELS];
    let mut bloom_up = [None; BLOOM_LEVELS - 1];
    let mut ldr = None;
    let mut smaa_edges = None;
    let mut smaa_weights = None;
    // Карта теней живёт в SceneRenderer (массив слоёв, свой размер) — в графе она
    // «внешний» ресурс: граф только упорядочивает запись (тени) и чтение (сцена)
    let shadow_map = graph.import("shadow_map");
    graph.add_pass(PassKind::Shadow, &[], &[shadow_map]);
    match hdr {
        None => graph.add_pass(PassKind::Scene, &[shadow_map], &[target, depth]),
        Some(hdr) => {
            graph.add_pass(PassKind::Scene, &[shadow_map], &[hdr, depth]);
            let mut glow = None;
            if settings.bloom {
                // Уровень i — 1/2^(i+1) кадра
                for level in 0..BLOOM_LEVELS {
                    #[allow(clippy::cast_possible_truncation)] // уровней единицы
                    let id =
                        graph.transient(BLOOM_NAMES[level], desc(HDR_FORMAT, level as u32 + 1));
                    let source = if level == 0 {
                        hdr
                    } else {
                        bloom[level - 1].unwrap_or(hdr)
                    };
                    #[allow(clippy::cast_possible_truncation)]
                    graph.add_pass(PassKind::BloomDown(level as u8), &[source], &[id]);
                    bloom[level] = Some(id);
                }
                // Сверху вниз: up[i] = увеличенный (up[i+1] или bloom[последний]) + bloom[i]
                let mut smaller = bloom[BLOOM_LEVELS - 1];
                for level in (0..BLOOM_LEVELS - 1).rev() {
                    #[allow(clippy::cast_possible_truncation)]
                    let id =
                        graph.transient(BLOOM_UP_NAMES[level], desc(HDR_FORMAT, level as u32 + 1));
                    let reads: Vec<_> = [smaller, bloom[level]].into_iter().flatten().collect();
                    #[allow(clippy::cast_possible_truncation)]
                    graph.add_pass(PassKind::BloomUp(level as u8), &reads, &[id]);
                    bloom_up[level] = Some(id);
                    smaller = Some(id);
                }
                glow = bloom_up[0];
            }
            let tonemap_out = if settings.antialiasing() {
                let id = graph.transient("ldr", desc(LDR_FORMAT, 0));
                ldr = Some(id);
                id
            } else {
                target
            };
            let reads: Vec<_> = [Some(hdr), glow].into_iter().flatten().collect();
            graph.add_pass(PassKind::Tonemap, &reads, &[tonemap_out]);
            if let Some(ldr) = ldr {
                if settings.smaa {
                    let edges = graph.transient("smaa_edges", desc(crate::smaa::EDGES_FORMAT, 0));
                    let weights =
                        graph.transient("smaa_weights", desc(crate::smaa::WEIGHTS_FORMAT, 0));
                    graph.add_pass(PassKind::SmaaEdges, &[ldr], &[edges]);
                    graph.add_pass(PassKind::SmaaWeights, &[edges], &[weights]);
                    graph.add_pass(PassKind::SmaaBlend, &[ldr, weights], &[target]);
                    smaa_edges = Some(edges);
                    smaa_weights = Some(weights);
                } else {
                    graph.add_pass(PassKind::Fxaa, &[ldr], &[target]);
                }
            }
        }
    }
    // Декали и частицы пишут тот же цвет, что сцена, и читают её глубину. Добавляем до
    // спрайтов: при двух записях в одну цель порядок добавления решает, кто сверху.
    // Постэффекты эту цель читают, поэтому всё равно идут после.
    let size = (frame.size.width, frame.size.height);
    if let Some(decals) = decals.as_deref_mut() {
        decals.prepare(&gpu.device, &gpu.queue, frame.snapshot, size, frame.alpha);
        if decals.has() {
            graph.add_pass(PassKind::Decals, &[depth], &[hdr.unwrap_or(target)]);
        }
    }
    // Контур — после декалей (линия поверх них), до частиц (дым не обводится)
    if let (true, Some(hdr), Some(contour)) = (
        contour,
        hdr,
        post.as_deref_mut().and_then(|p| p.contour.as_mut()),
    ) {
        contour.prepare(&gpu.queue, frame.snapshot, size, frame.alpha);
        if contour.has() {
            graph.add_pass(PassKind::Contour, &[depth], &[hdr]);
        }
    }
    // Наложения — после декалей: клетка и путь поверх пятен на земле
    if let Some(overlays) = overlays.as_deref_mut() {
        overlays.prepare(&gpu.device, &gpu.queue, frame.snapshot, size, frame.alpha);
        if overlays.has() {
            graph.add_pass(PassKind::Overlays, &[depth], &[hdr.unwrap_or(target)]);
        }
    }
    if let Some(particles) = particles.as_deref_mut() {
        particles.prepare(&gpu.device, &gpu.queue, frame.snapshot, size, frame.alpha);
        if particles.has() {
            graph.add_pass(PassKind::Particles, &[depth], &[hdr.unwrap_or(target)]);
        }
    }
    let sprite_list = &frame.snapshot.sprites;
    if let Some(sprites) = sprites.as_deref_mut() {
        #[allow(clippy::cast_precision_loss)]
        let aspect = size.0 as f32 / size.1.max(1) as f32;
        sprites.prepare(&gpu.device, &gpu.queue, sprite_list, aspect, frame.alpha);
        if sprites.has() {
            graph.add_pass(PassKind::Sprites, &[], &[hdr.unwrap_or(target)]);
        }
    }
    // Текст. В мире — в кадр сцены (HDR или цель) поверх неё, читая глубину; проходы
    // постэффектов читают этот кадр, поэтому идут после. Подписи и экранный текст пишут цель
    // без чтения: среди пишущих в цель решает порядок добавления — после постэффектов,
    // до интерфейса.
    let text_frame = &frame.snapshot.text;
    if let Some(text) = text.as_deref_mut() {
        let view_proj = crate::scene::camera_view_proj(frame.snapshot, size, frame.alpha);
        text.prepare(&gpu.device, &gpu.queue, text_frame, &view_proj, size);
    }
    let world_text = text.as_ref().is_some_and(|t| t.has(TextLayer::World));
    if world_text {
        graph.add_pass(PassKind::TextWorld, &[depth], &[hdr.unwrap_or(target)]);
    }
    if text.as_ref().is_some_and(|t| t.has(TextLayer::Overlay)) {
        graph.add_pass(PassKind::TextOverlay, &[], &[target]);
    }
    // Интерфейс игры (ИГ-09а): поверх экранного текста, под отладочным egui
    let game_ui_frame = &frame.snapshot.game_ui;
    if !game_ui_frame.is_empty()
        && let Some(game_ui) = game_ui.as_deref_mut()
    {
        game_ui.prepare(&gpu.device, &gpu.queue, game_ui_frame, size);
        if let Some(text) = text.as_deref_mut() {
            text.prepare_ui(&gpu.device, &gpu.queue, game_ui_frame.glyphs());
        }
        graph.add_pass(PassKind::GameUi, &[], &[target]);
    }
    // Интерфейс читает цель (рисует поверх), поэтому идёт после всех, кто её пишет
    graph.add_pass(PassKind::Ui, &[target], &[target]);
    let order = graph.compile(target).unwrap_or_else(|error| {
        tracing::error!("Render graph: {error}");
        Vec::new()
    });
    let transients: std::collections::HashMap<_, _> = graph
        .transients()
        .map(|(id, name, desc)| (id, pool.get(&gpu.device, name, desc, size)))
        .collect();
    let view = |id: Option<crate::graph::ResourceId>| id.map(|id| &transients[&id]);

    if let Some(post) = &post {
        // Выход в sRGB-текстуру — оборудование само кодирует, шейдер пишет линейные значения
        let tonemap_linear = !settings.antialiasing() && frame.view_format.is_srgb();
        post.write_params(
            &gpu.queue,
            &settings,
            tonemap_linear,
            frame.view_format.is_srgb(),
        );
        if let Some(smaa) = post.smaa.as_ref().filter(|_| settings.smaa) {
            smaa.write_params(&gpu.queue, size, frame.view_format.is_srgb());
        }
    }
    // Первый и последний проход цепочки постэффектов — для замера её времени целиком
    let post_passes: Vec<PassKind> = order
        .iter()
        .copied()
        .filter(|p| {
            matches!(
                p,
                PassKind::BloomDown(_)
                    | PassKind::BloomUp(_)
                    | PassKind::Tonemap
                    | PassKind::Fxaa
                    | PassKind::SmaaEdges
                    | PassKind::SmaaWeights
                    | PassKind::SmaaBlend
            )
        })
        .collect();
    let post_timestamps = |pass: PassKind| {
        frame.timer.and_then(|t| {
            t.post_writes(
                post_passes.first() == Some(&pass),
                post_passes.last() == Some(&pass),
            )
        })
    };

    let mut draw = scene.prepare(&gpu.device, &gpu.queue, size, frame.snapshot, frame.alpha);
    scene.dispatch_skin(encoder);
    let mut ui_commands = Vec::new();
    for pass in order {
        let _zone = tracing::trace_span!("pass", ?pass).entered();
        // [Rust] Не замыкание, а функция `post_pass`: у замыкания нельзя записать, что
        // результат живёт столько же, сколько ссылки-аргументы (`'a` в сигнатуре функции).
        let stamps = post_timestamps(pass);
        // [Rust] `post.as_deref_mut()` даёт `Option<&mut PostRenderer>` на время прохода,
        // не забирая значение из `post` — следующий проход тоже его получит.
        match pass {
            PassKind::Shadow => {
                scene.render_shadows(
                    encoder,
                    frame.snapshot,
                    frame.timer.and_then(|t| t.writes(PassKind::Shadow)),
                );
            }
            PassKind::Scene => {
                let keep_depth = world_text
                    || contour
                    || !frame.snapshot.particles.items.is_empty()
                    || !frame.snapshot.decals.items.is_empty()
                    || !frame.snapshot.overlays.items.is_empty();
                let target = crate::scene::FrameTarget {
                    color: view(hdr).unwrap_or(frame.view),
                    depth: &transients[&depth],
                    timestamps: frame.timer.and_then(|t| t.writes(PassKind::Scene)),
                    keep_depth,
                };
                scene.render(encoder, &target, frame.snapshot, frame.alpha, &mut draw);
            }
            PassKind::BloomDown(level) => {
                let level = usize::from(level);
                let (Some(post), Some(source), Some(out)) = (
                    post.as_deref_mut(),
                    if level == 0 {
                        view(hdr)
                    } else {
                        view(bloom[level - 1])
                    },
                    view(bloom[level]),
                ) else {
                    continue;
                };
                let entry = if level == 0 {
                    "fs_bloom_prefilter"
                } else {
                    "fs_bloom_down"
                };
                post.run(
                    &gpu.device,
                    encoder,
                    &post_pass(entry, source, None, (out, HDR_FORMAT), stamps),
                );
            }
            PassKind::BloomUp(level) => {
                let level = usize::from(level);
                let smaller = if level + 1 == BLOOM_LEVELS - 1 {
                    bloom[level + 1]
                } else {
                    bloom_up[level + 1]
                };
                let (Some(post), Some(source), Some(same), Some(out)) = (
                    post.as_deref_mut(),
                    view(smaller),
                    view(bloom[level]),
                    view(bloom_up[level]),
                ) else {
                    continue;
                };
                post.run(
                    &gpu.device,
                    encoder,
                    &post_pass("fs_bloom_up", source, Some(same), (out, HDR_FORMAT), stamps),
                );
            }
            PassKind::Tonemap => {
                let (Some(post), Some(source)) = (post.as_deref_mut(), view(hdr)) else {
                    continue;
                };
                let (out, format) = match view(ldr) {
                    Some(ldr) => (ldr, LDR_FORMAT),
                    None => (frame.view, frame.view_format),
                };
                let glow = view(bloom_up[0]);
                post.run(
                    &gpu.device,
                    encoder,
                    &post_pass("fs_tonemap", source, glow, (out, format), stamps),
                );
            }
            PassKind::Fxaa => {
                let (Some(post), Some(source)) = (post.as_deref_mut(), view(ldr)) else {
                    continue;
                };
                post.run(
                    &gpu.device,
                    encoder,
                    &post_pass(
                        "fs_fxaa",
                        source,
                        None,
                        (frame.view, frame.view_format),
                        stamps,
                    ),
                );
            }
            PassKind::SmaaEdges | PassKind::SmaaWeights | PassKind::SmaaBlend => {
                let Some(smaa) = post.as_deref_mut().and_then(|p| p.smaa.as_mut()) else {
                    continue;
                };
                // Каждому проходу — только его входы: цель прохода нельзя одновременно читать
                let (stage, out, format, inputs) = match pass {
                    PassKind::SmaaEdges => (
                        crate::smaa::SmaaStage::Edges,
                        view(smaa_edges),
                        crate::smaa::EDGES_FORMAT,
                        (view(ldr), None, None),
                    ),
                    PassKind::SmaaWeights => (
                        crate::smaa::SmaaStage::Weights,
                        view(smaa_weights),
                        crate::smaa::WEIGHTS_FORMAT,
                        (None, view(smaa_edges), None),
                    ),
                    _ => (
                        crate::smaa::SmaaStage::Blend,
                        Some(frame.view),
                        frame.view_format,
                        (view(ldr), None, view(smaa_weights)),
                    ),
                };
                let Some(out) = out else {
                    continue;
                };
                smaa.run(
                    &gpu.device,
                    encoder,
                    &crate::smaa::SmaaPass {
                        stage,
                        color: inputs.0,
                        edges: inputs.1,
                        weights: inputs.2,
                        target: out,
                        target_format: format,
                        timestamps: stamps,
                    },
                );
            }
            PassKind::Contour => {
                if let (Some(contour), Some(color)) =
                    (post.as_deref().and_then(|p| p.contour.as_ref()), view(hdr))
                {
                    contour.render(
                        &gpu.device,
                        encoder,
                        color,
                        &transients[&depth],
                        frame.timer.and_then(|t| t.writes(PassKind::Contour)),
                    );
                }
            }
            PassKind::Decals => {
                if let Some(decals) = decals.as_deref_mut() {
                    let color = view(hdr).unwrap_or(frame.view);
                    decals.render(&gpu.device, encoder, color, &transients[&depth], scene);
                }
            }
            PassKind::Overlays => {
                if let Some(overlays) = overlays.as_deref() {
                    let color = view(hdr).unwrap_or(frame.view);
                    overlays.render(&gpu.device, encoder, color, &transients[&depth]);
                }
            }
            PassKind::Particles => {
                if let Some(particles) = particles.as_deref_mut() {
                    let color = view(hdr).unwrap_or(frame.view);
                    particles.render(
                        &gpu.device,
                        encoder,
                        color,
                        &transients[&depth],
                        scene,
                        world_text,
                    );
                }
            }
            PassKind::Sprites => {
                if let Some(sprites) = sprites.as_deref_mut() {
                    let color = view(hdr).unwrap_or(frame.view);
                    sprites.render(&gpu.device, encoder, color, scene);
                }
            }
            PassKind::TextWorld => {
                if let Some(text) = text.as_deref() {
                    let color = view(hdr).unwrap_or(frame.view);
                    text.render(encoder, TextLayer::World, color, Some(&transients[&depth]));
                }
            }
            PassKind::TextOverlay => {
                if let Some(text) = text.as_deref() {
                    text.render(encoder, TextLayer::Overlay, frame.view, None);
                }
            }
            PassKind::GameUi => {
                if let Some(game_ui) = game_ui.as_deref() {
                    game_ui.render(
                        &gpu.device,
                        encoder,
                        frame.view,
                        size,
                        &frame.snapshot.game_ui,
                        scene,
                        text.as_deref(),
                    );
                }
            }
            PassKind::Ui => {
                if let Some(ui) = ui.as_deref_mut() {
                    ui_commands = render_ui(
                        ui,
                        gpu,
                        encoder,
                        frame.view,
                        frame.size,
                        &frame.snapshot.ui,
                        frame.timer.and_then(|t| t.writes(PassKind::Ui)),
                    );
                }
            }
        }
    }
    (draw, ui_commands)
}

fn post_pass<'a>(
    entry: &'static str,
    source: &'a wgpu::TextureView,
    bloom: Option<&'a wgpu::TextureView>,
    (target, target_format): (&'a wgpu::TextureView, wgpu::TextureFormat),
    timestamps: Option<wgpu::RenderPassTimestampWrites<'a>>,
) -> PostPass<'a> {
    PostPass {
        entry,
        source,
        bloom,
        target,
        target_format,
        timestamps,
    }
}
