// 高度な合成 (overlay など。W3C Compositing and Blending Level 1)。
// canvas の物体を描いたテクスチャ (乗算済みアルファ) を、描く先の今の中身の写し (背景) と混ぜて描く。
// 結果は合成を済ませた色なので、そのまま書き込む (GPU の合成は使わない)。値はどれも sRGB の値の上で計算する。
// Web は PixiJS の advanced-blend-modes (同じ W3C の式) を使う。

struct Globals {
    size: vec2<f32>,
    origin: vec2<f32>,
};

struct Params {
    // 物体の中心・大きさ (描く先の座標)。
    center: vec2<f32>,
    size: vec2<f32>,
    // 中心からの位置に掛ける 2x2 の行列。
    xform: vec4<f32>,
    // 射影の行 (g, h, i, -)。`shader.wgsl` の `persp` と同じ。
    persp: vec4<f32>,
    // 合成方法の番号 (`Blend` の番号。4 以上)。
    mode: u32,
    alpha: f32,
};

@group(0) @binding(0) var<uniform> globals: Globals;
@group(1) @binding(0) var<uniform> params: Params;
@group(1) @binding(1) var src: texture_2d<f32>;
@group(1) @binding(2) var backdrop: texture_2d<f32>;
@group(1) @binding(3) var tex_sampler: sampler;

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
    let local = (corner - vec2(0.5, 0.5)) * params.size;
    let m = params.xform;
    let p = params.persp;
    let hx = params.center + vec2(m.x * local.x + m.y * local.y, m.z * local.x + m.w * local.y);
    let w = p.x * local.x + p.y * local.y + p.z;
    let hp = globals.origin * w + hx;
    var out: VertexOut;
    out.position = vec4(hp.x / globals.size.x * 2.0 - w, w - hp.y / globals.size.y * 2.0, 0.0, w);
    out.uv = corner;
    return out;
}

fn lum(c: vec3<f32>) -> f32 {
    return dot(c, vec3(0.3, 0.59, 0.11));
}

fn clip_color(c: vec3<f32>) -> vec3<f32> {
    let l = lum(c);
    let n = min(c.r, min(c.g, c.b));
    let x = max(c.r, max(c.g, c.b));
    var o = c;
    if n < 0.0 {
        o = l + (o - l) * l / max(l - n, 1e-6);
    }
    if x > 1.0 {
        o = l + (o - l) * (1.0 - l) / max(x - l, 1e-6);
    }
    return o;
}

fn set_lum(c: vec3<f32>, l: f32) -> vec3<f32> {
    return clip_color(c + (l - lum(c)));
}

fn sat(c: vec3<f32>) -> f32 {
    return max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b));
}

fn set_sat(c: vec3<f32>, s: f32) -> vec3<f32> {
    let mx = max(c.r, max(c.g, c.b));
    let mn = min(c.r, min(c.g, c.b));
    if mx <= mn {
        return vec3(0.0);
    }
    return (c - mn) * s / (mx - mn);
}

fn hard_light(cb: f32, cs: f32) -> f32 {
    if cs <= 0.5 {
        return cb * 2.0 * cs;
    }
    let s = 2.0 * cs - 1.0;
    return cb + s - cb * s;
}

fn soft_light(cb: f32, cs: f32) -> f32 {
    if cs <= 0.5 {
        return cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb);
    }
    var d = sqrt(cb);
    if cb <= 0.25 {
        d = ((16.0 * cb - 12.0) * cb + 4.0) * cb;
    }
    return cb + (2.0 * cs - 1.0) * (d - cb);
}

fn color_dodge(cb: f32, cs: f32) -> f32 {
    if cb <= 0.0 {
        return 0.0;
    }
    if cs >= 1.0 {
        return 1.0;
    }
    return min(1.0, cb / (1.0 - cs));
}

fn color_burn(cb: f32, cs: f32) -> f32 {
    if cb >= 1.0 {
        return 1.0;
    }
    if cs <= 0.0 {
        return 0.0;
    }
    return 1.0 - min(1.0, (1.0 - cb) / cs);
}

// 色ごとの合成。FXC (Windows の DX12) はループの中の switch と動的な添字で内部エラーになることがあるので、
// if の列にして、3 つの色を別々に呼ぶ。
fn channel(mode: u32, b: f32, s: f32) -> f32 {
    if mode == 4u { return hard_light(s, b); }
    if mode == 5u { return soft_light(b, s); }
    if mode == 6u { return hard_light(b, s); }
    if mode == 7u { return color_dodge(b, s); }
    if mode == 8u { return color_burn(b, s); }
    if mode == 9u { return min(b, s); }
    if mode == 10u { return max(b, s); }
    if mode == 11u { return abs(b - s); }
    if mode == 12u { return b + s - 2.0 * b * s; }
    if mode == 13u { return max(0.0, b - s); }
    return s;
}

fn blend(mode: u32, cb: vec3<f32>, cs: vec3<f32>) -> vec3<f32> {
    if mode == 14u { return set_lum(set_sat(cs, sat(cb)), lum(cb)); }
    if mode == 15u { return set_lum(set_sat(cb, sat(cs)), lum(cb)); }
    if mode == 16u { return set_lum(cs, lum(cb)); }
    if mode == 17u { return set_lum(cb, lum(cs)); }
    return vec3(channel(mode, cb.r, cs.r), channel(mode, cb.g, cs.g), channel(mode, cb.b, cs.b));
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let s = textureSample(src, tex_sampler, in.uv) * params.alpha;
    let bsize = vec2<f32>(textureDimensions(backdrop));
    let b = textureSampleLevel(backdrop, tex_sampler, in.position.xy / bsize, 0.0);
    let cs = select(vec3(0.0), s.rgb / s.a, s.a > 0.0);
    let cb = select(vec3(0.0), b.rgb / b.a, b.a > 0.0);
    let mixed = (1.0 - b.a) * cs + b.a * clamp(blend(params.mode, cb, cs), vec3(0.0), vec3(1.0));
    let a = s.a + b.a * (1.0 - s.a);
    return vec4(s.a * mixed + (1.0 - s.a) * b.rgb, a);
}
