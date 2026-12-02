# Сборка и запуск

Версия Rust закреплена в `rust-toolchain.toml`: при первом вызове `cargo` rustup сам скачает
компилятор и стандартные библиотеки для всех платформ.

## Один раз

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh   # если Rust ещё не установлен
cargo install cargo-ndk --version 4.1.2 --locked                 # Android
cargo install wasm-bindgen-cli --version 0.2.130 --locked        # Web (версия = Cargo.lock)
```

Linux: `sudo apt install libasound2-dev pkg-config` (звук через ALSA).
Windows: Visual Studio Build Tools с компонентом «Разработка классических приложений на C++»
(компоновщик MSVC и Windows SDK) — rustup предложит их при установке.
Android: Android SDK (platform 36; build-tools AGP докачает сам), NDK и JDK 17+. SDK ищется в
`~/Library/Android/sdk`, иначе задайте `ANDROID_HOME` / `ANDROID_NDK_HOME`. Gradle ставить не нужно:
в репозитории wrapper (`platforms/android/gradlew`), он скачает Gradle сам. iOS: Xcode.

### Android: Gradle-проект

`platforms/android` — Gradle-проект (AGP, Java, GameActivity). Rust в нём собирает `cargo ndk` из
задачи Gradle `cargoNdk<Вариант>` (`app/build.gradle.kts`), ассеты — папка `assets` корня репозитория.
`build.sh` — обёртка над `./gradlew`:

```sh
./platforms/android/build.sh                # debug APK: app/build/outputs/apk/debug/
./platforms/android/build.sh --run          # собрать, поставить, запустить
./platforms/android/build.sh --release      # release APK и AAB (Google Play): outputs/bundle/release/
```

Подпись релиза — переменные окружения `ISTOK_KEYSTORE`, `ISTOK_KEYSTORE_PASSWORD`, `ISTOK_KEY_ALIAS`,
`ISTOK_KEY_PASSWORD`; без них release не подписан. Java/Kotlin-код и SDK (покупки, реклама) — в
`app/src/main/java` и `dependencies` в `app/build.gradle.kts`. **Версия AAR `games-activity` привязана
к крейту `android-activity`** (сейчас `=0.6.1` → 4.4.0, его README): обновлять вместе, иначе
приложение падает при запуске. Отступы системных панелей (приложение рисуется от края до края,
`targetSdk` 36) движок читает через JNI — `engine_platform/src/android_insets.rs`.

**Activity приложения — договор с движком.** Экранная клавиатура (Б-19): `MainActivity` копирует
состояние поля ввода в статические поля `istokImeText`, `istokImeEnters`, `istokImeVisible`, движок
читает их через JNI (`engine_platform/src/android_text.rs`). Своя Activity — с теми же полями и
переопределениями (`stateChanged`, `onEditorAction`, `onSoftwareKeyboardVisibilityChanged`); без
них клавиатура показывается, но текст не доходит (одно предупреждение в логе).

**Консоль на телефоне:** `debug.console = true` в `engine.toml` или кнопка в «Статистике»; логи —
в её журнале (`console.logs = "info"` — подробнее, по умолчанию `warn`).

## Платформы

| Платформа | Команда | Логи |
|-----------|---------|------|
| macOS / Linux / Windows | `cargo run -p sandbox` | терминал, уровень — `RUST_LOG=debug` |
| Android | `./platforms/android/build.sh --run` | `adb logcat -s engine` |
| iOS-симулятор | `./platforms/ios/run_sim.sh` | терминал |
| Web | `./platforms/web/build.sh --serve` → http://localhost:8000 | консоль браузера |

На Windows графический API по умолчанию — Vulkan, если его драйвер есть, иначе DX12 (D9):
`--cvar render.backend=dx12` — явно DX12. Без GPU (виртуальная машина, CI) DX12 даёт программный
адаптер WARP: медленно, но рисует. Кеш сети — `%LOCALAPPDATA%\istok\cache`. Окно консоли
у sandbox остаётся: в нём логи. Игре его прячут атрибутом `#![windows_subsystem = "windows"]` в `main.rs`.

### Настройки (CVar)

Значения по умолчанию — `apps/sandbox/sandbox.toml`. Переопределить при запуске:

```sh
cargo run -p sandbox -- --cvar sim.hz=30 --cvar render.mode=inline --cvar log.filter=info,engine_render=debug
```

На Web — параметрами URL: `http://localhost:8000/?sim.hz=30&render.mode=inline`.

GL-контекст — GLES 3.2, compute-шейдеры включены. Отдельного пути без compute нет.
Безопасную зону телефона можно изобразить на desktop: `--cvar 'window.safe_area=0 59 0 34'`
(слева, сверху, справа, снизу в точках; так у iPhone 15 в портрете).
Меши и текстуры заливаются на GPU не больше `render.upload_budget_mb` мегабайт за кадр (8).
`0` снимает ограничение. Один примитив или одна текстура больше бюджета уходит целиком.

