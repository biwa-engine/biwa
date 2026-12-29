// canvas の物体を描いたテクスチャ (乗算済みアルファ) に掛ける効果と、マスク。
// 描く先は src と同じ大きさのテクスチャで、全体を 1 枚の矩形で塗る。
// 式は Web の `engine/nodejs/src/engine/canvas/effects.ts` と同じである (片方を変えたらもう片方も)。

struct Params {
    // 色の行列 (4×5) の列: m0..m3 は R / G / B / A に掛ける列、m4 は足す値 (0〜1)。
    m0: vec4<f32>,
    m1: vec4<f32>,
    m2: vec4<f32>,
    m3: vec4<f32>,
    m4: vec4<f32>,
    // ぼかし: (dx, dy, sigma, 0)。モザイク: (block_w, block_h, origin_x, origin_y)。
    // マスク: (mode, invert, progress, vague)。mode は 0 alpha・1 luminance・2 rule・3 色キー。
    // 色キーは m0 がキーの色 (乗算済みでない 0〜1)、m1 が (色の距離のしきい値, 不透明度の距離のしきい値, 色のぼかしの幅, 不透明度のぼかしの幅)。
    a: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var aux: texture_2d<f32>;
@group(0) @binding(3) var tex_sampler: sampler;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
    var corners = array<vec2<f32>, 6>(
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0),
        vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
    );
    let c = corners[index];
    var out: VertexOut;
    out.position = vec4(c.x * 2.0 - 1.0, 1.0 - c.y * 2.0, 0.0, 1.0);
    out.uv = c;
    return out;
}

// テクスチャの外は透明として読む (端を伸ばさない)。
fn sample_or_clear(uv: vec2<f32>) -> vec4<f32> {
    let inside = all(uv >= vec2(0.0)) && all(uv <= vec2(1.0));
    let c = textureSampleLevel(src, tex_sampler, clamp(uv, vec2(0.0), vec2(1.0)), 0.0);
    return select(vec4(0.0), c, inside);
}

@fragment
fn fs_matrix(in: VertexOut) -> @location(0) vec4<f32> {
    let c = textureSampleLevel(src, tex_sampler, in.uv, 0.0);
    // 乗算済みアルファを外してから掛け、掛け直す。
    let rgba = vec4(select(vec3(0.0), c.rgb / c.a, c.a > 0.0), c.a);
    let o = clamp(
        params.m0 * rgba.r + params.m1 * rgba.g + params.m2 * rgba.b + params.m3 * rgba.a + params.m4,
        vec4(0.0),
        vec4(1.0),
    );
    return vec4(o.rgb * o.a, o.a);
}

@fragment
fn fs_blur(in: VertexOut) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(src));
    let dir = params.a.xy / size;
    let sigma = max(params.a.z, 0.001);
    // 3σ まで読む。片側 32 回を超えるときは間を空けて読む (線形補間で間を埋める)。
    let reach = ceil(sigma * 3.0);
    let step = max(1.0, ceil(reach / 32.0));
    let n = i32(ceil(reach / step));
    var sum = vec4(0.0);
    var total = 0.0;
    for (var i = -n; i <= n; i = i + 1) {
        let x = f32(i) * step;
        let w = exp(-(x * x) / (2.0 * sigma * sigma));
        sum = sum + sample_or_clear(in.uv + dir * x) * w;
        total = total + w;
    }
    return sum / total;
}

@fragment
fn fs_mosaic(in: VertexOut) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(src));
    let block = max(params.a.xy, vec2(1.0));
    let origin = params.a.zw;
    let p = in.uv * size;
    let center = origin + (floor((p - origin) / block) + 0.5) * block;
    let uv = clamp(center, vec2(0.5), size - vec2(0.5)) / size;
    return textureSampleLevel(src, tex_sampler, uv, 0.0);
}

// しきい値 `threshold` (0〜1) より先に切り替わった割合。`soft` は境目の幅 (転換の shader と同じ)。
fn sweep(threshold: f32, p: f32, soft: f32) -> f32 {
    let s = max(soft, 0.001);
    return clamp((p * (1.0 + s) - threshold) / s, 0.0, 1.0);
}

// 距離 `d` がしきい値 `range` までなら 1、そこから幅 `soft` で 0 へ落ちる (幅 0 ならそこで切る)。
fn near(d: f32, range: f32, soft: f32) -> f32 {
    if soft <= 0.0 {
        return select(0.0, 1.0, d <= range);
    }
    return 1.0 - clamp((d - range) / soft, 0.0, 1.0);
}

// 色キー: マスクの色 (乗算済みアルファ) がキーにどれだけ近いか。どちらかが透明なら色の距離は見ない。
fn color_key(k: vec4<f32>) -> f32 {
    let key = params.m0;
    let r = params.m1;
    let a = k.a;
    let alpha_match = near(abs(a - key.a), r.y, r.w);
    var color_match = 1.0;
    if a > 0.5 / 255.0 && key.a > 0.5 / 255.0 {
        let rgb = k.rgb / a;
        color_match = near(length(rgb - key.rgb) / sqrt(3.0), r.x, r.z);
    }
    return color_match * alpha_match;
}

@fragment
fn fs_mask(in: VertexOut) -> @location(0) vec4<f32> {
    let c = textureSampleLevel(src, tex_sampler, in.uv, 0.0);
    let k = textureSampleLevel(aux, tex_sampler, in.uv, 0.0);
    // 乗算済みアルファのままの輝度 (透明な所は黒)。
    let level = dot(k.rgb, vec3(0.2126, 0.7152, 0.0722));
    var m = k.a;
    if params.a.x > 2.5 {
        m = color_key(k);
    } else if params.a.x > 1.5 {
        m = sweep(level, params.a.z, params.a.w);
    } else if params.a.x > 0.5 {
        m = level;
    }
    if params.a.y > 0.5 {
        m = 1.0 - m;
    }
    return c * m;
}
