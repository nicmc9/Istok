// Общее для стилей поверхности (ИГ-02): вершины, тени, источники света, свойства материала
// в точке. Стиль (PBR, полосы) подключает этот файл и считает свет по-своему в `fs_main`.
// Перед ним — `common.wgsl` (кадр) и `mesh.wgsl` (материал, вершины).

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) world_position: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    // Подсветка экземпляра (ИГ-07): тинт (rgb, a — сила) и свечение (rgb уже с яркостью)
    @location(3) @interpolate(flat) tint: vec4<f32>,
    @location(4) @interpolate(flat) glow: vec4<f32>,
};

// Подсветка — атрибуты экземпляра 14 и 15: склейка вызовов не ломается.
struct HighlightInput {
    @location(14) tint: vec4<f32>,
    @location(15) glow: vec4<f32>,
};

@vertex
fn vs_main(in: VertexInput, inst: InstanceInput, highlight: HighlightInput) -> VertexOutput {
    let world = instance_model(inst) * vec4<f32>(in.position, 1.0);
    var out: VertexOutput;
    out.clip_position = frame.view_proj * world;
    out.world_position = world.xyz;
    out.world_normal = (instance_normal(inst) * vec4<f32>(in.normal, 0.0)).xyz;
    out.uv = in.uv;
    out.tint = highlight.tint;
    out.glow = highlight.glow;
    return out;
}

// Скиннинг: вершина — взвешенная сумма положений по четырём костям.
// Матрицы костей уже мировые, у экземпляра матрица модели единичная.
#ifndef PRESKINNED
@vertex
fn vs_skinned(
    in: VertexInput,
    @location(3) joint_indices: vec4<u32>,
    @location(4) joint_weights: vec4<f32>,
    inst: InstanceInput,
    @location(13) joint_offset: vec4<u32>,
    highlight: HighlightInput,
) -> VertexOutput {
    let posed = skin_matrix(joint_offset.x, joint_indices, joint_weights);
    let world = instance_model(inst) * posed * vec4<f32>(in.position, 1.0);
    var out: VertexOutput;
    out.clip_position = frame.view_proj * world;
    out.world_position = world.xyz;
    // Нормаль — той же матрицей (верно при равномерном масштабе костей)
    out.world_normal = (instance_normal(inst) * posed * vec4<f32>(in.normal, 0.0)).xyz;
    out.uv = in.uv;
    out.tint = highlight.tint;
    out.glow = highlight.glow;
    return out;
}
#endif

// Вершина уже посчитана compute. y смещения — индекс её позиции в буфере.
// UV берём из меша: в буфер результата они не пишутся.
#ifdef PRESKINNED
struct UvInput {
    @location(2) uv: vec2<f32>,
};

@vertex
fn vs_preskinned(
    uv_in: UvInput,
    inst: InstanceInput,
    @builtin(vertex_index) vertex_index: u32,
    @location(13) joint_offset: vec4<u32>,
    highlight: HighlightInput,
) -> VertexOutput {
    let posed = skinned_vertices[joint_offset.y + vertex_index];
    let world = instance_model(inst) * vec4<f32>(posed.position.xyz, 1.0);
    var out: VertexOutput;
    out.clip_position = frame.view_proj * world;
    out.world_position = world.xyz;
    out.world_normal = (instance_normal(inst) * vec4<f32>(posed.normal.xyz, 0.0)).xyz;
    out.uv = uv_in.uv;
    out.tint = highlight.tint;
    out.glow = highlight.glow;
    return out;
}
#endif

const PI: f32 = 3.14159265;

// Нормаль из карты нормалей без касательных в вершинах: базис строится по производным
// позиции и UV в экранном пространстве (метод Christian Schüler, «Followup: Normal Mapping
// Without Precomputed Tangents»).
fn perturb_normal(n: vec3<f32>, position: vec3<f32>, uv: vec2<f32>, mapped: vec3<f32>) -> vec3<f32> {
    let dp1 = dpdx(position);
    let dp2 = dpdy(position);
    let duv1 = dpdx(uv);
    let duv2 = dpdy(uv);
    let dp2perp = cross(dp2, n);
    let dp1perp = cross(n, dp1);
    let t = dp2perp * duv1.x + dp1perp * duv2.x;
    let b = dp2perp * duv1.y + dp1perp * duv2.y;
    let inv_max = inverseSqrt(max(dot(t, t), dot(b, b)) + 1e-12);
    return normalize(mat3x3<f32>(t * inv_max, b * inv_max, n) * mapped);
}


