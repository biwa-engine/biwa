mod alias_expansion;
mod expressions;
pub(crate) mod globals;
mod novel;
pub(crate) mod patterns;
mod statements;

use std::collections::HashMap;

pub(crate) use expressions::ExprLowerCtx;

use biwac_ast::{Path, PathSegmentResolution, PrimTyp, TypRepr, TypReprVal};
use biwac_base::{InternedIdent, ModId, PackageId, PackageName};
use biwac_hir::{DefinedTy, DefinedTyImpl, Hir, Ty, TyKind, TypeAliasDef, ValDefKind};
use biwac_package_loader::{LoadedModule, Pkg};
use biwac_span::{DefIdKind, GenDefId, LocalGenDefId, TraitDefId, TyDefId, ValDefId};

use crate::{ResolveError, resolving::def_collector::ImplCollector, visibility::ModuleParents};

thread_local! {
    /// lang item `varargs` (`VarArgs[T]`)。[`lower`] の間だけ入っている。
    ///
    /// 型表現を下ろす関数 ([`ty_kind_from_typ_repr`]) は文脈を持たない自由関数で呼び出し元も多いので、
    /// 引数で回さずにここに置く。
    static VARARGS_TY: std::cell::Cell<Option<TyDefId>> = const { std::cell::Cell::new(None) };
    /// 可変長引数を下ろそうとしたが lang item `varargs` が無かった。
    static VARARGS_MISSING: std::cell::Cell<Option<biwac_span::Span>> =
        const { std::cell::Cell::new(None) };
}

/// 可変長引数の要素の型 `T` から、引数の型 `VarArgs[T]` を作る。
///
/// lang item が無ければ (std の無いパッケージ)、型を推論に任せ、[`lower`] がエラーを報告する。
pub(crate) fn varargs_ty(elem: Ty) -> Ty {
    let span = elem.span.clone();
    match VARARGS_TY.with(|c| c.get()) {
        Some(def_id) => Ty::new(
            TyKind::Defined(DefinedTy {
                def_id,
                genargs: vec![elem],
            }),
            span,
        ),
        None => {
            VARARGS_MISSING.with(|c| {
                let prev = c.take();
                c.set(prev.or(Some(span.clone())));
            });
            Ty::new(TyKind::Infer(biwac_hir::InferTy::Unknown), span)
        }
    }
}

/// [`VARARGS_TY`] を `lower` の間だけ設定する。
struct VarArgsTyGuard;

impl VarArgsTyGuard {
    fn set(def_id: Option<TyDefId>) -> Self {
        VARARGS_TY.with(|c| c.set(def_id));
        VARARGS_MISSING.with(|c| c.set(None));
        Self
    }
}

impl Drop for VarArgsTyGuard {
    fn drop(&mut self) {
        VARARGS_TY.with(|c| c.set(None));
        VARARGS_MISSING.with(|c| c.set(None));
    }
}

