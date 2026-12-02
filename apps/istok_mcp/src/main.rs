//! MCP-сервер Istok (ИГ-17): агент (Claude Code и другие клиенты MCP) управляет запущенным
//! движком через мост `engine_bridge`.
//!
//! ```sh
//! cargo run -p sandbox -- --cvar dev.bridge=true          # движок с мостом на 127.0.0.1:7878
//! claude mcp add istok -- cargo run -q -p istok_mcp       # один раз: подключить сервер к агенту
//! ```
//!
//! MCP — JSON-RPC 2.0 построчно через stdin/stdout. Каждый инструмент — команда моста с теми же
//! аргументами (`docs/bridge.md`); `screenshot` ещё и отдаёт картинку PNG. Движок может быть
//! не запущен: сервер подключается к мосту при каждом вызове и честно говорит, что игры нет.
//! Порт — переменная окружения `ISTOK_BRIDGE_PORT` (по умолчанию 7878).
//!
//! Логи — только в stderr: stdout принадлежит протоколу.

mod base64;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::time::Duration;

use serde_json::{Value, json};

/// Версия протокола MCP, если клиент не назвал свою.
const PROTOCOL_VERSION: &str = "2025-06-18";

/// Инструмент: имя (= команда моста), описание, аргументы `(имя, тип JSON, описание, обязателен)`.
struct Tool {
    name: &'static str,
    about: &'static str,
    args: &'static [(&'static str, &'static str, &'static str, bool)],
}

const ENTITY: (&str, &str, &str, bool) =
    ("entity", "integer", "id сущности — число из entities", true);
const VALUE: (&str, &str, &str, bool) = (
    "value",
    "string",
    "значение целиком в RON, как его отдаёт get / resources",
    true,
);

const TOOLS: &[Tool] = &[
    Tool {
        name: "ping",
        about: "Запущен ли движок с мостом: кадр, шаги логики, пауза.",
        args: &[],
    },
    Tool {
        name: "console",
        about: "Строка консоли движка: команда или CVar. «help» — команды, «find слово» — поиск \
                CVar, «render.bloom false» — изменить.",
        args: &[("line", "string", "строка консоли", true)],
    },
    Tool {
        name: "types",
        about: "Компоненты и ресурсы с рефлексией, которые можно читать и писать: полный путь, \
                короткое имя, вид.",
        args: &[(
            "filter",
            "string",
            "подстрока пути (без учёта регистра)",
            false,
        )],
    },
    Tool {
        name: "entities",
        about: "Сущности мира: id, имя, короткие имена компонентов. В толпе их сотни тысяч — \
                фильтруйте.",
        args: &[
            ("name", "string", "подстрока имени (Name)", false),
            (
                "component",
                "string",
                "короткое имя компонента, который должен быть",
                false,
            ),
            (
                "limit",
                "integer",
                "сколько вернуть (по умолчанию 100)",
                false,
            ),
        ],
    },
    Tool {
        name: "get",
        about: "Значения компонентов сущности в RON (как в файле сцены; ссылка на сущность — \
                её id) и имена компонентов без рефлексии.",
        args: &[ENTITY],
    },
    Tool {
        name: "set",
        about: "Добавить или заменить компонент. Значение пишется целиком: сначала get, поменять \
                нужное, записать.",
        args: &[
            ENTITY,
            ("component", "string", "короткое имя или полный путь", true),
            VALUE,
        ],
    },
    Tool {
        name: "remove",
        about: "Убрать компонент с сущности.",
        args: &[
            ENTITY,
            ("component", "string", "короткое имя или полный путь", true),
        ],
    },
    Tool {
        name: "spawn",
        about: "Создать сущность из компонентов. Всё или ничего: ошибка в одном — сущности нет.",
        args: &[(
            "components",
            "object",
            "{\"Transform\": \"(translation:(0.0,1.0,0.0),rotation:(0.0,0.0,0.0,1.0),scale:(1.0,1.0,1.0))\"}",
            false,
        )],
    },
    Tool {
        name: "despawn",
        about: "Удалить сущность вместе с потомками.",
        args: &[ENTITY],
    },
    Tool {
        name: "resources",
        about: "Значения ресурсов с рефлексией в RON: свет окружения, цвет фона, эффекты звука…",
        args: &[],
    },
    Tool {
        name: "set_resource",
        about: "Записать ресурс целиком (сначала resources, поменять нужное, записать).",
        args: &[
            ("resource", "string", "короткое имя или полный путь", true),
            VALUE,
        ],
    },
    Tool {
        name: "scene_save",
        about: "Сцена в RON: в файл (путь от папки запуска движка) или текстом в ответе.",
        args: &[("path", "string", "куда записать", false)],
    },
    Tool {
        name: "scene_load",
        about: "Добавить в мир сущности сцены (старые не удаляются): из файла или из текста.",
        args: &[
            ("path", "string", "файл .scene", false),
            ("text", "string", "текст сцены в RON", false),
        ],
    },
    Tool {
        name: "screenshot",
        about: "Снимок ближайшего кадра движка: картинка PNG и путь к файлу.",
        args: &[(
            "path",
            "string",
            "куда сохранить PNG (по умолчанию — временная папка)",
            false,
        )],
    },
    Tool {
        name: "shots",
        about: "Кадры режиссёра сцены — именованные ракурсы для «было / стало».",
        args: &[],
    },
    Tool {
        name: "shot_add",
        about: "Запомнить ракурс главной камеры как кадр режиссёра (то же имя — переписать).",
        args: &[
            ("name", "string", "имя кадра", true),
            ("width", "integer", "ширина снимка (1280)", false),
            ("height", "integer", "высота снимка (720)", false),
        ],
    },
    Tool {
        name: "shot",
        about: "Снять кадр режиссёра: картинка PNG без интерфейса. Работает и при свёрнутом окне.",
        args: &[
            ("name", "string", "имя кадра (список — shots)", true),
            (
                "path",
                "string",
                "куда сохранить PNG (по умолчанию — временная папка)",
                false,
            ),
        ],
    },
    Tool {
        name: "diff",
        about: "Сравнить два PNG одного размера: доля отличающихся пикселей и картинка разницы \
                (отличия красным поверх серого первого снимка).",
        args: &[
            ("a", "string", "первый PNG («было»)", true),
            ("b", "string", "второй PNG («стало»)", true),
            (
                "out",
                "string",
                "куда сохранить разницу (по умолчанию — временная папка)",
                false,
            ),
            ("tolerance", "integer", "допуск канала 0–255 (8)", false),
        ],
    },
    Tool {
        name: "pause",
        about: "Пауза логики: анимация, физика и правила стоят, кадры рисуются.",
        args: &[(
            "on",
            "boolean",
            "true — пауза, false — снять (по умолчанию true)",
            false,
        )],
    },
    Tool {
        name: "step",
        about: "В паузе выполнить шаги логики (60 в секунду игры) и ответить, когда выполнены.",
        args: &[("count", "integer", "сколько шагов (по умолчанию 1)", false)],
    },
];

