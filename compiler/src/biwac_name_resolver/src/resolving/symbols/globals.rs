use std::collections::{HashMap, hash_map::Entry};

use biwac_ast::{ArgDecl, RetTypRepr};
use biwac_hir::TyKind;

use crate::{
    ResolveError, ResolveErrorHandler,
    resolving::{
        LocalNameResolve, NameResolve,
        context::{
            LocalResolveCtx, ResolveCtx, fn_level::FnResolveCtx, impl_level::ImplResolveCtx,
            module_level::ModuleResolveCtx, trait_def_level::TraitDefResolveCtx,
            ty_def_level::TyDefResolveCtx,
        },
        def_collector::{DefCollector, expand_alias_ty},
    },
};

fn fn_signature_resolve<C: LocalResolveCtx>(
    ctx: &C,
    args: &[ArgDecl],
    rtype: &RetTypRepr,
) -> Result<(), Vec<ResolveError>> {
    let mut errors = Vec::new();

    for arg in args {
        ctx.resolve_typ(&arg.typ).handle(&mut errors);
    }

    match rtype {
        RetTypRepr::Typ(typ) => {
            ctx.resolve_typ(typ).handle(&mut errors);
        }
        RetTypRepr::Void(_) => {
            // nothing to do
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

impl<C: ResolveCtx> NameResolve<C> for biwac_ast::FnDef {
    fn resolve(&self, ctx: &C, def_collector: &mut DefCollector) -> Result<(), Vec<ResolveError>> {
        let mut ctx = FnResolveCtx::new(ctx, &self.genargs, false, &self.args.args, def_collector)?;

        let mut errors = Vec::new();

        fn_signature_resolve(&ctx, &self.args.args, &self.rtype).handle(&mut errors);

        for stmt in &self.stmts {
            stmt.resolve(&mut ctx).handle(&mut errors);
        }

        if let Some(expr) = &self.expr {
            expr.resolve(&mut ctx).handle(&mut errors);
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

impl NameResolve<ImplResolveCtx<'_>> for biwac_ast::MethodDef {
    fn resolve(
        &self,
        ctx: &ImplResolveCtx<'_>,
        def_collector: &mut DefCollector,
    ) -> Result<(), Vec<ResolveError>> {
        let mut ctx = FnResolveCtx::new(ctx, &self.genargs, true, &self.args.args, def_collector)?;

        let mut errors = Vec::new();

        fn_signature_resolve(&ctx, &self.args.args, &self.rtype).handle(&mut errors);

        for stmt in &self.stmts {
            stmt.resolve(&mut ctx).handle(&mut errors);
        }

        if let Some(expr) = &self.expr {
            expr.resolve(&mut ctx).handle(&mut errors);
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

/// 可変長引数を書けない場所 (native 関数・scene・host export) に書いていればエラーにする。
pub(crate) fn reject_variadic(
    variadic: &Option<biwac_span::Span>,
    place: &'static str,
) -> Result<(), Vec<ResolveError>> {
    match variadic {
        Some(span) => Err(vec![ResolveError::VariadicNotAllowed {
            place,
            span: span.clone(),
        }]),
        None => Ok(()),
    }
}

impl<C: ResolveCtx> NameResolve<C> for biwac_ast::NativeFnDef {
    fn resolve(&self, ctx: &C, def_collector: &mut DefCollector) -> Result<(), Vec<ResolveError>> {
        reject_variadic(&self.args.variadic, "A native function")?;
        let ctx = FnResolveCtx::new(ctx, &self.genargs, false, &self.args.args, def_collector)?;
        fn_signature_resolve(&ctx, &self.args.args, &self.rtype)
    }
}

impl NameResolve<ImplResolveCtx<'_>> for biwac_ast::NativeMethodDef {
    fn resolve(
        &self,
        ctx: &ImplResolveCtx<'_>,
        def_collector: &mut DefCollector,
    ) -> Result<(), Vec<ResolveError>> {
        reject_variadic(&self.args.variadic, "A native method")?;
        let ctx = FnResolveCtx::new(ctx, &self.genargs, true, &self.args.args, def_collector)?;
        fn_signature_resolve(&ctx, &self.args.args, &self.rtype)
    }
}

impl NameResolve<ModuleResolveCtx<'_>> for biwac_ast::StructDef {
    fn resolve(
        &self,
        ctx: &ModuleResolveCtx<'_>,
        def_collector: &mut DefCollector,
    ) -> Result<(), Vec<ResolveError>> {
        let module_ctx = ctx;
        let def_id = *self.def_id.get().unwrap();
        let ctx = TyDefResolveCtx::new(ctx, &self.genargs, def_collector, def_id)?;
        let mut members = HashMap::new();
        let mut errors = Vec::new();

        for biwac_ast::StructMemberDecl { id: ident, typ, .. } in &self.members {
            match members.entry(ident.id) {
                Entry::Vacant(e) => {
                    e.insert(&ident.span);
                }
                Entry::Occupied(e) => {
                    errors.push(ResolveError::DuplicatedStructMember {
                        name: ident.id,
                        span1: e.get().to_owned().clone(),
                        span2: ident.span.clone(),
                    });
                }
            }

            let resolved = ctx.resolve_typ(typ);

            // 関数型のメンバは、型の関連アイテムと同じ名前にできない。
            // `x.bar(..)` が「メンバ `bar` の値の呼び出し」か「メソッド `bar`」かを
            // 一意に決めるためである。関数型でないメンバは呼び先になり得ないので、
            // ゲッターやビルダーの形 (メンバ `width` とメソッド `width(self, ..)`) は書ける。
            // 型エイリアス越しの関数型も見る (自パッケージのエイリアスだけ)。
            if resolved.is_ok()
                && let TyKind::Fn(_) = expand_alias_ty(
                    &crate::lowering::ty_kind_from_typ_repr(typ, None),
                    &def_collector.alias_defs,
                )
                && module_ctx.ty_has_assoc_item(def_id, ident.id)
            {
                errors.push(ResolveError::StructMemberNameConflict {
                    name: ident.id,
                    span: ident.span.clone(),
                });
            }

            resolved.handle(&mut errors);
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

impl NameResolve<ModuleResolveCtx<'_>> for biwac_ast::EnumDef {
    fn resolve(
        &self,
        ctx: &ModuleResolveCtx<'_>,
        def_collector: &mut DefCollector,
    ) -> Result<(), Vec<ResolveError>> {
        let ctx = TyDefResolveCtx::new(
            ctx,
            &self.genargs,
            def_collector,
            *self.def_id.get().unwrap(),
        )?;
        let mut errors = Vec::new();

        // バリアント名同士の重複は名前ツリーへの登録が検出する。
        // ここではフィールドの型と、構造体形式のフィールド名の重複を見る。
        for variant in &self.variants {
            match &variant.fields {
                biwac_ast::VariantFieldsDecl::Unit => {}
                biwac_ast::VariantFieldsDecl::Tuple(fields) => {
                    for (_, typ) in fields {
                        ctx.resolve_typ(typ).handle(&mut errors);
                    }
                }
                biwac_ast::VariantFieldsDecl::Struct(fields) => {
                    let mut seen = HashMap::new();
                    for (ident, typ) in fields {
                        match seen.entry(ident.id) {
                            Entry::Vacant(e) => {
                                e.insert(&ident.span);
                            }
                            Entry::Occupied(e) => {
                                errors.push(ResolveError::DuplicatedStructMember {
                                    name: ident.id,
                                    span1: e.get().to_owned().clone(),
                                    span2: ident.span.clone(),
                                });
                            }
                        }

                        ctx.resolve_typ(typ).handle(&mut errors);
                    }
                }
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

impl NameResolve<ModuleResolveCtx<'_>> for biwac_ast::TypeAlias {
    fn resolve(
        &self,
        ctx: &ModuleResolveCtx<'_>,
        def_collector: &mut DefCollector,
    ) -> Result<(), Vec<ResolveError>> {
        // TODO: expand した右辺値のDefIdを登録する
        let ctx = TyDefResolveCtx::new(
            ctx,
            &self.genargs,
            def_collector,
            *self.def_id.get().unwrap(),
        )?;
        ctx.resolve_typ(&self.right)
    }
}

impl NameResolve<ModuleResolveCtx<'_>> for biwac_ast::NativeTypeAlias {
    fn resolve(
        &self,
        _ctx: &ModuleResolveCtx<'_>,
        _def_collector: &mut DefCollector,
    ) -> Result<(), Vec<ResolveError>> {
        // nothing to do because right is native string
        Ok(())
    }
}

impl NameResolve<ModuleResolveCtx<'_>> for biwac_ast::TraitDef {
    fn resolve(
        &self,
        ctx: &ModuleResolveCtx<'_>,
        def_collector: &mut DefCollector,
    ) -> Result<(), Vec<ResolveError>> {
        let ctx = TraitDefResolveCtx::new(ctx, self, def_collector)?;
        let mut errors = Vec::new();

        // 関連型の名前の重複。制限は先のパス (`resolve_trait_assoc_ty_bounds`) で解決済み。
        let mut seen_assoc: HashMap<biwac_base::InternedIdent, biwac_span::Span> = HashMap::new();
        for a in &self.assoc_tys {
            if let Some(span1) = seen_assoc.insert(a.id.id, a.id.span.clone()) {
                errors.push(ResolveError::DuplicatedAssocTy {
                    name: a.id.id,
                    span1,
                    span2: a.id.span.clone(),
                });
            }
        }

        let mut seen: HashMap<biwac_base::InternedIdent, biwac_span::Span> = HashMap::new();

        for item in &self.items {
            match seen.entry(item.id.id) {
                Entry::Vacant(e) => {
                    e.insert(item.id.span.clone());
                }
                Entry::Occupied(e) => {
                    errors.push(ResolveError::DuplicatedTraitItem {
                        name: item.id.id,
                        span1: e.get().clone(),
                        span2: item.id.span.clone(),
                    });
                }
            }

            let (args, is_method) = match &item.args {
                biwac_ast::TraitItemArgs::Assoc(a) => (&a.args, false),
                biwac_ast::TraitItemArgs::Method(a) => (&a.args, true),
            };

            let item_ctx =
                match FnResolveCtx::new(&ctx, &item.genargs, is_method, args, def_collector) {
                    Ok(c) => c,
                    Err(errs) => {
                        errors.extend(errs);
                        continue;
                    }
                };

            fn_signature_resolve(&item_ctx, args, &item.rtype).handle(&mut errors);
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

impl NameResolve<ModuleResolveCtx<'_>> for biwac_ast::ImplBlock {
    fn resolve(
        &self,
        ctx: &ModuleResolveCtx<'_>,
        def_collector: &mut DefCollector,
    ) -> Result<(), Vec<ResolveError>> {
        let ctx = ImplResolveCtx::new(ctx, self, def_collector)?;
        let mut errors = Vec::new();

        // 関連型の定義 (`type Iter = VecIterator[T];`)。
        let mut seen_assoc: HashMap<biwac_base::InternedIdent, biwac_span::Span> = HashMap::new();
        for a in &self.assoc_tys {
            if let Some(span1) = seen_assoc.insert(a.id.id, a.id.span.clone()) {
                errors.push(ResolveError::DuplicatedAssocTy {
                    name: a.id.id,
                    span1,
                    span2: a.id.span.clone(),
                });
                continue;
            }
            ctx.resolve_typ(&a.typ).handle(&mut errors);
            match ctx.trait_def_id() {
                None => errors.push(ResolveError::AssocTyInInherentImpl {
                    span: a.span.clone(),
                }),
                Some(trait_def_id) => match ctx.lookup_assoc_ty(&[trait_def_id], &a.id) {
                    Ok((_, index, _)) => {
                        let _ = a.index.set(index);
                    }
                    Err(ResolveError::AssocTyOfGenericTraitUnsupported { name }) => {
                        errors.push(ResolveError::AssocTyOfGenericTraitUnsupported { name });
                    }
                    Err(_) => errors.push(ResolveError::UnknownAssocTy { name: a.id.clone() }),
                },
            }
        }
        // trait が宣言した関連型は、すべて定義されていなければならない。
        if let Some(trait_def_id) = ctx.trait_def_id() {
            for name in ctx
                .mctx()
                .trait_assoc_ty_names(trait_def_id)
                .into_iter()
                .flatten()
            {
                if !self.assoc_tys.iter().any(|a| a.id.id == name) {
                    errors.push(ResolveError::MissingAssocTy {
                        name,
                        span: self.span.clone(),
                    });
                }
            }
        }

        for fn_def in &self.assoc_fns {
            fn_def.resolve(&ctx, def_collector).handle(&mut errors);
        }

        for method_def in &self.methods {
            method_def.resolve(&ctx, def_collector).handle(&mut errors);
        }

        for fn_def in &self.native_assoc_fns {
            fn_def.resolve(&ctx, def_collector).handle(&mut errors);
        }

        for method_def in &self.native_methods {
            method_def.resolve(&ctx, def_collector).handle(&mut errors);
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

impl<C: ResolveCtx> NameResolve<C> for biwac_ast::NovelScene {
    fn resolve(&self, ctx: &C, def_collector: &mut DefCollector) -> Result<(), Vec<ResolveError>> {
        reject_variadic(&self.args.variadic, "A scene")?;
        let mut ctx = FnResolveCtx::new(ctx, &None, false, &self.args.args, def_collector)?;

        let mut errors = Vec::new();

        fn_signature_resolve(&ctx, &self.args.args, &self.rtype).handle(&mut errors);

        for stmt in &self.stmts {
            stmt.resolve(&mut ctx).handle(&mut errors);
        }

        // `scene a = b --> c;` の右辺 (scene のパス)。
        if let Some(parts) = &self.chain {
            for part in parts {
                part.resolve(&mut ctx).handle(&mut errors);
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}