pub(crate) fn lower(
    pkg_name: PackageName,
    pkg: &Pkg,
    pkg_names: HashMap<PackageId, InternedIdent>,
    impl_collector: &ImplCollector,
    trait_scopes: HashMap<ModId, Vec<TraitDefId>>,
    ext_pkgs: &[biwac_dependency_metadata::ExternalPackage],
    interner: &mut biwac_base::IdentInterner,
    lang_items: &biwac_lang_item::LangItemTable,
) -> Result<Hir, Vec<ResolveError>> {
    let mut errors = Vec::new();
    let _varargs = VarArgsTyGuard::set(
        lang_items
            .get(&biwac_lang_item::LangItem::VarArgs)
            .map(TyDefId::new),
    );

    // 宣言の可視性を見える範囲に直すのに使う。
    let parents = ModuleParents::of(pkg);

    // Pass 1: register all type definitions so impl blocks can reference them.
    let mut ty_list = Vec::new();
    let mut alias_list = Vec::new();
    let mut trait_list = Vec::new();
    lower_module_types(
        &pkg.root_module,
        &mut ty_list,
        &mut alias_list,
        &mut trait_list,
        &parents,
        &mut errors,
    );
    let mut tys: HashMap<TyDefId, DefinedTyImpl> = ty_list.into_iter().collect();
    let ty_aliases: HashMap<TyDefId, TypeAliasDef> = alias_list.into_iter().collect();
    let traits: HashMap<TraitDefId, biwac_hir::TraitDef> = trait_list.into_iter().collect();

    // Pass 2: lower impl blocks
    lower_impl_blocks(
        &mut tys,
        &pkg.root_module,
        impl_collector,
        &ty_aliases,
        &parents,
        &mut errors,
    );

    // Pass 2.5: trait impl が宣言と一致しているかを検査する。
    //
    // 検査をここまで遅らせるのは、
    // def collection の段では trait の項目の型がまだ解決されていないからである。
    globals::check_trait_impls(&tys, &traits, ext_pkgs, interner, &mut errors);

    // Pass 3: lower all values (fns, impls, novel scenes, native code).
    let mut chains = Vec::new();
    let vals = lower_module_vals(
        &pkg.root_module,
        lang_items,
        &parents,
        &mut chains,
        &mut errors,
    )
    .into_iter()
    .map(|(def_id, val)| (def_id, val))
    .collect();

    // Pass 4: lower native codes
    let native_codes = lower_native_codes(&pkg.root_module);

    if VARARGS_MISSING.with(|c| c.take()).is_some() {
        errors.push(ResolveError::LangItem(
            biwac_lang_item::LangItemError::MissingDefinition {
                item: biwac_lang_item::LangItem::VarArgs,
            },
        ));
    }

    if !errors.is_empty() {
        return Err(errors);
    }

    let mut hir = Hir::new(
        pkg_name,
        pkg_names,
        tys,
        vals,
        ty_aliases,
        native_codes,
        traits,
        trait_scopes,
        parents.mod_visibilities(pkg),
        parents.to_map(),
    );
    hir.scene_chains = chains.into_iter().collect();

    // Pass 5: 型 alias を右辺で置き換える。
    //
    // 名前解決は alias をその場で canonical な TyDefId に潰さない
    // (潰すと `type MyGame = Game[MyState]` の [MyState] が失われるため)。
    // 代わりにここで、すべての型・値を lower し終えたあとに一括で展開する。
    //
    // 依存パッケージの型エイリアス (`fn_lib::IntFn`) も同じく展開する。
    // `.biwameta` に書かれた右辺は展開済みである。
    let ext_aliases: HashMap<TyDefId, TypeAliasDef> = ext_pkgs
        .iter()
        .flat_map(|p| p.meta.ext_type_aliases(p.pkg_id, interner))
        .collect();
    alias_expansion::expand_aliases(&mut hir, &ext_aliases, &mut errors);

    if errors.is_empty() {
        Ok(hir)
    } else {
        Err(errors)
    }
}

fn lower_module_types(
    module: &LoadedModule,
    tys: &mut Vec<(TyDefId, DefinedTyImpl)>,
    aliases: &mut Vec<(TyDefId, TypeAliasDef)>,
    traits: &mut Vec<(TraitDefId, biwac_hir::TraitDef)>,
    parents: &ModuleParents,
    errors: &mut Vec<ResolveError>,
) {
    for g in &module.ast.globals {
        match g {
            biwac_ast::Globals::TypeDef(type_def) => {
                globals::lower_type_def(type_def, tys, aliases, parents, errors);
            }
            biwac_ast::Globals::TraitDef(trait_def) => {
                traits.push(globals::lower_trait_def(trait_def, parents));
            }
            _ => {}
        }
    }
    for (_, child) in module.children_ordered() {
        lower_module_types(child, tys, aliases, traits, parents, errors);
    }
}

