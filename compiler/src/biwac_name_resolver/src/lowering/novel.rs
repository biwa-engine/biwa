use std::cell::OnceCell;

use biwac_ast::symbols::novel::{NovelBlockStmt, NovelContent, NovelStmt};
use biwac_hir::{
    AssignStmt, BlockStmt, Call, DecledVar, Expr, ExprStmt, FnBody, Ident, Literal, NovelSceneDef,
    NovelSyscallStmt, Primary, ReturnStmt, Stmt, Ty, TyKind, ValDefKind, VarDecl, VarIdKind,
    Variable,
};
use biwac_lang_item::{LangItem, LangItemTable};
use biwac_span::{Span, ValDefId, VarId};

use crate::{ResolveError, visibility::ModuleParents};

use super::{
    expressions::{ExprLowerCtx, lower_expr, lower_primary},
    ty_from_typ_repr,
};

pub(super) fn lower_novel_scene(
    scene_def: &biwac_ast::NovelScene,
    lang_items: &LangItemTable,
    parents: &ModuleParents,
    errors: &mut Vec<ResolveError>,
) -> (ValDefId, ValDefKind) {
    let val_def_id = *scene_def
        .def_id
        .get()
        .expect("compiler bug: def_id not assigned before lowering");

    let signature = super::globals::build_fn_signature(
        &scene_def.args,
        &scene_def.rtype,
        None,
        None,
        &None,
        Vec::new(),
        scene_def.span.clone(),
    );

    let body = build_novel_body(
        &scene_def.args,
        &scene_def.stmts,
        &signature,
        lang_items,
        errors,
    );

    (
        val_def_id,
        ValDefKind::NovelScene(Box::new(NovelSceneDef::new(
            scene_def.id.clone().into(),
            parents.resolve(&scene_def.vis, scene_def.id.span.module()),
            signature,
            body,
        ))),
    )
}

/// `scene a = b --> c;` を、右辺の scene を指す変数の式の列にする。
pub(super) fn lower_scene_chain(
    scene_def: &biwac_ast::NovelScene,
    errors: &mut Vec<ResolveError>,
) -> Option<(ValDefId, biwac_hir::SceneChainDef)> {
    let val_def_id = *scene_def
        .def_id
        .get()
        .expect("compiler bug: def_id not assigned before lowering");
    let mut ctx = ExprLowerCtx::new(None);
    let parts = scene_def
        .chain
        .as_ref()?
        .iter()
        .filter_map(|part| lower_expr(&mut ctx, part, errors))
        .collect();
    Some((
        val_def_id,
        biwac_hir::SceneChainDef {
            name: scene_def.id.clone().into(),
            parts,
            span: scene_def.span.clone(),
        },
    ))
}

fn build_novel_body(
    args: &biwac_ast::ArgDeclList,
    stmts: &[NovelStmt],
    signature: &biwac_hir::FnSignature,
    lang_items: &LangItemTable,
    errors: &mut Vec<ResolveError>,
) -> FnBody {
    let mut ctx = ExprLowerCtx::new(None);

    // novel statement の展開先は game を第 1 引数に取る。
    //
    // scene は「lang item `game` のみを引数に取り `game` を返す」という規約
    // (`biwac_scene`) があるので、唯一の引数をそのまま渡せばよい。
    // その検査は lowering の後に走るため、ここでは無い場合もありうる。
    // 無ければ novel statement を落とす。規約違反自体は scene の検査が報告する。
    let game_var = args.args.first().and_then(|a| a.var_id.get().copied());
    let novel = NovelCtx {
        game_var,
        lang_items,
    };

    for (arg, sarg) in args.args.iter().zip(signature.args.iter()) {
        let ty = sarg.ty.clone();
        ctx.declare_var(
            *arg.var_id.get().unwrap(),
            biwac_hir::DecledVar {
                id: Ident::from(arg.id.clone()),
                ty,
            },
        );
    }

    check_scene_goto_is_last(stmts, errors);
    let mut lowered_stmts: Vec<Stmt> = stmts
        .iter()
        .filter_map(|s| lower_novel_stmt(&mut ctx, &novel, s, errors))
        .collect();

    // `#-->` で終わる scene は `#endscene` を書けない (後ろに文を書けない) ので、戻り値をここで補う。
    // `#-->` は戻らないので、この return には到達しない (型を合わせるためだけのもの)。
    if let Some(NovelStmt::SceneGoto(goto)) = stmts.last()
        && let Some(game_var) = novel.game_var
    {
        let game = ctx.expr(Primary::Variable(Variable {
            id: VarIdKind::Local(game_var),
            span: goto.span.clone(),
        }));
        lowered_stmts.push(Stmt::Return(ReturnStmt {
            expr: game,
            span: goto.span.clone(),
        }));
    }

    FnBody {
        stmts: lowered_stmts,
        expr: None,
        self_var_id: None,
        vars: ctx.into_vars(),
    }
}

