// Наложения на поверхность (ИГ-06). Коробка следа фигуры только накрывает пиксели; точка
// поверхности берётся из глубины кадра и переводится в плоскость сущности (XZ), где
// считается расстояние до фигуры. Обратные матрицы — на CPU: у WGSL нет inverse.

#include "color.wgsl"

struct OverlayUniform {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    // x = 1 — кодировать sRGB в шейдере, y — время (с) для пульсации
    extra: vec4<f32>,
}

struct Instance {
    @location(0) world0: vec4<f32>,
    @location(1) world1: vec4<f32>,
    @location(2) world2: vec4<f32>,
    @location(3) world3: vec4<f32>,
    @location(4) local0: vec4<f32>,
    @location(5) local1: vec4<f32>,
    @location(6) local2: vec4<f32>,
    @location(7) local3: vec4<f32>,
    // x — вид (0 квадрат, 1 шестиугольник, 2 отрезок пути, 3 треугольник), y — ширина рамки,
    // z — пульсация, w — флаги
    @location(8) shape: vec4<f32>,
    @location(9) p0: vec4<f32>,
    @location(10) p1: vec4<f32>,
    @location(11) extra: vec4<f32>,
    @location(12) fill: vec4<f32>,
    @location(13) border: vec4<f32>,
}

@group(0) @binding(0) var<uniform> camera: OverlayUniform;
@group(0) @binding(1) var depth_tex: texture_depth_2d;

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) @interpolate(flat) local0: vec4<f32>,
    @location(1) @interpolate(flat) local1: vec4<f32>,
    @location(2) @interpolate(flat) local2: vec4<f32>,
    @location(3) @interpolate(flat) local3: vec4<f32>,
    @location(4) @interpolate(flat) shape: vec4<f32>,
    @location(5) @interpolate(flat) p0: vec4<f32>,
    @location(6) @interpolate(flat) p1: vec4<f32>,
    @location(7) @interpolate(flat) extra: vec4<f32>,
    @location(8) @interpolate(flat) fill: vec4<f32>,
    @location(9) @interpolate(flat) border: vec4<f32>,
}

// Тот же куб, что у декалей: обход наружу, тыльные грани срезаются.
const CORNER = array<vec3<f32>, 36>(
    vec3<f32>(-0.5, -0.5, 0.5), vec3<f32>(0.5, 0.5, 0.5), vec3<f32>(-0.5, 0.5, 0.5),
    vec3<f32>(-0.5, -0.5, 0.5), vec3<f32>(0.5, -0.5, 0.5), vec3<f32>(0.5, 0.5, 0.5),
    vec3<f32>(0.5, -0.5, -0.5), vec3<f32>(-0.5, 0.5, -0.5), vec3<f32>(-0.5, -0.5, -0.5),
    vec3<f32>(0.5, -0.5, -0.5), vec3<f32>(0.5, 0.5, -0.5), vec3<f32>(-0.5, 0.5, -0.5),
    vec3<f32>(-0.5, 0.5, 0.5), vec3<f32>(0.5, 0.5, -0.5), vec3<f32>(0.5, 0.5, 0.5),
    vec3<f32>(-0.5, 0.5, 0.5), vec3<f32>(-0.5, 0.5, -0.5), vec3<f32>(0.5, 0.5, -0.5),
    vec3<f32>(-0.5, -0.5, 0.5), vec3<f32>(0.5, -0.5, 0.5), vec3<f32>(0.5, -0.5, -0.5),
    vec3<f32>(-0.5, -0.5, 0.5), vec3<f32>(0.5, -0.5, -0.5), vec3<f32>(-0.5, -0.5, -0.5),
    vec3<f32>(0.5, -0.5, -0.5), vec3<f32>(0.5, 0.5, 0.5), vec3<f32>(0.5, 0.5, -0.5),
    vec3<f32>(0.5, -0.5, -0.5), vec3<f32>(0.5, -0.5, 0.5), vec3<f32>(0.5, 0.5, 0.5),
    vec3<f32>(-0.5, -0.5, 0.5), vec3<f32>(-0.5, 0.5, -0.5), vec3<f32>(-0.5, 0.5, 0.5),
    vec3<f32>(-0.5, -0.5, 0.5), vec3<f32>(-0.5, -0.5, -0.5), vec3<f32>(-0.5, 0.5, -0.5),
);

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, inst: Instance) -> VertexOutput {
    let world = mat4x4<f32>(inst.world0, inst.world1, inst.world2, inst.world3)
        * vec4<f32>(CORNER[vi], 1.0);
    var out: VertexOutput;
    out.clip_position = camera.view_proj * world;
    out.local0 = inst.local0;
    out.local1 = inst.local1;
    out.local2 = inst.local2;
    out.local3 = inst.local3;
    out.shape = inst.shape;
    out.p0 = inst.p0;
    out.p1 = inst.p1;
    out.extra = inst.extra;
    out.fill = inst.fill;
    out.border = inst.border;
    return out;
}

// Расстояние со знаком (внутри < 0) до квадрата с половиной стороны `h`.
fn sd_square(p: vec2<f32>, h: f32) -> f32 {
    let d = abs(p) - vec2<f32>(h);
    return length(max(d, vec2<f32>(0.0))) + min(max(d.x, d.y), 0.0);
}

