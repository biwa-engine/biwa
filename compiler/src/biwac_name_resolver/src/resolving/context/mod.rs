pub(crate) mod fn_level;
pub(crate) mod impl_level;
pub(crate) mod module_level;
pub(crate) mod trait_def_level;
pub(crate) mod ty_def_level;

use biwac_ast::{Path, PathSegment, PrimTyp, TypRepr, TypReprVal, symbols::globals::GenArgsDecl};
use biwac_hir::TyKind;
use biwac_span::{Span, TraitAssocDefId, TraitDefId, VarId};

use crate::{ResolveError, ResolveErrorHandler};

pub(crate) trait ResolveCtx {
    fn resolve_path(&self, path: &Path) -> Result<(), ResolveError>;

    fn resolve_typ(&self, typ: &TypRepr) -> Result<(), Vec<ResolveError>> {
        match &typ.val {
            TypReprVal::Primitive(PrimTyp::Int) => Ok(()),
            TypReprVal::Primitive(PrimTyp::Uint) => Ok(()), // TODO:
            TypReprVal::Primitive(PrimTyp::Float) => Ok(()),
            TypReprVal::Primitive(PrimTyp::Bool) => Ok(()),
            // `T::Item`、`T::Iter::Item` (先頭がジェネリック引数の射影)。
            // `resolve_path` に渡すと値のパス (`T::guee`) として読まれるので、先に見る。
            TypReprVal::Defined(def_typ)
                if let Some((head, bounds)) = self.proj_head(&def_typ.path) =>
            {
                if def_typ.path.segments[0].resolved_id.get().is_none() {
                    def_typ.path.segments[0]
                        .resolved_id
                        .set(biwac_ast::PathSegmentResolution::Ok(head))
                        .unwrap();
                }
                if def_typ.genargs.is_some() {
                    return Err(vec![ResolveError::GenericArgsOnAssocTy {
                        span: typ.span.clone(),
                    }]);
                }
                let names: Vec<biwac_ast::Ident> = def_typ.path.segments[1..]
                    .iter()
                    .map(|s| s.ident.clone())
                    .collect();
                let traits = self.resolve_assoc_ty_chain(bounds, &names)?;
                let _ = def_typ.proj_traits.set(traits);
                Ok(())
            }
            TypReprVal::SelfProj(proj) => {
                let Some(traits) = self.self_proj_traits() else {
                    return Err(vec![ResolveError::UnexpectedSelfType {
                        span: typ.span.clone(),
                    }]);
                };
                let resolved = self.resolve_assoc_ty_chain(traits, &proj.names)?;
                let _ = proj.traits.set(resolved);
                Ok(())
            }
            TypReprVal::Defined(def_typ) => {
                let mut errors = Vec::new();

                match self.resolve_path(&def_typ.path) {
                    Ok(()) => {
                        // trait はパスとしては解決できるが型ではない。
                        // ここで弾かないと lowering が
                        // 「解決できなかった型」として `Infer` に潰してしまい、
                        // 診断がずっと後ろの段まで流れてしまう。
                        if let Ok(biwac_span::DefIdKind::Trait(def_id)) =
                            crate::lowering::def_id_kind_from_path(&def_typ.path)
                        {
                            errors.push(ResolveError::TypeNotFoundTraitFound {
                                path: Box::new(def_typ.path.clone()),
                                def_id,
                            });
                        }
                    }
                    Err(e) => errors.push(e),
                }

                if let Some(genargs) = &def_typ.genargs {
                    for typ in genargs {
                        self.resolve_typ(typ).handle(&mut errors);
                    }
                }

                if errors.is_empty() {
                    Ok(())
                } else {
                    Err(errors)
                }
            }
            TypReprVal::Fn(fn_typ) => {
                let mut errors = Vec::new();
                for typ in fn_typ.args.iter().chain(fn_typ.rty.as_deref()) {
                    self.resolve_typ(typ).handle(&mut errors);
                }
                if errors.is_empty() {
                    Ok(())
                } else {
                    Err(errors)
                }
            }
            TypReprVal::SelfTyp => match self.opt_self_ty() {
                Some(_) => Ok(()),
                None => Err(vec![ResolveError::UnexpectedSelfType {
                    span: typ.span.clone(),
                }]),
            },
            // `dyn Trait[A]`。パスは trait でなければならない (`resolve_trait_typ` と同じ)。
            TypReprVal::Dyn(dyn_typ) => {
                let mut errors = Vec::new();
                match self.resolve_path(&dyn_typ.path) {
                    Ok(()) => match crate::lowering::def_id_kind_from_path(&dyn_typ.path) {
                        Ok(biwac_span::DefIdKind::Trait(trait_def_id)) => {
                            if let Some((assoc_tys, arity)) = self.trait_shape(trait_def_id) {
                                // 関連型の型をまだ書けない (`dyn Iterator[Item = Int]` は別の issue)。
                                if assoc_tys > 0 {
                                    errors.push(ResolveError::DynTraitWithAssocTy {
                                        span: typ.span.clone(),
                                        trait_def_id,
                                    });
                                }
                                let given = dyn_typ.genargs.as_ref().map_or(0, Vec::len);
                                if given != arity {
                                    errors.push(ResolveError::DynTraitGenArgCount {
                                        span: typ.span.clone(),
                                        trait_def_id,
                                        expected: arity,
                                        found: given,
                                    });
                                }
                            }
                        }
                        Ok(_) => errors.push(ResolveError::TraitExpected {
                            path: Box::new(dyn_typ.path.clone()),
                        }),
                        Err(e) => errors.push(e),
                    },
                    Err(e) => errors.push(e),
                }
                for typ in dyn_typ.genargs.iter().flatten() {
                    self.resolve_typ(typ).handle(&mut errors);
                }
                if errors.is_empty() {
                    Ok(())
                } else {
                    Err(errors)
                }
            }
        }
    }

