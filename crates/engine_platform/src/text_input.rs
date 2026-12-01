//! Текст с экранной клавиатуры (Б-19): общее для платформ.

use crate::{InputEvent, Key};

/// Нажатие и отпускание клавиши — для клавиш, которые экранная клавиатура присылает текстом
/// (Enter на iOS приходит как «\n»).
pub(crate) fn key(key: Key) -> [InputEvent; 2] {
    [
        InputEvent::Key { key, pressed: true },
        InputEvent::Key {
            key,
            pressed: false,
        },
    ]
}

/// Разница двух состояний поля ввода: сколько символов стёрто с конца общего начала и что
/// дописано. Клавиатура, заменившая составляемое слово, — стирание и новые символы.
// Нужна Android и тестам
#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
pub(crate) fn diff(old: &str, new: &str) -> Vec<InputEvent> {
    let common = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let mut events = Vec::new();
    for _ in common..old.chars().count() {
        events.extend(key(Key::Backspace));
    }
    for c in new.chars().skip(common) {
        if c == '\n' || c == '\r' {
            events.extend(key(Key::Enter));
        } else if !c.is_control() {
            events.push(InputEvent::Char(c));
        }
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chars(events: &[InputEvent]) -> String {
        events
            .iter()
            .filter_map(|e| match e {
                InputEvent::Char(c) => Some(*c),
                InputEvent::Key {
                    key: Key::Backspace,
                    pressed: true,
                } => Some('⌫'),
                InputEvent::Key {
                    key: Key::Enter,
                    pressed: true,
                } => Some('⏎'),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn typing_erasing_and_enter() {
        assert_eq!(chars(&diff("", "по")), "по");
        assert_eq!(chars(&diff("по", "пос")), "с");
        // Клавиатура заменила составляемое слово: стереть хвост, дописать новое
        assert_eq!(chars(&diff("help me", "help mi")), "⌫i");
        assert_eq!(chars(&diff("sun", "su")), "⌫");
        assert_eq!(chars(&diff("sun 1", "sun 1\n")), "⏎");
    }
}