// До правильного шестиугольника с апофемой `h` (вершины на оси X; И. Килез).
fn sd_hex(p_in: vec2<f32>, h: f32) -> f32 {
    let k = vec3<f32>(-0.866025404, 0.5, 0.577350269);
    var p = abs(p_in.yx);
    p -= 2.0 * min(dot(k.xy, p), 0.0) * k.xy;
    p -= vec2<f32>(clamp(p.x, -k.z * h, k.z * h), h);
    return length(p) * sign(p.y);
}

fn has_flag(flags: f32, bit: u32) -> bool {
    return (u32(flags + 0.5) & bit) != 0u;
}

// Расстояние со знаком до края фигуры и до края рамки (рамка — только по своим рёбрам).
// Возвращает (до фигуры, до внешнего края, где рамка).
fn shape_distance(p: vec2<f32>, in: VertexOutput) -> vec2<f32> {
    let kind = u32(in.shape.x + 0.5);
    if (kind <= 1u) {
        let c = cos(in.p0.w);
        let s = sin(in.p0.w);
        let q = p - in.p0.xy;
        let r = vec2<f32>(c * q.x + s * q.y, -s * q.x + c * q.y);
        var d = sd_square(r, in.p0.z);
        if (kind == 1u) {
            d = sd_hex(r, in.p0.z);
        }
        return vec2<f32>(d, d);
    }
    if (kind == 2u) {
        // Отрезок пути: полоса вокруг прямой, срезанная плоскостями в начале и в конце
        let a = in.p0.xy;
        let b = in.p0.zw;
        let dir = normalize(b - a);
        let across = abs(dir.x * (p.y - a.y) - dir.y * (p.x - a.x)) - in.extra.x;
        let after_start = -dot(p - a, in.p1.xy);
        let before_end = dot(p - b, in.p1.zw);
        let inside = max(across, max(after_start, before_end));
        // Рамка: по бокам и на концах пути, но не на внутренних стыках
        var edge = across;
        if (has_flag(in.shape.w, 1u)) {
            edge = max(edge, after_start);
        }
        if (has_flag(in.shape.w, 2u)) {
            edge = max(edge, before_end);
        }
        return vec2<f32>(inside, edge);
    }
    // Треугольник многоугольника
    let v = array<vec2<f32>, 3>(in.p0.xy, in.p0.zw, in.p1.xy);
    let orient = sign((v[1].x - v[0].x) * (v[2].y - v[0].y) - (v[1].y - v[0].y) * (v[2].x - v[0].x));
    var inside = -1e9;
    var edge = -1e9;
    for (var i = 0u; i < 3u; i++) {
        let u = v[i];
        let w = v[(i + 1u) % 3u];
        let e = normalize(w - u);
        // Расстояние до прямой ребра, наружу > 0
        let d = -orient * (e.x * (p.y - u.y) - e.y * (p.x - u.x));
        inside = max(inside, d);
        if (has_flag(in.shape.w, 1u << i)) {
            edge = max(edge, d);
        }
    }
    return vec2<f32>(inside, edge);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(depth_tex));
    let uv = in.clip_position.xy / size;
    let depth = textureLoad(depth_tex, vec2<i32>(in.clip_position.xy), 0);
    // Производные — до любого discard: им нужен единый поток соседних пикселей
    let world_h = camera.inv_view_proj * vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    let world = world_h.xyz / world_h.w;
    let to_local = mat4x4<f32>(in.local0, in.local1, in.local2, in.local3);
    let local = (to_local * vec4<f32>(world, 1.0)).xyz;
    // Крутое (ноги стоящих, стены) не красим: нормаль поверхности из производных точки
    let normal = normalize(cross(dpdy(world), dpdx(world)));
    let up = normalize((transpose(to_local) * vec4<f32>(0.0, 1.0, 0.0, 0.0)).xyz);
    let flat_enough = smoothstep(0.45, 0.7, abs(dot(normal, up)));

    let p = local.xz;
    // Сглаживание края — ширина пикселя в плоскости фигуры
    let aa = max(fwidth(p.x) + fwidth(p.y), 1e-4);
    if (depth >= 1.0) {
        discard;
    }
    let d = shape_distance(p, in);
    let coverage = 1.0 - smoothstep(-aa * 0.5, aa * 0.5, d.x);
    if (coverage <= 0.0 || flat_enough <= 0.0) {
        discard;
    }
    var color = in.fill;
    let border_width = in.shape.y;
    if (border_width > 0.0) {
        let in_border = smoothstep(-border_width - aa * 0.5, -border_width + aa * 0.5, d.y);
        color = mix(color, in.border, in_border);
    }
    var alpha = color.a * coverage * flat_enough;
    if (in.shape.z > 0.0) {
        let wave = 0.5 - 0.5 * cos(camera.extra.y * in.shape.z * 6.2831853);
        alpha *= 1.0 - 0.6 * wave;
    }
    if (alpha <= 0.0) {
        discard;
    }
    var rgb = color.rgb;
    if (camera.extra.x > 0.5) {
        rgb = linear_to_srgb(rgb);
    }
    return vec4<f32>(rgb, alpha);
}
