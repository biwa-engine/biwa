//! ピクセルの式 (`Effect::Shader`) から shader を作る (ABI 13。`docs/media-object-model.md`)。
//!
//! std の式は後置記法の命令の列で届き、根は出すものをまとめる命令 (`Op::Pack(n)`。ピクセルの式なら色の 4 つ) である。
//! 種類 (`ProgramKind`) はピクセル・メッシュ・破片・パーティクルで、出す数と使える変数が違う。
//!
//! 1. 命令の列を節の DAG にする。同じ形の部分式は 1 つにまとめる (共通部分式の除去)。
//! 2. 今のピクセルに依る節 (`U`・`V`・`Sample` とそれを使うもの) だけを GPU で計算する。
//!    依らない極大の部分式 (定数・時間・パラメータだけでできたもの) は **スロット** にし、毎フレーム CPU が 64 bit で
//!    求めて uniform で渡す。時間が長くなっても sin などの精度が落ちず、定数の値が違うだけの式は同じ shader を使い回せる。
//! 3. GPU で計算する部分を WGSL の文にする。shader の鍵は生成した文そのもの (のハッシュ)。
//!
//! Web の `engine/nodejs/src/engine/canvas/shadergen.ts` は同じ規則で GLSL を作る (片方を変えたらもう片方も)。

use std::collections::HashMap;
use std::fmt::Write;
use std::sync::Arc;

use crate::expr::{Expr, Op, Vars};

/// スロットの数の上限 (uniform の vec4 が 16 個)。
pub const MAX_SLOTS: usize = 64;

/// 効果のパラメータの数。
pub const PARAM_COUNT: u8 = 16;

/// 組み終えたピクセルの式。
#[derive(Debug, Clone, PartialEq)]
pub struct PixelProgram {
    /// shader の鍵 (`wgsl` のハッシュ)。
    pub key: u64,
    /// 生成した WGSL (モジュール全体)。
    pub wgsl: Arc<str>,
    /// スロットごとの CPU の式 (時間・パラメータで評価する)。
    slots: Vec<Expr>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Node {
    op: Op,
    args: [usize; 16],
    argc: usize,
}

impl Node {
    fn args(&self) -> &[usize] {
        &self.args[..self.argc]
    }
}

/// 節の同一視の鍵 (定数は値のビットで比べる)。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct NodeKey(String);

fn key_of(op: Op, args: &[usize]) -> NodeKey {
    let op = match op {
        Op::Const(c) => format!("c{}", c.to_bits()),
        other => format!("{other:?}"),
    };
    NodeKey(format!("{op}{args:?}"))
}

/// 式から作る shader の種類。出す数と、使える変数が違う。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramKind {
    /// ピクセルの色 (r, g, b, a)。変数は u・v・param・sample・time。
    Pixel,
    /// メッシュの頂点の位置 (x, y)。変数は u・v・param・time。
    Mesh,
    /// 破片のずれ (x, y)・回転・拡大率・不透明度。変数は u・v・index・center・param・time。
    Shard,
    /// 粒の位置 (x, y)・拡大率・回転・不透明度・色に掛ける (r, g, b, a)・ぼかし。変数は index・age・life・param・time。
    Particle,
}

impl ProgramKind {
    /// 根 (`Pack`) が出す数。
    pub fn outputs(self) -> u8 {
        match self {
            Self::Pixel => 4,
            Self::Mesh => 2,
            Self::Shard => 5,
            Self::Particle => 10,
        }
    }

    fn allows(self, op: Op) -> bool {
        match op {
            Op::Progress | Op::From => false,
            Op::Sample(_) => self == Self::Pixel,
            Op::U | Op::V => matches!(self, Self::Pixel | Self::Mesh | Self::Shard),
            Op::Index => matches!(self, Self::Shard | Self::Particle),
            Op::CenterX | Op::CenterY => self == Self::Shard,
            Op::Age | Op::Life => self == Self::Particle,
            _ => true,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Pixel => "pixel",
            Self::Mesh => "mesh",
            Self::Shard => "shard",
            Self::Particle => "particle",
        }
    }
}

impl PixelProgram {
    /// 命令の列からピクセルの式を組む (`build_kind(ops, ProgramKind::Pixel)`)。
    pub fn build(ops: Vec<Op>) -> Result<Self, String> {
        Self::build_kind(ops, ProgramKind::Pixel)
    }