fn main() {
    let port = std::env::var("ISTOK_BRIDGE_PORT")
        .ok()
        .and_then(|port| port.parse::<u16>().ok())
        .unwrap_or(7878);
    let mut bridge = Bridge {
        port,
        connection: None,
        next_id: 0,
    };
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        let Some(reply) = message(&mut bridge, &line) else {
            continue; // уведомление: ответа нет
        };
        if writeln!(stdout, "{reply}")
            .and_then(|()| stdout.flush())
            .is_err()
        {
            break;
        }
    }
}

/// Одно сообщение JSON-RPC → ответ (`None` для уведомлений).
fn message(bridge: &mut Bridge, line: &str) -> Option<Value> {
    let request: Value = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(error) => {
            return Some(rpc_error(
                &Value::Null,
                -32700,
                &format!("не JSON: {error}"),
            ));
        }
    };
    let id = request.get("id")?.clone();
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => {
            let version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(PROTOCOL_VERSION);
            json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "istok", "version": env!("CARGO_PKG_VERSION")},
                "instructions": "Движок Istok, запущенный с --cvar dev.bridge=true. Сначала ping; \
                    entities с фильтром → get → set целым значением; screenshot — посмотреть кадр.",
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools_list()}),
        "tools/call" => call(bridge, &params),
        other => {
            return Some(rpc_error(
                &id,
                -32601,
                &format!("метод «{other}» не поддерживается"),
            ));
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn rpc_error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn tools_list() -> Vec<Value> {
    TOOLS
        .iter()
        .map(|tool| {
            let mut properties = serde_json::Map::new();
            let mut required = Vec::new();
            for (name, kind, about, needed) in tool.args {
                properties.insert(
                    (*name).to_owned(),
                    json!({"type": kind, "description": about}),
                );
                if *needed {
                    required.push(*name);
                }
            }
            json!({
                "name": tool.name,
                "description": tool.about,
                "inputSchema": {"type": "object", "properties": properties, "required": required},
            })
        })
        .collect()
}

/// `tools/call` → команда моста → содержимое ответа MCP.
fn call(bridge: &mut Bridge, params: &Value) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    if !TOOLS.iter().any(|tool| tool.name == name) {
        return tool_error(&format!("нет инструмента «{name}»"));
    }
    let mut args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    // Куда класть картинку, если агент не сказал: временная папка
    let file_arg = match name {
        "screenshot" | "shot" => Some("path"),
        "diff" => Some("out"),
        _ => None,
    };
    if let Some(key) = file_arg
        && args.get(key).is_none()
    {
        let stem = args
            .get("name")
            .and_then(Value::as_str)
            .map_or_else(|| name.to_owned(), |shot| format!("{name}-{shot}"));
        let path = std::env::temp_dir().join(format!("istok-mcp-{stem}.png"));
        args[key] = json!(path.to_string_lossy());
    }
    let result = match bridge.ask(name, args) {
        Ok(result) => result,
        Err(error) => return tool_error(&error),
    };
    let text = serde_json::to_string_pretty(&result).unwrap_or_default();
    let image = file_arg.and_then(|_| {
        result
            .get("path")
            .or_else(|| result.get("out"))
            .and_then(Value::as_str)
    });
    if let Some(path) = image {
        match std::fs::read(path) {
            Ok(png) => {
                return json!({"content": [
                    {"type": "image", "data": base64::encode(&png), "mimeType": "image/png"},
                    {"type": "text", "text": text},
                ]});
            }
            Err(error) => return tool_error(&format!("снимок {path} не прочитан: {error}")),
        }
    }
    json!({"content": [{"type": "text", "text": text}]})
}

