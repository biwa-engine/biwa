//! 単相化 (monomorphization)。
//!
//! ジェネリックな MIR から、実際に使われる型で実体化した
//! **プログラム全体** の MIR を作る。
//!
//! # なぜプログラム全体なのか
//!
//! biwa には可視性修飾子が無く、ライブラリ単体では
//! どの型で実体化されるかが決まらない。`std::Option::none[T]` の `T` を知っているのは
//! 呼ぶ側だけである。したがって
//!
//! - ライブラリの `.biwamir` は **ジェネリックなまま** 出荷するしかない
//! - 実体化できるのは根を持つパッケージ、つまり `scene main` を持つ
//!   playable パッケージだけである
//! - `Pair::new[Int, Int]` のような上流のシンボルの実体は、
//!   実際に依存している下流のこの結果に入る
//!
//! # id 空間
//!
//! 自パッケージのシンボルは `SELF`、依存のシンボルは
//! `(本当の PackageId, .biwameta のシンボル索引)` である。
//! `SELF` は 0、依存はハッシュ由来で 2 以上なので衝突しない。
//! 定義を引くときだけ `is_self()` で分岐する。

use std::collections::{HashMap, HashSet};

use biwac_base::{IdentInterner, InternedIdent, PackageId};
use biwac_dependency_metadata::DepMetadata;
use biwac_hir::{DefinedTy, FnTy, Hir, Ty, TyDefKind, TyKind};
use biwac_mir::{
    Body, Callee, Const, GenArgs, InstanceKey, Mir, MirItem, MonoDynTy, MonoInstance, MonoMir,
    MonoTyDef, MonoTyDefKind, MonoVTable, MonoVariant, NativeItem, Operand, Place, PlaceElem,
    Rvalue, StatementKind, StringPool, TerminatorKind, TyInstanceKey,
};
use biwac_span::{LocalGenDefId, TyDefId, ValDefId};

/// 実体が無限に増えるのを止める上限。
///
/// `fn f[T]() { f[Vec[T]]() }` のような再帰は型が毎回変わるので、
/// 見たものを覚えるだけでは止まらない。
const INSTANCE_LIMIT: usize = 10_000;

/// 単相化の入力。
pub struct MonoInput<'a> {
    /// 自パッケージの HIR。自パッケージの型定義を引くのに使う。
    pub hir: &'a Hir,

    /// 自パッケージの MIR。シンボルは `SELF`。
    pub own: &'a Mir,

    /// 依存パッケージの `.biwameta` と `.biwamir`。
    pub deps: &'a [(PackageId, &'a DepMetadata, &'a Mir)],

    /// 根。playable パッケージの `scene main` など。
    pub roots: &'a [ValDefId],

    /// 依存の型定義を復元するのに要る。
    pub interner: &'a mut IdentInterner,
}

#[derive(Debug)]
pub enum MonoError {
    /// 根が 1 つも無い。ライブラリパッケージを単相化しようとした。
    NoRoots,
    /// 呼び先の本体が見つからない。依存の `.biwamir` が古いか欠けている。
    MissingBody { def_id: ValDefId },
    /// 型定義が見つからない。
    MissingTyDef { def_id: TyDefId },
    /// 呼び出し位置でジェネリック引数が決まらなかった。
    UnresolvedGenericArg {
        caller: ValDefId,
        callee: ValDefId,
        param: LocalGenDefId,
    },
    /// trait 越しの呼び出しの実装が見つからない。
    ///
    /// 制限の検査は型推論が通しているので、ここに来るのは
    /// impl の収集か単相化の側の取りこぼしである。
    UnresolvedTraitCall { caller: ValDefId },
    /// 実体が増えすぎた。
    TooManyInstances { limit: usize },
}

impl std::fmt::Display for MonoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoRoots => write!(
                f,
                "nothing to monomorphize: this package has no entry point \
                 (only a playable package can be monomorphized)"
            ),
            Self::MissingBody { def_id } => write!(
                f,
                "the body of val#{} is missing (a dependency's .biwamir may be stale)",
                def_id.value()
            ),
            Self::MissingTyDef { def_id } => {
                write!(f, "the definition of ty#{} is missing", def_id.value())
            }
            Self::UnresolvedGenericArg {
                caller,
                callee,
                param,
            } => write!(
                f,
                "val#{}: the generic argument T{} of val#{} was not determined at the call site",
                caller.value(),
                param.value(),
                callee.value()
            ),
            Self::UnresolvedTraitCall { caller } => write!(
                f,
                "val#{}: could not find the implementation for a trait call",
                caller.value()
            ),
            Self::TooManyInstances { limit } => write!(
                f,
                "more than {limit} instances were produced; \
                 a generic function probably instantiates itself with a growing type"
            ),
        }
    }
}

pub fn monomorphize(input: MonoInput) -> Result<MonoMir, Vec<MonoError>> {
    if input.roots.is_empty() {
        return Err(vec![MonoError::NoRoots]);
    }
    Collector::new(input).run()
}