    /// trait の (関連型の数, ジェネリック引数の数)。`dyn Trait` の検査に使う。
    ///
    /// 実体を持つのは [`module_level::ModuleResolveCtx`] だけで、内側の文脈はそこへ委譲する。
    /// 分からなければ `None` (検査を飛ばす)。
    fn trait_shape(&self, _trait_def_id: TraitDefId) -> Option<(usize, usize)> {
        None
    }

    /// `impl Foo: Bar[Int]` の `Bar[Int]` を解決する。
    ///
    /// [`Self::resolve_typ`] と違い、trait であることを期待する位置なので
    /// 「trait は型ではない」の検査を行わない。
    /// ジェネリック引数の側は普通の型なので、そちらは `resolve_typ` に回す。
    fn resolve_trait_typ(&self, typ: &TypRepr) -> Result<(), Vec<ResolveError>> {
        let TypReprVal::Defined(def_typ) = &typ.val else {
            return Err(vec![ResolveError::TraitExpected {
                path: Box::new(Path::new(None, vec![])),
            }]);
        };

        let mut errors = Vec::new();
        self.resolve_path(&def_typ.path).handle(&mut errors);

        if let Some(genargs) = &def_typ.genargs {
            for typ in genargs {
                self.resolve_typ(typ).handle(&mut errors);
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    /// ジェネリック引数の宣言に付いた制限を解決する。
    ///
    /// 制限は trait でなければならないので `resolve_trait_typ` に回す
    /// (`resolve_typ` は「trait は型ではない」で弾いてしまう)。
    fn resolve_genarg_bounds<I>(
        &self,
        decl: &Option<GenArgsDecl<I>>,
    ) -> Result<(), Vec<ResolveError>> {
        let Some(decl) = decl else {
            return Ok(());
        };

        let mut errors = Vec::new();
        for item in &decl.genargs {
            for bound in &item.bounds {
                self.resolve_trait_typ(bound).handle(&mut errors);
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    /// ジェネリック引数に付いた制限から関連アイテムを引く (`T::guee`)。
    ///
    /// 実体を持つのは [`module_level::ModuleResolveCtx`] だけで、
    /// 内側の文脈はそこへ委譲する。
    fn lookup_trait_assoc(
        &self,
        _bounds: &[TraitDefId],
        segment: &PathSegment,
    ) -> Result<TraitAssocDefId, ResolveError> {
        Err(ResolveError::TraitAssocNotFound {
            segment: segment.clone(),
        })
    }

    fn opt_self_ty(&self) -> Option<TyKind> {
        None
    }

    /// 型のパスの先頭がジェネリック引数で、後ろに関連型の名前が続く (`T::Item`) なら、
    /// その先頭の解決と、先頭に付いた制限の trait。
    ///
    /// ジェネリック引数を持つ文脈 (関数・impl) が実装する。
    fn proj_head(&self, _path: &Path) -> Option<(biwac_span::DefIdKind, Vec<TraitDefId>)> {
        None
    }

    /// `Self::Name` の `Name` を探す trait。trait の宣言の中ならその trait、trait impl の中ならその trait。
    fn self_proj_traits(&self) -> Option<Vec<TraitDefId>> {
        None
    }

    /// `traits` のどれかが宣言している関連型 `name` を引く。
    /// 見つかれば (宣言している trait, 宣言順の位置, その関連型の制限の trait)。
    ///
    /// 実体を持つのは [`module_level::ModuleResolveCtx`] だけで、内側の文脈はそこへ委譲する。
    fn lookup_assoc_ty(
        &self,
        _traits: &[TraitDefId],
        name: &biwac_ast::Ident,
    ) -> Result<(TraitDefId, u32, Vec<TraitDefId>), ResolveError> {
        Err(ResolveError::AssocTyNotFound { name: name.clone() })
    }

    /// 射影の名前の連なり (`Iter::Item`) を、先頭の trait の集まりから順に引く。
    /// 2 つめ以降の名前は、1 つ前の関連型の制限から引く (`type Iter: Iterator` なら `Iterator` から)。
    fn resolve_assoc_ty_chain(
        &self,
        mut traits: Vec<TraitDefId>,
        names: &[biwac_ast::Ident],
    ) -> Result<Vec<(TraitDefId, u32)>, Vec<ResolveError>> {
        let mut out = Vec::with_capacity(names.len());
        for name in names {
            let (trait_def_id, index, bounds) =
                self.lookup_assoc_ty(&traits, name).map_err(|e| vec![e])?;
            out.push((trait_def_id, index));
            traits = bounds;
        }
        Ok(out)
    }
}

/// 制限の並び (`Iterator && Eq`) のうち、trait に解決できたものの id。
pub(crate) fn resolved_trait_ids(bounds: &[TypRepr]) -> Vec<TraitDefId> {
    bounds
        .iter()
        .filter_map(|b| {
            let TypReprVal::Defined(def_typ) = &b.val else {
                return None;
            };
            let last = def_typ.path.segments.last()?;
            match last.resolved_id.get()? {
                biwac_ast::PathSegmentResolution::Ok(biwac_span::DefIdKind::Trait(id)) => Some(*id),
                _ => None,
            }
        })
        .collect()
}

/// ジェネリック引数の宣言に書かれた制限のうち、trait に解決できたものの id。
///
/// 解決に失敗したものは既にエラーになっているので、ここでは落とす。
pub(crate) fn resolved_bound_traits<I>(
    item: &biwac_ast::symbols::globals::GenArgDeclItem<I>,
) -> Vec<TraitDefId> {
    item.bounds
        .iter()
        .filter_map(|b| {
            let TypReprVal::Defined(def_typ) = &b.val else {
                return None;
            };
            match crate::lowering::def_id_kind_from_path(&def_typ.path) {
                Ok(biwac_span::DefIdKind::Trait(def_id)) => Some(def_id),
                _ => None,
            }
        })
        .collect()
}

pub(crate) trait LocalResolveCtx: ResolveCtx {
    fn declare_variable(&mut self, ident: &biwac_ast::Ident) -> Result<VarId, ResolveError>;
    /// 名前を持たない隠れた変数の番号を振る (`#select` の選んだ番号など)。名前では引けない。
    fn declare_hidden_variable(&mut self) -> VarId;
    fn inner_scope<F: FnOnce(&mut Self) -> Result<(), Vec<ResolveError>>>(
        &mut self,
        f: F,
    ) -> Result<(), Vec<ResolveError>>;
    fn resolve_self_var(&self, span: &Span) -> Result<VarId, ResolveError>;
    /// 無名関数の本体を解決する。中から外側の局所変数を参照するとエラーになる。
    fn lambda_scope<F: FnOnce(&mut Self) -> Result<(), Vec<ResolveError>>>(
        &mut self,
        f: F,
    ) -> Result<(), Vec<ResolveError>>;
}
