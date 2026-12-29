//! アニメーションの式 (`sys_canvas_animation_*_expression`)。
//!
//! std が後置記法 (スタック機械の命令の列) で 1 つずつ積み、`sys_canvas_animation_attach` で使う。
//! runtime は時刻ごとに CPU で評価する (`docs/media-object-model.md`)。
//! 番号は `engine/nodejs/src/engine/canvas/expr.ts` と std の `game::runtime::canvas` と同じ取り決めである。

/// 式の命令 1 つ。値を取るのは [`Op::Const`] だけ。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    /// 定数を積む。
    Const(f64),
    /// アニメーションが始まってからの時間 [ms]。
    Time,
    /// 進み具合 (0〜1)。時間を決めたアニメーションでは `time / duration` を 0〜1 に収めたもの、
    /// 時間を決めないもの (ずっと続く) では 0。
    Progress,
    /// 始まった瞬間のそのパラメータの値 (replace では下の値、add / multiply では replace の結果)。
    From,
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    /// 床除算の余り (`rem_euclid`。負にならない)。
    Mod,
    Min,
    Max,
    Neg,
    Abs,
    Sin,
    Cos,
    Exp,
    /// 自然対数。
    Ln,
    Sqrt,
    Floor,
    /// `clamp(x, lo, hi)`。
    Clamp,
    /// `mix(a, b, t) = a + (b - a) t`。
    Mix,
    /// 0〜1 の進み具合を曲げる (CSS と同じ意味: ease in はゆっくり始まる)。
    EaseIn,
    EaseOut,
    EaseInOut,
    EaseOutIn,
    /// 周期 1 の波 (引数は周期の何回分か)。どれも 0 で 0。
    WaveTriangle,
    WaveSquare,
    WaveSaw,
    /// ピクセルの式: 今のピクセルの物体の中の x (中央 0・端 ±50)。
    U,
    /// ピクセルの式: 今のピクセルの物体の中の y (上が正)。
    V,
    /// ピクセルの式: 効果のパラメータ (0〜15)。
    Param(u8),
    /// `hash(x, y, seed)`: 格子の点と種から決まる 0 以上 1 未満の値。
    Hash,
    /// `noise(x, y, seed)`: 格子の点の hash をなめらかに補間した値。
    Noise,
    /// ピクセルの式: 物体の絵の位置 (x, y) の成分 (0 r・1 g・2 b・3 a)。乗算済みアルファを外した値。
    Sample(u8),
    /// 破片・パーティクルの式: 番号。
    Index,
    /// 破片の式: 破片の中心の x / y (物体の中の座標)。
    CenterX,
    CenterY,
    /// パーティクルの式: 粒が生まれてからの時間 [ms] と、寿命の中の進み具合 (0〜1)。
    Age,
    Life,
    /// ピクセル・メッシュ・破片・パーティクルの式の根: 出すもの (`n` 個) をまとめる (ピクセルの式なら色の 4 つ)。
    Pack(u8),
}

impl Op {
    /// 番号から命令にする。`value` は `Const` の値。
    pub fn from_raw(op: i32, value: f32) -> Option<Self> {
        Some(match op {
            0 => Self::Const(f64::from(value)),
            1 => Self::Time,
            2 => Self::Progress,
            3 => Self::From,
            10 => Self::Add,
            11 => Self::Sub,
            12 => Self::Mul,
            13 => Self::Div,
            14 => Self::Pow,
            15 => Self::Mod,
            16 => Self::Min,
            17 => Self::Max,
            20 => Self::Neg,
            21 => Self::Abs,
            22 => Self::Sin,
            23 => Self::Cos,
            24 => Self::Exp,
            25 => Self::Ln,
            26 => Self::Sqrt,
            27 => Self::Floor,
            30 => Self::Clamp,
            31 => Self::Mix,
            40 => Self::EaseIn,
            41 => Self::EaseOut,
            42 => Self::EaseInOut,
            43 => Self::EaseOutIn,
            50 => Self::WaveTriangle,
            51 => Self::WaveSquare,
            52 => Self::WaveSaw,
            4 => Self::U,
            5 => Self::V,
            6 if (0.0..16.0).contains(&value) => Self::Param(value as u8),
            32 => Self::Hash,
            33 => Self::Noise,
            60 if (0.0..4.0).contains(&value) => Self::Sample(value as u8),
            70 if (0.0..=16.0).contains(&value) => Self::Pack(if value == 0.0 { 4 } else { value as u8 }),
            80 => Self::Index,
            81 => Self::CenterX,
            82 => Self::CenterY,
            83 => Self::Age,
            84 => Self::Life,
            _ => return None,
        })
    }