/// novel statement を展開するのに要るもの。
struct NovelCtx<'a> {
    /// scene の唯一の引数 (game)。規約違反なら `None`。
    game_var: Option<VarId>,
    lang_items: &'a LangItemTable,
}

fn lower_novel_stmt(
    ctx: &mut ExprLowerCtx,
    novel: &NovelCtx<'_>,
    stmt: &NovelStmt,
    errors: &mut Vec<ResolveError>,
) -> Option<Stmt> {
    match stmt {
        NovelStmt::Expr(expr_stmt) => {
            let expr = lower_expr(ctx, &expr_stmt.expr, errors)?;
            Some(Stmt::Expr(ExprStmt {
                expr,
                span: expr_stmt.span.clone(),
            }))
        }

        NovelStmt::VarDecl(var_decl) => {
            let var_id = match var_decl.var_id.get() {
                Some(id) => *id,
                None => return None,
            };
            let init = lower_expr(ctx, &var_decl.init, errors)?;
            let ty = lower_novel_var_decl_ty(&var_decl.typ, &var_decl.id.span);
            ctx.declare_var(
                var_id,
                DecledVar {
                    id: Ident::from(var_decl.id.clone()),
                    ty,
                },
            );
            Some(Stmt::VarDecl(VarDecl { id: var_id, init }))
        }

        NovelStmt::Assign(assign_stmt) => {
            let dst = lower_primary(ctx, &assign_stmt.dst, errors)?;
            let src = lower_expr(ctx, &assign_stmt.src, errors)?;
            let dst_id = ctx.alloc_expr_id();
            Some(Stmt::Assign(AssignStmt {
                dst,
                dst_id,
                op: assign_stmt.op,
                src,
                span: assign_stmt.span.clone(),
            }))
        }

        // `#select { e0 => { A } e1 => { B } e2 => { C } }` は
        //
        //   { let <隠れた変数> = selection_wait(game, e0, e1, e2);
        //     if <隠れた変数> == 0 { A } else { if <隠れた変数> == 1 { B } else { C } } }
        //
        // になる (`docs/select.md`)。最後の腕は else にする (`selection_wait` は腕の数より小さい番号しか返さない)。
        NovelStmt::Select(select) => {
            let var = *select.var_id.get()?;
            let selectors = select
                .arms
                .iter()
                .map(|arm| lower_expr(ctx, &arm.selector, errors))
                .collect::<Option<Vec<_>>>()?;
            let Some(Stmt::NovelSyscall(syscall)) =
                novel.syscall(ctx, LangItem::SelectionWait, selectors, select.span.clone())
            else {
                return None;
            };
            ctx.declare_var(
                var,
                DecledVar {
                    id: Ident {
                        id: biwac_base::InternedIdent::HIDDEN,
                        span: select.span.clone(),
                    },
                    ty: Ty::new(TyKind::Uint, select.span.clone()),
                },
            );
            let decl = Stmt::VarDecl(VarDecl {
                id: var,
                init: syscall.call,
            });

            // 後ろの腕から組み立てる。
            let mut arms = select.arms.iter().enumerate().rev();
            let (_, last) = arms.next()?;
            let mut chain = lower_novel_block_stmt(ctx, novel, &last.body, errors);
            for (i, arm) in arms {
                let index = ctx.expr(Primary::Variable(Variable {
                    id: VarIdKind::Local(var),
                    span: arm.span.clone(),
                }));
                let literal = ctx.expr(Primary::Literal(Literal::Integer(
                    biwac_ast::IntegerLiteral {
                        val: i as u64,
                        span: arm.span.clone(),
                    },
                )));
                let cond = Expr {
                    expr: biwac_hir::ExprVal::Binary(biwac_hir::BinaryExpr {
                        op: biwac_ast::BinOperator::Eq,
                        left: Box::new(index),
                        right: Box::new(literal),
                    }),
                    id: ctx.alloc_expr_id(),
                };
                let then = lower_novel_block_stmt(ctx, novel, &arm.body, errors);
                let span = arm.span.clone();
                chain = BlockStmt {
                    stmts: vec![Stmt::If(biwac_hir::IfStmt {
                        cond,
                        then,
                        els: Some(chain),
                    })],
                    span,
                };
            }
            Some(Stmt::Block(BlockStmt {
                stmts: vec![decl, Stmt::Block(chain)],
                span: select.span.clone(),
            }))
        }

        NovelStmt::If(if_stmt) => {
            let cond = lower_expr(ctx, &if_stmt.cond, errors)?;
            let then = lower_novel_block_stmt(ctx, novel, &if_stmt.then, errors);
            let els = if_stmt
                .els
                .as_ref()
                .map(|e| lower_novel_block_stmt(ctx, novel, e, errors));
            Some(Stmt::If(biwac_hir::IfStmt { cond, then, els }))
        }

        // 通常のコードの `for` と同じ HIR に落とす。
        NovelStmt::For(for_stmt) => {
            let var = *for_stmt.var_id.get()?;
            let iterable = lower_expr(ctx, &for_stmt.iterable, errors)?;
            ctx.declare_var(
                var,
                DecledVar {
                    id: Ident::from(for_stmt.id.clone()),
                    ty: biwac_hir::Ty::new(
                        biwac_hir::TyKind::Infer(biwac_hir::InferTy::Unknown),
                        for_stmt.id.span.clone(),
                    ),
                },
            );
            ctx.loop_depth += 1;
            let stmts = lower_novel_block_stmt(ctx, novel, &for_stmt.body, errors);
            ctx.loop_depth -= 1;
            let iter_call_id = ctx.alloc_expr_id();
            let next_call_id = ctx.alloc_expr_id();
            Some(Stmt::For(biwac_hir::ForStmt {
                var,
                iterable,
                stmts,
                iter_call_id,
                next_call_id,
                resolved: std::cell::OnceCell::new(),
                span: for_stmt.span.clone(),
            }))
        }

        NovelStmt::Break(span) | NovelStmt::Continue(span) => {
            let is_break = matches!(stmt, NovelStmt::Break(_));
            if ctx.loop_depth == 0 {
                errors.push(ResolveError::LoopControlOutsideLoop {
                    is_break,
                    span: span.clone(),
                });
                return None;
            }
            Some(if is_break {
                Stmt::Break(span.clone())
            } else {
                Stmt::Continue(span.clone())
            })
        }

        // 生テキストも埋め込み式も `content_push(game, content)` になる。
        NovelStmt::ContentPush(content) => {
            let span = content.span().clone();
            let arg = match content {
                NovelContent::Text { text, span } => ctx.expr(Primary::Literal(Literal::String(
                    biwac_ast::StringLiteral {
                        val: text.clone(),
                        span: span.clone(),
                    },
                ))),
                NovelContent::Expr { expr, .. } => lower_expr(ctx, expr, errors)?,
            };

            novel.syscall(ctx, LangItem::ContentPush, vec![arg], span)
        }

        // `>>` は `content_flush_and_wait(game)` になる。
        NovelStmt::ContentFlushAndWait(flush) => novel.syscall(
            ctx,
            LangItem::ContentFlushAndWait,
            Vec::new(),
            flush.span.clone(),
        ),

        // `#--> x` は `scene_goto(game, x)` になる。戻らない (std がドライバまで throw する)。
        NovelStmt::SceneGoto(goto) => {
            let next = lower_expr(ctx, &goto.expr, errors)?;
            novel.syscall(ctx, LangItem::SceneGoto, vec![next], goto.span.clone())
        }

        NovelStmt::NovelEndScene(end) => {
            let expr = lower_expr(ctx, &end.expr, errors)?;
            Some(Stmt::Return(ReturnStmt {
                expr,
                span: end.span.clone(),
            }))
        }
    }
}

