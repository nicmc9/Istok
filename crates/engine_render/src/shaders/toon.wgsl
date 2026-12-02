// Стиль «полосы» (toon, ИГ-02): свет режется ступенями рампы, блик — пятном с резким краем,
// по краю силуэта — ободок. Те же входы и группы привязок, что у PBR (`surface.wgsl`), плюс
// рампа в группе кадра. Как выглядит — данные пакета стиля, а не константы шейдера:
// число полос и мягкость — в текстуре рампы, ободок и блик — в `frame.style`.

#include "common.wgsl"

#include "mesh.wgsl"

#include "surface.wgsl"

// Рампа: по X — освещённость 0..1, цвет — во сколько раз светлее (можно с оттенком:
// тени холоднее, свет теплее)
@group(0) @binding(4) var ramp_texture: texture_2d<f32>;
@group(0) @binding(5) var ramp_sampler: sampler;

fn ramp(x: f32) -> vec3<f32> {
    // Явный уровень: выборка внутри цикла по источникам — без производных
    return textureSampleLevel(ramp_texture, ramp_sampler, vec2<f32>(clamp(x, 0.002, 0.998), 0.5), 0.0).rgb;
}

// Вклад источника: ступень рампы по освещённости (с тенью) и пятно блика
fn toon_light(s: Surface, light: LightSample) -> vec3<f32> {
    let n_dot_l = max(dot(s.n, light.l), 0.0);
    // Как у PBR (альбедо / π): пакеты стилей светят той же лампой примерно так же ярко
    var color = s.albedo / PI * light.color * ramp(n_dot_l * light.shadow);
    // Блик: style.z — сила, style.w — порог (чем ближе к 1, тем меньше пятно).
    // Шероховатость делает пятно тусклее, металл — цветным
    if (frame.style.z > 0.0) {
        let h = normalize(s.v + light.l);
        let n_dot_h = max(dot(s.n, h), 0.0);
        let spot = smoothstep(frame.style.w, frame.style.w + 0.004, n_dot_h);
        let tint = mix(vec3<f32>(1.0), s.albedo, s.metallic);
        color += tint * light.color * spot * frame.style.z * (1.0 - s.roughness * 0.8)
            * light.shadow * step(0.001, n_dot_l);
    }
    return color;
}

@fragment
fn fs_main(in: VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let s = read_surface(in, front);
    var color = vec3<f32>(0.0);
    // Насколько точка освещена солнцем — ободок ярче на светлой стороне
    var sun_lit = 0.0;
    if (frame.sun_direction.w > 0.5) {
        let sun = sun_light(in.world_position, s.geometric_n);
        color += toon_light(s, sun);
        sun_lit = max(dot(s.n, sun.l), 0.0) * sun.shadow;
    }
    for (var i = 0u; i < min(frame.counts.x, 32u); i++) {
        let light = local_light(i, in.world_position, s.geometric_n);
        if (all(light.color == vec3<f32>(0.0))) {
            continue;
        }
        color += toon_light(s, light);
    }
    color += frame.ambient.rgb * s.albedo * s.occlusion;
    // Ободок: style.x — сила, style.y — ширина (доля края силуэта); rim_color — цвет
    if (frame.style.x > 0.0) {
        let edge = 1.0 - max(dot(s.n, s.v), 0.0);
        let width = max(frame.style.y, 0.001);
        let rim = smoothstep(1.0 - width, 1.0 - width + 0.06, edge);
        color += frame.rim_color.rgb * rim * frame.style.x * (0.35 + 0.65 * sun_lit);
    }
    color += s.emissive;
    return finish(color, s.alpha, in.world_position);
}