fn lower_impl_blocks(
    tys: &mut HashMap<TyDefId, DefinedTyImpl>,
    module: &LoadedModule,
    impl_collector: &ImplCollector,
    ty_aliases: &HashMap<TyDefId, TypeAliasDef>,
    parents: &ModuleParents,
    errors: &mut Vec<ResolveError>,
) {
    for g in &module.ast.globals {
        if let biwac_ast::Globals::ImplBlock(impl_block) = g {
            globals::lower_impl_block(tys, impl_block, impl_collector, ty_aliases, parents, errors);
        }
    }
    for (_, child) in module.children_ordered() {
        lower_impl_blocks(tys, child, impl_collector, ty_aliases, parents, errors);
    }
}

fn lower_module_vals(
    module: &LoadedModule,
    lang_items: &biwac_lang_item::LangItemTable,
    parents: &ModuleParents,
    chains: &mut Vec<(ValDefId, biwac_hir::SceneChainDef)>,
    errors: &mut Vec<ResolveError>,
) -> Vec<(ValDefId, ValDefKind)> {
    let mut vals = Vec::new();

    for g in &module.ast.globals {
        match g {
            biwac_ast::Globals::FnDef(fn_def) => {
                vals.push(globals::lower_fn_def(fn_def, vec![], parents, errors));
            }
            biwac_ast::Globals::NativeFnDef(fn_def) => {
                vals.push(globals::lower_native_fn_def(
                    fn_def,
                    vec![],
                    parents,
                    errors,
                ));
            }
            biwac_ast::Globals::NovelScene(scene_def) if scene_def.chain.is_some() => {
                if let Some(chain) = novel::lower_scene_chain(scene_def, errors) {
                    chains.push(chain);
                }
            }
            biwac_ast::Globals::NovelScene(scene_def) => {
                vals.push(novel::lower_novel_scene(
                    scene_def, lang_items, parents, errors,
                ));
            }
            // trait の項目は本体を持たないので値にはならない。
            biwac_ast::Globals::TypeDef(_)
            | biwac_ast::Globals::TraitDef(_)
            | biwac_ast::Globals::Import(_)
            | biwac_ast::Globals::Mod(_)
            | biwac_ast::Globals::VarDecl(_)
            | biwac_ast::Globals::ImplBlock(_)
            | biwac_ast::Globals::NativeCode(_) => {}
        }
    }
    for (_, child) in module.children_ordered() {
        vals.extend(lower_module_vals(
            child, lang_items, parents, chains, errors,
        ));
    }

    vals
}

fn lower_native_codes(module: &LoadedModule) -> Vec<biwac_hir::NativeCode> {
    let mut codes = Vec::new();

    for g in &module.ast.globals {
        if let biwac_ast::Globals::NativeCode(native) = g {
            codes.push(globals::lower_native_code(native));
        }
    }
    for (_, child) in module.children_ordered() {
        codes.extend(lower_native_codes(child));
    }

    codes
}

