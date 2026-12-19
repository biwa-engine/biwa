//! ノベル DSL の中の式。
//!
//! 演算子と優先順位は通常コード (`biwac_parser` の `expressions/binary.rs`) と同じである。
//! 2 つの構文解析で同じ式が同じ木にならなければならない。

mod postfix;
mod primary;
mod unary;

use biwac_ast::{BinOperator, BinaryExpr, CastExpr, Exprs};
use biwac_span::Span;

use crate::{NCodeTokenOption, NovelParseError, NovelSourceStream, token::NCodeTkKind};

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
    fn op_of(self, kind: &NCodeTkKind) -> Option<BinOperator> {
        use NCodeTkKind as K;
        Some(match (self, kind) {
            (Self::SceneChain, K::MarkSceneArrow) => BinOperator::SceneChain,
            (Self::Or, K::MarkOrOr) => BinOperator::Or,
            (Self::And, K::MarkAndAnd) => BinOperator::And,
            (Self::Comparison, K::MarkEqual) => BinOperator::Eq,
            (Self::Comparison, K::MarkNotEq) => BinOperator::Ne,
            (Self::Comparison, K::MarkLesser) => BinOperator::Lt,
            (Self::Comparison, K::MarkGreater) => BinOperator::Gt,
            (Self::Comparison, K::MarkLesEq) => BinOperator::Le,
            (Self::Comparison, K::MarkGrtEq) => BinOperator::Ge,
            (Self::BitOr, K::MarkPipe) => BinOperator::BitOr,
            (Self::BitXor, K::MarkCaret) => BinOperator::BitXor,
            (Self::BitAnd, K::MarkAmpersand) => BinOperator::BitAnd,
            (Self::Shift, K::MarkShl) => BinOperator::Shl,
            (Self::Shift, K::MarkShr) => BinOperator::Shr,
            (Self::Additive, K::MarkPlus) => BinOperator::Add,
            (Self::Additive, K::MarkMinus) => BinOperator::Sub,
            (Self::Multiplicative, K::MarkAsterisk) => BinOperator::Mul,
            (Self::Multiplicative, K::MarkSlash) => BinOperator::Div,
            (Self::Multiplicative, K::MarkPercent) => BinOperator::Mod,
            _ => return None,
        })
    }
}

impl<'src> NovelSourceStream<'src> {
    pub(crate) fn consume_expression(&mut self) -> Result<Exprs, NovelParseError> {
        self.consume_binary_expression(Level::SceneChain)
    }

    fn consume_operand_of(&mut self, level: Level) -> Result<Exprs, NovelParseError> {
        match level.next() {
            Some(next) => self.consume_binary_expression(next),
            None => self.consume_cast_expression(),
        }
    }

    fn consume_binary_expression(&mut self, level: Level) -> Result<Exprs, NovelParseError> {
        let mut left = self.consume_operand_of(level)?;
        // 比較の段で、すでに読んだ比較演算子 (連鎖の検出に使う)。
        let mut previous: Option<(BinOperator, Span)> = None;

        while let NCodeTokenOption::Some(t) = self.peek_token()? {
            let Some(op) = level.op_of(&t.kind) else {
                break;
            };
            let op_span = t.span.clone();

            if let Some((first, first_span)) = previous {
                return Err(NovelParseError::ChainedComparison {
                    first,
                    first_span,
                    second: op,
                    second_span: op_span,
                });
            }
            self.next_token()?;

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

    /// `<式> as <型>` の並び。左結合で、単項演算子より弱い。
    fn consume_cast_expression(&mut self) -> Result<Exprs, NovelParseError> {
        let mut expr = self.consume_unary_expression()?;

        while let NCodeTokenOption::Some(t) = self.peek_token()? {
            if !matches!(t.kind, NCodeTkKind::KwAs) {
                break;
            }
            self.next_token()?;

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