// Тень от солнца (каскадные карты): 1 — освещено, 0 — в тени.
// `geometric_n` — нормаль поверхности без карты нормалей: по ней сдвигаем точку выборки.
fn sun_shadow(world_position: vec3<f32>, geometric_n: vec3<f32>) -> f32 {
    if (frame.shadow_params.x < 0.5) {
        return 1.0;
    }
    // Глубина вдоль взгляда камеры — по ней выбирается каскад
    let depth = dot(world_position - frame.camera_position.xyz, frame.camera_forward.xyz);
    var cascade = 4u;
    for (var i = 0u; i < 4u; i++) {
        if (depth < frame.cascade_splits[i]) {
            cascade = i;
            break;
        }
    }
    if (cascade == 4u) {
        return 1.0; // дальше дистанции теней
    }
    // Смещение по нормали на пару текселей каскада убирает «теневые прыщи» (shadow acne)
    let offset = geometric_n * frame.cascade_texel[cascade] * 2.0;
    let clip = frame.cascades[cascade] * vec4<f32>(world_position + offset, 1.0);
    let ndc = clip.xyz / clip.w;
    let uv = ndc.xy * vec2<f32>(0.5, -0.5) + 0.5;
    if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || ndc.z > 1.0) {
        return 1.0;
    }
    // PCF 3×3: каждая выборка сравнения ещё и билинейно смешивает 2×2 соседа
    let texel = 1.0 / vec2<f32>(textureDimensions(shadow_map));
    var lit = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            lit += textureSampleCompareLevel(shadow_map, shadow_sampler,
                uv + vec2<f32>(f32(x), f32(y)) * texel, cascade, ndc.z);
        }
    }
    lit /= 9.0;
    // Плавно гасим тень у дальней границы последнего каскада — на трети его длины, а не
    // долей расстояния от камеры: орто-камера стоит в сотнях метров (ИГ-04)
    let far = frame.cascade_splits[3];
    let fade = (far - frame.cascade_splits[2]) * 0.3;
    return mix(lit, 1.0, smoothstep(far - fade, far, depth));
}

// Тень локального источника: 1 — освещено. `from_light` — вектор от источника к точке.
fn local_shadow(light: Light, world_position: vec3<f32>, geometric_n: vec3<f32>,
                from_light: vec3<f32>) -> f32 {
    if (light.params.y < 0.0) {
        return 1.0;
    }
    // Тексель перспективной карты растёт с расстоянием — и смещение тоже
    let offset = geometric_n * light.params.z * length(from_light) * 2.0;
    let sample_position = world_position + offset;
    var layer = u32(light.params.y);
    if (light.color_kind.w < 0.5) {
        // Точечный: грань куба — по наибольшей по модулю координате направления.
        // Берём уже смещённую точку: ту же, что спроецируем, иначе у стыка граней
        // точка может оказаться за краем выбранной грани
        let d = sample_position - light.position_range.xyz;
        let a = abs(d);
        if (a.x >= a.y && a.x >= a.z) {
            layer += select(1u, 0u, d.x > 0.0);
        } else if (a.y >= a.z) {
            layer += select(3u, 2u, d.y > 0.0);
        } else {
            layer += select(5u, 4u, d.z > 0.0);
        }
    }
    let clip = frame.local_shadows[layer] * vec4<f32>(sample_position, 1.0);
    if (clip.w <= 0.0) {
        return 1.0;
    }
    let ndc = clip.xyz / clip.w;
    let uv = ndc.xy * vec2<f32>(0.5, -0.5) + 0.5;
    if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || ndc.z > 1.0) {
        return 1.0;
    }
    let texel = 1.0 / vec2<f32>(textureDimensions(local_shadow_map));
    var lit = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            lit += textureSampleCompareLevel(local_shadow_map, shadow_sampler,
                uv + vec2<f32>(f32(x), f32(y)) * texel, layer, ndc.z);
        }
    }
    return lit / 9.0;
}

// Номер каскада для отладочной подсветки (`render.shadow_debug`)
fn cascade_tint(world_position: vec3<f32>) -> vec3<f32> {
    let depth = dot(world_position - frame.camera_position.xyz, frame.camera_forward.xyz);
    // `var`, а не `let`: индекс не константа, а значение-массив так индексировать нельзя
    var colors = array<vec3<f32>, 5>(vec3<f32>(1.0, 0.5, 0.5), vec3<f32>(0.5, 1.0, 0.5),
        vec3<f32>(0.5, 0.5, 1.0), vec3<f32>(1.0, 1.0, 0.5), vec3<f32>(1.0));
    var cascade = 4u;
    for (var i = 0u; i < 4u; i++) {
        if (depth < frame.cascade_splits[i]) {
            cascade = i;
            break;
        }
    }
    return colors[cascade];
}

// Свойства поверхности в точке — общие для всех стилей.
struct Surface {
    // Нормаль с картой нормалей и без неё (по второй сдвигается выборка тени)
    n: vec3<f32>,
    geometric_n: vec3<f32>,
    // К камере
    v: vec3<f32>,
    albedo: vec3<f32>,
    alpha: f32,
    metallic: f32,
    roughness: f32,
    occlusion: f32,
    emissive: vec3<f32>,
};