impl NovelCtx<'_> {
    /// `<lang item>(game, ..args)` を組み立てる。
    ///
    /// 呼び出し式そのものを HIR に置くので、
    /// 型推論・MIR 構築・コード生成は普通の呼び出しとして扱える。
    /// 制限つきジェネリクス (`content_push[C: Into[Content], ..]`) の検査も
    /// そのまま働く。
    fn syscall(
        &self,
        ctx: &mut ExprLowerCtx,
        item: LangItem,
        mut args: Vec<Expr>,
        span: Span,
    ) -> Option<Stmt> {
        let def_id = ValDefId::new(self.lang_items.get(&item)?);
        let game_var = self.game_var?;

        let game = ctx.expr(Primary::Variable(Variable {
            id: VarIdKind::Local(game_var),
            span: span.clone(),
        }));
        args.insert(0, game);

        let callee = ctx.expr(Primary::Variable(Variable {
            id: VarIdKind::Fn(def_id),
            span: span.clone(),
        }));
        let varargs_id = ctx.alloc_expr_id();
        let call = ctx.expr(Primary::Call(Call {
            callee: Box::new(callee),
            args,
            span: span.clone(),
            spread: None,
            varargs_id,
            target: OnceCell::new(),
            varargs: OnceCell::new(),
        }));

        Some(Stmt::NovelSyscall(NovelSyscallStmt { call, span }))
    }
}

