//! Android: отступы системных панелей и выреза экрана через JNI (Б-14).
//!
//! С `GameActivity` и `targetSdk` 35+ приложение рисуется от края до края: строка состояния и
//! панель навигации лежат поверх кадра, а `content_rect` — весь экран. `android-activity`
//! 0.6 отступы наружу не отдаёт (событие `InsetsChanged` winit пропускает), поэтому они
//! читаются стандартным API Android: `getWindow().getDecorView().getRootWindowInsets()`.
//!
//! [C++] JNI — тот же интерфейс, что в C++ (`JNIEnv`, `CallObjectMethod`), крейт `jni`
//! оборачивает его с проверкой исключений Java и временем жизни локальных ссылок.

use std::sync::Mutex;

use jni::objects::{JObject, JValue};
use jni::{Env, jni_sig, jni_str};

/// Отступы читаются не каждый кадр: это несколько вызовов Java, а меняются они только при
/// повороте экрана и смене режима панелей.
const REFRESH_EVERY: u32 = 30;

/// (отступы, кадров до следующего чтения)
static CACHE: Mutex<([u32; 4], u32)> = Mutex::new(([0; 4], 0));

/// Отступы слева, сверху, справа и снизу в пикселях окна. Ошибка JNI — нули и запись в лог.
pub(crate) fn system_insets() -> [u32; 4] {
    let mut cache = CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if cache.1 > 0 {
        cache.1 -= 1;
        return cache.0;
    }
    cache.1 = REFRESH_EVERY;
    match read_insets() {
        Ok(Some(insets)) => cache.0 = insets,
        // Окно ещё не прикреплено — отступов пока нет, спросим на следующем кадре
        Ok(None) => cache.1 = 0,
        Err(error) => tracing::warn!("Отступы системных панелей не прочитаны: {error}"),
    }
    cache.0
}

fn read_insets() -> jni::errors::Result<Option<[u32; 4]>> {
    let Some(app) = crate::android::app() else {
        return Ok(None);
    };
    let sdk = app.config().sdk_version();
    // SAFETY: указатель на JavaVM процесса действителен всё время работы приложения
    #[allow(unsafe_code)]
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| {
        // Локальные ссылки этого чтения освобождаются при выходе из кадра
        env.with_local_frame(16, |env| {
            let raw = app.activity_as_ptr() as jni::sys::jobject;
            // SAFETY: ссылка на Activity действительна, пока живёт AndroidApp; Cast не
            // удаляет её при выходе
            #[allow(unsafe_code)]
            let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
            let window = env
                .call_method(
                    &*activity,
                    jni_str!("getWindow"),
                    jni_sig!("()Landroid/view/Window;"),
                    &[],
                )?
                .l()?;
            let decor = env
                .call_method(
                    &window,
                    jni_str!("getDecorView"),
                    jni_sig!("()Landroid/view/View;"),
                    &[],
                )?
                .l()?;
            let insets = env
                .call_method(
                    &decor,
                    jni_str!("getRootWindowInsets"),
                    jni_sig!("()Landroid/view/WindowInsets;"),
                    &[],
                )?
                .l()?;
            if insets.is_null() {
                return Ok(None);
            }
            let sides = if sdk >= 30 {
                modern_insets(env, &insets)?
            } else {
                legacy_insets(env, &insets)?
            };
            Ok(Some(sides.map(|side| u32::try_from(side).unwrap_or(0))))
        })
    })
}

/// API 30+: панели и вырез одним `Insets`.
fn modern_insets(env: &mut Env, insets: &JObject) -> jni::errors::Result<[i32; 4]> {
    let mut mask = 0;
    for name in [jni_str!("systemBars"), jni_str!("displayCutout")] {
        mask |= env
            .call_static_method(
                jni_str!("android/view/WindowInsets$Type"),
                name,
                jni_sig!("()I"),
                &[],
            )?
            .i()?;
    }
    let sides = env
        .call_method(
            insets,
            jni_str!("getInsets"),
            jni_sig!("(I)Landroid/graphics/Insets;"),
            &[JValue::Int(mask)],
        )?
        .l()?;
    let mut out = [0; 4];
    for (value, name) in out.iter_mut().zip([
        jni_str!("left"),
        jni_str!("top"),
        jni_str!("right"),
        jni_str!("bottom"),
    ]) {
        *value = env.get_field(&sides, name, jni_sig!("I"))?.i()?;
    }
    Ok(out)
}

/// API 26–29: только системные панели (вырез на этих версиях — редкость).
fn legacy_insets(env: &mut Env, insets: &JObject) -> jni::errors::Result<[i32; 4]> {
    let mut out = [0; 4];
    for (value, name) in out.iter_mut().zip([
        jni_str!("getSystemWindowInsetLeft"),
        jni_str!("getSystemWindowInsetTop"),
        jni_str!("getSystemWindowInsetRight"),
        jni_str!("getSystemWindowInsetBottom"),
    ]) {
        *value = env.call_method(insets, name, jni_sig!("()I"), &[])?.i()?;
    }
    Ok(out)
}
