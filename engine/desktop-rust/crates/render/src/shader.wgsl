// 塗りの矩形・グリフ・画像を、どれも「中心・大きさ・変換 (2x2 の行列) を持つインスタンスの矩形」として描く。
// mode 0: 色で塗る。mode 1: グリフのアトラスのアルファに色を掛ける。mode 2: 画像に不透明度を掛ける。
// mode 3: 乗算済みアルファのテクスチャ (canvas の物体を描いたテクスチャ) に不透明度を掛ける。
// 色はどれも sRGB の値のまま扱う (合成も sRGB の値の上で行う。Web と同じ)。

struct Globals {
    // 描画先の大きさ (物理ピクセル)。
    size: vec2<f32>,
    // 中身 (レターボックスの内側) の左上の位置 (物理ピクセル)。インスタンスの座標はここが原点。
    origin: vec2<f32>,
};

// 描く先ごと (画面・転換のためのテクスチャ) に替わる。
@group(0) @binding(0) var<uniform> globals: Globals;
// テクスチャごと (グリフのアトラス・画像) に替わる。
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var tex_sampler: sampler;

struct Instance {
    // 中心 (物理ピクセル、左上が原点)。
    @location(0) center: vec2<f32>,
    // 幅と高さ (物理ピクセル)。
    @location(1) size: vec2<f32>,
    // テクスチャの u0, v0, u1, v1。
    @location(2) uv: vec4<f32>,
    // sRGB の値の RGBA (0〜1。アルファは乗算していない)。画像では a だけを使う (不透明度)。
    @location(3) color: vec4<f32>,
    @location(4) mode: u32,
    // 中心からの位置に掛ける 2x2 の行列 (a, b, c, d: x' = a x + b y, y' = c x + d y)。回転・拡大・せん断。
    @location(5) xform: vec4<f32>,
    // 角丸の半径と枠の太さ (物理ピクセル)。塗りの矩形だけが使う。枠が 0 なら塗りつぶし。
    // 左上・右上・右下・左下の半径。
    @location(6) radius: vec4<f32>,
    @location(7) border: f32,
    // 角丸の枠の中心と半分の大きさ (cx, cy, hw, hh。center と同じ座標)。
    @location(8) mask: vec4<f32>,
    // 射影の行 (g, h, i)。中心からの位置 (x, y) の同次座標の W = g x + h y + i (アフィンなら 0, 0, 1)。
    // 中心と 2x2 の行列も同次座標のまま (canvas の物体の回転の残り 2 軸と perspective)。
    @location(9) persp: vec3<f32>,
};

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) mode: u32,
    // 角丸の枠の中心からの位置 (物理ピクセル)。
    @location(3) local: vec2<f32>,
    @location(4) @interpolate(flat) half: vec2<f32>,
    @location(5) @interpolate(flat) radius: vec4<f32>,
    @location(6) @interpolate(flat) border: f32,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32, instance: Instance) -> VertexOut {
    // 2 つの三角形で矩形を作る。
    var corners = array<vec2<f32>, 6>(
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0),
        vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
    );
    let corner = corners[index];
    // 中心のまわりに変換を掛ける (y が下向きの座標)。
    let local = (corner - vec2(0.5, 0.5)) * instance.size;
    let m = instance.xform;
    let p = instance.persp;
    // 同次座標のまま clip 座標にする (W で割るのは GPU。テクスチャの座標が透視補正で補間され、W <= 0 の所は切られる)。
    let hx = instance.center + vec2(m.x * local.x + m.y * local.y, m.z * local.x + m.w * local.y);
    let w = p.x * local.x + p.y * local.y + p.z;
    let hp = globals.origin * w + hx;
    let placed = hx / max(w, 1e-6);

    var out: VertexOut;
    out.position = vec4(hp.x / globals.size.x * 2.0 - w, w - hp.y / globals.size.y * 2.0, 0.0, w);
    out.uv = mix(instance.uv.xy, instance.uv.zw, corner);
    out.color = instance.color;
    out.mode = instance.mode;
    out.local = placed - instance.mask.xy;
    out.half = instance.mask.zw;
    out.radius = instance.radius;
    out.border = instance.border;
    return out;
}

// 中心が原点、半分の大きさ `half`、角の半径 `r` の矩形までの符号付き距離。
fn rounded_box(p: vec2<f32>, half: vec2<f32>, r: f32) -> f32 {
    let rr = min(r, min(half.x, half.y));
    let q = abs(p) - half + vec2(rr);
    return length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - rr;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    // サンプリングは分岐の外で行う (一様でない制御の中でのサンプリングは許されない)。
    let texel = textureSample(tex, tex_sampler, in.uv);
    // 角丸の枠の中の割合 (枠を使わなければ 1)。
    var mask = 1.0;
    if in.mode != 1u && (any(in.radius > vec4(0.0)) || in.border > 0.0) {
        // 角丸の矩形の符号付き距離 (内側が負)。境目の 1 ピクセルでなめらかにする。
        // 点のある象限の角の半径を使う (y は下が正: 上半分が y < 0)。
        var r = in.radius.x;
        if in.local.x >= 0.0 && in.local.y < 0.0 { r = in.radius.y; }
        if in.local.x >= 0.0 && in.local.y >= 0.0 { r = in.radius.z; }
        if in.local.x < 0.0 && in.local.y >= 0.0 { r = in.radius.w; }
        let outer = rounded_box(in.local, in.half, r);
        mask = clamp(0.5 - outer, 0.0, 1.0);
        if in.border > 0.0 {
            let inner = rounded_box(in.local, in.half - vec2(in.border), max(r - in.border, 0.0));
            mask = mask * clamp(0.5 + inner, 0.0, 1.0);
        }
    }
    if in.mode == 2u {
        let a = texel.a * in.color.a * mask;
        return vec4(texel.rgb * a, a);
    }
    if in.mode == 3u {
        return texel * (in.color.a * mask);
    }
    var coverage = mask;
    if in.mode == 1u {
        coverage = texel.r;
    }
    let a = in.color.a * coverage;
    // 乗算済みアルファで出す (ブレンドもそれに合わせてある)。
    return vec4(in.color.rgb * a, a);
}
