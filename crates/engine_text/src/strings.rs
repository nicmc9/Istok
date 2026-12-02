//! Строки на языках (ИГ-10, L-10): таблицы по ключам, язык из CVar `locale`, запасной язык,
//! подстановки `{name}` и формы множественного числа.
//!
//! ```ron
//! // assets/strings/ru.ron
//! {
//!     "battle.attack": "Атака",
//!     "battle.hit": "{who} наносит {damage} урона",
//!     "orcs.count": (one: "{n} орк", few: "{n} орка", many: "{n} орков"),
//! }
//! ```
//!
//! ```ignore
//! fn hud(strings: Res<Strings>) {
//!     strings.tr("battle.attack");                         // «Атака» / «Attack»
//!     strings.format("battle.hit", &[("who", "Рук"), ("damage", "12")]);
//!     strings.plural("orcs.count", 5, &[]);                // «5 орков»
//! }
//! commands.spawn((Text::ui("", 16.0), Localized::new("battle.attack")));
//! ```
//!
//! - Файл языка — `strings/<locale>.ron`. Ключа нет в текущем — берётся из запасного
//!   (`locale.fallback`), нет и там — показывается сам ключ (видно, чего не перевели).
//! - `locale ru` / `locale en` в консоли — смена на лету; правка файла — тоже на лету: все
//!   `Localized` перепишут свой `Text`.
//! - В тексте экрана интерфейса (`*.screen.ron`) строка `"@ключ"` — ключ, а не текст.
//! - Формы множественного числа — по правилам языка (CLDR): у русского one / few / many
//!   («1 орк, 2 орка, 5 орков, 21 орк»), у английского one / other.

use std::borrow::Cow;
use std::collections::HashMap;

use engine_assets::{Asset, AssetEvent, AssetServer, Assets, Handle};
use engine_core::{CVar, CVarString};
use engine_ecs::prelude::*;
use serde::Deserialize;

use crate::Text;

pub static LOCALE: CVar<CVarString> = CVar::new(
    "locale",
    Cow::Borrowed("ru"),
    "Язык строк: файл strings/<язык>.ron (ru, en…); меняется на лету",
);

pub static LOCALE_FALLBACK: CVar<CVarString> = CVar::new(
    "locale.fallback",
    Cow::Borrowed("en"),
    "Запасной язык: из него берутся ключи, которых нет в текущем",
);

/// Таблица одного языка: ключ → строка или формы множественного числа.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, TypePath)]
#[serde(transparent)]
pub struct StringTable(pub HashMap<String, Entry>);

impl Asset for StringTable {}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Entry {
    Text(String),
    /// Формы по правилам языка; отсутствующая берётся из `other`, а её нет — из `many`.
    Plural(PluralForms),
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct PluralForms {
    pub zero: Option<String>,
    pub one: Option<String>,
    pub two: Option<String>,
    pub few: Option<String>,
    pub many: Option<String>,
    pub other: Option<String>,
}

/// Категория формы множественного числа (CLDR).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluralCategory {
    One,
    Few,
    Many,
    Other,
}

/// Правило выбора формы для языка. Неизвестный язык — как английский.
pub fn plural_category(locale: &str, n: i64) -> PluralCategory {
    let n = n.unsigned_abs();
    let language = locale.split(['-', '_']).next().unwrap_or(locale);
    match language {
        // Восточнославянские: 1, 21, 101 — one; 2–4, 22–24 — few; остальное — many
        "ru" | "uk" | "be" => {
            let (d10, d100) = (n % 10, n % 100);
            if d10 == 1 && d100 != 11 {
                PluralCategory::One
            } else if (2..=4).contains(&d10) && !(12..=14).contains(&d100) {
                PluralCategory::Few
            } else {
                PluralCategory::Many
            }
        }
        // Без множественного числа
        "ja" | "zh" | "ko" | "vi" | "th" => PluralCategory::Other,
        _ => {
            if n == 1 {
                PluralCategory::One
            } else {
                PluralCategory::Other
            }
        }
    }
}

impl PluralForms {
    fn pick(&self, category: PluralCategory) -> Option<&str> {
        let wanted = match category {
            PluralCategory::One => &self.one,
            PluralCategory::Few => &self.few,
            PluralCategory::Many => &self.many,
            PluralCategory::Other => &self.other,
        };
        wanted
            .as_deref()
            .or(self.other.as_deref())
            .or(self.many.as_deref())
            .or(self.one.as_deref())
    }
}

