use crate::{
    ResolveErrorHandler,
    resolving::{LocalNameResolve, context::LocalResolveCtx},
};

impl<C: LocalResolveCtx> LocalNameResolve<C> for biwac_ast::NovelStmt {
    fn resolve(&self, ctx: &mut C) -> Result<(), Vec<crate::ResolveError>> {
        match self {
            biwac_ast::NovelStmt::If(if_stmt) => if_stmt.resolve(ctx),
            biwac_ast::NovelStmt::For(for_stmt) => for_stmt.resolve(ctx),
            biwac_ast::NovelStmt::Select(select) => select.resolve(ctx),
            biwac_ast::NovelStmt::Break(_) | biwac_ast::NovelStmt::Continue(_) => Ok(()),
            biwac_ast::NovelStmt::Expr(expr) => expr.expr.resolve(ctx),
            biwac_ast::NovelStmt::VarDecl(var_decl) => var_decl.resolve(ctx),
            biwac_ast::NovelStmt::Assign(assign) => assign.resolve(ctx),
            biwac_ast::NovelStmt::ContentPush(content) => content.resolve(ctx),
            biwac_ast::NovelStmt::ContentFlushAndWait(_) => Ok(()),
            biwac_ast::NovelStmt::NovelEndScene(end) => end.expr.resolve(ctx),
            biwac_ast::NovelStmt::SceneGoto(goto) => goto.expr.resolve(ctx),
        }
    }
}

impl<C: LocalResolveCtx> LocalNameResolve<C> for biwac_ast::NovelContent {
    fn resolve(&self, ctx: &mut C) -> Result<(), Vec<crate::ResolveError>> {
        match self {
            // 生テキストには解決するものが無い。
            biwac_ast::NovelContent::Text { .. } => Ok(()),
            biwac_ast::NovelContent::Expr { expr, .. } => expr.resolve(ctx),
        }
    }
}

impl<C: LocalResolveCtx> LocalNameResolve<C> for biwac_ast::NovelIfStmt {
    fn resolve(&self, ctx: &mut C) -> Result<(), Vec<crate::ResolveError>> {
        let mut errors = Vec::new();

        self.cond.resolve(ctx).handle(&mut errors);
        self.then.resolve(ctx).handle(&mut errors);
        if let Some(els) = &self.els {
            els.resolve(ctx).handle(&mut errors);
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

impl<C: LocalResolveCtx> LocalNameResolve<C> for biwac_ast::NovelForStmt {
    fn resolve(&self, ctx: &mut C) -> Result<(), Vec<crate::ResolveError>> {
        let mut errors = Vec::new();

        // 通常のコードの `for` と同じく、反復する式はループ変数より外側で解決する。
        self.iterable.resolve(ctx).handle(&mut errors);

        ctx.inner_scope(|ctx: &mut C| {
            let mut inner = Vec::new();
            match ctx.declare_variable(&self.id) {
                Ok(var_id) => {
                    self.var_id.set(var_id).unwrap();
                }
                Err(e) => inner.push(e),
            }
            self.body.resolve(ctx).handle(&mut inner);
            if inner.is_empty() { Ok(()) } else { Err(inner) }
        })
        .handle(&mut errors);

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

impl<C: LocalResolveCtx> LocalNameResolve<C> for biwac_ast::NovelSelectStmt {
    fn resolve(&self, ctx: &mut C) -> Result<(), Vec<crate::ResolveError>> {
        let mut errors = Vec::new();

        // 選択肢の式はすべて `#select` の外側で解決する (選ぶ前に評価する)。
        for arm in &self.arms {
            arm.selector.resolve(ctx).handle(&mut errors);
        }
        // 選んだ番号を入れる隠れた変数。名前を持たないので、腕の中からは見えない。
        let _ = self.var_id.set(ctx.declare_hidden_variable());
        for arm in &self.arms {
            arm.body.resolve(ctx).handle(&mut errors);
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

impl<C: LocalResolveCtx> LocalNameResolve<C> for biwac_ast::NovelBlockStmt {
    fn resolve(&self, ctx: &mut C) -> Result<(), Vec<crate::ResolveError>> {
        ctx.inner_scope(|ctx: &mut C| {
            let mut errors = Vec::new();

            for stmt in &self.stmts {
                stmt.resolve(ctx).handle(&mut errors);
            }

            if errors.is_empty() {
                Ok(())
            } else {
                Err(errors)
            }
        })
    }
}
