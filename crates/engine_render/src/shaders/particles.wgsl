// Билборд частицы (R2-22). Освещение не считается: цвет задаёт эмиттер.
// Шейдер обычный вершинный и фрагментный: на GLES 3.2 он идёт вместе с остальными.
// Симуляция на GPU сюда не входит — позиции уже мировые, их прислал CPU.

#include "color.wgsl"

struct ParticleUniform {
    view_proj: mat4x4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    // xyz — позиция камеры (вертикальные и вдоль скорости поворачиваются к ней); w = 1 — орто
    eye: vec4<f32>,
    // x = 1 — кодировать sRGB в шейдере (цель без sRGB-вида и без HDR)
    extra: vec4<f32>,
}

struct Instance {
    @location(0) center_size: vec4<f32>,
    @location(1) color: vec4<f32>,
    // xyz — вытягивание вдоль скорости, w — ориентация (0 к камере, 1 вертикально, 2 по скорости)
    @location(2) axis: vec4<f32>,
}

@group(0) @binding(0) var<uniform> particle: ParticleUniform;
@group(0) @binding(1) var particle_texture: texture_2d<f32>;
@group(0) @binding(2) var particle_sampler: sampler;

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
}

// Один квад на частицу, без буфера вершин: угол берётся из номера вершины.
const CORNER = array<vec2<f32>, 4>(
    vec2<f32>(-0.5, 0.5),
    vec2<f32>(-0.5, -0.5),
    vec2<f32>(0.5, -0.5),
    vec2<f32>(0.5, 0.5),
);
const TRI = array<u32, 6>(0u, 1u, 2u, 0u, 2u, 3u);
const UV = array<vec2<f32>, 4>(
    vec2<f32>(0.0, 0.0),
    vec2<f32>(0.0, 1.0),
    vec2<f32>(1.0, 1.0),
    vec2<f32>(1.0, 0.0),
);

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, inst: Instance) -> VertexOutput {
    let id = TRI[vi];
    let corner = CORNER[id];
    let center = inst.center_size.xyz;
    let size = inst.center_size.w;
    var right = particle.right.xyz;
    var up = particle.up.xyz;
    var height = size;
    let mode = u32(inst.axis.w + 0.5);
    // В орто к камере — против взгляда, одинаково для всех частиц
    let to_eye = select(particle.eye.xyz - center, cross(particle.right.xyz, particle.up.xyz), particle.eye.w > 0.5);
    if (mode == 1u) {
        // Стоит по миру: вверх — Y, вбок — поперёк взгляда
        up = vec3<f32>(0.0, 1.0, 0.0);
        let side = cross(up, to_eye);
        if (dot(side, side) > 1e-8) {
            right = normalize(side);
        }
    } else if (mode == 2u) {
        // Вдоль скорости: длиннее на быстром ходу
        let len = length(inst.axis.xyz);
        if (len > 1e-5) {
            up = inst.axis.xyz / len;
            let side = cross(up, to_eye);
            if (dot(side, side) > 1e-8) {
                right = normalize(side);
            }
            height = size + len;
        }
    }
    let world = center + right * corner.x * size + up * corner.y * height;
    var out: VertexOutput;
    out.clip_position = particle.view_proj * vec4<f32>(world, 1.0);
    out.uv = UV[id];
    out.color = inst.color;
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let sample = textureSample(particle_texture, particle_sampler, in.uv);
    var color = sample.rgb * in.color.rgb;
    let alpha = sample.a * in.color.a;
    if (alpha <= 0.0) {
        discard;
    }
    if (particle.extra.x > 0.5) {
        color = linear_to_srgb(color);
    }
    return vec4<f32>(color, alpha);
}
