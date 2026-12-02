//! Мост для агентов (ИГ-17): запущенный движок принимает команды по локальному сокету.
//!
//! Основа студии и редактора (L-09): агент (через MCP-сервер `apps/istok_mcp`) или скрипт
//! смотрит в мир, меняет его и снимает скриншоты, не трогая окно. Протокол — [`docs/bridge.md`].
//!
//! - Включение: feature `bridge` у `engine` (в релизную сборку игры мост не попадает, если
//!   проект не включил feature) и CVar `dev.bridge=true` при запуске.
//! - Слушает только `127.0.0.1:dev.bridge_port` (по умолчанию 7878): с другой машины не достать.
//! - Строка JSON — запрос, строка JSON — ответ: `{"id":1,"cmd":"get","args":{"entity":42}}`.
//! - Команды выполняются в главном потоке в начале кадра (стадия `First`), с доступом ко всему
//!   миру. Скриншот и шаги логики отвечают через несколько кадров.
//!
//! [Rust] Сокет читают свои потоки (по потоку на соединение); мир они не трогают — передают
//! запрос главному потоку почтовым ящиком и ждут ответ, как рендер ждёт команды.
//!
//! [`docs/bridge.md`]: ../../../docs/bridge.md

mod commands;
mod protocol;

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

use engine_core::sync::mailbox::{Mailbox, MailboxSender, mailbox};
use engine_core::sync::reply::{ReplySender, reply};
use engine_core::{App, CVar, CVarFlags, Plugin, Stage};
use engine_ecs::prelude::*;

pub use commands::{COMMANDS, Outcome, Wait, handle};
pub use protocol::{Request, Response};

pub static DEV_BRIDGE: CVar<bool> = CVar::new(
    "dev.bridge",
    false,
    "Мост для агентов: слушать 127.0.0.1:dev.bridge_port (нужна feature bridge)",
)
.with_flags(CVarFlags::STARTUP);

pub static DEV_BRIDGE_PORT: CVar<u32> = CVar::new(
    "dev.bridge_port",
    7878,
    "Порт моста для агентов (0 — любой свободный, адрес — в логе)",
)
.with_flags(CVarFlags::STARTUP);

/// Сколько поток соединения ждёт ответа главного потока. Скриншот и шаги логики идут
/// несколько кадров; минуту не идёт ничего, кроме зависшего приложения.
const REPLY_TIMEOUT: Duration = Duration::from_secs(60);

/// Подключает мост. Сокет открывается, только если `dev.bridge = true`.
#[derive(Debug, Default)]
pub struct BridgePlugin;

impl Plugin for BridgePlugin {
    fn build(&self, app: &mut App) {
        app.register_cvar(&DEV_BRIDGE)
            .register_cvar(&DEV_BRIDGE_PORT)
            .add_systems(Stage::Startup, start_on_startup)
            .add_systems(Stage::First, serve);
    }
}

/// Адрес, на котором слушает мост. Ресурс есть, только если мост запущен.
#[derive(Resource, Debug, Clone, Copy)]
pub struct BridgeAddress(pub SocketAddr);

/// Запросы от потоков соединений.
#[derive(Resource)]
struct Inbox(Mailbox<Incoming>);

struct Incoming {
    request: Request,
    reply: ReplySender<Response>,
}

fn start_on_startup(world: &mut World) {
    if !DEV_BRIDGE.get() {
        return;
    }
    // В браузере нельзя слушать сокет
    if cfg!(target_arch = "wasm32") {
        tracing::warn!("Мост для агентов на Web недоступен: браузер не открывает сокеты");
        return;
    }
    let port = u16::try_from(DEV_BRIDGE_PORT.get()).unwrap_or(0);
    if let Err(error) = start(world, port) {
        tracing::error!("Мост для агентов не запущен (порт {port}): {error}");
    }
}

