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
            _ => return None,
        })
    }

    /// (取り出す数, 積む数)。
    fn arity(self) -> usize {
        match self {
            Self::Const(_) | Self::Time | Self::Progress | Self::From => 0,
            Self::Add | Self::Sub | Self::Mul | Self::Div | Self::Pow | Self::Mod | Self::Min | Self::Max => 2,
            Self::Clamp | Self::Mix => 3,
            _ => 1,
        }
    }
}

/// 評価のときの変数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vars {
    pub time: f64,
    pub progress: f64,
    pub from: f64,
}

/// 組み終えた式。積み方が正しいこと (足りない値を取り出さず、最後に 1 つだけ残る) を確かめてある。
#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    ops: Vec<Op>,
}

impl Expr {
    /// 命令の列を確かめて式にする。
    pub fn new(ops: Vec<Op>) -> Result<Self, String> {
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

    fn vars(time: f64, progress: f64, from: f64) -> Vars {
        Vars { time, progress, from }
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
