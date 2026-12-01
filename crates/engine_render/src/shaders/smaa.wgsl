// SMAA 1x (Б-16): перенос эталонной реализации SMAA.hlsl (Jimenez и др., «SMAA: Enhanced
// Subpixel Morphological Antialiasing», 2012; MIT, crates/engine_render/src/smaa/LICENSE.txt),
// предустановка HIGH. Три прохода полноэкранным треугольником:
//   1. fs_edges   — края по яркости (кадр после тональной компрессии, гамма) → edges (RG8);
//   2. fs_weights — по краям ищется длина и форма линии, таблицы AreaTex и SearchTex дают
//                   веса смешивания → weights (RGBA8);
//   3. fs_blend   — пиксель смешивается с соседом по весам → цель.
// В отличие от FXAA, SMAA распознаёт форму края (ступенька, угол, диагональ) и не мылит
// мелкие детали внутри текстур. Имена и порядок действий — как в оригинале: так проще
// сверять.

#include "color.wgsl"

struct SmaaParams {
    // 1/ширина, 1/высота, ширина, высота кадра (SMAA_RT_METRICS)
    metrics: vec4<f32>,
    // 1 — цель в sRGB (кодирует оборудование): пишем линейные значения
    output_linear: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(0) @binding(0) var color_tex: texture_2d<f32>;
@group(0) @binding(1) var edges_tex: texture_2d<f32>;
@group(0) @binding(2) var weights_tex: texture_2d<f32>;
@group(0) @binding(3) var area_tex: texture_2d<f32>;
@group(0) @binding(4) var search_tex: texture_2d<f32>;
@group(0) @binding(5) var linear_sampler: sampler;
@group(0) @binding(6) var point_sampler: sampler;
@group(0) @binding(7) var<uniform> params: SmaaParams;

const THRESHOLD: f32 = 0.1;
const MAX_SEARCH_STEPS: f32 = 16.0;
const MAX_SEARCH_STEPS_DIAG: f32 = 8.0;
const CORNER_ROUNDING_NORM: f32 = 0.25;
const LOCAL_CONTRAST_ADAPTATION_FACTOR: f32 = 2.0;
const AREATEX_MAX_DISTANCE: f32 = 16.0;
const AREATEX_MAX_DISTANCE_DIAG: f32 = 20.0;
const AREATEX_PIXEL_SIZE: vec2<f32> = vec2<f32>(1.0 / 160.0, 1.0 / 560.0);
const AREATEX_SUBTEX_SIZE: f32 = 1.0 / 7.0;
const SEARCHTEX_SIZE: vec2<f32> = vec2<f32>(66.0, 33.0);
const SEARCHTEX_PACKED_SIZE: vec2<f32> = vec2<f32>(64.0, 16.0);

struct FullscreenOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) index: u32) -> FullscreenOutput {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var out: FullscreenOutput;
    out.position = vec4<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    out.uv = uv;
    return out;
}

// В циклах и ветках WGSL разрешает только выборку без производных — `textureSampleLevel`
fn edges_at(uv: vec2<f32>) -> vec2<f32> {
    return textureSampleLevel(edges_tex, linear_sampler, uv, 0.0).rg;
}

// ---------- 1. Края ----------