/// Запускает мост на `127.0.0.1:port` (0 — свободный порт). Возвращает адрес.
/// Обычно это делает [`BridgePlugin`] по CVar; напрямую — в тестах.
pub fn start(world: &mut World, port: u16) -> std::io::Result<SocketAddr> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    let address = listener.local_addr()?;
    let (sender, inbox) = mailbox("bridge");
    std::thread::Builder::new()
        .name("bridge".into())
        .spawn(move || accept(&listener, &sender))?;
    world.insert_resource(Inbox(inbox));
    world.insert_resource(BridgeAddress(address));
    tracing::info!("Мост для агентов: {address}");
    Ok(address)
}

fn accept(listener: &TcpListener, sender: &MailboxSender<Incoming>) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            continue;
        };
        let sender = sender.clone();
        let spawned = std::thread::Builder::new()
            .name("bridge-connection".into())
            .spawn(move || connection(stream, &sender));
        if let Err(error) = spawned {
            tracing::error!("Мост: поток соединения не создан: {error}");
        }
    }
}

/// Одно соединение: запросы по одному, ответ на каждый — до следующего.
fn connection(stream: TcpStream, sender: &MailboxSender<Incoming>) {
    let Ok(read) = stream.try_clone() else {
        return;
    };
    let mut write = stream;
    for line in BufReader::new(read).lines() {
        let Ok(line) = line else {
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Request>(&line) {
            Ok(request) => {
                let id = request.id.clone();
                let (reply_sender, reply_receiver) = reply();
                if sender.send(Incoming {
                    request,
                    reply: reply_sender,
                }) {
                    reply_receiver
                        .wait(REPLY_TIMEOUT)
                        .unwrap_or_else(|| Response::error(id, "нет ответа от приложения"))
                } else {
                    Response::error(id, "приложение завершается")
                }
            }
            Err(error) => Response::error(
                serde_json::Value::Null,
                format!("запрос — не JSON вида {{\"id\":…,\"cmd\":…,\"args\":{{…}}}}: {error}"),
            ),
        };
        let Ok(text) = serde_json::to_string(&response) else {
            break;
        };
        if writeln!(write, "{text}").is_err() {
            break;
        }
    }
}

/// Ожидающий ответ: команда отвечает через несколько кадров.
struct Pending {
    id: serde_json::Value,
    wait: Wait,
    reply: ReplySender<Response>,
    since: std::time::Instant,
}

/// Сколько ждать кадра или шагов, прежде чем ответить ошибкой. Меньше [`REPLY_TIMEOUT`]:
/// агент должен узнать причину, а не получить «нет ответа».
const WAIT_LIMIT: Duration = Duration::from_secs(20);

/// Выполняет пришедшие запросы и отвечает на ожидающие. Главный поток, начало кадра.
// [Rust] Система с `&mut World` — эксклюзивная: команды меняют что угодно в мире
fn serve(world: &mut World, mut pending: Local<Vec<Pending>>) {
    let Some(inbox) = world.get_resource::<Inbox>() else {
        return;
    };
    let incoming: Vec<Incoming> = inbox.0.drain().collect();
    for Incoming { request, reply } in incoming {
        match handle(world, &request) {
            Outcome::Done(result) => reply.send(Response::new(request.id, result)),
            Outcome::Later(wait) => pending.push(Pending {
                id: request.id,
                wait,
                reply,
                since: std::time::Instant::now(),
            }),
        }
    }
    let mut still = Vec::with_capacity(pending.len());
    for item in pending.drain(..) {
        match item.wait.poll(world) {
            Some(result) => item.reply.send(Response::new(item.id, result)),
            None if item.since.elapsed() > WAIT_LIMIT => item.reply.send(Response::error(
                item.id,
                format!(
                    "не дождался за {} с: рендер не рисует (нет GPU?) или логика стоит",
                    WAIT_LIMIT.as_secs()
                ),
            )),
            None => still.push(item),
        }
    }
    *pending = still;
}
