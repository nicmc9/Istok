# Лицензии тестовых ресурсов

Ресурсы в `assets/` — для проверки движка, не для продукта. Перед добавлением нового ресурса
запишите его сюда. Ресурсы с ограниченной или неизвестной лицензией в git не кладём
(репозиторий публичный): они скачиваются скриптом или лежат только локально.

## Khronos glTF-Sample-Assets

Источник: https://github.com/KhronosGroup/glTF-Sample-Assets, коммит `8f492390`.
Скачать или обновить: `./assets/fetch_khronos.sh`. Полный текст лицензии и авторы — в
`LICENSE.md` и `README.md` в папке каждой модели.

| Модель | Лицензия | В git | Для чего |
|--------|----------|-------|----------|
| Box | CC BY 4.0 | да | Первые тесты загрузчика |
| BoxTextured | CC BY 4.0, товарный знак Cesium | да | Текстуры, сравнение картинок |
| DamagedHelmet | CC BY 4.0 + **CC BY-NC 4.0** | да | Эталон PBR. Только некоммерческое использование — в продукт не включать |
| CesiumMan | CC BY 4.0, товарный знак Cesium | да | Скелетная анимация |
| Fox | CC0 1.0 + CC BY 4.0 | да | Скелетная анимация, несколько клипов |
| AnimatedMorphCube | CC0 1.0 + CC BY 4.0 | да | Морфы (blend shapes) и анимация их весов |
| Sponza | Cryengine Limited License | **нет** | Большая сцена: отсечение, свет, тени. Только через скрипт |

## Шрифты

| Файл | Лицензия | В git | Для чего |
|------|----------|-------|----------|
| `fonts/NotoSans-Regular.ttf` | SIL Open Font License 1.1 (`fonts/OFL.txt`), Noto Project Authors | да | Загрузка шрифта как ресурса, латиница и кириллица. Можно включать в продукт |
| `fonts/Twemoji.Mozilla.ttf` | Рисунки — CC-BY 4.0, Twitter, Inc and other contributors ([Twemoji](https://github.com/twitter/twemoji)); сборка шрифта — Apache 2.0, Mozilla Foundation (`fonts/Twemoji.LICENSE.md`). Версия v0.7.0 из [mozilla/twemoji-colr](https://github.com/mozilla/twemoji-colr/releases/tag/v0.7.0), SHA-256 `6d90152e…299ee8e` | да | Цветные эмодзи (COLR) в сцене `text` (Б-15). В продукте нужна атрибуция: «Emoji graphics by Twemoji, CC-BY 4.0» |

Шрифт по умолчанию (Ubuntu Light) встроен через `epaint_default_fonts`, лицензия — Ubuntu Font Licence 1.0.

## Звуки

| Файл | Лицензия | В git | Для чего |
|------|----------|-------|----------|
| `audio/bounce.wav`, `audio/ambient_loop.wav` | CC0 — синтезированы скриптом `audio/generate.py` | да | Стук мяча (3D-звук), фоновая петля (музыка) |

## Частицы

| Файл | Лицензия | В git | Для чего |
|------|----------|-------|----------|
| `fx/*.png` | CC0 — нарисованы скриптом `fx/make_textures.py` | да | Пламя, дым, искра, снежинка |
| `fx/*.particles.ron` | наши | да | Эффекты sandbox: факел, снег, удар, фонтан (ИГ-08) |

## Сцены

`scenes/demo.scene` — витрина sandbox, сохранённая командой `save demo` (наш файл). Ссылается на
модели выше; `models/orc/orc.glb` есть только локально — без него сцена загрузится без орка.

## Локальные ресурсы (не в git)

| Файл | Что это | Почему не в git |
|------|---------|-----------------|
| `models/orc/orc.glb` | Персонаж «Survivor»: 1 меш, 2 текстуры, скелет Mixamo (70 костей), анимация. Экспорт из 3ds Max через Babylon.js | Лицензия не подтверждена. Ресурсы Mixamo нельзя распространять в исходном виде |
