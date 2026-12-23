// 転換: 前の画面 (old) と後の画面 (new) のテクスチャを、マスクで混ぜて `rect` に描く。
// どちらも乗算済みアルファの色で、出す色も乗算済みアルファ (ブレンドは normal と同じ)。

struct Globals {
    size: vec2<f32>,
    origin: vec2<f32>,
};

struct Params {
    // 描く範囲 (x, y, 幅, 高さ。インスタンスと同じ座標)。
    rect: vec4<f32>,
    // 進み具合 (0〜1)。
    progress: f32,
    // 0: クロスフェード、1: ワイプ、2: ルール画像。
    kind: u32,
    // ワイプの向き / ルール画像の境目のぼかし。
    param: f32,
    alpha: f32,
};

@group(0) @binding(0) var<uniform> globals: Globals;
@group(1) @binding(0) var<uniform> params: Params;
@group(1) @binding(1) var old_tex: texture_2d<f32>;
@group(1) @binding(2) var new_tex: texture_2d<f32>;
@group(1) @binding(3) var rule_tex: texture_2d<f32>;
@group(1) @binding(4) var tex_sampler: sampler;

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
    let corner = corners[index];
    let pixel = globals.origin + params.rect.xy + corner * params.rect.zw;
    var out: VertexOut;
    out.position = vec4(pixel.x / globals.size.x * 2.0 - 1.0, 1.0 - pixel.y / globals.size.y * 2.0, 0.0, 1.0);
    out.uv = corner;
    return out;
}

// しきい値 `threshold` (0〜1) より先に切り替わった割合。`soft` は境目の幅。
fn sweep(threshold: f32, p: f32, soft: f32) -> f32 {
    let s = max(soft, 0.001);
    return clamp((p * (1.0 + s) - threshold) / s, 0.0, 1.0);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let old_c = textureSample(old_tex, tex_sampler, in.uv);
    let new_c = textureSample(new_tex, tex_sampler, in.uv);
    let rule = textureSample(rule_tex, tex_sampler, in.uv);
    var m = params.progress;
    if params.kind == 1u {
        // 向き: 0 左から右・1 右から左・2 上から下・3 下から上。
        let d = u32(params.param);
        var t = in.uv.x;
        if d == 1u { t = 1.0 - in.uv.x; }
        if d == 2u { t = in.uv.y; }
        if d == 3u { t = 1.0 - in.uv.y; }
        m = sweep(t, params.progress, 0.05);
    } else if params.kind == 2u {
        // ルール画像: 暗いところから先に切り替わる。
        let level = dot(rule.rgb, vec3(0.2126, 0.7152, 0.0722));
        m = sweep(level, params.progress, params.param);
    }
    return mix(old_c, new_c, m) * params.alpha;
}