/// Строки текущего языка поверх запасного. Обновляется сама при смене `locale` и правке файлов.
#[derive(Resource, Debug, Default)]
pub struct Strings {
    /// Ключ → (запись, язык, из которого она: правило множественного числа — его).
    entries: HashMap<String, (Entry, String)>,
    locale: String,
    fallback: String,
    current: Option<Handle<StringTable>>,
    backup: Option<Handle<StringTable>>,
    generation: u64,
}

impl Strings {
    /// Текущий язык.
    pub fn locale(&self) -> &str {
        &self.locale
    }

    /// Растёт при каждой перестройке таблиц: кто кеширует строки, сверяется с ним.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Строка по ключу; нет — сам ключ.
    pub fn tr<'a>(&'a self, key: &'a str) -> &'a str {
        match self.entries.get(key) {
            Some((Entry::Text(text), _)) => text,
            Some((Entry::Plural(forms), _)) => forms.pick(PluralCategory::Other).unwrap_or(key),
            None => key,
        }
    }

    /// Строка с подстановками `{имя}`.
    pub fn format(&self, key: &str, args: &[(&str, &str)]) -> String {
        substitute(self.tr(key), args)
    }

    /// Форма для числа `n` по правилам языка; `{n}` подставляется само.
    pub fn plural(&self, key: &str, n: i64, args: &[(&str, &str)]) -> String {
        let number = n.to_string();
        let mut all: Vec<(&str, &str)> = vec![("n", &number)];
        all.extend_from_slice(args);
        let text = match self.entries.get(key) {
            Some((Entry::Plural(forms), locale)) => {
                forms.pick(plural_category(locale, n)).unwrap_or(key)
            }
            Some((Entry::Text(text), _)) => text,
            None => key,
        };
        substitute(text, &all)
    }

    /// `"@ключ"` → строка по ключу; иначе текст как есть (`"@@"` в начале — буквальная `@`).
    pub fn resolve<'a>(&'a self, text: &'a str) -> Cow<'a, str> {
        match text.strip_prefix('@') {
            Some(rest) if rest.starts_with('@') => Cow::Borrowed(rest),
            Some(key) => Cow::Borrowed(self.tr(key)),
            None => Cow::Borrowed(text),
        }
    }

    /// Таблицы напрямую (тесты, инструменты): `locale` — язык записей.
    pub fn insert_table(&mut self, locale: &str, table: &StringTable) {
        for (key, entry) in &table.0 {
            self.entries
                .insert(key.clone(), (entry.clone(), locale.to_owned()));
        }
        if self.locale.is_empty() {
            locale.clone_into(&mut self.locale);
        }
        self.generation += 1;
    }
}

