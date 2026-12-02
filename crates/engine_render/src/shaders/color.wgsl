// Цветовые преобразования: тональная компрессия и sRGB. Без привязок ресурсов —
// подключается и в шейдеры сцены, и в постэффекты.

// Тональная компрессия ACES (аппроксимация Narkowicz): HDR → 0..1
fn tonemap_aces(x: vec3<f32>) -> vec3<f32> {
    return clamp((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), vec3<f32>(0.0), vec3<f32>(1.0));
}

// Мягкая компрессия (расширенный Рейнхард по каналам, белая точка 4): середина почти
// линейна, ступени полос сохраняются, насыщенность не растёт, как у ACES
fn tonemap_soft(x: vec3<f32>) -> vec3<f32> {
    let white = 4.0;
    return clamp(x * (1.0 + x / (white * white)) / (1.0 + x), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let low = c * 12.92;
    let high = 1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(high, low, c <= vec3<f32>(0.0031308));
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let low = c / 12.92;
    let high = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(high, low, c <= vec3<f32>(0.04045));
}

// Яркость для человеческого глаза (веса Rec. 709)
fn luminance(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}
