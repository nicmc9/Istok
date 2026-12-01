//! Чит-консоль (R2-10).
//!
//! - `имя` — показать переменную (CVar), `имя значение` — изменить. Флаги проверяются как
//!   у любого изменения из консоли: `STARTUP` — нельзя после запуска, `CHEAT` — только
//!   при `cheats = true`.
//! - Команды регистрирует любой плагин: [`ConsoleAppExt::add_console_command`]. Обработчик
//!   получает `&mut World` и аргументы. Встроенные: `help`, `find`, `reset`, `toggle`,
//!   `clear`, `history`.
//! - Tab — дополнение имени, ↑/↓ — история, подсказки со значениями — под строкой ввода.
//! - Открыть: F5, кнопка в окне «Статистика» или `--cvar debug.console=true`.
//! - Логи движка — в журнале консоли (Б-19): на телефоне без компьютера logcat и Xcode не
//!   посмотреть. `console.logs` — с какого уровня (по умолчанию `warn`: info раз в секунду
//!   пишет статистику); подробнее, чем `log.filter`, не бывает.
//! - На телефоне строка ввода в фокусе показывает экранную клавиатуру.
//! - Из кода: `console.submit("render.bloom false")` — выполнится в стадии `Update`.

mod builtin;
mod console;
mod ui;

use engine_core::{App, CVar, CVarFlags, CVarString, Plugin, Stage};
use engine_ecs::prelude::*;
use engine_input::{Input, Key};

pub use console::{
    CommandResult, Completion, Console, ConsoleCommand, ConsoleLine, LineKind, execute,
    split_commands, tokenize,
};

pub static DEBUG_CONSOLE: CVar<bool> = CVar::new("debug.console", false, "Показывать консоль");

pub static CONSOLE_LOGS: CVar<CVarString> = CVar::new(
    "console.logs",
    std::borrow::Cow::Borrowed("warn"),
    "Записи лога в журнал консоли от уровня: off, error, warn, info, debug",
);

/// Самый подробный уровень из `console.logs`; `None` — выключено.
fn console_log_level() -> Option<engine_platform::LogLevel> {
    use engine_platform::LogLevel;
    match CONSOLE_LOGS.get().as_ref() {
        "off" => None,
        "error" => Some(LogLevel::Error),
        "info" => Some(LogLevel::Info),
        "debug" => Some(LogLevel::Debug),
        "trace" => Some(LogLevel::Trace),
        _ => Some(LogLevel::Warn),
    }
}

/// Команды при запуске — для тестов и CI: `--cvar "console.exec=cheats true; sun 0.5"`.
pub static CONSOLE_EXEC: CVar<CVarString> = CVar::new(
    "console.exec",
    std::borrow::Cow::Borrowed(""),
    "Команды консоли при запуске (через ;)",
)
.with_flags(CVarFlags::STARTUP);

/// Подключает консоль. Требует `RenderPlugin` (окно на egui) и `InputPlugin`.
#[derive(Debug, Default)]
pub struct ConsolePlugin;

impl Plugin for ConsolePlugin {
    fn build(&self, app: &mut App) {
        app.register_cvar(&DEBUG_CONSOLE)
            .register_cvar(&CONSOLE_LOGS)
            .register_cvar(&CONSOLE_EXEC)
            .add_systems(Stage::Startup, exec_on_startup);
        for command in builtin::commands() {
            app.add_console_command(command);
        }
        app.add_systems(
            Stage::Update,
            // [Rust] `.chain()` — строго по порядку: введённое в окне выполняется в том же кадре
            (hotkey, pull_logs, ui::console_window, ui::run_pending).chain(),
        );
    }
}

/// `console.exec` → в очередь; выполнится в первом `Update`, когда все плагины готовы.
fn exec_on_startup(mut console: ResMut<Console>) {
    let commands = CONSOLE_EXEC.get();
    if !commands.trim().is_empty() {
        console.submit(commands.as_ref());
    }
}

/// Новые записи лога → журнал консоли. Копятся и при закрытой консоли: открыв её после
/// ошибки, видно, что было до.
fn pull_logs(
    mut console: ResMut<Console>,
    mut next: Local<u64>,
    mut records: Local<Vec<engine_platform::LogRecord>>,
) {
    records.clear();
    *next = engine_platform::log_tail(*next, &mut records);
    let Some(level) = console_log_level() else {
        return;
    };
    for record in records.drain(..).filter(|r| r.level <= level) {
        // Модуль — последней частью: «renderer», а не «engine_render::renderer»
        let module = record.target.rsplit("::").next().unwrap_or(&record.target);
        console.print(
            LineKind::Log(record.level),
            format!("{module}: {}", record.message),
        );
    }
}

/// F5 — открыть / закрыть. Работает и при фокусе в консоли: F-клавиши текст не вводят.
fn hotkey(input: Res<Input>) {
    if input.key_pressed(Key::F5) {
        DEBUG_CONSOLE.set(!DEBUG_CONSOLE.get());
    }
}

/// Регистрация команд консоли из плагинов.
// [Rust] «Трейт-расширение»: добавляет метод чужому типу `App`, как `AssetAppExt`.
pub trait ConsoleAppExt {
    fn add_console_command(&mut self, command: ConsoleCommand) -> &mut Self;
}

impl ConsoleAppExt for App {
    fn add_console_command(&mut self, command: ConsoleCommand) -> &mut Self {
        // Плагин может добавить команду раньше, чем подключена консоль, — ресурс создаётся
        // при первой регистрации
        self.world_mut()
            .get_resource_or_init::<Console>()
            .add_command(command);
        self
    }
}