    /// 命令の列から `kind` の式を組む。根は出す数の `Pack`。アニメーションの変数 (`Progress`・`From`) は使えない。
    pub fn build_kind(ops: Vec<Op>, kind: ProgramKind) -> Result<Self, String> {
        let n_out = kind.outputs();
        if ops.last() != Some(&Op::Pack(n_out)) {
            return Err(format!("a {} expression must end with the op that packs {n_out} outputs", kind.name()));
        }
        if let Some(op) = ops.iter().find(|op| !kind.allows(**op)) {
            return Err(format!("expression op {op:?} cannot be used in {} expressions", kind.name()));
        }
        if ops[..ops.len() - 1].iter().any(|op| matches!(op, Op::Pack(_))) {
            return Err("the packing op can only be the root of an expression".into());
        }
        // 1. DAG にする。
        let mut nodes: Vec<Node> = Vec::new();
        let mut index: HashMap<NodeKey, usize> = HashMap::new();
        let mut stack: Vec<usize> = Vec::new();
        for (i, op) in ops.iter().enumerate() {
            let n = op.arity();
            if stack.len() < n {
                return Err(format!("expression op #{i} ({op:?}) needs {n} values but the stack has {}", stack.len()));
            }
            let args_vec = stack.split_off(stack.len() - n);
            let mut args = [0usize; 16];
            args[..n].copy_from_slice(&args_vec);
            let key = key_of(*op, &args_vec);
            let id = *index.entry(key).or_insert_with(|| {
                nodes.push(Node { op: *op, args, argc: n });
                nodes.len() - 1
            });
            stack.push(id);
        }
        if stack.len() != 1 {
            return Err(format!("an expression must leave exactly 1 value (it leaves {})", stack.len()));
        }
        // 2. 今のピクセル (頂点・粒) に依るか。節は後置記法の順に並ぶので、引数は必ず先にある。
        let mut varying = vec![false; nodes.len()];
        for (i, node) in nodes.iter().enumerate() {
            varying[i] = matches!(
                node.op,
                Op::U | Op::V | Op::Sample(_) | Op::Pack(_) | Op::Index | Op::CenterX | Op::CenterY | Op::Age | Op::Life
            ) || node.args().iter().any(|a| varying[*a]);
        }
        // 依らない極大の部分式をスロットにする。
        let mut slot_of: HashMap<usize, usize> = HashMap::new();
        let mut slots: Vec<Expr> = Vec::new();
        for i in 0..nodes.len() {
            if !varying[i] {
                continue;
            }
            for &a in nodes[i].args() {
                if !varying[a] && !slot_of.contains_key(&a) {
                    if slots.len() >= MAX_SLOTS {
                        return Err(format!(
                            "an expression can have at most {MAX_SLOTS} parts that do not depend on the pixel, vertex or particle"
                        ));
                    }
                    let mut sub = Vec::new();
                    postfix(&nodes, a, &mut sub);
                    slots.push(Expr::checked(sub)?);
                    slot_of.insert(a, slots.len() - 1);
                }
            }
        }
        // 3. WGSL の文にする。
        let mut body = String::new();
        let mut samples: HashMap<(usize, usize), String> = HashMap::new();
        let arg = |a: usize, slot_of: &HashMap<usize, usize>| -> String {
            match slot_of.get(&a) {
                Some(s) => format!("slot({s}u)"),
                None => format!("n{a}"),
            }
        };
        for i in 0..nodes.len() {
            if !varying[i] {
                continue;
            }
            let node = nodes[i];
            let a: Vec<String> = node.args().iter().map(|x| arg(*x, &slot_of)).collect();
            let expr = match node.op {
                Op::U => "u".to_string(),
                Op::V => "v".to_string(),
                Op::Index => "index".to_string(),
                Op::CenterX => "cx".to_string(),
                Op::CenterY => "cy".to_string(),
                Op::Age => "age".to_string(),
                Op::Life => "life".to_string(),
                Op::Sample(ch) => {
                    let key = (node.args[0], node.args[1]);
                    let name = match samples.get(&key) {
                        Some(name) => name.clone(),
                        None => {
                            let name = format!("p{i}");
                            let _ = writeln!(body, "    let {name} = sample_at({}, {});", a[0], a[1]);
                            samples.insert(key, name.clone());
                            name
                        }
                    };
                    format!("{name}[{ch}]")
                }
                Op::Pack(_) => {
                    if kind == ProgramKind::Pixel {
                        let _ = writeln!(body, "    return finish({}, {}, {}, {});", a[0], a[1], a[2], a[3]);
                    } else {
                        let mut outs = a.clone();
                        outs.resize(16, "0.0".into());
                        let outs: Vec<String> = outs.into_iter().map(|o| format!("finite({o})")).collect();
                        let _ = writeln!(body, "    return array<f32, 16>({});", outs.join(", "));
                    }
                    continue;
                }
                op => wgsl_op(op, &a),
            };
            let _ = writeln!(body, "    let n{i}: f32 = {expr};");
        }
        let wgsl: Arc<str> = match kind {
            ProgramKind::Pixel => {
                format!("{PIXEL_HEADER}\n{HELPERS}\n{PIXEL_TAIL}\nfn color(u: f32, v: f32) -> vec4<f32> {{\n{body}}}\n")
            }
            _ => {
                let (header, tail) = match kind {
                    ProgramKind::Mesh => (MESH_HEADER, MESH_TAIL),
                    ProgramKind::Shard => (MESH_HEADER, SHARD_TAIL),
                    _ => (PARTICLE_HEADER, PARTICLE_TAIL),
                };
                format!(
                    "{header}\n{HELPERS}\nfn finite(x: f32) -> f32 {{\n    return select(0.0, x, x == x);\n}}\n\n\
                     fn outputs(u: f32, v: f32, index: f32, cx: f32, cy: f32, age: f32, life: f32) -> array<f32, 16> {{\n{body}}}\n{tail}"
                )
            }
        }
        .into();
        let key = fnv1a(wgsl.as_bytes());
        Ok(Self { key, wgsl, slots })
    }