struct Collector<'a> {
    hir: &'a Hir,
    own: &'a Mir,
    deps: &'a [(PackageId, &'a DepMetadata, &'a Mir)],
    interner: &'a mut IdentInterner,

    strings: StringPool,
    /// パッケージごとの「元の文字列索引 → 統合後の索引」。
    string_remap: HashMap<(PackageId, u32), biwac_mir::StrId>,

    instances: Vec<MonoInstance>,
    seen_instances: HashSet<InstanceKey>,
    fn_worklist: Vec<InstanceKey>,

    types: Vec<MonoTyDef>,
    seen_types: HashSet<TyInstanceKey>,
    ty_worklist: Vec<TyInstanceKey>,

    /// trait object の型と vtable (`docs/trait-object.md`)。
    dyn_tys: Vec<MonoDynTy>,
    vtables: Vec<MonoVTable>,
    /// trait の定義のキャッシュ (依存のものは `.biwameta` から作るので高い)。
    trait_defs: HashMap<biwac_span::TraitDefId, Option<biwac_hir::TraitDef>>,

    errors: Vec<MonoError>,
}

impl<'a> Collector<'a> {
    fn new(input: MonoInput<'a>) -> Self {
        Self {
            hir: input.hir,
            own: input.own,
            deps: input.deps,
            interner: input.interner,
            strings: StringPool::default(),
            string_remap: HashMap::new(),
            instances: Vec::new(),
            seen_instances: HashSet::new(),
            fn_worklist: input
                .roots
                .iter()
                .map(|def_id| InstanceKey::new(*def_id, Vec::new()))
                .collect(),
            types: Vec::new(),
            seen_types: HashSet::new(),
            ty_worklist: Vec::new(),
            dyn_tys: Vec::new(),
            vtables: Vec::new(),
            trait_defs: HashMap::new(),
            errors: Vec::new(),
        }
    }

    fn run(mut self) -> Result<MonoMir, Vec<MonoError>> {
        // 根は必ず先頭に並ぶようにしたいので、逆順に積んで pop する。
        self.fn_worklist.reverse();
        let entry_key = self.fn_worklist.last().cloned();

        while let Some(key) = self.fn_worklist.pop() {
            if !self.seen_instances.insert(key.clone()) {
                continue;
            }
            if self.instances.len() >= INSTANCE_LIMIT {
                self.errors.push(MonoError::TooManyInstances {
                    limit: INSTANCE_LIMIT,
                });
                break;
            }
            self.instantiate(key);
        }

        // 関数から現れた型を閉じるまで辿る。
        while let Some(key) = self.ty_worklist.pop() {
            self.instantiate_ty(key);
        }

        if !self.errors.is_empty() {
            return Err(self.errors);
        }

        let entry = entry_key.and_then(|k| self.instances.iter().position(|i| i.key == k));

        // 実体を提供したパッケージの前置コードだけを集める。
        //
        // 使われないパッケージの import まで並べると、
        // ホストが用意していない関数を要求してインスタンス化に失敗する。
        let mut contributing: Vec<PackageId> = self
            .instances
            .iter()
            .map(|i| i.key.def_id.pkg())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        contributing.sort_by_key(|p| {
            // 自パッケージ (SELF = 0) を最後に置く。
            // 依存が宣言したものを先に並べるほうが読みやすい。
            if p.is_self() { u32::MAX } else { p.value() }
        });

        let mut module_natives = Vec::new();
        for pkg in contributing {
            let natives = if pkg.is_self() {
                &self.own.module_natives
            } else {
                match self.dep_of(pkg) {
                    Some((_, mir)) => &mir.module_natives,
                    None => continue,
                }
            };
            module_natives.extend(natives.iter().cloned());
        }

        Ok(MonoMir {
            instances: self.instances,
            types: self.types,
            strings: self.strings,
            entry,
            module_natives,
            dyn_tys: self.dyn_tys,
            vtables: self.vtables,
        })
    }

    // ---- 定義の引き方 ----
    //
    // 自パッケージは HIR と自分の MIR、依存は `.biwameta` と decode した MIR。

    fn dep_of(&self, pkg: PackageId) -> Option<(&'a DepMetadata, &'a Mir)> {
        self.deps
            .iter()
            .find(|(id, _, _)| *id == pkg)
            .map(|(_, meta, mir)| (*meta, *mir))
    }