/// Converts a resolved TypRepr to TyKind.
/// `self_typ` is Some only inside impl blocks (for `Self` type references).
///
/// NOTE: `typ` path segments must have been resolved before calling this.
pub(crate) fn ty_kind_from_typ_repr(typ: &TypRepr, self_typ: Option<&TyKind>) -> TyKind {
    match &typ.val {
        TypReprVal::Primitive(p) => match p {
            PrimTyp::Int => TyKind::Int,
            PrimTyp::Uint => TyKind::Uint,
            PrimTyp::Float => TyKind::Float,
            PrimTyp::Bool => TyKind::Bool,
        },
        // `T::Item`、`T::Iter::Item`。先頭 (ジェネリック引数) から内側の射影を順に被せる。
        TypReprVal::Defined(deftyp) if let Some(traits) = deftyp.proj_traits.get() => {
            let head = &deftyp.path.segments[0];
            let base_kind = match head.resolved_id.get() {
                Some(biwac_ast::PathSegmentResolution::Ok(DefIdKind::LocalGen(lgid))) => {
                    TyKind::LocGen(*lgid)
                }
                Some(biwac_ast::PathSegmentResolution::Ok(DefIdKind::Gen(gid))) => {
                    TyKind::Gen(*gid)
                }
                _ => TyKind::Infer(biwac_hir::InferTy::Unknown),
            };
            proj_chain(Ty::new(base_kind, head.span()), traits, &typ.span).kind
        }
        TypReprVal::SelfProj(proj) => {
            let base = self_typ
                .unwrap_or_else(|| panic!("compiler bug: Self::.. outside impl or trait: {typ:?}"))
                .clone();
            match proj.traits.get() {
                Some(traits) => proj_chain(Ty::new(base, typ.span.clone()), traits, &typ.span).kind,
                None => TyKind::Infer(biwac_hir::InferTy::Unknown),
            }
        }
        TypReprVal::Defined(deftyp) => match ty_def_id_kind_from_path(&deftyp.path) {
            Ok(TyDefIdKind::Ty(def_id)) => TyKind::Defined(DefinedTy {
                def_id,
                genargs: deftyp
                    .genargs
                    .iter()
                    .flat_map(|genargs| {
                        genargs
                            .iter()
                            .map(|t| Ty::new(ty_kind_from_typ_repr(t, self_typ), t.span.clone()))
                    })
                    .collect(),
            }),
            Ok(TyDefIdKind::Gen(gid)) => TyKind::Gen(gid),
            Ok(TyDefIdKind::LocalGen(lgid)) => TyKind::LocGen(lgid),
            Err(_) => TyKind::Infer(biwac_hir::InferTy::Unknown),
        },
        TypReprVal::SelfTyp => self_typ
            .unwrap_or_else(|| panic!("compiler bug: SelfTyp outside impl context: {typ:?}"))
            .clone(),
        TypReprVal::Fn(fn_typ) => TyKind::Fn(biwac_hir::FnTy {
            args: fn_typ
                .args
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    let ty = ty_from_typ_repr(t, self_typ);
                    // `fn(Int, String...)` の最後の引数の型は `VarArgs[String]`。
                    if fn_typ.variadic && i + 1 == fn_typ.args.len() {
                        varargs_ty(ty)
                    } else {
                        ty
                    }
                })
                .collect(),
            variadic: fn_typ.variadic,
            rty: Box::new(match &fn_typ.rty {
                Some(rty) => ty_from_typ_repr(rty, self_typ),
                // 戻り値の無い関数型。位置は型表現の末尾に置く。
                None => Ty::new(
                    TyKind::Void,
                    biwac_span::Span::new(typ.span.module(), typ.span.end(), typ.span.end()),
                ),
            }),
            // 型の中に量化子は持てないので、関数型の値は常に単相である。
            genargs: Vec::new(),
        }),
        TypReprVal::Dyn(dyn_typ) => match def_id_kind_from_path(&dyn_typ.path) {
            Ok(DefIdKind::Trait(trait_def_id)) => TyKind::Dyn(biwac_hir::DynTy {
                trait_def_id,
                genargs: dyn_typ
                    .genargs
                    .iter()
                    .flatten()
                    .map(|t| Ty::new(ty_kind_from_typ_repr(t, self_typ), t.span.clone()))
                    .collect(),
            }),
            // 名前解決がエラーにしている。
            _ => TyKind::Infer(biwac_hir::InferTy::Unknown),
        },
    }
}

/// 基の型に、関連型の射影を順に被せる (`T` → `T::Iter` → `T::Iter::Item`)。
fn proj_chain(base: Ty, traits: &[(biwac_span::TraitDefId, u32)], span: &biwac_span::Span) -> Ty {
    traits
        .iter()
        .fold(base, |base, (trait_def_id, assoc_index)| {
            Ty::new(
                TyKind::Proj(Box::new(biwac_hir::ProjTy {
                    base,
                    trait_def_id: *trait_def_id,
                    // 名前解決が制限から trait の引数を写す部分はまだ無い (引数を持つ trait は名前解決が弾く)。
                    trait_genargs: Vec::new(),
                    assoc_index: *assoc_index,
                })),
                span.clone(),
            )
        })
}