    /// スロットの数。
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// 時刻 `time` [ms] とパラメータでスロットを求める (uniform に入れる値)。
    pub fn slot_values(&self, time: f64, params: [f64; 16]) -> Vec<f32> {
        let vars = Vars { time, progress: 0.0, from: 0.0, params };
        self.slots.iter().map(|e| e.eval(vars) as f32).collect()
    }
}

/// 節 `i` の部分式を後置記法の命令にする。
fn postfix(nodes: &[Node], i: usize, out: &mut Vec<Op>) {
    for &a in nodes[i].args() {
        postfix(nodes, a, out);
    }
    out.push(nodes[i].op);
}

fn wgsl_op(op: Op, a: &[String]) -> String {
    match op {
        Op::Add => format!("({} + {})", a[0], a[1]),
        Op::Sub => format!("({} - {})", a[0], a[1]),
        Op::Mul => format!("({} * {})", a[0], a[1]),
        Op::Div => format!("safe_div({}, {})", a[0], a[1]),
        Op::Pow => format!("safe_pow({}, {})", a[0], a[1]),
        Op::Mod => format!("floor_mod({}, {})", a[0], a[1]),
        Op::Min => format!("min({}, {})", a[0], a[1]),
        Op::Max => format!("max({}, {})", a[0], a[1]),
        Op::Neg => format!("(-{})", a[0]),
        Op::Abs => format!("abs({})", a[0]),
        Op::Sin => format!("sin({})", a[0]),
        Op::Cos => format!("cos({})", a[0]),
        Op::Exp => format!("exp({})", a[0]),
        Op::Ln => format!("safe_ln({})", a[0]),
        Op::Sqrt => format!("sqrt(max({}, 0.0))", a[0]),
        Op::Floor => format!("floor({})", a[0]),
        Op::Clamp => format!("min(max({}, {}), {})", a[0], a[1], a[2]),
        Op::Mix => format!("({0} + ({1} - {0}) * {2})", a[0], a[1], a[2]),
        Op::EaseIn => format!("ease_in({})", a[0]),
        Op::EaseOut => format!("ease_out({})", a[0]),
        Op::EaseInOut => format!("ease_in_out({})", a[0]),
        Op::EaseOutIn => format!("ease_out_in({})", a[0]),
        Op::WaveTriangle => format!("wave_triangle({})", a[0]),
        Op::WaveSquare => format!("wave_square({})", a[0]),
        Op::WaveSaw => format!("floor_mod({}, 1.0)", a[0]),
        Op::Hash => format!("hash2({}, {}, {})", a[0], a[1], a[2]),
        Op::Noise => format!("noise2({}, {}, {})", a[0], a[1], a[2]),
        // 定数・時間・パラメータは今のピクセルに依らないのでスロットになり、ここには来ない。
        Op::Const(_)
        | Op::Time
        | Op::Param(_)
        | Op::Progress
        | Op::From
        | Op::U
        | Op::V
        | Op::Sample(_)
        | Op::Pack(_)
        | Op::Index
        | Op::CenterX
        | Op::CenterY
        | Op::Age
        | Op::Life => "0.0".into(),
    }
}

