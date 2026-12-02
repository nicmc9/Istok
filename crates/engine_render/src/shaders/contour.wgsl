// Экранный контур (ИГ-03): линии по глубине кадра. Полноэкранный треугольник, поверх HDR.
// Две приметы края:
// - силуэт — сосед заметно дальше по глубине (край объекта на фоне);
// - излом — вторая разность 1/z. У плоскости 1/z на экране меняется линейно, вторая разность
//   ноль; на ребре (угол куба, сгиб) — нет. Нормали не нужны: хватает одной глубины.
// Линия ложится на ближнюю сторону, поэтому тонкое (палка, ухо) обводится без разрывов —
// то, что вывернутая оболочка не умеет на разделённых нормалях.

struct ContourUniform {
    inv_view_proj: mat4x4<f32>,
    // xyz — позиция камеры
    camera: vec4<f32>,
    // xyz — направление взгляда
    forward: vec4<f32>,
    // rgb — линейный цвет, a — непрозрачность
    color: vec4<f32>,
    // x — толщина в пикселях, y — порог силуэта (доля глубины), z — порог излома
    params: vec4<f32>,
}

@group(0) @binding(0) var<uniform> u: ContourUniform;
@group(0) @binding(1) var depth_tex: texture_depth_2d;

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

const SKY: f32 = 1e9;

// Глубина вдоль взгляда в пикселе; небо — очень далеко.
fn view_depth(p: vec2<i32>, size: vec2<i32>) -> f32 {
    let q = clamp(p, vec2<i32>(0), size - 1);
    let d = textureLoad(depth_tex, q, 0);
    if (d >= 1.0) {
        return SKY;
    }
    let ndc = vec2<f32>(
        (f32(q.x) + 0.5) / f32(size.x) * 2.0 - 1.0,
        1.0 - (f32(q.y) + 0.5) / f32(size.y) * 2.0,
    );
    let world = u.inv_view_proj * vec4<f32>(ndc, d, 1.0);
    return dot(world.xyz / world.w - u.camera.xyz, u.forward.xyz);
}

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(depth_tex));
    let p = vec2<i32>(position.xy);
    let r = i32(max(round(u.params.x), 1.0));
    let c = view_depth(p, size);
    if (c >= SKY) {
        discard;
    }
    let left = view_depth(p - vec2<i32>(r, 0), size);
    let right = view_depth(p + vec2<i32>(r, 0), size);
    let up = view_depth(p - vec2<i32>(0, r), size);
    let down = view_depth(p + vec2<i32>(0, r), size);

    let farthest = max(max(left, right), max(up, down));
    let silhouette = (farthest - c) / c;

    let ic = 1.0 / c;
    let crease = (abs(1.0 / left + 1.0 / right - 2.0 * ic) + abs(1.0 / up + 1.0 / down - 2.0 * ic)) * c;

    let edge = max(
        smoothstep(u.params.y, u.params.y * 1.5, silhouette),
        smoothstep(u.params.z, u.params.z * 1.5, crease),
    );
    if (edge <= 0.0) {
        discard;
    }
    return vec4<f32>(u.color.rgb, u.color.a * edge);
}
