//! ピクセルの式 (`Effect::Shader`) から shader を作る (ABI 13。`docs/media-object-model.md`)。
//!
//! std の `PixelColor` は後置記法の命令の列で届き、根は色にまとめる命令 (`Op::Pack4`) である。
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
    args: [usize; 4],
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

impl PixelProgram {
    /// 命令の列からピクセルの式を組む。根は `Pack4`。アニメーションの変数 (`Progress`・`From`) は使えない。
    pub fn build(ops: Vec<Op>) -> Result<Self, String> {
        if ops.last() != Some(&Op::Pack4) {
            return Err("a pixel expression must end with the color op (Pack4)".into());
        }
        if let Some(op) = ops.iter().find(|op| matches!(op, Op::Progress | Op::From)) {
            return Err(format!("expression op {op:?} cannot be used in pixel expressions"));
        }
        if ops[..ops.len() - 1].contains(&Op::Pack4) {
            return Err("the color op (Pack4) can only be the root of a pixel expression".into());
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
            let mut args = [0usize; 4];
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
        let root = stack[0];
        // 2. 今のピクセルに依るか。節は後置記法の順に並ぶので、引数は必ず先にある。
        let mut varying = vec![false; nodes.len()];
        for (i, node) in nodes.iter().enumerate() {
            varying[i] = matches!(node.op, Op::U | Op::V | Op::Sample(_) | Op::Pack4)
                || node.args().iter().any(|a| varying[*a]);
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
                            "a pixel expression can have at most {MAX_SLOTS} parts that do not depend on the pixel"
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
                Op::Pack4 => {
                    let _ = writeln!(body, "    return finish({}, {}, {}, {});", a[0], a[1], a[2], a[3]);
                    continue;
                }
                op => wgsl_op(op, &a),
            };
            let _ = writeln!(body, "    let n{i}: f32 = {expr};");
        }
        let _ = root;
        let wgsl: Arc<str> = format!("{PRELUDE}\nfn color(u: f32, v: f32) -> vec4<f32> {{\n{body}}}\n").into();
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
        Op::Const(_) | Op::Time | Op::Param(_) | Op::Progress | Op::From | Op::U | Op::V | Op::Sample(_) | Op::Pack4 => {
            "0.0".into()
        }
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
const PRELUDE: &str = r#"// ピクセルの式から作った shader (biwa-player-core の shader.rs が生成する)。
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

fn slot(i: u32) -> f32 {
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

// 物体の中の位置 (u, v。中央 0・端 ±50・v は上が正) の色 (乗算済みアルファを外した値)。描いた範囲の外は透明。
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
        ops.push(Op::Pack4);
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
        assert!(PixelProgram::build(vec![Op::Progress, Op::U, Op::V, Op::U, Op::Pack4]).is_err());
        assert!(PixelProgram::build(vec![Op::U]).is_err());
        assert!(PixelProgram::build(vec![Op::U, Op::U, Op::U, Op::U, Op::Pack4, Op::Pack4]).is_err());
    }

    #[test]
    fn generated_wgsl_is_complete() {
        let p = PixelProgram::build(wave()).unwrap();
        assert!(p.wgsl.contains("fn color(u: f32, v: f32)"));
        assert!(p.wgsl.contains("return finish("));
    }
}
