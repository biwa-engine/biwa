//! 二項演算子と `as` の並びを読む。
//!
//! 優先順位は Rust に合わせてある (上ほど強く結合する)。
//!
//! | 段 | 演算子                       | 結合         |
//! | -- | ---------------------------- | ------------ |
//! | 1  | 単項 `-` `!`                 | 前置         |
//! | 2  | `as`                         | 左           |
//! | 3  | `*` `/` `%`                  | 左           |
//! | 4  | `+` `-`                      | 左           |
//! | 5  | `<<` `>>`                    | 左           |
//! | 6  | `&`                          | 左           |
//! | 7  | `^`                          | 左           |
//! | 8  | `\|`                         | 左           |
//! | 9  | `==` `!=` `<` `>` `<=` `>=`  | 連鎖できない |
//! | 10 | `&&`                         | 左           |
//! | 11 | `\|\|`                       | 左           |
//! | 12 | `-->` (scene の連結)         | 左           |
//!
//! 左結合の段は、右辺を自分自身の再帰で読むと右結合になってしまう (issue #33) ので、
//! 1 つ上の段の式を読んでは左へ畳み込む。

use biwac_ast::{BinOperator, BinaryExpr, CastExpr, Exprs};
use biwac_lexer::TkKind;
use biwac_span::Span;

use crate::{ParseError, TokenStream};

/// 左結合の二項演算子の段。弱いものから順に並べる。
#[derive(Clone, Copy)]
enum Level {
    SceneChain,
    Or,
    And,
    Comparison,
    BitOr,
    BitXor,
    BitAnd,
    Shift,
    Additive,
    Multiplicative,
}

impl Level {
    /// 1 つ強い段。最も強い段の次は `as` の段である。
    fn next(self) -> Option<Self> {
        Some(match self {
            Self::SceneChain => Self::Or,
            Self::Or => Self::And,
            Self::And => Self::Comparison,
            Self::Comparison => Self::BitOr,
            Self::BitOr => Self::BitXor,
            Self::BitXor => Self::BitAnd,
            Self::BitAnd => Self::Shift,
            Self::Shift => Self::Additive,
            Self::Additive => Self::Multiplicative,
            Self::Multiplicative => return None,
        })
    }

    /// この段の演算子なら、その演算子。
    fn op_of(self, kind: &TkKind) -> Option<BinOperator> {
        Some(match (self, kind) {
            (Self::SceneChain, TkKind::MarkSceneArrow) => BinOperator::SceneChain,
            (Self::Or, TkKind::MarkOrOr) => BinOperator::Or,
            (Self::And, TkKind::MarkAndAnd) => BinOperator::And,
            (Self::Comparison, TkKind::MarkEqual) => BinOperator::Eq,
            (Self::Comparison, TkKind::MarkNotEq) => BinOperator::Ne,
            (Self::Comparison, TkKind::MarkLesser) => BinOperator::Lt,
            (Self::Comparison, TkKind::MarkGreater) => BinOperator::Gt,
            (Self::Comparison, TkKind::MarkLesEq) => BinOperator::Le,
            (Self::Comparison, TkKind::MarkGrtEq) => BinOperator::Ge,
            (Self::BitOr, TkKind::MarkPipe) => BinOperator::BitOr,
            (Self::BitXor, TkKind::MarkCaret) => BinOperator::BitXor,
            (Self::BitAnd, TkKind::MarkAmpersand) => BinOperator::BitAnd,
            (Self::Shift, TkKind::MarkShl) => BinOperator::Shl,
            (Self::Shift, TkKind::MarkShr) => BinOperator::Shr,
            (Self::Additive, TkKind::MarkPlus) => BinOperator::Add,
            (Self::Additive, TkKind::MarkMinus) => BinOperator::Sub,
            (Self::Multiplicative, TkKind::MarkAsterisk) => BinOperator::Mul,
            (Self::Multiplicative, TkKind::MarkSlash) => BinOperator::Div,
            (Self::Multiplicative, TkKind::MarkPercent) => BinOperator::Mod,
            _ => return None,
        })
    }
}

impl<'t, 'src, 'i> TokenStream<'t, 'src, 'i> {
    pub(crate) fn consume_expression(&mut self) -> Result<Exprs, ParseError<'src>> {
        self.consume_binary_expression(Level::SceneChain)
    }

    fn consume_operand_of(&mut self, level: Level) -> Result<Exprs, ParseError<'src>> {
        match level.next() {
            Some(next) => self.consume_binary_expression(next),
            None => self.consume_cast_expression(),
        }
    }

    fn consume_binary_expression(&mut self, level: Level) -> Result<Exprs, ParseError<'src>> {
        let mut left = self.consume_operand_of(level)?;
        // 比較の段で、すでに読んだ比較演算子 (連鎖の検出に使う)。
        let mut previous: Option<(BinOperator, Span)> = None;

        while let Some(t) = self.peek() {
            let Some(op) = level.op_of(&t.kind) else {
                break;
            };
            let op_span = t.span.clone();

            // `a < b < c` は `(a < b) < c` と読めてしまうが、まず意図どおりではない。
            // Rust と同じく、比較は連鎖させずエラーにする。
            if let Some((first, first_span)) = previous {
                return Err(ParseError::ChainedComparison {
                    first,
                    first_span,
                    second: op,
                    second_span: op_span,
                });
            }
            self.next();

            let right = self.consume_operand_of(level)?;
            left = Exprs::Binary(BinaryExpr {
                op,
                left: Box::new(left),
                right: Box::new(right),
            });

            if op.is_comparison() {
                previous = Some((op, op_span));
            }
        }

        Ok(left)
    }

    /// `<式> as <型>` の並び。左結合 (`x as Int as Float`) で、単項演算子より弱い
    /// (`-x as Uint` は `(-x) as Uint`)。
    fn consume_cast_expression(&mut self) -> Result<Exprs, ParseError<'src>> {
        let mut expr = self.consume_unary_expression()?;

        while let Some(t) = self.peek() {
            if !matches!(t.kind, TkKind::KwAs) {
                break;
            }
            self.next();

            let typ = self.consume_type_representaion()?;
            let span = Span::merge(&expr.span(), &typ.span);
            expr = Exprs::Cast(CastExpr {
                expr: Box::new(expr),
                typ,
                span,
            });
        }

        Ok(expr)
    }
}
