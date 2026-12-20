use std::collections::HashMap;

use biwac_base::{IdentInterner, InternedIdent, ModId};
use biwac_hir::TyTraitImpl;
use biwac_package_loader::{LoadedModule, Pkg};
use biwac_span::{TraitAssocDefId, TraitDefId, TyDefId};

use crate::resolving::context::{module_level::TraitAssocTys, trait_def_level::TraitDefResolveCtx};

use crate::{
    ModuleNameTree, NameTree, ResolveError, ResolveErrorHandler, TyNameTree,
    resolving::{
        context::{LocalResolveCtx, ResolveCtx, module_level::ModuleResolveCtx},
        def_collector::{DefCollector, collect_mod_trees, collect_ty_trees},
    },
};

mod context;
pub(crate) mod def_collector;
pub(crate) mod host_export_collector;
pub(crate) mod import_table;
pub(crate) mod lang_item_collector;
mod symbols;

trait NameResolve<C: ResolveCtx> {
    fn resolve(&self, ctx: &C, def_collector: &mut DefCollector) -> Result<(), Vec<ResolveError>>;
}

trait LocalNameResolve<C: LocalResolveCtx> {
    fn resolve(&self, ctx: &mut C) -> Result<(), Vec<ResolveError>>;
}

/// 自パッケージの名前解決を行い、モジュールごとの trait スコープを返す。
///
/// スコープは HIR に持ち越す。
/// 型推論のメソッド解決が import 規則を判断するのに要るためである。
pub(crate) fn resolve_in_self_package(
    pkg: &Pkg,
    name_tree: &NameTree,
    def_collector: &mut DefCollector,
    interner: &IdentInterner,
) -> Result<HashMap<ModId, Vec<TraitDefId>>, Vec<ResolveError>> {
    let root_module_tree = &name_tree
        .packages
        .get(&name_tree.self_pkg_name)
        .unwrap()
        .root_module_tree;

    // Build TyDefId -> &TyNameTree and ModId -> &ModuleNameTree indexes.
    let mut ty_index: HashMap<TyDefId, &TyNameTree> = HashMap::new();
    collect_ty_trees(root_module_tree, &mut ty_index);
    let mut mod_index: HashMap<ModId, &ModuleNameTree> = HashMap::new();
    collect_mod_trees(root_module_tree, &mut mod_index);

    // 表はここで完成している。
    // `def_collector` は下で可変借用するので、複製を取って持ち回る。
    let trait_impls = def_collector.impl_collector.trait_impls.clone();
    let trait_items = def_collector.trait_items.clone();
    let mut trait_scopes: HashMap<ModId, Vec<TraitDefId>> = HashMap::new();

    // 関連型の制限 (`type Iter: Iterator`) を先に全モジュールで解決し、関連型の表を作る。
    // 射影の入れ子 (`T::Iter::Item`) の外側の名前は内側の関連型の制限から引くので、
    // どの関数のシグニチャを解決するよりも前に、すべての trait の関連型の制限が要る。
    let mut errors = Vec::new();
    resolve_trait_assoc_ty_bounds(
        name_tree,
        name_tree.self_pkg_name,
        root_module_tree,
        &pkg.root_module,
        def_collector,
        &ty_index,
        &mod_index,
        interner,
        &mut errors,
    );
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut trait_assoc_tys = HashMap::new();
    collect_trait_assoc_tys(&pkg.root_module, &mut trait_assoc_tys);

    resolve_in_module(
        name_tree,
        name_tree.self_pkg_name,
        root_module_tree,
        &pkg.root_module,
        def_collector,
        &ty_index,
        &mod_index,
        interner,
        &trait_impls,
        &trait_items,
        &trait_assoc_tys,
        &mut trait_scopes,
    )?;

    Ok(trait_scopes)
}

/// trait の関連型の宣言に書かれた制限を解決する (全モジュール)。
#[allow(clippy::too_many_arguments)]
fn resolve_trait_assoc_ty_bounds(
    name_tree: &NameTree,
    pkg_name: InternedIdent,
    module_tree: &ModuleNameTree,
    module: &LoadedModule,
    def_collector: &mut DefCollector,
    ty_index: &HashMap<TyDefId, &TyNameTree>,
    mod_index: &HashMap<ModId, &ModuleNameTree>,
    interner: &IdentInterner,
    errors: &mut Vec<ResolveError>,
) {
    // 文脈が作れない (import の誤りなど) モジュールは、本番のパスが同じ誤りを報告する。
    if let Ok(ctx) = ModuleResolveCtx::new(
        name_tree,
        pkg_name,
        module_tree,
        &module.ast,
        ty_index,
        mod_index,
        interner,
    ) {
        for g in &module.ast.globals {
            let biwac_ast::Globals::TraitDef(trait_def) = g else {
                continue;
            };
            if trait_def.assoc_tys.is_empty() {
                continue;
            }
            let Ok(tctx) = TraitDefResolveCtx::new(&ctx, trait_def, def_collector) else {
                continue;
            };
            for a in &trait_def.assoc_tys {
                for bound in &a.bounds {
                    tctx.resolve_trait_typ(bound).handle(errors);
                }
            }
        }
    }

    for (module_name, child) in module.children_ordered() {
        if let Some(crate::ModuleNameTreeItem::Mod(child_tree)) =
            module_tree.children.get(module_name)
        {
            resolve_trait_assoc_ty_bounds(
                name_tree,
                pkg_name,
                child_tree,
                child,
                def_collector,
                ty_index,
                mod_index,
                interner,
                errors,
            );
        }
    }
}