    fn item_of(&self, def_id: ValDefId) -> Option<&'a MirItem> {
        if def_id.pkg().is_self() {
            self.own.items.get(&def_id)
        } else {
            self.dep_of(def_id.pkg())
                .and_then(|(_, mir)| mir.items.get(&def_id))
        }
    }

    fn ty_def_of(&mut self, def_id: TyDefId) -> Option<TyDefKind> {
        if def_id.pkg().is_self() {
            return self.hir.tys.get(&def_id).and_then(|t| t.ty_content.clone());
        }
        let (meta, _) = self.dep_of(def_id.pkg())?;
        meta.get_ext_ty_impl(def_id.local_idx(), def_id.pkg(), self.interner)
            .and_then(|t| t.ty_content)
    }

    fn owning_package(&self, def_id: ValDefId) -> PackageId {
        def_id.pkg()
    }

    // ---- 文字列 ----

    fn remap_string(&mut self, owner: PackageId, id: biwac_mir::StrId) -> biwac_mir::StrId {
        if let Some(new) = self.string_remap.get(&(owner, id.value())) {
            return *new;
        }
        let text = self.string_of(owner, id).unwrap_or_default();
        let new = self.strings.intern(&text);
        self.string_remap.insert((owner, id.value()), new);
        new
    }

    fn string_of(&self, owner: PackageId, id: biwac_mir::StrId) -> Option<String> {
        let pool = if owner.is_self() {
            &self.own.strings
        } else {
            &self.dep_of(owner)?.1.strings
        };
        pool.get(id).map(|s| s.to_string())
    }

    // ---- 関数の実体化 ----

    fn instantiate(&mut self, key: InstanceKey) {
        let Some(item) = self.item_of(key.def_id) else {
            self.errors
                .push(MonoError::MissingBody { def_id: key.def_id });
            return;
        };

        let owner = self.owning_package(key.def_id);
        let subst: HashMap<LocalGenDefId, Ty> = key.args.iter().cloned().collect();

        let item = match item {
            MirItem::Native(n) => MirItem::Native(self.subst_native(n, &subst, owner)),
            MirItem::Body(b) => MirItem::Body(self.subst_body(b, &subst, owner, key.def_id)),
        };

        self.instances.push(MonoInstance { key, item });
    }

    fn subst_native(
        &mut self,
        n: &NativeItem,
        subst: &HashMap<LocalGenDefId, Ty>,
        _owner: PackageId,
    ) -> NativeItem {
        NativeItem {
            def_id: n.def_id,
            self_ty: n.self_ty.as_ref().map(|t| self.subst_ty(t, subst)),
            args: n.args.iter().map(|t| self.subst_ty(t, subst)).collect(),
            rty: self.subst_ty(&n.rty, subst),
            // 実体化したので、この本体にジェネリック引数はもう無い。
            genargs: Vec::new(),
            native_body: n.native_body.clone(),
            native_span: n.native_span.clone(),
            span: n.span.clone(),
        }
    }

    fn subst_body(
        &mut self,
        body: &Body,
        subst: &HashMap<LocalGenDefId, Ty>,
        owner: PackageId,
        caller: ValDefId,
    ) -> Body {
        let locals = body
            .locals
            .iter()
            .map(|l| biwac_mir::LocalDecl {
                ty: self.subst_ty(&l.ty, subst),
                span: l.span.clone(),
            })
            .collect();

        let blocks = body
            .blocks
            .iter()
            .map(|block| {
                let stmts = block
                    .stmts
                    .iter()
                    .map(|stmt| {
                        let StatementKind::Assign(place, rvalue) = &stmt.kind;
                        let place = self.subst_place(place, subst);
                        let rvalue = self.subst_rvalue(rvalue, subst, owner);
                        StatementKind::Assign(place, rvalue).with_span(stmt.span.clone())
                    })
                    .collect();

                let term = self
                    .subst_terminator(&block.term.kind, subst, owner, caller)
                    .with_span(block.term.span.clone());

                biwac_mir::BasicBlockData { stmts, term }
            })
            .collect();

        Body {
            def_id: body.def_id,
            arg_count: body.arg_count,
            locals,
            blocks,
            // 実体化したので多相ではなくなる。
            genargs: Vec::new(),
            span: body.span.clone(),
        }
    }

    fn subst_terminator(
        &mut self,
        term: &TerminatorKind,
        subst: &HashMap<LocalGenDefId, Ty>,
        owner: PackageId,
        caller: ValDefId,
    ) -> TerminatorKind {
        match term {
            TerminatorKind::Goto { target } => TerminatorKind::Goto { target: *target },
            TerminatorKind::Return => TerminatorKind::Return,
            TerminatorKind::Unreachable => TerminatorKind::Unreachable,
            TerminatorKind::SwitchInt { discr, targets } => TerminatorKind::SwitchInt {
                discr: self.subst_operand(discr, subst, owner),
                targets: targets.clone(),
            },
            TerminatorKind::Call {
                callee,
                args,
                dest,
                target,
            } => {
                let callee = match callee {
                    Callee::Direct { def_id, genargs } => {
                        let genargs = self.subst_genargs(genargs, subst, caller, *def_id);
                        // 呼び先も実体化する。
                        self.fn_worklist
                            .push(InstanceKey::new(*def_id, genargs.clone()));
                        Callee::Direct {
                            def_id: *def_id,
                            genargs,
                        }
                    }
                    // 実装をここで決める。rustc の `Instance::resolve` と同じ手順である。
                    Callee::TraitAssoc {
                        assoc,
                        self_ty,
                        genargs,
                        trait_genargs,
                    } => {
                        let concrete = self.subst_ty(self_ty, subst);
                        let item_genargs = self.subst_genargs_raw(genargs, subst);
                        let trait_genargs: Vec<Ty> = trait_genargs
                            .iter()
                            .map(|t| self.subst_ty(t, subst))
                            .collect();

                        // 受け手が trait object なら、実装は実行時に vtable から引く。
                        if let TyKind::Dyn(_) = &concrete.kind {
                            return TerminatorKind::Call {
                                callee: match self.vtable_slot(*assoc) {
                                    Some(slot) => Callee::Virtual {
                                        dyn_ty: concrete,
                                        slot,
                                    },
                                    None => {
                                        self.errors.push(MonoError::UnresolvedTraitCall { caller });
                                        Callee::TraitAssoc {
                                            assoc: *assoc,
                                            self_ty: concrete,
                                            genargs: item_genargs,
                                            trait_genargs,
                                        }
                                    }
                                },
                                args: args
                                    .iter()
                                    .map(|a| self.subst_operand(a, subst, owner))
                                    .collect(),
                                dest: self.subst_place(dest, subst),
                                target: *target,
                            };
                        }

                        match self.resolve_trait_assoc(
                            *assoc,
                            &concrete,
                            &trait_genargs,
                            &item_genargs,
                        ) {
                            Some((def_id, genargs)) => {
                                self.fn_worklist
                                    .push(InstanceKey::new(def_id, genargs.clone()));
                                Callee::Direct { def_id, genargs }
                            }
                            None => {
                                // ここで止まるので、そのまま残しておいてよい。
                                self.errors.push(MonoError::UnresolvedTraitCall { caller });
                                Callee::TraitAssoc {
                                    assoc: *assoc,
                                    self_ty: concrete,
                                    genargs: item_genargs,
                                    trait_genargs,
                                }
                            }
                        }
                    }
                    // 呼び先の実体は、関数への参照 (`Const::FnDef`) を作った所で
                    // 作られている (`subst_operand`)。
                    Callee::Indirect(op) => Callee::Indirect(self.subst_operand(op, subst, owner)),
                    Callee::Virtual { dyn_ty, slot } => Callee::Virtual {
                        dyn_ty: self.subst_ty(dyn_ty, subst),
                        slot: *slot,
                    },
                };
                TerminatorKind::Call {
                    callee,
                    args: args
                        .iter()
                        .map(|a| self.subst_operand(a, subst, owner))
                        .collect(),
                    dest: self.subst_place(dest, subst),
                    target: *target,
                }
            }
        }
    }

    /// 呼び出し位置のジェネリック引数を、具体性を検査せずに置き換える。
    ///
    /// trait 越しの呼び出しでは、実装が決まってから鍵を付け替えるので、
    /// この段階では検査しない。
    fn subst_genargs_raw(
        &mut self,
        genargs: &GenArgs,
        subst: &HashMap<LocalGenDefId, Ty>,
    ) -> GenArgs {
        genargs
            .iter()
            .map(|(g, ty)| (*g, self.subst_ty(ty, subst)))
            .collect()
    }

    /// trait 越しの呼び出しの実装を決める。
    ///
    /// rustc の `Instance::resolve` と同じ手順である。
    ///
    /// 1. 具体になった self 型に対する trait impl を探す
    /// 2. impl の対象型 (`Vec[T]`) を具体の型 (`Vec[Int]`) と突き合わせて
    ///    impl ブロックのジェネリック引数を決める
    /// 3. impl の trait の型引数 (`Into[A]`) も呼び出しのもの (`trait_genargs`) と突き合わせる。
    ///    同じ trait の impl は trait の型引数違いで複数ありうる (`impl W: Into[A]` と `impl W: Into[B]`)
    /// 4. trait が宣言した項目のジェネリック引数を、実装側の並びに位置で移す
    fn resolve_trait_assoc(
        &mut self,
        assoc: biwac_span::TraitAssocDefId,
        self_ty: &Ty,
        trait_genargs: &[Ty],
        item_genargs: &GenArgs,
    ) -> Option<(ValDefId, GenArgs)> {
        let (trait_def_id, item_name, item_own_genargs) = self.trait_item_of(assoc)?;
        let ty_def_id = self_ty.kind.def_id()?;
        let concrete_genargs: &[Ty] = match &self_ty.kind {
            TyKind::Defined(dt) => &dt.genargs,
            _ => &[],
        };

        for imp in self.trait_impls_of(ty_def_id) {
            if imp.trait_def_id != trait_def_id {
                continue;
            }
            if imp.ty_genargs.len() != concrete_genargs.len() {
                continue;
            }

            // impl ブロックのジェネリック引数を、対象型の突き合わせで決める。
            let mut impl_subst: HashMap<LocalGenDefId, Ty> = HashMap::new();
            if !imp
                .ty_genargs
                .iter()
                .zip(concrete_genargs)
                .all(|(pat, con)| match_ty(pat, con, &mut impl_subst))
            {
                continue;
            }

            // trait の型引数。束縛は対象型と共有する (`impl[T] W[T]: Into[T]`)。
            if imp.trait_genargs.len() != trait_genargs.len()
                || !imp
                    .trait_genargs
                    .iter()
                    .zip(trait_genargs)
                    .all(|(pat, con)| match_ty(pat, con, &mut impl_subst))
            {
                continue;
            }

            let Some(val_def_id) = imp.vals.get(&item_name).copied() else {
                continue;
            };

            // 実装側のジェネリック引数の並び (impl ブロックのぶん ++ 関数自身のぶん)。
            let params: Vec<LocalGenDefId> = match self.item_of(val_def_id)? {
                MirItem::Body(b) => b.genargs.clone(),
                MirItem::Native(n) => n.genargs.clone(),
            };

            // 外部の impl の対象型の型引数は、`.biwameta` の序数 (impl ブロックの中の位置) から
            // `ext_loc_gen_id(0, 序数)` として作られている。項目の関数の combined genargs は impl ブロックのぶんが
            // 先頭に同じ順で並ぶので、序数で項目の関数の型引数へ移す。
            if !val_def_id.pkg().is_self() {
                impl_subst = impl_subst
                    .into_iter()
                    .filter_map(|(g, ty)| {
                        params
                            .get((g.local_idx() & 0x3ff) as usize)
                            .map(|p| (*p, ty))
                    })
                    .collect();
            }

            let mut out: GenArgs = impl_subst.into_iter().collect();

            // 項目自身のジェネリック引数は、宣言順の位置で対応させる。
            // シグニチャの一致検査が同じ形であることを保証している。
            let own = params.len().checked_sub(item_own_genargs.len())?;
            for (i, decl) in item_own_genargs.iter().enumerate() {
                let ty = item_genargs
                    .iter()
                    .find(|(l, _)| l == decl)
                    .map(|(_, t)| t.clone())?;
                out.push((*params.get(own + i)?, ty));
            }

            out.sort_by_key(|(g, _)| g.value());
            return Some((val_def_id, out));
        }

        None
    }

    /// trait の項目から (親 trait, 名前, 項目自身のジェネリック引数) を引く。
    fn trait_item_of(
        &mut self,
        assoc: biwac_span::TraitAssocDefId,
    ) -> Option<(biwac_span::TraitDefId, InternedIdent, Vec<LocalGenDefId>)> {
        if assoc.pkg().is_self() {
            let owner = self.hir.trait_assoc_owners.get(&assoc)?;
            let trait_def = self.hir.traits.get(&owner.trait_def_id)?;
            let item = trait_def.items.get(owner.index as usize)?;
            return Some((
                owner.trait_def_id,
                item.name.id,
                item.signature.genargs.iter().map(|g| g.def_id).collect(),
            ));
        }

        let (meta, _) = self.dep_of(assoc.pkg())?;
        let (trait_sym, index) = meta.trait_assoc_owner(assoc.local_idx())?;
        let trait_def = meta.get_ext_trait_def(trait_sym, assoc.pkg(), self.interner)?;
        let item = trait_def.items.get(index as usize)?;
        Some((
            biwac_span::TraitDefId::new(biwac_span::DefId::new(
                assoc.pkg(),
                biwac_span::PackageLocalDefId::new(trait_sym),
            )),
            item.name.id,
            item.signature.genargs.iter().map(|g| g.def_id).collect(),
        ))
    }

    /// その型に対する trait impl。
    ///
    /// impl は対象の型のパッケージにあるとは限らないので、依存すべてを見る。
    fn trait_impls_of(&mut self, ty: TyDefId) -> Vec<biwac_hir::TyTraitImpl> {
        let mut out: Vec<biwac_hir::TyTraitImpl> = self
            .hir
            .tys
            .get(&ty)
            .map(|d| d.trait_impls.clone())
            .unwrap_or_default();

        for (pkg_id, meta, _) in self.deps {
            out.extend(meta.trait_impls_for(ty, *pkg_id, self.interner));
        }

        out
    }

    /// 呼び出し位置のジェネリック引数を、呼び出し側の置換で具体化する。
    fn subst_genargs(
        &mut self,
        genargs: &GenArgs,
        subst: &HashMap<LocalGenDefId, Ty>,
        caller: ValDefId,
        callee: ValDefId,
    ) -> GenArgs {
        let mut out: GenArgs = genargs
            .iter()
            .map(|(g, ty)| (*g, self.subst_ty(ty, subst)))
            .collect();
        out.sort_by_key(|(g, _)| g.value());

        for (param, ty) in &out {
            if !is_concrete(ty) {
                self.errors.push(MonoError::UnresolvedGenericArg {
                    caller,
                    callee,
                    param: *param,
                });
            }
        }
        out
    }

    fn subst_place(&mut self, place: &Place, subst: &HashMap<LocalGenDefId, Ty>) -> Place {
        Place {
            local: place.local,
            projection: place
                .projection
                .iter()
                .map(|elem| match elem {
                    PlaceElem::Field(name, ty) => PlaceElem::Field(*name, self.subst_ty(ty, subst)),
                    // downcast は型を持たないので置き換えるものがない。
                    PlaceElem::Downcast(index) => PlaceElem::Downcast(*index),
                })
                .collect(),
        }
    }

    fn subst_rvalue(
        &mut self,
        rvalue: &Rvalue,
        subst: &HashMap<LocalGenDefId, Ty>,
        owner: PackageId,
    ) -> Rvalue {
        match rvalue {
            Rvalue::Use(op) => Rvalue::Use(self.subst_operand(op, subst, owner)),
            Rvalue::UnaryOp(op, o) => Rvalue::UnaryOp(*op, self.subst_operand(o, subst, owner)),
            // 変換先は数値の型に限るので、置き換えるジェネリック型を含まない。
            Rvalue::Cast(o, ty) => Rvalue::Cast(self.subst_operand(o, subst, owner), ty.clone()),
            Rvalue::BinaryOp(op, l, r) => Rvalue::BinaryOp(
                *op,
                self.subst_operand(l, subst, owner),
                self.subst_operand(r, subst, owner),
            ),
            Rvalue::Aggregate(kind, members) => Rvalue::Aggregate(
                kind.clone(),
                members
                    .iter()
                    .map(|(name, op)| (*name, self.subst_operand(op, subst, owner)))
                    .collect(),
            ),
            // 射影の中の型は `subst_place` が置き換える。
            Rvalue::Discriminant(place) => Rvalue::Discriminant(self.subst_place(place, subst)),
            Rvalue::DynCoerce(o, src, dyn_ty) => {
                let o = self.subst_operand(o, subst, owner);
                let src = self.subst_ty(src, subst);
                let dyn_ty = self.subst_ty(dyn_ty, subst);
                // `T := dyn Trait` で、元の値が既に trait object になった。
                if let TyKind::Dyn(_) = &src.kind {
                    return Rvalue::Use(o);
                }
                self.register_vtable(&src, &dyn_ty);
                Rvalue::DynCoerce(o, src, dyn_ty)
            }
            // 列の型 `Array[要素]` は代入先の局所変数の型として実体化される。
            Rvalue::Array(elem, ops) => Rvalue::Array(
                self.subst_ty(elem, subst),
                ops.iter()
                    .map(|op| self.subst_operand(op, subst, owner))
                    .collect(),
            ),
        }
    }

    fn subst_operand(
        &mut self,
        op: &Operand,
        subst: &HashMap<LocalGenDefId, Ty>,
        owner: PackageId,
    ) -> Operand {
        match op {
            Operand::Place(p) => Operand::Place(self.subst_place(p, subst)),
            // 文字列はパッケージ相対なので、統合後の索引に付け替える。
            Operand::Const(Const::Str(id)) => {
                Operand::Const(Const::Str(self.remap_string(owner, *id)))
            }
            Operand::Const(Const::FnDef(def_id, genargs)) => {
                let genargs = self.subst_genargs(genargs, subst, *def_id, *def_id);
                self.fn_worklist
                    .push(InstanceKey::new(*def_id, genargs.clone()));
                Operand::Const(Const::FnDef(*def_id, genargs))
            }
            Operand::Const(c) => Operand::Const(c.clone()),
        }
    }

    // ---- 型 ----

    fn subst_ty(&mut self, ty: &Ty, subst: &HashMap<LocalGenDefId, Ty>) -> Ty {
        let kind = match &ty.kind {
            TyKind::LocGen(lgid) => match subst.get(lgid) {
                Some(assigned) => assigned.kind.clone(),
                None => ty.kind.clone(),
            },
            TyKind::Defined(dt) => {
                let genargs: Vec<Ty> = dt.genargs.iter().map(|g| self.subst_ty(g, subst)).collect();
                let key = TyInstanceKey {
                    def_id: dt.def_id,
                    args: genargs.clone(),
                };
                if genargs.iter().all(is_concrete) && self.seen_types.insert(key.clone()) {
                    self.ty_worklist.push(key);
                }
                TyKind::Defined(DefinedTy {
                    def_id: dt.def_id,
                    genargs,
                })
            }
            TyKind::Fn(f) => TyKind::Fn(FnTy {
                args: f.args.iter().map(|a| self.subst_ty(a, subst)).collect(),
                rty: Box::new(self.subst_ty(&f.rty, subst)),
                genargs: f.genargs.clone(),
                variadic: f.variadic,
            }),
            // 基が具体になれば、その型の trait impl の関連型に置き換える。
            TyKind::Proj(p) => {
                let p = biwac_hir::ProjTy {
                    base: self.subst_ty(&p.base, subst),
                    trait_def_id: p.trait_def_id,
                    trait_genargs: p
                        .trait_genargs
                        .iter()
                        .map(|t| self.subst_ty(t, subst))
                        .collect(),
                    assoc_index: p.assoc_index,
                };
                match self.resolve_assoc_ty(&p) {
                    // 置き換えた先にもジェネリック引数は残っていないが、型の実体化を登録するために通す。
                    Some(t) => return self.subst_ty(&t, &HashMap::new()),
                    None => TyKind::Proj(Box::new(p)),
                }
            }
            TyKind::Dyn(d) => {
                let d = biwac_hir::DynTy {
                    trait_def_id: d.trait_def_id,
                    genargs: d.genargs.iter().map(|g| self.subst_ty(g, subst)).collect(),
                };
                let ty = Ty::new(TyKind::Dyn(d), ty.span.clone());
                self.register_dyn_ty(&ty);
                return ty;
            }
            other => other.clone(),
        };
        Ty::new(kind, ty.span.clone())
    }

    // ---- trait object ----

    fn trait_def(&mut self, id: biwac_span::TraitDefId) -> Option<biwac_hir::TraitDef> {
        if let Some(def) = self.trait_defs.get(&id) {
            return def.clone();
        }
        let def = if id.pkg().is_self() {
            self.hir.traits.get(&id).cloned()
        } else {
            self.dep_of(id.pkg()).and_then(|(meta, _)| {
                meta.get_ext_trait_def(id.local_idx(), id.pkg(), self.interner)
            })
        };
        self.trait_defs.insert(id, def.clone());
        def
    }

    /// trait の項目の、vtable での位置 (slot)。vtable に載らない項目なら `None`。
    fn vtable_slot(&mut self, assoc: biwac_span::TraitAssocDefId) -> Option<u32> {
        let (trait_def_id, index) = if assoc.pkg().is_self() {
            let owner = self.hir.trait_assoc_owners.get(&assoc)?;
            (owner.trait_def_id, owner.index)
        } else {
            let (meta, _) = self.dep_of(assoc.pkg())?;
            let (trait_sym, index) = meta.trait_assoc_owner(assoc.local_idx())?;
            (
                biwac_span::TraitDefId::new(biwac_span::DefId::new(
                    assoc.pkg(),
                    biwac_span::PackageLocalDefId::new(trait_sym),
                )),
                index,
            )
        };
        let def = self.trait_def(trait_def_id)?;
        def.vtable_items()
            .iter()
            .position(|i| *i == index as usize)
            .map(|p| p as u32)
    }

    /// 具体の `dyn` の型を登録し、vtable の各項目のシグニチャを作る。
    fn register_dyn_ty(&mut self, ty: &Ty) {
        let TyKind::Dyn(d) = &ty.kind else {
            return;
        };
        if !is_concrete(ty) || self.dyn_tys.iter().any(|t| t.ty == *ty) {
            return;
        }
        // 先に場所を取っておく (シグニチャの中に同じ `dyn` が現れても止まるように)。
        let index = self.dyn_tys.len();
        self.dyn_tys.push(MonoDynTy {
            ty: ty.clone(),
            methods: Vec::new(),
        });
        let Some(def) = self.trait_def(d.trait_def_id) else {
            return;
        };
        let assigns: HashMap<biwac_span::GenDefId, TyKind> = def
            .genargs
            .iter()
            .zip(&d.genargs)
            .map(|(g, t)| (*g, t.kind.clone()))
            .collect();
        let empty = HashMap::new();
        let mut methods = Vec::new();
        for i in def.vtable_items() {
            let sig = &def.items[i].signature;
            let args = sig
                .explicit_args()
                .iter()
                .map(|a| {
                    let t = a.ty.clone().embody_by_gen_ty_id(&assigns);
                    self.subst_ty(&t, &empty)
                })
                .collect();
            let rty = sig.rty.clone().embody_by_gen_ty_id(&assigns);
            let rty = self.subst_ty(&rty, &empty);
            methods.push((args, rty));
        }
        self.dyn_tys[index].methods = methods;
    }

    /// 値の型 `src` を `dyn_ty` にするための vtable を登録し、実装の実体を作らせる。
    fn register_vtable(&mut self, src: &Ty, dyn_ty: &Ty) {
        if self
            .vtables
            .iter()
            .any(|v| v.src == *src && v.dyn_ty == *dyn_ty)
        {
            return;
        }
        let TyKind::Dyn(d) = &dyn_ty.kind else {
            return;
        };
        let Some(def) = self.trait_def(d.trait_def_id) else {
            return;
        };
        let mut methods = Vec::new();
        for i in def.vtable_items() {
            let assoc = def.items[i].def_id;
            match self.resolve_trait_assoc(assoc, src, &d.genargs, &Vec::new()) {
                Some((def_id, genargs)) => {
                    let key = InstanceKey::new(def_id, genargs);
                    self.fn_worklist.push(key.clone());
                    methods.push(key);
                }
                None => {
                    self.errors.push(MonoError::UnresolvedTraitCall {
                        caller: ValDefId::new(assoc.def_id()),
                    });
                    return;
                }
            }
        }
        self.vtables.push(MonoVTable {
            src: src.clone(),
            dyn_ty: dyn_ty.clone(),
            methods,
        });
    }

    /// 関連型の射影を、具体の基の型の trait impl の `type X = ..` から引く。
    ///
    /// impl の対象の型と trait の型引数を突き合わせて impl ブロックのジェネリック引数を束縛し、
    /// 定義の型に当てはめる。外部の impl の定義は対象の型と同じ番号付けで読まれているので、そのまま当てはまる。
    fn resolve_assoc_ty(&mut self, p: &biwac_hir::ProjTy) -> Option<Ty> {
        let ty_def_id = p.base.kind.def_id()?;
        let base_genargs: Vec<Ty> = match &p.base.kind {
            TyKind::Defined(dt) => dt.genargs.clone(),
            _ => Vec::new(),
        };
        for imp in self.trait_impls_of(ty_def_id) {
            if imp.trait_def_id != p.trait_def_id
                || imp.ty_genargs.len() != base_genargs.len()
                || imp.trait_genargs.len() != p.trait_genargs.len()
            {
                continue;
            }
            let mut bound: HashMap<LocalGenDefId, Ty> = HashMap::new();
            let matched = imp
                .ty_genargs
                .iter()
                .zip(&base_genargs)
                .chain(imp.trait_genargs.iter().zip(&p.trait_genargs))
                .all(|(pat, con)| match_ty(pat, con, &mut bound));
            if !matched {
                continue;
            }
            let def = imp.assoc_tys.get(&p.assoc_index)?;
            let kinds: HashMap<LocalGenDefId, TyKind> =
                bound.into_iter().map(|(k, v)| (k, v.kind)).collect();
            return Some(def.clone().embody_by_loc_gen_ty_id(&kinds));
        }
        None
    }

    /// 具体化された型の定義を作る。
    ///
    /// メンバの型に現れる [`TyKind::Gen`] は、型定義のジェネリック引数宣言の
    /// 位置で `key.args` に対応させて置き換える。
    fn instantiate_ty(&mut self, key: TyInstanceKey) {
        let Some(content) = self.ty_def_of(key.def_id) else {
            // プリミティブ型 (`ty_content` が None) はここに来ない。
            // 来たなら定義が引けていない。
            self.errors
                .push(MonoError::MissingTyDef { def_id: key.def_id });
            return;
        };

        let kind = match content {
            TyDefKind::Struct(s) => {
                let gen_subst: HashMap<biwac_span::GenDefId, Ty> = s
                    .genargs
                    .iter()
                    .zip(key.args.iter())
                    .map(|(g, ty)| (*g, ty.clone()))
                    .collect();

                // 並べ替えは **具体化する前に** 行う。
                // HIR 側の表が HashMap なので、その順に具体化すると
                // 具体化の過程で見つかる型の発見順が実行ごとに変わってしまう。
                let mut raw: Vec<(InternedIdent, Ty)> = s
                    .members
                    .iter()
                    .map(|(name, ty)| (*name, ty.clone()))
                    .collect();
                raw.sort_by_key(|(name, _)| self.member_order(*name));

                let members = raw
                    .into_iter()
                    .map(|(name, ty)| (name, self.subst_ty_gen(&ty, &gen_subst)))
                    .collect();

                MonoTyDefKind::Struct { members }
            }
            TyDefKind::Enum(e) => {
                let gen_subst: HashMap<biwac_span::GenDefId, Ty> = e
                    .genargs
                    .iter()
                    .zip(key.args.iter())
                    .map(|(g, ty)| (*g, ty.clone()))
                    .collect();

                // バリアントもフィールドも **宣言順のまま**。
                // 添字がタグの値で、フィールドは位置で対応するので並べ替えられない。
                let variants = e
                    .variants
                    .iter()
                    .map(|v| MonoVariant {
                        name: v.name.id,
                        fields: v
                            .fields
                            .iter()
                            .map(|(name, ty)| (name.id, self.subst_ty_gen(ty, &gen_subst)))
                            .collect(),
                    })
                    .collect();

                MonoTyDefKind::Enum { variants }
            }
            TyDefKind::NativeTypeAlias(a) => MonoTyDefKind::Native {
                code: a.native.clone(),
            },
        };

        self.types.push(MonoTyDef { key, kind });
    }

    /// メンバの並び順。名前の文字列で決める。
    fn member_order(&self, name: InternedIdent) -> String {
        self.interner
            .get_str(&name)
            .map(|s| s.to_string())
            .unwrap_or_default()
    }

    /// 型定義側のジェネリック引数 ([`TyKind::Gen`]) を置き換える。
    fn subst_ty_gen(&mut self, ty: &Ty, subst: &HashMap<biwac_span::GenDefId, Ty>) -> Ty {
        let kind = match &ty.kind {
            TyKind::Gen(gid) => match subst.get(gid) {
                Some(assigned) => assigned.kind.clone(),
                None => ty.kind.clone(),
            },
            TyKind::Defined(dt) => {
                let genargs: Vec<Ty> = dt
                    .genargs
                    .iter()
                    .map(|g| self.subst_ty_gen(g, subst))
                    .collect();
                let key = TyInstanceKey {
                    def_id: dt.def_id,
                    args: genargs.clone(),
                };
                if genargs.iter().all(is_concrete) && self.seen_types.insert(key.clone()) {
                    self.ty_worklist.push(key);
                }
                TyKind::Defined(DefinedTy {
                    def_id: dt.def_id,
                    genargs,
                })
            }
            TyKind::Fn(f) => TyKind::Fn(FnTy {
                args: f.args.iter().map(|a| self.subst_ty_gen(a, subst)).collect(),
                rty: Box::new(self.subst_ty_gen(&f.rty, subst)),
                genargs: f.genargs.clone(),
                variadic: f.variadic,
            }),
            TyKind::Dyn(d) => {
                let d = biwac_hir::DynTy {
                    trait_def_id: d.trait_def_id,
                    genargs: d
                        .genargs
                        .iter()
                        .map(|g| self.subst_ty_gen(g, subst))
                        .collect(),
                };
                let ty = Ty::new(TyKind::Dyn(d), ty.span.clone());
                self.register_dyn_ty(&ty);
                return ty;
            }
            other => other.clone(),
        };
        Ty::new(kind, ty.span.clone())
    }
}