/// `{имя}` → значение; неизвестные остаются как есть.
fn substitute(text: &str, args: &[(&str, &str)]) -> String {
    if args.is_empty() || !text.contains('{') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let name = &after[..close];
        if let Some((_, value)) = args.iter().find(|(key, _)| *key == name) {
            out.push_str(value);
        } else {
            out.push('{');
            out.push_str(name);
            out.push('}');
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

/// Текст сущности — строка по ключу: при смене языка и правке файла `Text` перепишется сам.
/// Ставится рядом с `Text` (его размер, цвет, режим — свои).
#[derive(Component, Debug, Clone, Default, PartialEq, Reflect)]
#[reflect(Component, Default)]
pub struct Localized {
    pub key: String,
    /// Подстановки `{имя}`.
    pub args: Vec<(String, String)>,
    /// Число для формы множественного числа (`{n}`); `None` — обычная строка.
    pub count: Option<i64>,
}

impl Localized {
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn with_arg(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.args.push((name.into(), value.into()));
        self
    }

    #[must_use]
    pub fn with_count(mut self, n: i64) -> Self {
        self.count = Some(n);
        self
    }

    /// Готовая строка.
    pub fn text(&self, strings: &Strings) -> String {
        let args: Vec<(&str, &str)> = self
            .args
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        match self.count {
            Some(n) => strings.plural(&self.key, n, &args),
            None => strings.format(&self.key, &args),
        }
    }
}

/// Язык сменился — загрузить таблицы; таблица загрузилась или изменилась — перестроить.
pub(crate) fn sync_strings(
    server: Option<Res<AssetServer>>,
    tables: Option<Res<Assets<StringTable>>>,
    mut events: MessageReader<AssetEvent<StringTable>>,
    mut strings: ResMut<Strings>,
) {
    let (Some(server), Some(tables)) = (server, tables) else {
        return;
    };
    let locale = LOCALE.get().to_string();
    let fallback = LOCALE_FALLBACK.get().to_string();
    let mut dirty = events.read().count() > 0;
    if locale != strings.locale || strings.current.is_none() {
        strings.current = Some(server.load(&format!("strings/{locale}.ron")));
        strings.locale = locale;
        dirty = true;
    }
    if fallback != strings.fallback || strings.backup.is_none() {
        strings.backup = Some(server.load(&format!("strings/{fallback}.ron")));
        strings.fallback = fallback;
        dirty = true;
    }
    if !dirty {
        return;
    }
    let mut entries = HashMap::new();
    // Запасной снизу, текущий поверх
    for (handle, locale) in [
        (&strings.backup, &strings.fallback),
        (&strings.current, &strings.locale),
    ] {
        if let Some(table) = handle.as_ref().and_then(|h| tables.get_loaded(h)) {
            for (key, entry) in &table.0 {
                entries.insert(key.clone(), (entry.clone(), locale.clone()));
            }
        }
    }
    if entries != strings.entries {
        strings.entries = entries;
        strings.generation += 1;
    }
}

/// `Localized` → `Text`: новые и изменённые сразу, все — при перестройке строк.
pub(crate) fn apply_localized(
    strings: Res<Strings>,
    mut seen: Local<u64>,
    mut texts: Query<(Ref<Localized>, &mut Text)>,
) {
    let rebuilt = *seen != strings.generation;
    *seen = strings.generation;
    for (localized, mut text) in &mut texts {
        if !rebuilt && !localized.is_changed() {
            continue;
        }
        let content = localized.text(&strings);
        // Не трогаем без нужды: смена `Text` — новая вёрстка
        if text.content != content {
            text.content = content;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(text: &str) -> StringTable {
        engine_assets::formats::parse_data(text.as_bytes(), false).unwrap()
    }

    #[test]
    fn russian_plural_forms() {
        use PluralCategory::{Few, Many, One};
        let cases = [
            (0, Many),
            (1, One),
            (2, Few),
            (4, Few),
            (5, Many),
            (11, Many),
            (12, Many),
            (14, Many),
            (21, One),
            (22, Few),
            (25, Many),
            (101, One),
            (111, Many),
            (112, Many),
            (1001, One),
            (-3, Few),
        ];
        for (n, expected) in cases {
            assert_eq!(plural_category("ru", n), expected, "{n}");
        }
        assert_eq!(plural_category("en", 1), PluralCategory::One);
        assert_eq!(plural_category("en-US", 21), PluralCategory::Other);
    }

    #[test]
    fn plural_text_fallback_and_substitution() {
        let mut strings = Strings::default();
        strings.insert_table(
            "en",
            &table(
                r#"{"orcs.count": (one: "{n} orc", other: "{n} orcs"), "only.en": "English", "hello": "Hello"}"#,
            ),
        );
        strings.insert_table(
            "ru",
            &table(
                r#"{"orcs.count": (one: "{n} орк", few: "{n} орка", many: "{n} орков"),
                    "hello": "Привет, {name}!"}"#,
            ),
        );
        let orcs = |n| strings.plural("orcs.count", n, &[]);
        assert_eq!(orcs(1), "1 орк");
        assert_eq!(orcs(2), "2 орка");
        assert_eq!(orcs(5), "5 орков");
        assert_eq!(orcs(21), "21 орк");
        assert_eq!(orcs(112), "112 орков");
        assert_eq!(strings.format("hello", &[("name", "Рук")]), "Привет, Рук!");
        assert_eq!(strings.tr("only.en"), "English", "запасной язык");
        assert_eq!(strings.tr("missing.key"), "missing.key", "нет нигде — ключ");
        assert_eq!(strings.resolve("@hello"), "Привет, {name}!");
        assert_eq!(strings.resolve("@@почта"), "@почта");
        assert_eq!(strings.resolve("просто текст"), "просто текст");
        assert_eq!(
            substitute("{a} и {b} и {c", &[("a", "1"), ("b", "2")]),
            "1 и 2 и {c"
        );

        // Запись из английского — английское правило
        let mut english = Strings::default();
        english.insert_table(
            "en",
            &table(r#"{"orcs.count": (one: "{n} orc", other: "{n} orcs")}"#),
        );
        assert_eq!(english.plural("orcs.count", 1, &[]), "1 orc");
        assert_eq!(english.plural("orcs.count", 2, &[]), "2 orcs");
    }
}