Сцена: `--cvar sandbox.scene=sponza` (`showcase`, `character`, `orcs`, `sponza`, `helmet`, `sprites`, `fx`).
`character` — персонаж по [animation.md](animation.md): лиса ходит WASD или стрелками
(относительно камеры), Shift — бег, L — оглядеться; лестница впереди.
`orcs` — тысяча орков, пол и одно солнце с тенями. Скиннинг этой толпы — в вершинном шейдере:
готовая поза тысячи копий не входит в `render.skin_budget_mb` (16). Один персонаж считается
на compute, если GPU умеет. Выключить: `render.skin_compute false`.
`sprites` — плоская сцена: ортографическая камера, атлас 2×2 и один спрайт, который перебирает кадры.
`fx` — пол, фонтан частиц и одна декаль.
Управление камерой:
- мышь: левая кнопка — вращение, колесо — приближение;
- тачпад: два пальца — вращение, щипок — приближение;
- сенсорный экран: палец — вращение, щипок — приближение;
- клавиши Q/E — приближение;
- N — следующая анимация у моделей с анимацией (лиса, орк, CesiumMan), переход инерциализацией;
- L — второй слой из первого клипа по кругу: верх тела (маска) → аддитив на всё тело → выключен.
  У лисы: N до бега, затем L;
- B — клипы модели становятся blend space по скорости, скорость плавно растёт и падает.
  У лисы: стоит → идёт → бежит и обратно;
- G — лису ведёт граф анимаций `assets/anim/fox.animgraph.ron`: скорость ходит 0 → 4 → 0
  за 12 с, L поднимает триггер «look» (оглядеться верхом тела). Правка файла при запущенном
  sandbox видна сразу. Второе G возвращает ручное управление.
- I — у лисы IK: лапы на землю (передние встают на ступеньку перед ней, без IK они в ней тонут),
  голова следит за камерой. Второе I выключает;
- куб AnimatedMorphCube (белый, впереди слева) — морфы: клип двигает веса форм, грани выгибаются;
- Сжатие клипов glTF: `assets.clip_error` — допуск, доля роста скелета (0.001; 0 — без сжатия),
  `assets.clip_quantize true` — ещё и упаковать ключи (память вдвое меньше, выборка дороже);
- LOD анимации: `anim.lod false` — все скелеты каждый шаг, `anim.lod_distance` — до какого
  расстояния, м, поза каждый шаг (15), `anim.lod_budget` — сколько поз за шаг (0 — без предела);
- R — CesiumMan (слева от орка) играет клип орка через ретаргетинг, в такт с орком; второе R —
  свой клип;
- Шаги: у лисы на клипах Walk и Run метки касаний задних лап. Со звуком (`--cvar
  audio.enabled=true`) каждое касание слышно, в логе `RUST_LOG=sandbox=debug` — строка «Шаг».

Отладка: `` ` `` или F4 — интерфейс (статистика, редактор CVar, окно «Анимация»), F5 — консоль,
F6 — кости скелетов поверх сцены, F1 — сетка,
F2 — границы мешей, F3 — оси. Запуск сразу с интерфейсом: `cargo run -p sandbox -- --cvar debug.ui=true`.
На Mac с ISO-клавиатурой macOS меняет местами коды клавиш `` ` `` и `§` — проще нажать F4
(на ноутбуке — с `fn`).

### Консоль

F5 (или кнопка в окне «Статистика»). `help` — список команд, `find текст` — поиск переменных,
`имя значение` — изменить переменную, Tab — дополнение, стрелки вверх/вниз — история.
Чит-команды (в sandbox — `sun`) работают после `cheats true`. Физика: `drop 20` — бросить мячи (со звуком удары слышны в 3D),
`physics.debug true` — показать коллайдеры, `physics.paused true` — остановить. В sandbox физика
включена в `sandbox.toml` (`physics.enabled`), звук выключен: `--cvar audio.enabled=true` включает его.
У крейта `engine` их нет в зависимостях по умолчанию: проект пишет `features = ["physics", "audio"]`
и ставит те же CVar в `true`.
Аллокатор: `features = ["mimalloc"]` ставит mimalloc вместо системного (native). На Web фича
ничего не меняет.
Выключить физику в витрине: `--cvar physics.enabled=false`. Команды при запуске:

```sh
cargo run -p sandbox -- --cvar 'console.exec=cheats true; sun 0.5; sign "Привет"'
```

### Сцены

В консоли: `save [имя]` — записать сцену в `assets/scenes/<имя>.scene` (RON, читается и правится
руками), `load [имя]` — заменить текущую сцену сохранённой (только desktop). Запуск сразу со сценой из
файла (на любой платформе): `--cvar sandbox.scene=scenes/demo.scene`.

