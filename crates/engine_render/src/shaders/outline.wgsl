// Контур (ИГ-03): вывернутая оболочка. Те же вершины и тот же скиннинг, что у поверхности,
// но каждая вершина сдвинута наружу по нормали на заданное число пикселей экрана, а рисуются
// тыльные грани (отсечение лицевых). Сама модель закрывает оболочку глубиной, снаружи
// остаётся полоса постоянной толщины — она не растёт вблизи и не пропадает вдали.
// Толщина и цвет — атрибут экземпляра (location 14): у каждой сущности свои, вызов один.

#include "common.wgsl"

#include "mesh.wgsl"

struct OutlineOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) color: vec3<f32>,
};

// `outline`: rgb — линейный цвет, w — толщина в пикселях; 0 — экземпляр без контура.
fn expand(world: vec4<f32>, world_normal: vec3<f32>, outline: vec4<f32>) -> OutlineOutput {
    var out: OutlineOutput;
    out.color = outline.rgb;
    if (outline.w <= 0.0) {
        // За ближней плоскостью: треугольник отсечётся целиком
        out.clip_position = vec4<f32>(0.0, 0.0, -2.0, 1.0);
        return out;
    }
    // Оболочку отодвигаем от камеры на две свои толщины: иначе в вогнутых местах
    // (рука у тела) тыльные грани оболочки вылезают поверх лицевых соседей тёмными пятнами
    let ortho = frame.camera_position.w > 0.0;
    let to_point = select(
        normalize(world.xyz - frame.camera_position.xyz),
        frame.camera_forward.xyz,
        ortho,
    );
    let w0 = (frame.view_proj * world).w;
    // Размер пикселя в метрах: в перспективе ~ 2w/высота (FOV ~ 1), в орто — высота вида / высота
    let pixel = select(2.0 * w0, frame.camera_position.w, ortho) / frame.screen.y;
    let pushed = vec4<f32>(world.xyz + to_point * pixel * outline.w * 2.0, 1.0);
    let clip = frame.view_proj * pushed;
    // Направление нормали на экране; сдвиг в NDC (−1..1, отсюда ×2), умноженный на w —
    // после перспективного деления толщина одна и та же на любом расстоянии
    let n = (frame.view_proj * vec4<f32>(world_normal, 0.0)).xy;
    let len = length(n);
    var dir = vec2<f32>(0.0);
    if (len > 1e-6) {
        dir = n / len;
    }
    let offset = dir * outline.w * 2.0 / frame.screen.xy * clip.w;
    out.clip_position = vec4<f32>(clip.xy + offset, clip.z, clip.w);
    return out;
}

@vertex
fn vs_outline(
    in: VertexInput,
    inst: InstanceInput,
    @location(14) outline: vec4<f32>,
) -> OutlineOutput {
    let world = instance_model(inst) * vec4<f32>(in.position, 1.0);
    let n = (instance_normal(inst) * vec4<f32>(in.normal, 0.0)).xyz;
    return expand(world, n, outline);
}

#ifndef PRESKINNED
@vertex
fn vs_outline_skinned(
    in: VertexInput,
    @location(3) joint_indices: vec4<u32>,
    @location(4) joint_weights: vec4<f32>,
    inst: InstanceInput,
    @location(13) joint_offset: vec4<u32>,
    @location(14) outline: vec4<f32>,
) -> OutlineOutput {
    let posed = skin_matrix(joint_offset.x, joint_indices, joint_weights);
    let world = instance_model(inst) * posed * vec4<f32>(in.position, 1.0);
    let n = (instance_normal(inst) * posed * vec4<f32>(in.normal, 0.0)).xyz;
    return expand(world, n, outline);
}
#endif

#ifdef PRESKINNED
@vertex
fn vs_outline_preskinned(
    inst: InstanceInput,
    @builtin(vertex_index) vertex_index: u32,
    @location(13) joint_offset: vec4<u32>,
    @location(14) outline: vec4<f32>,
) -> OutlineOutput {
    let posed = skinned_vertices[joint_offset.y + vertex_index];
    let world = instance_model(inst) * vec4<f32>(posed.position.xyz, 1.0);
    let n = (instance_normal(inst) * vec4<f32>(posed.normal.xyz, 0.0)).xyz;
    return expand(world, n, outline);
}
#endif

@fragment
fn fs_outline(in: OutlineOutput) -> @location(0) vec4<f32> {
#ifdef HDR_OUTPUT
    return vec4<f32>(in.color, 1.0);
#else
    // Без HDR кадр уже в экранных цветах: цвет контура задан как есть, без тонмаппинга
    if (frame.counts.y == 1u) {
        return vec4<f32>(linear_to_srgb(in.color), 1.0);
    }
    return vec4<f32>(in.color, 1.0);
#endif
}