/// ジェネリック型も推論待ちの型も残っていないか。
fn is_concrete(ty: &Ty) -> bool {
    match &ty.kind {
        TyKind::Int | TyKind::Uint | TyKind::Float | TyKind::Bool | TyKind::Void => true,
        TyKind::Gen(_) | TyKind::LocGen(_) | TyKind::Infer(_) | TyKind::Proj(_) => false,
        TyKind::Defined(dt) => dt.genargs.iter().all(is_concrete),
        TyKind::Fn(f) => f.args.iter().all(is_concrete) && is_concrete(&f.rty),
        TyKind::Dyn(d) => d.genargs.iter().all(is_concrete),
    }
}

/// impl の対象型 (`Vec[T]`) を具体の型 (`Vec[Int]`) に突き合わせ、
/// ジェネリック引数への割り当てを集める。
fn match_ty(pattern: &Ty, concrete: &Ty, out: &mut HashMap<LocalGenDefId, Ty>) -> bool {
    match (&pattern.kind, &concrete.kind) {
        (TyKind::LocGen(lgid), _) => {
            // 同じ引数が 2 度出るなら、同じ型でなければならない。
            match out.get(lgid) {
                Some(prev) => prev.kind == concrete.kind,
                None => {
                    out.insert(*lgid, concrete.clone());
                    true
                }
            }
        }
        (TyKind::Defined(p), TyKind::Defined(c)) => {
            p.def_id == c.def_id
                && p.genargs.len() == c.genargs.len()
                && p.genargs
                    .iter()
                    .zip(&c.genargs)
                    .all(|(a, b)| match_ty(a, b, out))
        }
        (TyKind::Dyn(p), TyKind::Dyn(c)) => {
            p.trait_def_id == c.trait_def_id
                && p.genargs.len() == c.genargs.len()
                && p.genargs
                    .iter()
                    .zip(&c.genargs)
                    .all(|(a, b)| match_ty(a, b, out))
        }
        (a, b) => a == b,
    }
}