### Правка шейдеров на лету

```sh
cargo run -p sandbox -- --cvar assets.engine_dir=crates/engine_render/src
```

Сохраните `crates/engine_render/src/shaders/pbr.wgsl` — картинка обновится без перезапуска.
Ошибка в шейдере пишется в лог, рендер продолжает работать с прежней версией.

### Скриншот

Без окна плотность экрана — 1; `--cvar window.headless_scale=3` — как у телефона (интерфейс в точках
становится втрое крупнее в пикселях), вместе с `window.safe_area` — проверка вёрстки под вырез.

```sh
cargo run -p sandbox -- --cvar render.screenshot=shot.png --cvar render.screenshot_frame=240 --cvar render.screenshot_exit=true
```

### Настройки на устройстве (Android, iOS)

Аргументов запуска на мобильных нет — значения берутся из `engine.toml` в каталоге
приложения (важнее встроенного `sandbox.toml`). Android, отладочная сборка:

```sh
printf 'render.backend = "gl"\n' > engine.toml && adb push engine.toml /data/local/tmp/
adb shell run-as com.istok.sandbox cp /data/local/tmp/engine.toml files/engine.toml
```

(Каталог `files` появляется после первого запуска.)

**Эмулятор Android:** запускайте с Vulkan на GPU компьютера:
`emulator -avd <имя> -gpu host -feature Vulkan`. Программный Vulkan эмулятора (SwiftShader) зависает
при создании PBR-пайплайна, а GL эмулятора — только GLES 3.0, движку нужен 3.2 (D3): контекст не
создаётся (`no ES 3.2 support`). На реальных устройствах Vulkan не проверен (У-02).

### Профилирование

```sh
cargo run -p sandbox --features engine/profiling
```

Затем запустите [Tracy](https://github.com/wolfpld/tracy) **версии 0.14.x** и нажмите Connect.
Версия GUI должна совпадать с клиентом внутри `tracy-client` 0.19 (Tracy 0.14.1), иначе
подключение не установится. Homebrew может отдавать другую версию — проверьте `brew info tracy`. Пока Tracy не подключён, данные не собираются.

Web требует браузер с WebGPU (решение D3: без WebGL2).
iOS на устройстве требует подписи сертификатом — будет через Xcode-проект позже.

## Ресурсы

Папка `assets/` в корне репозитория. Модели Khronos: `./assets/fetch_khronos.sh`
(Sponza в git не хранится — только через скрипт). Скрипты сборки сами кладут `assets`
в APK, в `.app` и рядом со страницей Web.

Текстура `.ktx2` грузится как изображение. Нужен Basis Universal (один файл на Linux, Mac,
Android, iOS и Web) или сырой RGBA8. Готовый блок BC7/ASTC без Basis не принимается.
Кодирование — утилитой `basisu` или `toktx --encode uastc` / `--encode etc1s`, с мипами
(`--mipmap` / `--generate-mipmap`). На Linux загрузчик выберет BC7, если Vulkan его умеет.

Неиспользуемый ресурс выгружается сразу, если бюджет его группы — 0. В sandbox бюджеты
записаны в `sandbox.toml` (`assets.budget_image_mb`, `budget_mesh_mb`, `budget_other_mb`):
пока лимит не превышен, ресурс остаётся в памяти.

## Проверки, как в CI

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo ndk -t arm64-v8a clippy --workspace --all-targets -- -D warnings   # нужен компилятор NDK
cargo clippy --workspace --all-targets --target aarch64-apple-ios -- -D warnings
cargo clippy --workspace --lib --target wasm32-unknown-unknown -- -D warnings
./platforms/windows/check.sh   # clippy под Windows с Mac или Linux, без MSVC (только проверка)
cargo test --workspace
cargo test -p engine_net -- --ignored   # реальная сеть
cargo test -p engine_render --test golden   # сравнение картинок (без GPU — пропуск)
cargo bench -p engine_math -p engine_core -p engine_scene   # бенчмарки (release)
```

Под Linux локально на Mac не проверить: `ring` (TLS) содержит C-код, нужен компилятор
для Linux. Эту сборку проверяет CI. Под Windows `check.sh` обходит то же самое заглушками
заголовков C (объектные файлы при `check` не линкуются); сборку, тесты и запуск `.exe`
проверяет задание Windows в CI.

## Структура репозитория

```
Cargo.toml            workspace: список крейтов, версии зависимостей, правила lint
rust-toolchain.toml   версия Rust и платформы
crates/               крейты движка (engine — фасад, engine_* — подсистемы)
apps/sandbox/         тестовое приложение
platforms/            обвязка под платформы: Gradle-проект Android, Info.plist iOS, страница Web
docs/                 документация
.github/workflows/    CI
```
