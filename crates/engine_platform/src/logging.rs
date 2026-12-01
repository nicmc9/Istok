//! Логи на `tracing` с выводом, родным для каждой платформы.
//!
//! | Платформа | Куда | Как смотреть |
//! |-----------|------|--------------|
//! | macOS, Linux, iOS-симулятор | stderr | терминал |
//! | Android | logcat | `adb logcat -s engine` |
//! | iOS-устройство | `os_log` | `Console.app`, Xcode |
//! | Web | консоль браузера | инструменты разработчика (F12) |
//!
//! Логи сторонних библиотек, которые пишут через крейт `log` (`wgpu`, `winit`), автоматически
//! перенаправляются в `tracing`.
//!
//! Последние записи (под тем же фильтром) копятся в кольцевом буфере — их показывает
//! консоль движка (Б-19): на телефоне без компьютера logcat и Xcode не посмотреть.

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer, Registry, reload};

/// Фильтр по умолчанию. Шумные библиотеки — только предупреждения.
/// Синтаксис: `уровень,модуль=уровень,...` (как переменная `RUST_LOG`).
pub const DEFAULT_LOG_FILTER: &str = "info,wgpu_core=warn,wgpu_hal=warn,naga=warn,bevy_ecs=warn,winit=warn,winit::platform_impl::android=error";

// Ручка для замены фильтра на лету (из CVar `log.filter` или консоли).
// [Rust] `OnceLock` — глобальная переменная, которая инициализируется один раз и потом
// только читается. Потокобезопасна, аналог `static` + `std::call_once`.
static FILTER: OnceLock<reload::Handle<EnvFilter, Registry>> = OnceLock::new();

/// Включает логи. Безопасно вызывать повторно. Фильтр берётся из `RUST_LOG`,
/// а если её нет — [`DEFAULT_LOG_FILTER`].
pub fn init_logging() {
    FILTER.get_or_init(install);
}

/// Меняет фильтр логов на лету. Пример: `"info,engine_render=debug"`.
pub fn set_log_filter(filter: &str) -> Result<(), String> {
    let filter = EnvFilter::try_new(filter).map_err(|e| e.to_string())?;
    let handle = FILTER.get().ok_or("логи ещё не инициализированы")?;
    handle.reload(filter).map_err(|e| e.to_string())
}

fn install() -> reload::Handle<EnvFilter, Registry> {
    #[cfg(target_arch = "wasm32")]
    console_error_panic_hook::set_once();

    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(DEFAULT_LOG_FILTER));
    let (filter, handle) = reload::Layer::new(filter);

    // [Rust] Подписчик собирается из слоёв (layer), как конвейер: каждый слой получает
    // события и решает, что с ними делать. Фильтр здесь стоит только на выводе логов —
    // профайлер (если включён) видит все зоны, независимо от уровня логов.
    let subscriber =
        tracing_subscriber::registry().with(output_layer().and_then(TailLayer).with_filter(filter));
    #[cfg(feature = "profiling")]
    let subscriber = subscriber.with(crate::profiling::layer());

    // try_init заодно подключает мост `log` → `tracing`
    if let Err(error) = subscriber.try_init() {
        eprintln!("Логи уже настроены другим подписчиком: {error}");
    }
    install_panic_hook();
    handle
}

#[cfg(not(any(target_os = "android", target_arch = "wasm32", target_os = "ios")))]
fn output_layer() -> impl Layer<Registry> + Send + Sync {
    tracing_subscriber::fmt::layer().with_writer(std::io::stderr)
}

#[cfg(all(target_os = "ios", target_abi = "sim"))]
fn output_layer() -> impl Layer<Registry> + Send + Sync {
    tracing_subscriber::fmt::layer().with_writer(std::io::stderr)
}

#[cfg(all(target_os = "ios", not(target_abi = "sim")))]
fn output_layer() -> impl Layer<Registry> + Send + Sync {
    tracing_oslog::OsLogger::new("com.istok.engine", "default")
}