fn lower_novel_block_stmt(
    ctx: &mut ExprLowerCtx,
    novel: &NovelCtx<'_>,
    block: &NovelBlockStmt,
    errors: &mut Vec<ResolveError>,
) -> BlockStmt {
    check_scene_goto_is_last(&block.stmts, errors);
    let stmts = block
        .stmts
        .iter()
        .filter_map(|s| lower_novel_stmt(ctx, novel, s, errors))
        .collect();
    BlockStmt {
        stmts,
        span: block.span.clone(),
    }
}

fn lower_novel_var_decl_ty(typ: &biwac_ast::TypDecl, var_span: &biwac_span::Span) -> Ty {
    match typ {
        biwac_ast::TypDecl::Any => {
            Ty::new(TyKind::Infer(biwac_hir::InferTy::Unknown), var_span.clone())
        }
        biwac_ast::TypDecl::Typ(typ_repr) => ty_from_typ_repr(typ_repr, None),
    }
}

/// `#-->` はその列の最後の文でなければならない (後ろの文には到達しない)。
fn check_scene_goto_is_last(stmts: &[NovelStmt], errors: &mut Vec<ResolveError>) {
    let last = stmts.len().saturating_sub(1);
    for (i, stmt) in stmts.iter().enumerate() {
        if let NovelStmt::SceneGoto(goto) = stmt
            && i < last
        {
            errors.push(ResolveError::StatementAfterSceneGoto {
                goto: goto.span.clone(),
            });
        }
    }
}