    /// 取り出す数 (積むのはどれも 1 つ)。
    pub fn arity(self) -> usize {
        match self {
            Self::Const(_) | Self::Time | Self::Progress | Self::From | Self::U | Self::V | Self::Param(_) => 0,
            Self::Index | Self::CenterX | Self::CenterY | Self::Age | Self::Life => 0,
            Self::Add | Self::Sub | Self::Mul | Self::Div | Self::Pow | Self::Mod | Self::Min | Self::Max => 2,
            Self::Sample(_) => 2,
            Self::Clamp | Self::Mix | Self::Hash | Self::Noise => 3,
            Self::Pack(n) => usize::from(n),
            _ => 1,
        }
    }

    /// ピクセルの式だけで使える命令か (アニメーションの式には使えない)。
    pub fn is_pixel_only(self) -> bool {
        matches!(
            self,
            Self::U
                | Self::V
                | Self::Param(_)
                | Self::Sample(_)
                | Self::Pack(_)
                | Self::Index
                | Self::CenterX
                | Self::CenterY
                | Self::Age
                | Self::Life
        )
    }
}

/// 評価のときの変数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vars {
    pub time: f64,
    pub progress: f64,
    pub from: f64,
    /// 効果のパラメータ (ピクセルの式の、CPU で先に求める部分だけが使う)。
    pub params: [f64; 16],
}

impl Vars {
    /// アニメーションの変数。
    pub fn animation(time: f64, progress: f64, from: f64) -> Self {
        Self { time, progress, from, params: [0.0; 16] }
    }
}

/// 組み終えた式。積み方が正しいこと (足りない値を取り出さず、最後に 1 つだけ残る) を確かめてある。
#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    ops: Vec<Op>,
}

impl Expr {
    /// 命令の列を確かめてアニメーションの式にする (ピクセルの式の命令は使えない)。
    pub fn new(ops: Vec<Op>) -> Result<Self, String> {
        if let Some(op) = ops.iter().find(|op| op.is_pixel_only()) {
            return Err(format!("expression op {op:?} can only be used in pixel expressions"));
        }
        Self::checked(ops)
    }

    /// 積み方だけを確かめる (ピクセルの式の部分式にも使う)。
    pub fn checked(ops: Vec<Op>) -> Result<Self, String> {
        let mut depth = 0usize;
        for (i, op) in ops.iter().enumerate() {
            let n = op.arity();
            if depth < n {
                return Err(format!("expression op #{i} ({op:?}) needs {n} values but the stack has {depth}"));
            }
            depth = depth - n + 1;
        }
        if depth != 1 {
            return Err(format!("an expression must leave exactly 1 value (it leaves {depth})"));
        }
        Ok(Self { ops })
    }

    /// 命令の列。
    pub fn ops(&self) -> &[Op] {
        &self.ops
    }

    /// 定数だけの式。
    pub fn constant(value: f64) -> Self {
        Self { ops: vec![Op::Const(value)] }
    }

    /// 値の単位を一次変換した式 (`a · v + b`)。単位の違うアニメーションをパラメータの単位に揃えるのに使う。
    ///
    /// `offset` が真 (replace) なら、始まった瞬間の値 (`From`) もパラメータの単位から式の単位へ戻してから使い、
    /// 結果に `b` を足す。偽 (add の差分) なら `a` を掛けるだけにする。
    pub fn affine(&self, a: f64, b: f64, offset: bool) -> Self {
        let mut ops = Vec::with_capacity(self.ops.len() + 8);
        for op in &self.ops {
            if offset && *op == Op::From {
                ops.extend([Op::From, Op::Const(b), Op::Sub, Op::Const(a), Op::Div]);
            } else {
                ops.push(*op);
            }
        }
        ops.extend([Op::Const(a), Op::Mul]);
        if offset {
            ops.extend([Op::Const(b), Op::Add]);
        }
        Self { ops }
    }

