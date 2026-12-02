//! Шейдеры движка (R2-16): встроенные исходники, препроцессор, сборка с проверкой ошибок.
//!
//! Исходники встроены в бинарник и доступны ресурсам как `engine://shaders/*.wgsl`.
//! При разработке на desktop CVar `assets.engine_dir = "crates/engine_render/src"` берёт их
//! из папки, и правка `.wgsl` применяется на лету (горячая перезагрузка ресурсов).

use std::collections::HashMap;

/// Встроенные исходники: путь относительно `engine://` и текст.
// [Rust] `include_str!` вставляет содержимое файла в бинарник на этапе компиляции.
pub(crate) const EMBEDDED: &[(&str, &str)] = &[
    ("shaders/color.wgsl", include_str!("shaders/color.wgsl")),
    ("shaders/common.wgsl", include_str!("shaders/common.wgsl")),
    ("shaders/post.wgsl", include_str!("shaders/post.wgsl")),
    ("shaders/smaa.wgsl", include_str!("shaders/smaa.wgsl")),
    ("shaders/mesh.wgsl", include_str!("shaders/mesh.wgsl")),
    ("shaders/skin.wgsl", include_str!("shaders/skin.wgsl")),
    ("shaders/pbr.wgsl", include_str!("shaders/pbr.wgsl")),
    ("shaders/surface.wgsl", include_str!("shaders/surface.wgsl")),
    ("shaders/toon.wgsl", include_str!("shaders/toon.wgsl")),
    ("shaders/outline.wgsl", include_str!("shaders/outline.wgsl")),
    ("shaders/contour.wgsl", include_str!("shaders/contour.wgsl")),
    (
        "shaders/overlays.wgsl",
        include_str!("shaders/overlays.wgsl"),
    ),
    ("shaders/shadow.wgsl", include_str!("shaders/shadow.wgsl")),
    ("shaders/debug.wgsl", include_str!("shaders/debug.wgsl")),
    ("shaders/text.wgsl", include_str!("shaders/text.wgsl")),
    ("shaders/sprites.wgsl", include_str!("shaders/sprites.wgsl")),
    ("shaders/game_ui.wgsl", include_str!("shaders/game_ui.wgsl")),
    (
        "shaders/particles.wgsl",
        include_str!("shaders/particles.wgsl"),
    ),
    ("shaders/decals.wgsl", include_str!("shaders/decals.wgsl")),
];

pub(crate) fn embedded_sources() -> HashMap<String, String> {
    EMBEDDED
        .iter()
        .map(|(name, source)| ((*name).to_owned(), (*source).to_owned()))
        .collect()
}

/// Препроцессор + создание модуля. Ошибки WGSL ловятся через error scope и возвращаются
/// текстом — без этого wgpu сообщил бы о них через обработчик ошибок устройства (паника).
pub(crate) fn compile(
    device: &wgpu::Device,
    sources: &HashMap<String, String>,
    name: &str,
    defines: &[&str],
) -> Result<wgpu::ShaderModule, String> {
    let code = crate::preprocess::preprocess(name, sources, defines)?;
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(name),
        source: wgpu::ShaderSource::Wgsl(code.into()),
    });
    let error = pop_scope(scope);
    match error {
        Some(error) => Err(format!("{name}: {error}")),
        None => Ok(module),
    }
}

/// Создание пайплайна с перехватом ошибок валидации (несовпадение раскладок и т.п.).
pub(crate) fn checked<T>(device: &wgpu::Device, create: impl FnOnce() -> T) -> Result<T, String> {
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let value = create();
    match pop_scope(scope) {
        Some(error) => Err(error.to_string()),
        None => Ok(value),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn pop_scope(scope: wgpu::ErrorScopeGuard) -> Option<wgpu::Error> {
    // На native результат готов сразу — ожидание не блокирует
    engine_core::tasks::block_on(scope.pop())
}

#[cfg(target_arch = "wasm32")]
fn pop_scope(scope: wgpu::ErrorScopeGuard) -> Option<wgpu::Error> {
    // В браузере блокировать нельзя; горячей перезагрузки на Web нет — проверку пропускаем
    drop(scope.pop());
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Устройство GPU для проверки шейдеров; `None` — GPU нет (тест пропускается).
    fn device() -> Option<wgpu::Device> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter =
            pollster_block(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .ok()?;
        let (device, _) =
            pollster_block(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
        Some(device)
    }

    /// Ждать future без исполнителя: на native запросы wgpu завершаются сразу.
    fn pollster_block<F: std::future::Future>(future: F) -> F::Output {
        let mut future = std::pin::pin!(future);
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
                return value;
            }
            std::thread::yield_now();
        }
    }

    /// ИГ-02, ИГ-03: все варианты шейдеров поверхности и контура собираются — и те, что на этой машине не
    /// нужны (без HDR — старые GPU и GLES, кости в uniform — без storage в вершинах).
    #[test]
    fn surface_shader_permutations_compile() {
        let Some(device) = device() else {
            eprintln!("Пропуск: нет GPU");
            return;
        };
        let sources = embedded_sources();
        for name in [
            "shaders/pbr.wgsl",
            "shaders/toon.wgsl",
            "shaders/outline.wgsl",
        ] {
            for hdr in [false, true] {
                for skin in [None, Some("JOINT_STORAGE"), Some("PRESKINNED")] {
                    let mut defines = Vec::new();
                    if hdr {
                        defines.push("HDR_OUTPUT");
                    }
                    defines.extend(skin);
                    if let Err(error) = compile(&device, &sources, name, &defines) {
                        panic!("{name} {defines:?}: {error}");
                    }
                }
            }
        }
    }
}
