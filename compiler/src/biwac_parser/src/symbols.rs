pub mod expressions;
pub mod globals;
pub mod statements;

use biwac_ast::ModAst;

use crate::{ParseError, Parser, TokenStream};

impl<'src, 'i> Parser<'src, 'i> {
    pub fn try_parse(self) -> Result<ModAst, ParseError<'src>> {
        let mut stream =
            TokenStream::new(self.mod_id, self.tokens.iter().peekable(), self.interner);
        stream.novel_indent_width = self.novel_indent_width;

        let mut globals = vec![];

        loop {
            let g = stream.opt_consume_global_symbols()?;
            match g {
                Some(g) => {
                    globals.push(g);
                }
                None => {
                    break;
                }
            }
        }

        Ok(ModAst {
            modpath: self.modpath,
            globals,
        })
    }
}

/// 代入の記号なら、その演算子 (`=` は `None`、`+=` は `Some(Add)` など)。
pub(crate) fn assign_operator(
    kind: &biwac_lexer::TkKind,
) -> Option<Option<biwac_ast::BinOperator>> {
    use biwac_ast::BinOperator as B;
    use biwac_lexer::TkKind as K;
    Some(match kind {
        K::MarkAssign => None,
        K::MarkPlusAssign => Some(B::Add),
        K::MarkMinusAssign => Some(B::Sub),
        K::MarkAsteriskAssign => Some(B::Mul),
        K::MarkSlashAssign => Some(B::Div),
        K::MarkPercentAssign => Some(B::Mod),
        K::MarkAmpersandAssign => Some(B::BitAnd),
        K::MarkPipeAssign => Some(B::BitOr),
        K::MarkCaretAssign => Some(B::BitXor),
        K::MarkShlAssign => Some(B::Shl),
        K::MarkShrAssign => Some(B::Shr),
        _ => return None,
    })
}
