use std::cell::OnceCell;

use biwac_ast::{
    PrimTyp, TypRepr, TypReprVal,
    symbols::globals::{GenArgDeclItem, GenArgsDecl},
};
use biwac_lexer::{TkKind, TkKindName};
use biwac_span::Span;

use crate::{ParseError, TokenStream};

impl<'t, 'src, 'i> TokenStream<'t, 'src, 'i> {
    pub(crate) fn must_consume_type_annotation(&mut self) -> Result<TypRepr, ParseError<'src>> {
        let mod_id = self.mod_id;
        let t = self
            .peek()
            .ok_or(ParseError::InvalidEOF {
                mod_id,
                expecteds: vec![TkKindName::MarkColon],
            })?
            .to_owned();

        if let TkKind::MarkColon = t.kind {
            self.next();

            Ok(self.consume_type_representaion()?)
        } else {
            Err(ParseError::InvalidToken {
                expecteds: vec![TkKindName::MarkColon],
                found: t.clone(),
            })
        }
    }

    pub(crate) fn opt_consume_type_annotation(
        &mut self,
    ) -> Result<Option<TypRepr>, ParseError<'src>> {
        let mod_id = self.mod_id;
        let t = self
            .peek()
            .ok_or(ParseError::InvalidEOF {
                mod_id,
                expecteds: vec![TkKindName::MarkColon],
            })?
            .to_owned();

        if let TkKind::MarkColon = t.kind {
            self.next();

            Ok(Some(self.consume_type_representaion()?))
        } else {
            Ok(None)
        }
    }

    pub(crate) fn consume_type_representaion(&mut self) -> Result<TypRepr, ParseError<'src>> {
        if let Some(t) = self.peek() {
            if let TkKind::KwUint = t.kind {
                let span = t.span.clone();
                self.next();
                Ok(TypRepr {
                    val: TypReprVal::Primitive(PrimTyp::Uint),
                    span,
                })
            } else if let TkKind::KwInt = t.kind {
                let span = t.span.clone();
                self.next();
                Ok(TypRepr {
                    val: TypReprVal::Primitive(PrimTyp::Int),
                    span,
                })
            } else if let TkKind::KwFloat = t.kind {
                let span = t.span.clone();
                self.next();
                Ok(TypRepr {
                    val: TypReprVal::Primitive(PrimTyp::Float),
                    span,
                })
            } else if let TkKind::KwBool = t.kind {
                let span = t.span.clone();
                self.next();
                Ok(TypRepr {
                    val: TypReprVal::Primitive(PrimTyp::Bool),
                    span,
                })
            } else if let TkKind::Ident(_) = t.kind {
                // NOTE: idのみ得られた場合、ジェネリクス型(`T`)である可能性がある
                let path = self.consume_qualified_identifier()?;
                let genargs = self.opt_consume_generic_args()?;

                Ok(TypRepr::new_def_typ(path, genargs))
            } else if let TkKind::KwPackage | TkKind::KwSuper = t.kind {
                let path = self.consume_qualified_identifier()?;
                let genargs = self.opt_consume_generic_args()?;

                Ok(TypRepr::new_def_typ(path, genargs))
            } else if let TkKind::KwSelfTyp = t.kind {
                let span = t.span.clone();
                self.next();

                // `Self::Item`、`Self::Iter::Item` (関連型の射影)。
                let mut names = Vec::new();
                let mut end = span.clone();
                while self
                    .consume_next_if_match(vec![TkKindName::MarkDoubleColon])
                    .is_some()
                {
                    let name = self.consume_identifier()?;
                    end = name.span.clone();
                    names.push(name);
                }

                if names.is_empty() {
                    Ok(TypRepr {
                        val: TypReprVal::SelfTyp,
                        span,
                    })
                } else {
                    Ok(TypRepr {
                        val: TypReprVal::SelfProj(biwac_ast::SelfProjTyp {
                            names,
                            traits: std::cell::OnceCell::new(),
                        }),
                        span: Span::merge(&span, &end),
                    })
                }
            } else if let TkKind::KwFn = t.kind {
                self.consume_fn_type_representation()
            } else if let TkKind::KwDyn = t.kind {
                // `dyn Trait` / `dyn Trait[A]` (trait object)。
                let begin = t.span.clone();
                self.next();
                let path = self.consume_qualified_identifier()?;
                let genargs = self.opt_consume_generic_args()?;
                let end = match &genargs {
                    Some(g) if !g.is_empty() => g.last().unwrap().span.clone(),
                    _ => path.span(),
                };
                Ok(TypRepr {
                    val: TypReprVal::Dyn(biwac_ast::DynTyp { path, genargs }),
                    span: Span::merge(&begin, &end),
                })
            } else {
                Err(ParseError::InvalidToken {
                    expecteds: vec![
                        TkKindName::KwUint,
                        TkKindName::KwInt,
                        TkKindName::KwBool,
                        TkKindName::Ident,
                        TkKindName::KwPackage,
                        TkKindName::KwSuper,
                        TkKindName::KwSelfTyp,
                        TkKindName::KwFn,
                        TkKindName::KwDyn,
                    ],
                    found: t.to_owned().clone(),
                })
            }
        } else {
            Err(ParseError::InvalidEOF {
                mod_id: self.mod_id,
                expecteds: vec![
                    TkKindName::KwUint,
                    TkKindName::KwInt,
                    TkKindName::KwBool,
                    TkKindName::Ident,
                    TkKindName::KwPackage,
                    TkKindName::KwSuper,
                    TkKindName::KwSelfTyp,
                    TkKindName::KwFn,
                    TkKindName::KwDyn,
                ],
            })
        }
    }

    /// 関数型 `fn(A, B) -> C` / `fn(A)` を読む。`fn` を指しているところから呼ぶ。
    ///
    /// 型の中に量化子は持てないので、`fn` の直後に `[` は来られない (`(` を要求する)。
    fn consume_fn_type_representation(&mut self) -> Result<TypRepr, ParseError<'src>> {
        let begin = self.must_consume_next(vec![TkKindName::KwFn])?.span.clone();
        let _ = self.must_consume_next(vec![TkKindName::MarkLPare])?;

        let mut args = Vec::new();
        let mut variadic = false;
        let mut end = loop {
            if let Some(t) = self.peek()
                && let TkKind::MarkRPare = t.kind
            {
                break self.next().unwrap().span.clone();
            }
            args.push(self.consume_type_representaion()?);
            // `fn(Int, String...)`: 最後の引数の型の後ろの `...` は可変長引数。
            if self.opt_consume_ellipsis().is_some() {
                variadic = true;
                break self
                    .must_consume_next(vec![TkKindName::MarkRPare])?
                    .span
                    .clone();
            }
            let t = self.must_consume_next(vec![TkKindName::MarkComma, TkKindName::MarkRPare])?;
            if let TkKind::MarkRPare = t.kind {
                break t.span.clone();
            }
        };

        let rty = if self
            .consume_next_if_match(vec![TkKindName::MarkArrow])
            .is_some()
        {
            let rty = self.consume_type_representaion()?;
            end = rty.span.clone();
            Some(Box::new(rty))
        } else {
            None
        };

        Ok(TypRepr {
            val: TypReprVal::Fn(biwac_ast::FnTyp {
                args,
                rty,
                variadic,
            }),
            span: Span::merge(&begin, &end),
        })
    }

    /// consume generic argument declaration
    /// ```biwa
    /// struct Hoge[T, U] { ... }
    ///            ^^^^^^
    ///
    /// fn hoge[T, U](t: T, i: Int) -> U { ... }
    ///        ^^^^^^
    ///
    /// impl[T, U] Hoge[T, U] { ... }
    ///     ^^^^^^
    /// ```
    /// Generic argument declaration is declaration of generic type which appears for the first
    /// time in the scope, so it only contains <identifier>.
    /// It has diffinitly different meaning with generic argument assignment which makes generic
    /// type argument concrete type.
    ///
    /// ジェネリック型引数宣言は、そのスコープで始めて現れるジェネリック型の宣言であり、
    /// その引数列には<identifier>しか含まれない。
    /// ジェネリック型を具体化するときのジェネリック型引数の代入列とは別の意味合いである。
    // "[" ( <identifier> ( ":" <typ> ( "&&" <typ> )* )? ","? )* "]"
    //
    // 制限 (`T: Gyao && Conv[Int]`) は trait でなければならないが、
    // 書かれ方は型とまったく同じなので、ここでは型として読む。
    // trait であることの検査は名前解決が行う。
    pub(crate) fn opt_consume_generic_argument_declaration<I>(
        &mut self,
    ) -> Result<Option<GenArgsDecl<I>>, ParseError<'src>> {
        let mod_id = self.mod_id;
        let begin = if let Some(t) = self.peek()
            && matches!(t.kind, TkKind::MarkLBracket)
        {
            let span = t.span.clone();
            self.next();
            span
        } else {
            return Ok(None);
        };

        let mut genargs: Vec<GenArgDeclItem<I>> = vec![];

        let end = loop {
            let t = self.peek().ok_or(ParseError::InvalidEOF {
                mod_id,
                expecteds: vec![TkKindName::MarkRBracket],
            })?;
            if let TkKind::MarkRBracket = t.kind {
                let end = t.span.clone();
                self.next();
                break end;
            }

            let id = self.consume_identifier()?;

            let mut bounds = vec![];
            if self
                .consume_next_if_match(vec![TkKindName::MarkColon])
                .is_some()
            {
                loop {
                    bounds.push(self.consume_type_representaion()?);
                    if self
                        .consume_next_if_match(vec![TkKindName::MarkAndAnd])
                        .is_none()
                    {
                        break;
                    }
                }
            }

            genargs.push(GenArgDeclItem::<I> {
                id,
                def_id: OnceCell::<I>::new(),
                bounds,
            });

            let t =
                self.must_consume_next(vec![TkKindName::MarkComma, TkKindName::MarkRBracket])?;
            if let TkKind::MarkRBracket = t.kind {
                break t.span.clone();
            }
        };

        Ok(Some(GenArgsDecl {
            genargs,
            span: Span::merge(&begin, &end),
        }))
    }

    /// Optionaly consumes tokens and parses to get generic arguments.
    /// We should use here:
    /// let a: foo::bar[Int] = ...
    ///                ^
    ///                |
    // pub(crate) fn opt_consume_generic_argument_assignment(
    pub(crate) fn opt_consume_generic_args(
        &mut self,
    ) -> Result<Option<Vec<TypRepr>>, ParseError<'src>> {
        if let Some(t) = self.peek()
            && matches!(t.kind, TkKind::MarkLBracket)
        {
            self.next();
        } else {
            return Ok(None);
        }

        let mut genargs = vec![];
        loop {
            if let Some(t) = self.peek()
                && let TkKind::MarkRBracket = t.kind
            {
                self.next();

                return Ok(Some(genargs));
            } else {
                genargs.push(self.consume_type_representaion()?);

                if let Some(t) = self.next() {
                    if let TkKind::MarkRBracket = t.kind {
                        return Ok(Some(genargs));
                    } else if let TkKind::MarkComma = t.kind {
                        continue;
                    } else {
                        return Err(ParseError::InvalidToken {
                            expecteds: vec![TkKindName::MarkRBracket, TkKindName::MarkComma],
                            found: t.clone(),
                        });
                    }
                } else {
                    return Err(ParseError::InvalidEOF {
                        mod_id: self.mod_id,
                        expecteds: vec![TkKindName::MarkRBracket, TkKindName::MarkComma],
                    });
                }
            }
        }
    }
}