/// FNV-1a (64 bit)。shader の鍵に使う。
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// 生成する shader の共通の部分。効果の shader (`effects.wgsl`) と同じ置き方 (描く先の全面に 1 枚)。
/// `box` は物体の箱の中心と大きさ (テクスチャのピクセル)。`slots` は CPU が求めた値。
const PIXEL_HEADER: &str = r#"// ピクセルの式から作った shader (biwa-player-core の shader.rs が生成する)。
struct Params {
    box: vec4<f32>,
    slots: array<vec4<f32>, 16>,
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

"#;

/// どの種類の shader にも入れる関数 (スロット・数の関数・hash / noise)。
const HELPERS: &str = r#"fn slot(i: u32) -> f32 {
    return params.slots[i / 4u][i % 4u];
}

fn safe_div(a: f32, b: f32) -> f32 {
    return select(0.0, a / b, b != 0.0);
}

fn safe_pow(a: f32, b: f32) -> f32 {
    if a < 0.0 && b != floor(b) {
        return 0.0;
    }
    let r = pow(abs(a), b);
    return select(r, -r, a < 0.0 && floor_mod(b, 2.0) == 1.0);
}

fn floor_mod(a: f32, b: f32) -> f32 {
    return select(0.0, a - b * floor(a / b), b != 0.0);
}

fn safe_ln(x: f32) -> f32 {
    return select(0.0, log(x), x > 0.0);
}

fn ease_in(p0: f32) -> f32 {
    let p = clamp(p0, 0.0, 1.0);
    return p * p * p;
}

fn ease_out(p0: f32) -> f32 {
    let q = 1.0 - clamp(p0, 0.0, 1.0);
    return 1.0 - q * q * q;
}

fn ease_in_out(p0: f32) -> f32 {
    let p = clamp(p0, 0.0, 1.0);
    let q = -2.0 * p + 2.0;
    return select(1.0 - q * q * q / 2.0, 4.0 * p * p * p, p < 0.5);
}

fn ease_out_in(p0: f32) -> f32 {
    let p = clamp(p0, 0.0, 1.0);
    let a = 1.0 - 2.0 * p;
    let b = 2.0 * p - 1.0;
    return select((b * b * b + 1.0) / 2.0, (1.0 - a * a * a) / 2.0, p < 0.5);
}

fn wave_triangle(x: f32) -> f32 {
    let phase = floor_mod(x, 1.0);
    if phase < 0.25 {
        return 4.0 * phase;
    }
    if phase < 0.75 {
        return 2.0 - 4.0 * phase;
    }
    return 4.0 * phase - 4.0;
}

fn wave_square(x: f32) -> f32 {
    return select(-1.0, 1.0, floor_mod(x, 1.0) < 0.5);
}

fn mix32(x: u32) -> u32 {
    var z = x;
    z = (z ^ (z >> 16u)) * 0x21f0aaadu;
    z = (z ^ (z >> 15u)) * 0x735a2d97u;
    return z ^ (z >> 15u);
}

fn hash2(x: f32, y: f32, s: f32) -> f32 {
    let xi = bitcast<u32>(i32(floor(x)));
    let yi = bitcast<u32>(i32(floor(y)));
    let si = bitcast<u32>(i32(floor(s)));
    let h = mix32((xi * 0x8da6b343u) ^ (yi * 0xd8163841u) ^ (si * 0xcb1ab31fu));
    return f32(h >> 8u) / 16777216.0;
}

fn noise2(x: f32, y: f32, s: f32) -> f32 {
    let x0 = floor(x);
    let y0 = floor(y);
    let fx = x - x0;
    let fy = y - y0;
    let sx = fx * fx * (3.0 - 2.0 * fx);
    let sy = fy * fy * (3.0 - 2.0 * fy);
    let a = hash2(x0, y0, s);
    let b = hash2(x0 + 1.0, y0, s);
    let c = hash2(x0, y0 + 1.0, s);
    let d = hash2(x0 + 1.0, y0 + 1.0, s);
    let top = a + (b - a) * sx;
    let bottom = c + (d - c) * sx;
    return top + (bottom - top) * sy;
}

