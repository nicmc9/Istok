// Интерфейс игры (ИГ-09а): прямоугольники панелей в пикселях цели, цвет × картинка.
// Глифы текста интерфейса рисует шейдер текста в том же проходе.

#include "color.wgsl"

struct UiUniform {
    // xy — размер цели в пикселях, z = 1 — кодировать sRGB (цель без sRGB-вида)
    screen: vec4<f32>,
};

@group(0) @binding(0) var<uniform> ui: UiUniform;
@group(0) @binding(1) var ui_texture: texture_2d<f32>;
@group(0) @binding(2) var ui_sampler: sampler;

struct VertexInput {
    // Пиксели от левого верхнего угла цели
    @location(0) position: vec2<f32>,
    @location(1) uv: vec2<f32>,
    // Линейный цвет
    @location(2) color: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    let ndc = in.position / ui.screen.xy * 2.0 - 1.0;
    out.clip_position = vec4<f32>(ndc.x, -ndc.y, 0.0, 1.0);
    out.uv = in.uv;
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let sample = textureSample(ui_texture, ui_sampler, in.uv);
    var color = sample.rgb * in.color.rgb;
    let alpha = sample.a * in.color.a;
    if (ui.screen.z > 0.5) {
        color = linear_to_srgb(color);
    }
    return vec4<f32>(color, alpha);
}
