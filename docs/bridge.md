# Мост для агентов (ИГ-17)

Запущенный движок принимает команды по локальному сокету: агент смотрит в мир, меняет
компоненты и ресурсы, снимает скриншоты, ставит логику на паузу и шагает по кадрам. Это основа
студии и редактора (L-09): человек рисует и играет, агент оживляет — `saga/docs/philosophy.md`.

```
Claude Code ── MCP (stdio) ──► apps/istok_mcp ── JSON строками (TCP 127.0.0.1:7878) ──► engine_bridge ──► мир
```

## Запуск

```sh
cargo run -p sandbox -- --cvar dev.bridge=true                       # движок с мостом
cargo run -p sandbox -- --cvar dev.bridge=true --cvar render.headless=true   # без окна
```

- Мост есть только со feature `bridge` у `engine` (sandbox её включает). В релиз игры не включать.
- `dev.bridge` — только при запуске. `dev.bridge_port` — порт (7878; 0 — любой свободный, адрес в логе).
- Слушает только `127.0.0.1`: с другой машины не достать. Android-эмулятор: `adb forward tcp:7878
  tcp:7878` (не проверялось). На Web моста нет — браузер не открывает сокеты.

## Агент: MCP

В корне репозитория — `.mcp.json`: Claude Code предложит подключить сервер `istok` при запуске
в этой папке. Вручную: `claude mcp add istok -- cargo run -q -p istok_mcp`.
Инструменты MCP — те же команды, что ниже, с теми же аргументами; `screenshot` ещё и отдаёт
картинку. Движок может быть не запущен: инструмент вернёт ошибку с подсказкой, как запустить.
Порт — переменная окружения `ISTOK_BRIDGE_PORT`.

## Протокол

Строка JSON — запрос, строка JSON — ответ. Запросы одного соединения выполняются по очереди.

```json
{"id": 1, "cmd": "get", "args": {"entity": 4294967238}}
{"id": 1, "ok": true, "result": {"entity": 4294967238, "name": "Орк", "components": {...}}}
{"id": 2, "ok": false, "error": "сущности 7 нет"}
```

`id` — любой JSON, возвращается как есть. Команды выполняются в главном потоке в начале кадра
(стадия `First`); `screenshot` и `step` отвечают через несколько кадров.

| Команда | Аргументы | Ответ |
|---------|-----------|-------|
| `help` | — | список команд |
| `ping` | — | `engine`, `frame`, `steps`, `paused` |
| `console` | `line` | `lines`: `[{kind: output \| error, text}]` — то же, что ввод в консоль |
| `types` | `filter?` | компоненты и ресурсы с рефлексией: `path`, `short`, `kind` |
| `entities` | `name?`, `component?`, `limit?` (100) | `total`, `entities`: `[{entity, name, components}]` |
| `get` | `entity` | `components`: `{путь: RON}`, `without_reflection`: имена |
| `set` | `entity`, `component`, `value` | добавить или заменить компонент |
| `remove` | `entity`, `component` | убрать компонент |
| `spawn` | `components?`: `{тип: RON}` | `entity`; ошибка в одном компоненте — сущности нет |
| `despawn` | `entity` | удалить с потомками |
| `resources` | — | `{путь: RON}` |
| `set_resource` | `resource`, `value` | записать ресурс |
| `scene_save` | `path?` | в файл (`path`, `bytes`) или `text` |
| `scene_load` | `path?` или `text?` | `entities`: созданные id (старые не удаляются) |
| `screenshot` | `path?` | `path`, `width`, `height` — PNG ближайшего кадра |
| `shots` | — | кадры режиссёра: `[{name, entity}]` |
| `shot_add` | `name`, `width?` (1280), `height?` (720) | запомнить ракурс главной камеры (то же имя — переписать) |
| `shot` | `name`, `path?` | снять кадр без окна и интерфейса → `path`, `width`, `height` |
| `diff` | `a`, `b`, `out?`, `tolerance?` (8) | `different`, `total`, `share`, `max_delta`; картинка разницы в `out` |
| `pause` | `on?` (true) | `paused` |
| `step` | `count?` (1) | ставит паузу, выполняет шаги, отвечает `steps` |

## Значения

- **Сущность** — число `entity` из `entities` (`Entity::to_bits`: индекс и поколение). Удалённая
  и созданная заново сущность получает другое число.
- **Тип** — короткое имя (`Transform`) или полный путь (`engine_scene::components::Transform`).
  Короткое имя должно быть однозначным; список — `types`.
- **Значение** — RON, как в файле сцены: `(translation:(1.0,0.0,2.0),rotation:(0.0,0.0,0.0,1.0),
  scale:(1.0,1.0,1.0))`. Хэндл ресурса — путь (`Some("models/orc/orc.glb")`), ссылка на сущность —
  её число. Код — `engine_serialize::live`.
- **Пишется целиком.** Поля, которого нет в тексте, — ошибка, мир не меняется. Порядок: `get` →
  поменять нужное → `set`.
- Компоненты без рефлексии видно по имени (`without_reflection`), но не прочитать и не записать.
  Чтобы стали доступны — `#[derive(Reflect)]`, `#[reflect(Component)]`, `app.register_type`
  (`docs/style.md`).

## Пример: агент двигает орка и смотрит

```sh
cargo run -p sandbox -- --cvar sandbox.scene=orcs --cvar sandbox.orcs=50 --cvar dev.bridge=true
```

1. `entities {component: "SceneRoot", limit: 1}` → `entity` первого орка.
2. `get {entity}` → значение `Transform`.
3. `set {entity, component: "Transform", value: <с другим translation>}`.
4. `resources` → `AmbientLight`; `set_resource` с другой `intensity`.
5. `screenshot` → кадр: орк на новом месте, сцена светлее. Или `shot_add` до правки и `shot` + `diff`
   после — что именно изменилось.
6. `pause`, `step {count: 60}` → ровно секунда логики.

## Кадры режиссёра и «было / стало» (ИГ-18)

Кадр режиссёра — компонент `Shot` (имя, угол обзора, размер) с `Transform`: именованный ракурс.
Он хранится в файле сцены, как любой компонент с рефлексией. Снимок кадра рисуется отдельным
проходом графа в свою текстуру — **окно может быть свёрнуто или перекрыто**, интерфейс (egui),
экранный текст и подписи над точками в кадр не попадают: снимается сцена, а не экран.

```
shot_add {name: "брод"}                      # ракурс главной камеры → кадр
shot {name: "брод", path: "shots/до.png"}    # было
... правка ...
shot {name: "брод", path: "shots/после.png"} # стало
diff {a: "shots/до.png", b: "shots/после.png", out: "shots/разница.png"}
```

Картинка разницы: первый снимок блёклым серым, отличающиеся пиксели — красным (ярче — сильнее).
Пиксель «другой», если канал отличается больше `tolerance` (8 — как в тесте картинок T-01;
сравнение общее, `engine_render::diff_images`). В консоли — `shots`, `shot.add`, `shot`, `shot.diff`.

`screenshot` снимает экран (с интерфейсом). Если окно скрыто и кадра экрана нет, он снимает без
окна — с камеры кадра, но без интерфейса. Ожидание кадра или шагов дольше 20 с — ошибка с причиной.

## Пауза и шаги

`sim.paused` (CVar, видна в консоли и окне CVar) останавливает `FixedUpdate` — анимацию, физику,
правила; кадры рисуются. `FixedTime::queue_steps(n)` в паузе выполняет n шагов (по
`sim.max_steps` за кадр). Снятая пауза не догоняет пропущенное время.