"#;

const PIXEL_TAIL: &str = r#"// 物体の中の位置 (u, v。中央 0・端 ±50・v は上が正) の色 (乗算済みアルファを外した値)。描いた範囲の外は透明。
fn sample_at(u: f32, v: f32) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(src));
    let p = vec2(params.box.x + u / 100.0 * params.box.z, params.box.y - v / 100.0 * params.box.w);
    let inside = all(p >= vec2(0.0)) && all(p <= size);
    let c = textureSampleLevel(src, tex_sampler, clamp(p / size, vec2(0.0), vec2(1.0)), 0.0);
    let straight = vec4(select(vec3(0.0), c.rgb / c.a, c.a > 0.0), c.a);
    return select(vec4(0.0), straight, inside);
}

fn finite01(x: f32) -> f32 {
    return select(0.0, clamp(x, 0.0, 1.0), x == x);
}

fn finish(r: f32, g: f32, b: f32, a: f32) -> vec4<f32> {
    let alpha = finite01(a);
    return vec4(vec3(finite01(r), finite01(g), finite01(b)) * alpha, alpha);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(src));
    let p = in.uv * size;
    let u = (p.x - params.box.x) / params.box.z * 100.0;
    let v = -(p.y - params.box.y) / params.box.w * 100.0;
    return color(u, v);
}
"#;

/// メッシュの効果の shader (格子の頂点を動かし、元の絵を貼る)。`dst` は (幅, 高さ, 列, 行)。
const MESH_HEADER: &str = r#"// メッシュの式から作った shader (biwa-player-core の shader.rs が生成する)。
struct Params {
    box: vec4<f32>,
    dst: vec4<f32>,
    slots: array<vec4<f32>, 16>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var aux: texture_2d<f32>;
@group(0) @binding(3) var tex_sampler: sampler;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
};
"#;

const MESH_TAIL: &str = r#"
// 物体の中の位置 (中央 0・端 ±50・v は上が正) を、テクスチャのピクセルにする。
fn to_px(u: f32, v: f32) -> vec2<f32> {
    return vec2(params.box.x + u / 100.0 * params.box.z, params.box.y - v / 100.0 * params.box.w);
}

fn to_clip(px: vec2<f32>) -> vec4<f32> {
    let size = params.dst.xy;
    return vec4(px.x / size.x * 2.0 - 1.0, 1.0 - px.y / size.y * 2.0, 0.0, 1.0);
}

@vertex
fn vs_main(@location(0) grid: vec2<f32>) -> VertexOut {
    let u = -50.0 + 100.0 * grid.x;
    let v = 50.0 - 100.0 * grid.y;
    let o = outputs(u, v, 0.0, 0.0, 0.0, 0.0, 0.0);
    var out: VertexOut;
    out.position = to_clip(to_px(o[0], o[1]));
    out.uv = to_px(u, v) / params.dst.xy;
    out.alpha = 1.0;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    return textureSample(src, tex_sampler, in.uv) * in.alpha;
}
"#;

/// 破片の効果の shader。頂点は (静止した位置 u, v、破片の中心 cx, cy、番号)。
const SHARD_TAIL: &str = r#"
fn to_px(u: f32, v: f32) -> vec2<f32> {
    return vec2(params.box.x + u / 100.0 * params.box.z, params.box.y - v / 100.0 * params.box.w);
}

fn to_clip(px: vec2<f32>) -> vec4<f32> {
    let size = params.dst.xy;
    return vec4(px.x / size.x * 2.0 - 1.0, 1.0 - px.y / size.y * 2.0, 0.0, 1.0);
}