fn luma(uv: vec2<f32>) -> f32 {
    return dot(textureSampleLevel(color_tex, point_sampler, uv, 0.0).rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
}

@fragment
fn fs_edges(in: FullscreenOutput) -> @location(0) vec4<f32> {
    let m = params.metrics;
    let uv = in.uv;
    let l = luma(uv);
    let l_left = luma(uv + vec2<f32>(-m.x, 0.0));
    let l_top = luma(uv + vec2<f32>(0.0, -m.y));
    var delta = vec4<f32>(abs(l - vec2<f32>(l_left, l_top)), 0.0, 0.0);
    var edges = step(vec2<f32>(THRESHOLD), delta.xy);
    if (dot(edges, vec2<f32>(1.0)) == 0.0) {
        discard;
    }
    let l_right = luma(uv + vec2<f32>(m.x, 0.0));
    let l_bottom = luma(uv + vec2<f32>(0.0, m.y));
    delta = vec4<f32>(delta.xy, abs(l - vec2<f32>(l_right, l_bottom)));
    var max_delta = max(delta.xy, delta.zw);
    let l_leftleft = luma(uv + vec2<f32>(-2.0 * m.x, 0.0));
    let l_toptop = luma(uv + vec2<f32>(0.0, -2.0 * m.y));
    delta = vec4<f32>(delta.xy, abs(vec2<f32>(l_left, l_top) - vec2<f32>(l_leftleft, l_toptop)));
    max_delta = max(max_delta.xy, delta.zw);
    let final_delta = max(max_delta.x, max_delta.y);
    // Локальная адаптация контраста: слабый край рядом с сильным не считается
    edges *= step(vec2<f32>(final_delta), LOCAL_CONTRAST_ADAPTATION_FACTOR * delta.xy);
    return vec4<f32>(edges, 0.0, 1.0);
}

// ---------- 2. Веса: диагонали ----------

fn decode_diag_bilinear2(e_in: vec2<f32>) -> vec2<f32> {
    var e = e_in;
    e.x = e.x * abs(5.0 * e.x - 5.0 * 0.75);
    return round(e);
}

fn decode_diag_bilinear4(e_in: vec4<f32>) -> vec4<f32> {
    var e = e_in;
    let rb = e.xz * abs(5.0 * e.xz - 5.0 * 0.75);
    e.x = rb.x;
    e.z = rb.y;
    return round(e);
}

struct DiagSearch {
    dist: vec2<f32>,
    end: vec2<f32>,
};

fn search_diag1(uv: vec2<f32>, dir: vec2<f32>) -> DiagSearch {
    var coord = vec4<f32>(uv, -1.0, 1.0);
    let t = vec3<f32>(params.metrics.xy, 1.0);
    var e = vec2<f32>(0.0);
    loop {
        if (!(coord.z < MAX_SEARCH_STEPS_DIAG - 1.0 && coord.w > 0.9)) {
            break;
        }
        let next = t * vec3<f32>(dir, 1.0) + coord.xyz;
        coord = vec4<f32>(next, coord.w);
        e = edges_at(coord.xy);
        coord.w = dot(e, vec2<f32>(0.5));
    }
    return DiagSearch(coord.zw, e);
}

fn search_diag2(uv: vec2<f32>, dir: vec2<f32>) -> DiagSearch {
    var coord = vec4<f32>(uv, -1.0, 1.0);
    coord.x += 0.25 * params.metrics.x;
    let t = vec3<f32>(params.metrics.xy, 1.0);
    var e = vec2<f32>(0.0);
    loop {
        if (!(coord.z < MAX_SEARCH_STEPS_DIAG - 1.0 && coord.w > 0.9)) {
            break;
        }
        let next = t * vec3<f32>(dir, 1.0) + coord.xyz;
        coord = vec4<f32>(next, coord.w);
        e = decode_diag_bilinear2(edges_at(coord.xy));
        coord.w = dot(e, vec2<f32>(0.5));
    }
    return DiagSearch(coord.zw, e);
}

fn area_diag(dist: vec2<f32>, e: vec2<f32>, offset: f32) -> vec2<f32> {
    var uv = vec2<f32>(AREATEX_MAX_DISTANCE_DIAG) * e + dist;
    uv = AREATEX_PIXEL_SIZE * uv + 0.5 * AREATEX_PIXEL_SIZE;
    uv.x += 0.5;
    uv.y += AREATEX_SUBTEX_SIZE * offset;
    return textureSampleLevel(area_tex, linear_sampler, uv, 0.0).rg;
}

fn calculate_diag_weights(uv: vec2<f32>, e: vec2<f32>) -> vec2<f32> {
    let m = params.metrics;
    var weights = vec2<f32>(0.0);
    var d = vec4<f32>(0.0);
    if (e.x > 0.0) {
        let s = search_diag1(uv, vec2<f32>(-1.0, 1.0));
        d.x = s.dist.x;
        d.z = s.dist.y;
        d.x += f32(s.end.y > 0.9);
    }
    let s1 = search_diag1(uv, vec2<f32>(1.0, -1.0));
    d.y = s1.dist.x;
    d.w = s1.dist.y;
    if (d.x + d.y > 2.0) {
        let coords = vec4<f32>(-d.x + 0.25, d.x, d.y, -d.y - 0.25) * m.xyxy + uv.xyxy;
        var c: vec4<f32>;
        c = vec4<f32>(
            textureSampleLevel(edges_tex, linear_sampler, coords.xy, 0.0, vec2<i32>(-1, 0)).rg,
            textureSampleLevel(edges_tex, linear_sampler, coords.zw, 0.0, vec2<i32>(1, 0)).rg,
        );
        let decoded = decode_diag_bilinear4(c);
        c = vec4<f32>(decoded.y, decoded.x, decoded.w, decoded.z);
        var cc = vec2<f32>(2.0) * c.xz + c.yw;
        cc = select(cc, vec2<f32>(0.0), step(vec2<f32>(0.9), d.zw) > vec2<f32>(0.5));
        weights += area_diag(d.xy, cc, 0.0);
    }
    let s2 = search_diag2(uv, vec2<f32>(-1.0, -1.0));
    d.x = s2.dist.x;
    d.z = s2.dist.y;
    if (textureSampleLevel(edges_tex, linear_sampler, uv, 0.0, vec2<i32>(1, 0)).r > 0.0) {
        let s3 = search_diag2(uv, vec2<f32>(1.0, 1.0));
        d.y = s3.dist.x;
        d.w = s3.dist.y;
        d.y += f32(s3.end.y > 0.9);
    } else {
        d.y = 0.0;
        d.w = 0.0;
    }
    if (d.x + d.y > 2.0) {
        let coords = vec4<f32>(-d.x, -d.x, d.y, d.y) * m.xyxy + uv.xyxy;
        let c = vec4<f32>(
            textureSampleLevel(edges_tex, linear_sampler, coords.xy, 0.0, vec2<i32>(-1, 0)).g,
            textureSampleLevel(edges_tex, linear_sampler, coords.xy, 0.0, vec2<i32>(0, -1)).r,
            textureSampleLevel(edges_tex, linear_sampler, coords.zw, 0.0, vec2<i32>(1, 0)).gr,
        );
        var cc = vec2<f32>(2.0) * c.xz + c.yw;
        cc = select(cc, vec2<f32>(0.0), step(vec2<f32>(0.9), d.zw) > vec2<f32>(0.5));
        weights += area_diag(d.xy, cc, 0.0).yx;
    }
    return weights;
}

// ---------- 2. Веса: горизонталь и вертикаль ----------

fn search_length(e: vec2<f32>, offset: f32) -> f32 {
    var scale = SEARCHTEX_SIZE * vec2<f32>(0.5, -1.0);
    var bias = SEARCHTEX_SIZE * vec2<f32>(offset, 1.0);
    scale += vec2<f32>(-1.0, 1.0);
    bias += vec2<f32>(0.5, -0.5);
    scale *= 1.0 / SEARCHTEX_PACKED_SIZE;
    bias *= 1.0 / SEARCHTEX_PACKED_SIZE;
    return textureSampleLevel(search_tex, linear_sampler, scale * e + bias, 0.0).r;
}

fn search_x_left(uv_in: vec2<f32>, end: f32) -> f32 {
    var uv = uv_in;
    var e = vec2<f32>(0.0, 1.0);
    loop {
        if (!(uv.x > end && e.g > 0.8281 && e.r == 0.0)) {
            break;
        }
        e = edges_at(uv);
        uv = -vec2<f32>(2.0, 0.0) * params.metrics.xy + uv;
    }
    let offset = -(255.0 / 127.0) * search_length(e, 0.0) + 3.25;
    return params.metrics.x * offset + uv.x;
}

fn search_x_right(uv_in: vec2<f32>, end: f32) -> f32 {
    var uv = uv_in;
    var e = vec2<f32>(0.0, 1.0);
    loop {
        if (!(uv.x < end && e.g > 0.8281 && e.r == 0.0)) {
            break;
        }
        e = edges_at(uv);
        uv = vec2<f32>(2.0, 0.0) * params.metrics.xy + uv;
    }
    let offset = -(255.0 / 127.0) * search_length(e, 0.5) + 3.25;
    return -params.metrics.x * offset + uv.x;
}

fn search_y_up(uv_in: vec2<f32>, end: f32) -> f32 {
    var uv = uv_in;
    var e = vec2<f32>(1.0, 0.0);
    loop {
        if (!(uv.y > end && e.r > 0.8281 && e.g == 0.0)) {
            break;
        }
        e = edges_at(uv);
        uv = -vec2<f32>(0.0, 2.0) * params.metrics.xy + uv;
    }
    let offset = -(255.0 / 127.0) * search_length(e.gr, 0.0) + 3.25;
    return params.metrics.y * offset + uv.y;
}

fn search_y_down(uv_in: vec2<f32>, end: f32) -> f32 {
    var uv = uv_in;
    var e = vec2<f32>(1.0, 0.0);
    loop {
        if (!(uv.y < end && e.r > 0.8281 && e.g == 0.0)) {
            break;
        }
        e = edges_at(uv);
        uv = vec2<f32>(0.0, 2.0) * params.metrics.xy + uv;
    }
    let offset = -(255.0 / 127.0) * search_length(e.gr, 0.5) + 3.25;
    return -params.metrics.y * offset + uv.y;
}

fn area(dist: vec2<f32>, e1: f32, e2: f32, offset: f32) -> vec2<f32> {
    var uv = vec2<f32>(AREATEX_MAX_DISTANCE) * round(4.0 * vec2<f32>(e1, e2)) + dist;
    uv = AREATEX_PIXEL_SIZE * uv + 0.5 * AREATEX_PIXEL_SIZE;
    uv.y = AREATEX_SUBTEX_SIZE * offset + uv.y;
    return textureSampleLevel(area_tex, linear_sampler, uv, 0.0).rg;
}

fn corner_horizontal(weights: vec2<f32>, uv: vec4<f32>, d: vec2<f32>) -> vec2<f32> {
    let left_right = step(d.xy, d.yx);
    var rounding = (1.0 - CORNER_ROUNDING_NORM) * left_right;
    rounding /= left_right.x + left_right.y;
    var factor = vec2<f32>(1.0);
    factor.x -= rounding.x * textureSampleLevel(edges_tex, linear_sampler, uv.xy, 0.0, vec2<i32>(0, 1)).r;
    factor.x -= rounding.y * textureSampleLevel(edges_tex, linear_sampler, uv.zw, 0.0, vec2<i32>(1, 1)).r;
    factor.y -= rounding.x * textureSampleLevel(edges_tex, linear_sampler, uv.xy, 0.0, vec2<i32>(0, -2)).r;
    factor.y -= rounding.y * textureSampleLevel(edges_tex, linear_sampler, uv.zw, 0.0, vec2<i32>(1, -2)).r;
    return weights * saturate(factor);
}

fn corner_vertical(weights: vec2<f32>, uv: vec4<f32>, d: vec2<f32>) -> vec2<f32> {
    let left_right = step(d.xy, d.yx);
    var rounding = (1.0 - CORNER_ROUNDING_NORM) * left_right;
    rounding /= left_right.x + left_right.y;
    var factor = vec2<f32>(1.0);
    factor.x -= rounding.x * textureSampleLevel(edges_tex, linear_sampler, uv.xy, 0.0, vec2<i32>(1, 0)).g;
    factor.x -= rounding.y * textureSampleLevel(edges_tex, linear_sampler, uv.zw, 0.0, vec2<i32>(1, 1)).g;
    factor.y -= rounding.x * textureSampleLevel(edges_tex, linear_sampler, uv.xy, 0.0, vec2<i32>(-2, 0)).g;
    factor.y -= rounding.y * textureSampleLevel(edges_tex, linear_sampler, uv.zw, 0.0, vec2<i32>(-2, 1)).g;
    return weights * saturate(factor);
}

@fragment
fn fs_weights(in: FullscreenOutput) -> @location(0) vec4<f32> {
    let m = params.metrics;
    let uv = in.uv;
    let pixcoord = uv * m.zw;
    // Смещения поиска (@PSEUDO_GATHER4) и концы циклов — как в вершинном шейдере оригинала
    let offset0 = m.xyxy * vec4<f32>(-0.25, -0.125, 1.25, -0.125) + uv.xyxy;
    let offset1 = m.xyxy * vec4<f32>(-0.125, -0.25, -0.125, 1.25) + uv.xyxy;
    let offset2 = m.xxyy * vec4<f32>(-2.0, 2.0, -2.0, 2.0) * MAX_SEARCH_STEPS
        + vec4<f32>(offset0.xz, offset1.yw);

    var weights = vec4<f32>(0.0);
    var e = textureSampleLevel(edges_tex, linear_sampler, uv, 0.0).rg;

    if (e.g > 0.0) { // край сверху
        // Диагонали важнее: нашлась — горизонталь и вертикаль не считаем
        let diag = calculate_diag_weights(uv, e);
        weights = vec4<f32>(diag, weights.zw);
        if (diag.x == -diag.y) {
            var d: vec2<f32>;
            var coords: vec3<f32>;
            coords.x = search_x_left(offset0.xy, offset2.x);
            coords.y = offset1.y;
            d.x = coords.x;
            let e1 = textureSampleLevel(edges_tex, linear_sampler, coords.xy, 0.0).r;
            coords.z = search_x_right(offset0.zw, offset2.y);
            d.y = coords.z;
            d = abs(round(m.zz * d - pixcoord.xx));
            let sqrt_d = sqrt(d);
            let e2 = textureSampleLevel(edges_tex, linear_sampler, coords.zy, 0.0, vec2<i32>(1, 0)).r;
            var w = area(sqrt_d, e1, e2, 0.0);
            coords.y = uv.y;
            w = corner_horizontal(w, coords.xyzy, d);
            weights = vec4<f32>(w, weights.zw);
        } else {
            e.r = 0.0; // вертикаль не считаем
        }
    }

    if (e.r > 0.0) { // край слева
        var d: vec2<f32>;
        var coords: vec3<f32>;
        coords.y = search_y_up(offset1.xy, offset2.z);
        coords.x = offset0.x;
        d.x = coords.y;
        let e1 = textureSampleLevel(edges_tex, linear_sampler, coords.xy, 0.0).g;
        coords.z = search_y_down(offset1.zw, offset2.w);
        d.y = coords.z;
        d = abs(round(m.ww * d - pixcoord.yy));
        let sqrt_d = sqrt(d);
        let e2 = textureSampleLevel(edges_tex, linear_sampler, coords.xz, 0.0, vec2<i32>(0, 1)).g;
        var w = area(sqrt_d, e1, e2, 0.0);
        coords.x = uv.x;
        w = corner_vertical(w, coords.xyxz, d);
        weights = vec4<f32>(weights.xy, w);
    }
    return weights;
}

// ---------- 3. Смешивание ----------

@fragment
fn fs_blend(in: FullscreenOutput) -> @location(0) vec4<f32> {
    let m = params.metrics;
    let uv = in.uv;
    let offset = m.xyxy * vec4<f32>(1.0, 0.0, 0.0, 1.0) + uv.xyxy;
    var a: vec4<f32>;
    a.x = textureSampleLevel(weights_tex, linear_sampler, offset.xy, 0.0).a; // справа
    a.y = textureSampleLevel(weights_tex, linear_sampler, offset.zw, 0.0).g; // сверху
    let here = textureSampleLevel(weights_tex, linear_sampler, uv, 0.0);
    a.w = here.x; // снизу
    a.z = here.z; // слева
    var color: vec4<f32>;
    if (dot(a, vec4<f32>(1.0)) < 1e-5) {
        color = textureSampleLevel(color_tex, linear_sampler, uv, 0.0);
    } else {
        let h = max(a.x, a.z) > max(a.y, a.w);
        var blending_offset = vec4<f32>(0.0, a.y, 0.0, a.w);
        var blending_weight = a.yw;
        if (h) {
            blending_offset = vec4<f32>(a.x, 0.0, a.z, 0.0);
            blending_weight = a.xz;
        }
        blending_weight /= dot(blending_weight, vec2<f32>(1.0));
        let blending_coord = blending_offset * vec4<f32>(m.xy, -m.xy) + uv.xyxy;
        // Билинейная выборка смешивает пиксель с выбранным соседом
        color = blending_weight.x * textureSampleLevel(color_tex, linear_sampler, blending_coord.xy, 0.0);
        color += blending_weight.y * textureSampleLevel(color_tex, linear_sampler, blending_coord.zw, 0.0);
    }
    // Кадр после тональной компрессии — в гамме; sRGB-цели нужен линейный цвет
    var rgb = color.rgb;
    if (params.output_linear == 1u) {
        rgb = srgb_to_linear(rgb);
    }
    return vec4<f32>(rgb, 1.0);
}