/// 自パッケージの trait の関連型の表を作る。制限は解決済みであること。
fn collect_trait_assoc_tys(module: &LoadedModule, out: &mut HashMap<TraitDefId, TraitAssocTys>) {
    for g in &module.ast.globals {
        let biwac_ast::Globals::TraitDef(trait_def) = g else {
            continue;
        };
        let Some(def_id) = trait_def.def_id.get() else {
            continue;
        };
        let decls = trait_def
            .assoc_tys
            .iter()
            .map(|a| {
                (
                    a.id.id,
                    crate::resolving::context::resolved_trait_ids(&a.bounds),
                )
            })
            .collect();
        out.insert(
            *def_id,
            TraitAssocTys {
                genarg_count: trait_def.genargs.as_ref().map_or(0, |g| g.genargs.len()),
                decls,
            },
        );
    }
    for (_, child) in module.children_ordered() {
        collect_trait_assoc_tys(child, out);
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_in_module(
    name_tree: &NameTree,
    pkg_name: InternedIdent,
    module_tree: &ModuleNameTree,
    module: &LoadedModule,
    def_collector: &mut DefCollector,
    ty_index: &HashMap<TyDefId, &TyNameTree>,
    mod_index: &HashMap<ModId, &ModuleNameTree>,
    interner: &IdentInterner,
    trait_impls: &HashMap<TyDefId, Vec<TyTraitImpl>>,
    trait_items: &HashMap<TraitDefId, Vec<(InternedIdent, TraitAssocDefId)>>,
    trait_assoc_tys: &HashMap<TraitDefId, TraitAssocTys>,
    trait_scopes: &mut HashMap<ModId, Vec<TraitDefId>>,
) -> Result<(), Vec<ResolveError>> {
    let ctx = ModuleResolveCtx::new(
        name_tree,
        pkg_name,
        module_tree,
        &module.ast,
        ty_index,
        mod_index,
        interner,
    )?
    .with_trait_impls(trait_impls, trait_items)
    .with_trait_assoc_tys(trait_assoc_tys);

    let mut errors = Vec::new();

    // trait のフォールバックより先に、このモジュールのスコープを決める。
    trait_scopes.insert(module.mod_id, ctx.prepare_trait_scope(&mut errors));

    for g in &module.ast.globals {
        if let Some(Err(errs)) = match g {
            biwac_ast::Globals::FnDef(fn_def) => Some(fn_def.resolve(&ctx, def_collector)),
            biwac_ast::Globals::NativeFnDef(fn_def) => Some(fn_def.resolve(&ctx, def_collector)),
            biwac_ast::Globals::VarDecl(_var_decl) => {
                // TODO:
                todo!()
            }
            biwac_ast::Globals::Import(_) | biwac_ast::Globals::Mod(_) => None,
            biwac_ast::Globals::TypeDef(type_def) => match type_def {
                biwac_ast::TypeDef::Struct(struct_def) => {
                    Some(struct_def.resolve(&ctx, def_collector))
                }
                biwac_ast::TypeDef::Enum(enum_def) => Some(enum_def.resolve(&ctx, def_collector)),
                biwac_ast::TypeDef::TypeAlias(alias_def) => {
                    Some(alias_def.resolve(&ctx, def_collector))
                }
                biwac_ast::TypeDef::NativeTypeAlias(alias_def) => {
                    Some(alias_def.resolve(&ctx, def_collector))
                }
            },
            biwac_ast::Globals::TraitDef(trait_def) => Some(trait_def.resolve(&ctx, def_collector)),
            biwac_ast::Globals::NativeCode(_) => None,
            biwac_ast::Globals::NovelScene(scene_def) => {
                Some(scene_def.resolve(&ctx, def_collector))
            }
            biwac_ast::Globals::ImplBlock(impl_block) => {
                Some(impl_block.resolve(&ctx, def_collector))
            }
        } {
            errors.extend(errs);
        }
    }

    for (module_name, module) in module.children_ordered() {
        match module_tree.children.get(module_name).unwrap() {
            crate::ModuleNameTreeItem::Mod(module_tree) => {
                resolve_in_module(
                    name_tree,
                    pkg_name,
                    module_tree,
                    module,
                    def_collector,
                    ty_index,
                    mod_index,
                    interner,
                    trait_impls,
                    trait_items,
                    trait_assoc_tys,
                    trait_scopes,
                )
                .handle(&mut errors);
            }
            _ => panic!("compiler bug: module name tree item expected module but another found"),
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}