@vertex
fn vs_main(@location(0) rest: vec2<f32>, @location(1) center: vec2<f32>, @location(2) index: f32) -> VertexOut {
    let o = outputs(rest.x, rest.y, index, center.x, center.y, 0.0, 0.0);
    // 破片の中心のまわりに回し (反時計回りが正。物体の中の座標は y が上)、拡大してからずらす。
    let a = radians(o[2]);
    let rel = (rest - center) * o[3];
    let turned = vec2(rel.x * cos(a) - rel.y * sin(a), rel.x * sin(a) + rel.y * cos(a));
    let p = center + turned + vec2(o[0], o[1]);
    var out: VertexOut;
    out.position = to_clip(to_px(p.x, p.y));
    out.uv = to_px(rest.x, rest.y) / params.dst.xy;
    out.alpha = clamp(o[4], 0.0, 1.0);
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    return textureSample(src, tex_sampler, in.uv) * in.alpha;
}
"#;

/// パーティクルの shader。粒 1 つが 1 つのインスタンス (四角形)。
/// `m0` は物体の変換の 2x2、`m1` は (tx, ty, canvas の単位の横 px, 縦 px)、`e0` は (間隔, 寿命, 粒の数, 生む時間 (負ならずっと))、
/// `e1` は (周期の中の時刻, 周期の番号, 粒の幅 px, 高さ px)、`e2` は (不透明度, 描き方 (0 テクスチャ・1 楕円), -, -)、
/// `e3` は色に掛けるもの (楕円なら塗りの色。乗算済みでない 0〜1)。
/// 式の出すもの: 0〜1 位置・2 拡大率・3 回転・4 不透明度・5〜8 色に掛ける (r, g, b, a)・9 ぼかし (canvas の高さの単位。楕円だけ)。
const PARTICLE_HEADER: &str = r#"// パーティクルの式から作った shader (biwa-player-core の shader.rs が生成する)。
struct Globals {
    size: vec2<f32>,
    origin: vec2<f32>,
};

struct Params {
    m0: vec4<f32>,
    m1: vec4<f32>,
    e0: vec4<f32>,
    e1: vec4<f32>,
    e2: vec4<f32>,
    e3: vec4<f32>,
    slots: array<vec4<f32>, 16>,
};

@group(0) @binding(0) var<uniform> globals: Globals;
@group(1) @binding(0) var<uniform> params: Params;
@group(1) @binding(1) var image: texture_2d<f32>;
@group(1) @binding(2) var tex_sampler: sampler;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
    @location(2) tint: vec4<f32>,
    // 楕円: 粒の中心からの位置 (回す前の px)・半径 px・ぼかしの幅 px。
    @location(3) pos: vec2<f32>,
    @location(4) radii: vec2<f32>,
    @location(5) soft: f32,
};
"#;

const PARTICLE_TAIL: &str = r#"
@vertex
fn vs_main(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VertexOut {
    var corners = array<vec2<f32>, 6>(
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0),
        vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
    );
    let corner = corners[vi];
    let interval = params.e0.x;
    let lifetime = params.e0.y;
    let count = params.e0.z;
    let emit_for = params.e0.w;
    let cycle = interval * count;
    let j = f32(ii);
    var local = params.e1.x - j * interval;
    var generation = params.e1.y;
    if local < 0.0 {
        local = local + cycle;
        generation = generation - 1.0;
    }
    let birth = generation * cycle + j * interval;
    let alive = generation >= 0.0 && local < lifetime && (emit_for < 0.0 || birth <= emit_for);
    let index = j + generation * count;
    let o = outputs(0.0, 0.0, index, 0.0, 0.0, local, local / max(lifetime, 1.0));
    // 粒の中心 (発生源の中の px。y は下向き) と、回した四角形の角。楕円なら、ぼかしの分だけ四角形を広げる。
    let a = radians(-o[3]);
    let radii = abs(params.e1.zw * o[2]) * 0.5;
    var soft = 0.0;
    var grow = vec2(0.0, 0.0);
    if params.e2.y > 0.5 {
        soft = max(o[9], 0.0) * params.m1.w;
        grow = vec2(2.0 * soft + 1.0, 2.0 * soft + 1.0);
    }
    let half = (corner - vec2(0.5, 0.5)) * 2.0 * (radii + grow);
    let turned = vec2(half.x * cos(a) - half.y * sin(a), half.x * sin(a) + half.y * cos(a));
    let local_px = vec2(o[0] * params.m1.z, -o[1] * params.m1.w) + turned;
    let m = params.m0;
    let placed = vec2(m.x * local_px.x + m.y * local_px.y, m.z * local_px.x + m.w * local_px.y) + params.m1.xy;
    let pixel = globals.origin + placed;
    var out: VertexOut;
    out.position = select(
        vec4(2.0, 2.0, 0.0, 1.0),
        vec4(pixel.x / globals.size.x * 2.0 - 1.0, 1.0 - pixel.y / globals.size.y * 2.0, 0.0, 1.0),
        alive,
    );
    out.uv = corner;
    out.alpha = clamp(o[4], 0.0, 1.0) * params.e2.x;
    out.tint = clamp(vec4(o[5], o[6], o[7], o[8]), vec4(0.0), vec4(1.0)) * params.e3;
    out.pos = half;
    out.radii = radii;
    out.soft = soft;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    if params.e2.y > 0.5 {
        // 楕円: 中心からの正規化した距離から、縁までのおおよその距離 [px] を求め、ぼかしの幅でなめらかに落とす。
        let r = max(in.radii, vec2(1e-3, 1e-3));
        let d = length(in.pos / r);
        let edge = (d - 1.0) * min(r.x, r.y);
        let w = max(2.0 * in.soft, 0.75);
        let coverage = 1.0 - smoothstep(-w, w, edge);
        let a = coverage * in.tint.a * in.alpha;
        return vec4(in.tint.rgb * a, a);
    }
    // テクスチャ (元の姿。乗算済みアルファ)。
    let c = textureSample(image, tex_sampler, in.uv);
    let k = in.tint.a * in.alpha;
    return vec4(c.rgb * in.tint.rgb * k, c.a * k);
}
"#;


