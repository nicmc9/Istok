//! Android: экранная клавиатура (Б-19).
//!
//! С `GameActivity` клавиатура (IME) пишет не нажатия клавиш, а состояние поля ввода, и
//! `winit` 0.30 эти события пропускает. Читать поле из Rust через `android-activity` 0.6.1
//! нельзя: у пустого поля `GameTextInput_getState` отдаёт нулевой указатель, а крейт делает
//! из него срез без проверки. Поэтому `MainActivity` (Java) копирует текст поля и счётчик
//! Enter в статические поля `istokImeText` / `istokImeEnters`, а главный поток раз в кадр
//! читает их через JNI и превращает разницу с прошлым в символы, Backspace и Enter. Нет
//! полей в Activity приложения — одно предупреждение, клавиатура показывается без текста.
//!
//! Запрос показа в первые кадры (окно ещё без фокуса) Android молча игнорирует. Поэтому,
//! пока клавиатура ни разу не появилась (`istokImeVisible`), запрос повторяется; спрятал её
//! пользователь — не повторяется, но касание экрана при поле в фокусе показывает снова.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use android_activity::input::{ImeOptions, InputType, TextInputAction};
use jni::objects::{JObject, JString};
use jni::{jni_sig, jni_str};

use crate::InputEvent;
use crate::text_input::{diff, key};

/// Что уже передано движку: текст поля и счётчик Enter.
static SEEN: Mutex<(String, i32)> = Mutex::new((String::new(), 0));
/// Клавиатура показана — поле опрашивается.
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// В Activity нет полей — больше не пытаться.
static MISSING: AtomicBool = AtomicBool::new(false);
/// Показ запрошен, а клавиатура ещё ни разу не появилась — повторять.
static PENDING: AtomicBool = AtomicBool::new(false);
/// Было касание экрана с прошлого кадра.
static TAPPED: AtomicBool = AtomicBool::new(false);
/// Кадров до следующего повтора запроса.
static RETRY_IN: AtomicU32 = AtomicU32::new(0);

/// Повтор запроса показа — раз в столько кадров.
const RETRY_EVERY: u32 = 20;

/// Касание экрана: если поле в фокусе, а клавиатура спрятана, — показать снова.
pub(crate) fn on_touch() {
    TAPPED.store(true, Ordering::Relaxed);
}

/// Показать или спрятать клавиатуру.
pub(crate) fn set_visible(visible: bool) {
    let Some(app) = crate::android::app() else {
        return;
    };
    if visible {
        // TYPE_NULL: без подсказок слов, Enter приходит действием (`onEditorAction`). С
        // текстовым однострочным полем Gboard на Enter не присылает ничего
        app.set_ime_editor_info(
            InputType::empty(),
            TextInputAction::None,
            ImeOptions::IME_FLAG_NO_FULLSCREEN,
        );
        // Что уже есть в поле — не новое
        if let Some((text, enters, _)) = read() {
            *SEEN
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = (text, enters);
        }
        app.show_soft_input(true);
        RETRY_IN.store(RETRY_EVERY, Ordering::Relaxed);
    } else {
        app.hide_soft_input(true);
    }
    PENDING.store(visible, Ordering::Relaxed);
    ACTIVE.store(visible, Ordering::Relaxed);
}

/// Изменения поля с прошлого кадра → события ввода.
pub(crate) fn poll(emit: &mut dyn FnMut(InputEvent)) {
    if !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let Some((text, enters, shown)) = read() else {
        return;
    };
    let tapped = TAPPED.swap(false, Ordering::Relaxed);
    if shown {
        PENDING.store(false, Ordering::Relaxed);
    } else if tapped || PENDING.load(Ordering::Relaxed) {
        let wait = RETRY_IN.load(Ordering::Relaxed);
        if tapped || wait == 0 {
            if let Some(app) = crate::android::app() {
                app.show_soft_input(true);
            }
            RETRY_IN.store(RETRY_EVERY, Ordering::Relaxed);
        } else {
            RETRY_IN.store(wait - 1, Ordering::Relaxed);
        }
    }
    let mut seen = SEEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if seen.0 != text {
        for event in diff(&seen.0, &text) {
            emit(event);
        }
        seen.0 = text;
    }
    for _ in seen.1..enters {
        for event in key(crate::Key::Enter) {
            emit(event);
        }
    }
    seen.1 = enters;
}

/// Текст поля, счётчик Enter и видимость клавиатуры из статических полей Activity.
fn read() -> Option<(String, i32, bool)> {
    if MISSING.load(Ordering::Relaxed) {
        return None;
    }
    let app = crate::android::app()?;
    // SAFETY: указатель на JavaVM процесса действителен всё время работы приложения
    #[allow(unsafe_code)]
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    let result = vm.attach_current_thread(|env| {
        env.with_local_frame(8, |env| -> jni::errors::Result<(String, i32, bool)> {
            let raw = app.activity_as_ptr() as jni::sys::jobject;
            // SAFETY: ссылка на Activity действительна, пока живёт AndroidApp; Cast не
            // удаляет её при выходе
            #[allow(unsafe_code)]
            let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
            let class = env.get_object_class(&*activity)?;
            let text = env
                .get_static_field(
                    &class,
                    jni_str!("istokImeText"),
                    jni_sig!("Ljava/lang/String;"),
                )?
                .l()?;
            let text = if text.is_null() {
                String::new()
            } else {
                env.cast_local::<JString>(text)?.try_to_string(env)?
            };
            let enters = env
                .get_static_field(&class, jni_str!("istokImeEnters"), jni_sig!("I"))?
                .i()?;
            let shown = env
                .get_static_field(&class, jni_str!("istokImeVisible"), jni_sig!("Z"))?
                .z()?;
            Ok((text, enters, shown))
        })
    });
    match result {
        Ok(state) => Some(state),
        Err(error) => {
            MISSING.store(true, Ordering::Relaxed);
            tracing::warn!(
                "Текст экранной клавиатуры недоступен: в Activity нет полей istokImeText, \
                 istokImeEnters, istokImeVisible (см. MainActivity.java в platforms/android): \
                 {error}"
            );
            None
        }
    }
}