pub(crate) fn ty_from_typ_repr(typ: &TypRepr, self_typ: Option<&TyKind>) -> Ty {
    Ty::new(ty_kind_from_typ_repr(typ, self_typ), typ.span.clone())
}

/// Returns the resolved DefIdKind from the final segment of a resolved path.
///
/// NOTE: panics if the path was not resolved — call only after successful name resolution.
pub(crate) fn def_id_kind_from_path(path: &Path) -> Result<DefIdKind, ResolveError> {
    if path.segments.is_empty() {
        match path
            .abs_header
            .as_ref()
            .expect("compiler bug: completely empty Path")
        {
            biwac_ast::AbsolutePathHeader::Package(_) => todo!(),
            // `super::` の後には必ずセグメントがある (パーサが読む)。
            biwac_ast::AbsolutePathHeader::Super { .. } => {
                unreachable!("compiler bug: `super::` without segments")
            }
            biwac_ast::AbsolutePathHeader::SelfTyp(self_typ) => {
                return Ok(DefIdKind::Ty(
                    *self_typ
                        .resolved_id
                        .get()
                        .expect("compiler bug: path was not resolved before lowering"),
                ));
            }
        }
    }

    for (i, segment) in path.segments.iter().enumerate() {
        match segment.resolved_id.get() {
            Some(PathSegmentResolution::Ok(def_id_kind)) => {
                if i + 1 == path.segments.len() {
                    return Ok(def_id_kind.clone());
                }
                // continue to next segment
            }
            Some(PathSegmentResolution::Err) => {
                return Err(ResolveError::IdentNotFound {
                    ident: segment.ident.clone(),
                });
            }
            None => break,
        }
    }
    panic!("compiler bug: path was not resolved before lowering: {path:?}")
}

pub(crate) enum TyDefIdKind {
    Ty(TyDefId),
    Gen(GenDefId),
    LocalGen(LocalGenDefId),
}

pub(crate) fn ty_def_id_kind_from_path(path: &Path) -> Result<TyDefIdKind, ResolveError> {
    match def_id_kind_from_path(path)? {
        DefIdKind::Ty(id) => Ok(TyDefIdKind::Ty(id)),
        DefIdKind::Gen(id) => Ok(TyDefIdKind::Gen(id)),
        DefIdKind::LocalGen(id) => Ok(TyDefIdKind::LocalGen(id)),
        DefIdKind::Package(pkg_id) => Err(ResolveError::TypeNotFoundPackageFound {
            path: Box::new(path.clone()),
            pkg_id,
        }),
        DefIdKind::Mod(mod_id) => Err(ResolveError::TypeNotFoundModuleFound {
            path: Box::new(path.clone()),
            mod_id,
        }),
        // バリアントは値であって型ではない。
        DefIdKind::Variant(_) => Err(ResolveError::VariantExpected {
            path: Box::new(path.clone()),
        }),
        DefIdKind::Val(def_id) => Err(ResolveError::TypeNotFoundValueFound {
            path: Box::new(path.clone()),
            def_id,
        }),
        // trait は型ではない。型の振る舞いを表すだけである。
        DefIdKind::Trait(def_id) => Err(ResolveError::TypeNotFoundTraitFound {
            path: Box::new(path.clone()),
            def_id,
        }),
        // trait の項目は値である。
        DefIdKind::TraitAssoc(_) => Err(ResolveError::PathResolutionFailed {
            path: Box::new(path.clone()),
        }),
        DefIdKind::Var(var_id) => Err(ResolveError::TypeNotFoundVariableFound {
            path: Box::new(path.clone()),
            var_id,
        }),
    }
}