// Материал в точке. Альфа-маска отбрасывает фрагмент здесь же.
fn read_surface(in: VertexOutput, front: bool) -> Surface {
    // Все выборки и производные — в начале, до ветвлений: WGSL требует для них
    // «однородного» потока управления
    let base_sample = textureSample(base_color_texture, material_sampler, in.uv);
    let mr_sample = textureSample(metallic_roughness_texture, material_sampler, in.uv);
    let normal_sample = textureSample(normal_texture, material_sampler, in.uv).xyz;
    let occlusion = textureSample(occlusion_texture, material_sampler, in.uv).r;
    let emissive_sample = textureSample(emissive_texture, material_sampler, in.uv).rgb;

    var n = normalize(in.world_normal);
    if (!front) {
        n = -n; // двусторонний материал: обратная сторона
    }
    let geometric_n = n;
    let mapped = normalize(vec3<f32>((normal_sample.xy * 2.0 - 1.0) * material.params.z,
                                     normal_sample.z * 2.0 - 1.0));
    let perturbed = perturb_normal(n, in.world_position, in.uv, mapped);
    n = select(n, perturbed, material.params.w > 0.5);

    let base = material.base_color * base_sample;
    if (material.emissive.w >= 0.0 && base.a < material.emissive.w) {
        discard; // альфа-маска (листья, решётки)
    }
    var s: Surface;
    s.n = n;
    s.geometric_n = geometric_n;
    // К камере. У орто (w > 0) взгляд один на весь кадр — блик и ободок не «плывут» по экрану
    s.v = select(
        normalize(frame.camera_position.xyz - in.world_position),
        -frame.camera_forward.xyz,
        frame.camera_position.w > 0.0,
    );
    // Подсветка (ИГ-07): цвет тянется к тинту, свечение добавляется к собственному — без
    // нового материала, в любом стиле
    s.albedo = mix(base.rgb, in.tint.rgb, in.tint.a);
    s.alpha = base.a;
    // В glTF: G — шероховатость, B — металличность
    s.roughness = clamp(material.params.y * mr_sample.g, 0.04, 1.0);
    s.metallic = clamp(material.params.x * mr_sample.b, 0.0, 1.0);
    s.occlusion = occlusion;
    s.emissive = material.emissive.rgb * emissive_sample + in.glow.rgb;
    return s;
}

// Источник в точке: направление к нему, цвет × интенсивность × затухание и доля света после
// тени (1 — освещено). `color` = 0 — источник сюда не достаёт.
struct LightSample {
    l: vec3<f32>,
    color: vec3<f32>,
    shadow: f32,
};

// Солнце. Вызывать, только если оно есть (`frame.sun_direction.w > 0.5`).
fn sun_light(world_position: vec3<f32>, geometric_n: vec3<f32>) -> LightSample {
    var light: LightSample;
    light.l = -normalize(frame.sun_direction.xyz);
    light.color = frame.sun_color.rgb;
    light.shadow = sun_shadow(world_position, geometric_n);
    return light;
}

// Точечный источник или прожектор с номером `i`. Вне радиуса и вне конуса — `color` = 0,
// до выборки тени (дешёвый выход).
fn local_light(i: u32, world_position: vec3<f32>, geometric_n: vec3<f32>) -> LightSample {
    var out: LightSample;
    out.l = vec3<f32>(0.0, 1.0, 0.0);
    out.color = vec3<f32>(0.0);
    out.shadow = 1.0;
    let light = frame.lights[i];
    let to_light = light.position_range.xyz - world_position;
    let distance = length(to_light);
    if (distance >= light.position_range.w) {
        return out;
    }
    let l = to_light / max(distance, 1e-4);
    // Плавное затухание до нуля на границе радиуса
    let ratio = distance / max(light.position_range.w, 1e-4);
    let window = clamp(1.0 - ratio * ratio * ratio * ratio, 0.0, 1.0);
    var attenuation = window * window / (distance * distance + 1.0);
    if (light.color_kind.w > 0.5) {
        // Прожектор: мягкий край конуса между внешним и внутренним углом
        let cos_angle = dot(-l, light.direction_outer.xyz);
        attenuation *= smoothstep(light.direction_outer.w, light.params.x, cos_angle);
    }
    if (attenuation <= 0.0) {
        return out;
    }
    out.l = l;
    out.color = light.color_kind.rgb * attenuation;
    out.shadow = local_shadow(light, world_position, geometric_n, -to_light);
    return out;
}

// Цвет фрагмента в цель: в HDR — как есть (компрессия отдельным проходом), без HDR —
// компрессия и sRGB здесь же.
fn finish(color_in: vec3<f32>, alpha: f32, world_position: vec3<f32>) -> vec4<f32> {
    var color = color_in;
    if (frame.shadow_params.y > 0.5) {
        color *= cascade_tint(world_position);
    }
#ifdef HDR_OUTPUT
    return vec4<f32>(color, alpha);
#else
    var out_color = tonemap_aces(color);
    if (frame.counts.y == 1u) {
        out_color = linear_to_srgb(out_color);
    }
    return vec4<f32>(out_color, alpha);
#endif
}