#[cfg(target_os = "android")]
fn output_layer() -> impl Layer<Registry> + Send + Sync {
    use tracing_logcat::{LogcatMakeWriter, LogcatTag};
    let writer = LogcatMakeWriter::new(LogcatTag::Fixed("engine".to_owned()))
        .expect("не удалось открыть logcat");
    // Время, уровень и цвет не нужны: logcat добавляет время и уровень сам, цвета не понимает
    tracing_subscriber::fmt::layer()
        .with_writer(writer)
        .with_ansi(false)
        .with_level(false)
        .without_time()
}

#[cfg(target_arch = "wasm32")]
fn output_layer() -> impl Layer<Registry> + Send + Sync {
    // Системного времени в браузере нет (без `without_time` — паника)
    tracing_subscriber::fmt::layer()
        .with_writer(tracing_web::MakeWebConsoleWriter::new())
        .with_ansi(false)
        .without_time()
}

/// Уровень записи лога.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl From<tracing::Level> for LogLevel {
    fn from(level: tracing::Level) -> Self {
        match level {
            tracing::Level::ERROR => Self::Error,
            tracing::Level::WARN => Self::Warn,
            tracing::Level::INFO => Self::Info,
            tracing::Level::DEBUG => Self::Debug,
            tracing::Level::TRACE => Self::Trace,
        }
    }
}

/// Запись лога для показа в приложении.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRecord {
    pub level: LogLevel,
    /// Модуль: `engine_render::renderer`.
    pub target: String,
    pub message: String,
}

/// Сколько последних записей хранится.
const TAIL_CAPACITY: usize = 500;

/// Последние записи и номер следующей.
static TAIL: Mutex<(VecDeque<LogRecord>, u64)> = Mutex::new((VecDeque::new(), 0));

/// Записи с номера `since` (номер следующей после последней прочитанной) — в `out`.
/// Возвращает номер, с которого читать в следующий раз. Записи старше буфера потеряны.
pub fn log_tail(since: u64, out: &mut Vec<LogRecord>) -> u64 {
    let tail = TAIL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (records, next) = (&tail.0, tail.1);
    let first = next - records.len() as u64;
    let skip = usize::try_from(since.saturating_sub(first)).unwrap_or(usize::MAX);
    out.extend(records.iter().skip(skip).cloned());
    next
}

/// Слой `tracing`: копия записи в [`TAIL`].
struct TailLayer;

impl<S: tracing::Subscriber> Layer<S> for TailLayer {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let mut message = MessageVisitor::default();
        event.record(&mut message);
        let record = LogRecord {
            level: (*event.metadata().level()).into(),
            // У записей из крейта `log` (мост) модуль — в поле `log.target`
            target: message
                .log_target
                .unwrap_or_else(|| event.metadata().target().to_owned()),
            message: message.text,
        };
        let mut tail = TAIL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if tail.0.len() == TAIL_CAPACITY {
            tail.0.pop_front();
        }
        tail.0.push_back(record);
        tail.1 += 1;
    }
}

/// Текст записи: поле `message` и остальные поля как `имя=значение`. Служебные поля моста
/// `log` → `tracing` (`log.target`, `log.file`…) в текст не идут.
#[derive(Default)]
struct MessageVisitor {
    text: String,
    log_target: Option<String>,
}

impl tracing::field::Visit for MessageVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        use std::fmt::Write as _;
        if field.name().starts_with("log.") {
            return;
        }
        if !self.text.is_empty() {
            self.text.push(' ');
        }
        if field.name() == "message" {
            let _ = write!(self.text, "{value:?}");
        } else {
            let _ = write!(self.text, "{}={value:?}", field.name());
        }
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        match field.name() {
            "log.target" => self.log_target = Some(value.to_owned()),
            "message" => {
                if !self.text.is_empty() {
                    self.text.push(' ');
                }
                self.text.push_str(value);
            }
            _ => self.record_debug(field, &value),
        }
    }
}

/// Паника (в любом потоке) — в наш лог с местом и именем потока.
///
/// [Rust] Стандартный обработчик печатает панику в stderr. На Android и iOS-устройстве
/// stderr никуда не попадает — поток рендера упал бы молча. Свой обработчик пишет в лог
/// платформы, затем вызывает стандартный (он печатает backtrace при `RUST_BACKTRACE=1`).
fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("без имени");
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(ToString::to_string)
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "?".to_owned());
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        tracing::error!("ПАНИКА в потоке «{name}»: {message} ({location})");
        default(info);
    }));
}