    /// 評価する。数でない結果 (0 での割り算など) は 0 にする (描くものを壊さないため)。
    pub fn eval(&self, vars: Vars) -> f64 {
        let mut stack: Vec<f64> = Vec::with_capacity(8);
        for op in &self.ops {
            let v = match *op {
                Op::Const(c) => c,
                Op::Time => vars.time,
                Op::Progress => vars.progress,
                Op::From => vars.from,
                Op::Param(i) => vars.params[usize::from(i).min(15)],
                // CPU では評価しない (ピクセルの式は GPU で評価する。ここに来るのは積み方の誤り)。
                Op::U
                | Op::V
                | Op::Sample(_)
                | Op::Pack(_)
                | Op::Index
                | Op::CenterX
                | Op::CenterY
                | Op::Age
                | Op::Life => {
                    for _ in 0..op.arity() {
                        stack.pop();
                    }
                    0.0
                }
                Op::Hash | Op::Noise => {
                    let seed = stack.pop().unwrap_or(0.0);
                    let y = stack.pop().unwrap_or(0.0);
                    let x = stack.pop().unwrap_or(0.0);
                    if *op == Op::Hash { hash(x, y, seed) } else { noise(x, y, seed) }
                }
                Op::Clamp => {
                    let hi = stack.pop().unwrap_or(0.0);
                    let lo = stack.pop().unwrap_or(0.0);
                    let x = stack.pop().unwrap_or(0.0);
                    x.max(lo).min(hi)
                }
                Op::Mix => {
                    let t = stack.pop().unwrap_or(0.0);
                    let b = stack.pop().unwrap_or(0.0);
                    let a = stack.pop().unwrap_or(0.0);
                    a + (b - a) * t
                }
                binary @ (Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Pow | Op::Mod | Op::Min | Op::Max) => {
                    let b = stack.pop().unwrap_or(0.0);
                    let a = stack.pop().unwrap_or(0.0);
                    match binary {
                        Op::Add => a + b,
                        Op::Sub => a - b,
                        Op::Mul => a * b,
                        Op::Div => a / b,
                        Op::Pow => a.powf(b),
                        Op::Mod => a.rem_euclid(b),
                        Op::Min => a.min(b),
                        _ => a.max(b),
                    }
                }
                unary => {
                    let x = stack.pop().unwrap_or(0.0);
                    match unary {
                        Op::Neg => -x,
                        Op::Abs => x.abs(),
                        Op::Sin => x.sin(),
                        Op::Cos => x.cos(),
                        Op::Exp => x.exp(),
                        Op::Ln => x.ln(),
                        Op::Sqrt => x.sqrt(),
                        Op::Floor => x.floor(),
                        Op::EaseIn => ease_in(x),
                        Op::EaseOut => ease_out(x),
                        Op::EaseInOut => ease_in_out(x),
                        Op::EaseOutIn => ease_out_in(x),
                        Op::WaveTriangle => triangle(x),
                        Op::WaveSquare => square(x),
                        _ => saw(x),
                    }
                }
            };
            stack.push(v);
        }
        let v = stack.pop().unwrap_or(0.0);
        if v.is_finite() { v } else { 0.0 }
    }
}

/// 32 bit の撹拌 (lowbias32)。std の `random` と shader (`shadergen`) と同じ。
fn mix32(x: u32) -> u32 {
    let mut z = x;
    z = (z ^ (z >> 16)).wrapping_mul(0x21f0_aaad);
    z = (z ^ (z >> 15)).wrapping_mul(0x735a_2d97);
    z ^ (z >> 15)
}

/// 格子の点 (`floor(x)`, `floor(y)`) と種から決まる 0 以上 1 未満の値 (shader と同じ式)。
pub fn hash(x: f64, y: f64, seed: f64) -> f64 {
    let xi = (x.floor() as i32) as u32;
    let yi = (y.floor() as i32) as u32;
    let si = (seed.floor() as i32) as u32;
    let h = mix32(xi.wrapping_mul(0x8da6_b343) ^ yi.wrapping_mul(0xd816_3841) ^ si.wrapping_mul(0xcb1a_b31f));
    f64::from(h >> 8) / 16_777_216.0
}

/// 格子の点の `hash` を、なめらかに (smoothstep で) 双線形に補間したノイズ。
pub fn noise(x: f64, y: f64, seed: f64) -> f64 {
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let (sx, sy) = (fx * fx * (3.0 - 2.0 * fx), fy * fy * (3.0 - 2.0 * fy));
    let a = hash(x0, y0, seed);
    let b = hash(x0 + 1.0, y0, seed);
    let c = hash(x0, y0 + 1.0, seed);
    let d = hash(x0 + 1.0, y0 + 1.0, seed);
    let top = a + (b - a) * sx;
    let bottom = c + (d - c) * sx;
    top + (bottom - top) * sy
}