fn tool_error(text: &str) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": true})
}

/// Соединение с мостом движка. Подключается при первом вызове и заново после обрыва
/// (движок перезапустили).
struct Bridge {
    port: u16,
    connection: Option<(BufReader<TcpStream>, TcpStream)>,
    next_id: u64,
}

impl Bridge {
    fn ask(&mut self, cmd: &str, args: Value) -> Result<Value, String> {
        // Вторая попытка — на случай, если старое соединение умерло вместе с прошлым движком
        let mut last = String::new();
        for _ in 0..2 {
            match self.try_ask(cmd, &args) {
                Ok(reply) => return reply,
                Err(error) => {
                    self.connection = None;
                    last = error;
                }
            }
        }
        Err(last)
    }

    /// Внешний `Err` — нет связи; внутренний — ответ движка с ошибкой.
    fn try_ask(&mut self, cmd: &str, args: &Value) -> Result<Result<Value, String>, String> {
        if self.connection.is_none() {
            let stream = TcpStream::connect(("127.0.0.1", self.port)).map_err(|error| {
                format!(
                    "движок не отвечает на 127.0.0.1:{}: {error}. Запустите его с \
                     --cvar dev.bridge=true (sandbox: cargo run -p sandbox -- --cvar dev.bridge=true)",
                    self.port
                )
            })?;
            // Скриншот и шаги логики идут несколько кадров; минута — с запасом
            let _ = stream.set_read_timeout(Some(Duration::from_secs(70)));
            let reader = stream.try_clone().map_err(|error| error.to_string())?;
            self.connection = Some((BufReader::new(reader), stream));
        }
        let (reader, writer) = self.connection.as_mut().ok_or("нет соединения")?;
        self.next_id += 1;
        let request = json!({"id": self.next_id, "cmd": cmd, "args": args});
        writeln!(writer, "{request}").map_err(|error| error.to_string())?;
        let mut line = String::new();
        if reader
            .read_line(&mut line)
            .map_err(|error| error.to_string())?
            == 0
        {
            return Err("движок закрыл соединение".into());
        }
        let reply: Value = serde_json::from_str(&line).map_err(|error| error.to_string())?;
        if reply.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(Ok(reply.get("result").cloned().unwrap_or(Value::Null)))
        } else {
            let error = reply
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("ошибка без текста");
            Ok(Err(error.to_owned()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bridge() -> Bridge {
        // Порт, на котором заведомо никого нет: 1 — привилегированный, слушать его некому
        Bridge {
            port: 1,
            connection: None,
            next_id: 0,
        }
    }

    #[test]
    fn initialize_and_list_tools() {
        let mut bridge = bridge();
        let init = message(
            &mut bridge,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
        )
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "istok");
        // Уведомление — без ответа
        assert!(
            message(
                &mut bridge,
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#
            )
            .is_none()
        );
        let list = message(
            &mut bridge,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        )
        .unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), TOOLS.len());
        let set = tools.iter().find(|tool| tool["name"] == "set").unwrap();
        assert_eq!(
            set["inputSchema"]["required"],
            json!(["entity", "component", "value"])
        );
    }

    #[test]
    fn engine_not_running_is_a_tool_error() {
        let mut bridge = bridge();
        let reply = message(
            &mut bridge,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"ping","arguments":{}}}"#,
        )
        .unwrap();
        assert_eq!(reply["result"]["isError"], true);
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("dev.bridge=true"), "{text}");
    }

    #[test]
    fn unknown_method_and_tool() {
        let mut bridge = bridge();
        let reply = message(&mut bridge, r#"{"jsonrpc":"2.0","id":4,"method":"nope"}"#).unwrap();
        assert_eq!(reply["error"]["code"], -32601);
        let reply = message(
            &mut bridge,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"nope"}}"#,
        )
        .unwrap();
        assert_eq!(reply["result"]["isError"], true);
    }
}
