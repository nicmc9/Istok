// PBR (metallic-roughness, как в glTF): BRDF Кука–Торранса с GGX.
// Группы привязок: 0 — кадр (камера, свет, карта теней), 1 — материал, 2 — кости
// скелетного меша. Матрица модели — атрибут экземпляра. Вершины, тени и источники — общие
// со стилем «полосы» (`surface.wgsl`, ИГ-02).

#include "common.wgsl"

#include "mesh.wgsl"

#include "surface.wgsl"

// Распределение микрограней GGX
fn distribution_ggx(n_dot_h: f32, roughness: f32) -> f32 {
    let a = roughness * roughness;
    let a2 = a * a;
    let d = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    return a2 / (PI * d * d);
}

// Затенение микрограней (Смит, Шлик-GGX)
fn geometry_smith(n_dot_v: f32, n_dot_l: f32, roughness: f32) -> f32 {
    let k = (roughness + 1.0) * (roughness + 1.0) / 8.0;
    let gv = n_dot_v / (n_dot_v * (1.0 - k) + k);
    let gl = n_dot_l / (n_dot_l * (1.0 - k) + k);
    return gv * gl;
}

fn fresnel_schlick(cos_theta: f32, f0: vec3<f32>) -> vec3<f32> {
    return f0 + (1.0 - f0) * pow(clamp(1.0 - cos_theta, 0.0, 1.0), 5.0);
}

// Вклад одного источника света
fn shade(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, radiance: vec3<f32>,
         albedo: vec3<f32>, metallic: f32, roughness: f32) -> vec3<f32> {
    let h = normalize(v + l);
    let n_dot_l = max(dot(n, l), 0.0);
    let n_dot_v = max(dot(n, v), 1e-4);
    let f0 = mix(vec3<f32>(0.04), albedo, metallic);
    let f = fresnel_schlick(max(dot(h, v), 0.0), f0);
    let specular = distribution_ggx(max(dot(n, h), 0.0), roughness)
        * geometry_smith(n_dot_v, n_dot_l, roughness) * f
        / max(4.0 * n_dot_v * n_dot_l, 1e-4);
    let diffuse = (vec3<f32>(1.0) - f) * (1.0 - metallic) * albedo / PI;
    return (diffuse + specular) * radiance * n_dot_l;
}

@fragment
fn fs_main(in: VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let s = read_surface(in, front);
    var color = vec3<f32>(0.0);
    if (frame.sun_direction.w > 0.5) {
        let sun = sun_light(in.world_position, s.geometric_n);
        color += shade(s.n, s.v, sun.l, sun.color * sun.shadow, s.albedo, s.metallic, s.roughness);
    }
    for (var i = 0u; i < min(frame.counts.x, 32u); i++) {
        let light = local_light(i, in.world_position, s.geometric_n);
        if (all(light.color == vec3<f32>(0.0))) {
            continue;
        }
        color += shade(s.n, s.v, light.l, light.color * light.shadow,
                       s.albedo, s.metallic, s.roughness);
    }
    color += frame.ambient.rgb * s.albedo * s.occlusion;
    color += s.emissive;
    return finish(color, s.alpha, in.world_position);
}