fn unit(p: f64) -> f64 {
    p.clamp(0.0, 1.0)
}

fn ease_in(p: f64) -> f64 {
    let p = unit(p);
    p * p * p
}

fn ease_out(p: f64) -> f64 {
    1.0 - (1.0 - unit(p)).powi(3)
}

fn ease_in_out(p: f64) -> f64 {
    let p = unit(p);
    if p < 0.5 { 4.0 * p * p * p } else { 1.0 - (-2.0 * p + 2.0).powi(3) / 2.0 }
}

fn ease_out_in(p: f64) -> f64 {
    let p = unit(p);
    if p < 0.5 { (1.0 - (1.0 - 2.0 * p).powi(3)) / 2.0 } else { ((2.0 * p - 1.0).powi(3) + 1.0) / 2.0 }
}

fn triangle(x: f64) -> f64 {
    let phase = x.rem_euclid(1.0);
    if phase < 0.25 {
        4.0 * phase
    } else if phase < 0.75 {
        2.0 - 4.0 * phase
    } else {
        4.0 * phase - 4.0
    }
}

fn square(x: f64) -> f64 {
    if x.rem_euclid(1.0) < 0.5 { 1.0 } else { -1.0 }
}

fn saw(x: f64) -> f64 {
    x.rem_euclid(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_up_to_sixteen_outputs() {
        // パーティクルの式は 10 個を出す (ABI 18)。
        assert_eq!(Op::from_raw(70, 10.0), Some(Op::Pack(10)));
        assert_eq!(Op::from_raw(70, 17.0), None);
    }


    fn vars(time: f64, progress: f64, from: f64) -> Vars {
        Vars::animation(time, progress, from)
    }

    #[test]
    fn pixel_ops_are_rejected_in_animations_and_hash_is_stable() {
        assert!(Expr::new(vec![Op::U]).is_err());
        assert!(Expr::checked(vec![Op::U]).is_ok());
        let h = hash(3.7, -2.2, 42.0);
        assert!((0.0..1.0).contains(&h));
        assert_eq!(h, hash(3.1, -2.9, 42.0), "same grid point");
        assert_ne!(h, hash(3.1, -2.9, 43.0), "another seed");
        // Web (`expr.ts`) と同じ値 (どちらのテストも同じ数を確かめる)。
        assert_eq!(hash(3.7, -2.2, 42.0), 0.7393316626548767);
        assert_eq!(hash(-10.5, 7.0, 1.0), 0.38327449560165405);
        // ノイズは格子の点で hash に一致する。
        assert_eq!(noise(5.0, 6.0, 1.0), hash(5.0, 6.0, 1.0));
    }

    #[test]
    fn evaluates_postfix() {
        // mix(from, 10, ease_out(progress))
        let e = Expr::new(vec![Op::From, Op::Const(10.0), Op::Progress, Op::EaseOut, Op::Mix]).unwrap();
        assert_eq!(e.eval(vars(0.0, 0.0, 2.0)), 2.0);
        assert_eq!(e.eval(vars(0.0, 1.0, 2.0)), 10.0);
        // 3 * sin(time / 100)
        let e = Expr::new(vec![Op::Const(3.0), Op::Time, Op::Const(100.0), Op::Div, Op::Sin, Op::Mul]).unwrap();
        assert!((e.eval(vars(50.0, 0.0, 0.0)) - 3.0 * 0.5f64.sin()).abs() < 1e-12);
    }

    #[test]
    fn rejects_bad_stacks() {
        assert!(Expr::new(vec![Op::Add]).is_err());
        assert!(Expr::new(vec![Op::Const(1.0), Op::Const(2.0)]).is_err());
        assert!(Expr::new(vec![]).is_err());
        assert!(Op::from_raw(99, 0.0).is_none());
    }

    #[test]
    fn non_finite_results_become_zero() {
        let e = Expr::new(vec![Op::Const(1.0), Op::Const(0.0), Op::Div]).unwrap();
        assert_eq!(e.eval(vars(0.0, 0.0, 0.0)), 0.0);
    }

    #[test]
    fn waves_start_at_zero() {
        assert_eq!(triangle(0.0), 0.0);
        assert_eq!(triangle(0.25), 1.0);
        assert_eq!(saw(1.25), 0.25);
        assert_eq!(square(0.75), -1.0);
    }
}