#[cfg(test)]
mod tests {
    use super::*;

    /// sample(u + 2 sin(v / 6 + time / 300), v) の色。
    fn wave() -> Vec<Op> {
        let x = vec![
            Op::U,
            Op::Const(2.0),
            Op::V,
            Op::Const(6.0),
            Op::Div,
            Op::Time,
            Op::Const(300.0),
            Op::Div,
            Op::Add,
            Op::Sin,
            Op::Mul,
            Op::Add,
        ];
        let mut ops = Vec::new();
        for ch in 0..4 {
            ops.extend(x.iter().copied());
            ops.push(Op::V);
            ops.push(Op::Sample(ch));
        }
        ops.push(Op::Pack(4));
        ops
    }

    #[test]
    fn shared_parts_are_merged_and_constants_become_slots() {
        let p = PixelProgram::build(wave()).unwrap();
        // 4 成分の同じ位置の読み取りは 1 回にまとまる。
        assert_eq!(p.wgsl.matches("sample_at(n").count(), 1, "{}", p.wgsl);
        // 定数と time / 300 はスロット (2・6・time / 300)。
        assert_eq!(p.slot_count(), 3, "{}", p.wgsl);
        let values = p.slot_values(600.0, [0.0; 16]);
        let mut sorted = values.clone();
        sorted.sort_by(f32::total_cmp);
        assert_eq!(sorted, vec![2.0, 2.0, 6.0]);
    }

    #[test]
    fn programs_that_differ_only_in_constants_share_a_shader() {
        let a = PixelProgram::build(wave()).unwrap();
        let mut ops = wave();
        for op in &mut ops {
            if *op == Op::Const(2.0) {
                *op = Op::Const(5.0);
            }
        }
        let b = PixelProgram::build(ops).unwrap();
        assert_eq!(a.key, b.key);
        assert_ne!(a.slot_values(0.0, [0.0; 16]), b.slot_values(0.0, [0.0; 16]));
    }

    #[test]
    fn rejects_animation_variables_and_misplaced_colors() {
        assert!(PixelProgram::build(vec![Op::Progress, Op::U, Op::V, Op::U, Op::Pack(4)]).is_err());
        assert!(PixelProgram::build(vec![Op::U]).is_err());
        assert!(PixelProgram::build(vec![Op::U, Op::U, Op::U, Op::U, Op::Pack(4), Op::Pack(4)]).is_err());
        // 文脈に無い変数。
        assert!(PixelProgram::build_kind(vec![Op::Age, Op::U, Op::Pack(2)], ProgramKind::Mesh).is_err());
        assert!(PixelProgram::build_kind(vec![Op::U, Op::V, Op::Pack(2)], ProgramKind::Mesh).is_ok());
    }

    #[test]
    fn generated_wgsl_is_complete() {
        let p = PixelProgram::build(wave()).unwrap();
        assert!(p.wgsl.contains("fn color(u: f32, v: f32)"));
        assert!(p.wgsl.contains("return finish("));
    }
}
