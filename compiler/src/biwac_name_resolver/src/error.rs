use biwac_ast::{Path, PathSegment, PathSegmentResolution};
use biwac_base::{BiwacError, DiagSpan, ErrorContext, InternedIdent, ModId, PackageId};
use biwac_span::{DefIdKind, GenDefId, Span, TraitDefId, TyDefId, ValDefId, VarId};

use crate::{AssocNameTreeItem, name_tree::AssocNameTreeItemKind};

#[derive(Debug)]
pub enum ResolveError {
    /// lang item の回収時に検出したエラー。
    LangItem(biwac_lang_item::LangItemError),

    /// host export の回収時に検出したエラー。
    HostExport(biwac_host_export::HostExportError),

    // module 側から既存の symbol との重複を検知した場合
    DuplicatedSymbolAndModuleName {
        name: InternedIdent,
        mod_id: ModId,
        symbol_span: Span,
    },

    // module 内で symbol 同士の重複を検知した場合
    //
    // 重複を伴う変種は span1 を「先に来た方」で揃えている。
    DuplicatedSymbolName {
        name: InternedIdent,
        span1: Span,
        span2: Span,
    },

    // module 内で symbol 同士の重複を検知した場合
    // ただし片方は def_id までしかわからない場合
    DuplicatedSymbolAndDefIdName {
        name: InternedIdent,
        span: Span,
        def_id_kind: DefIdKind,
    },

    DuplicatedStructMember {
        name: InternedIdent,
        span1: Span,
        span2: Span,
    },

    DuplicatedAssociatedItemForGenArgs {
        name: InternedIdent,
        assoc1: AssocNameTreeItem,
        assoc2: AssocNameTreeItem,
    },

    /// 関数型の struct のメンバの名前が、その型の関連アイテム
    /// (関連関数・メソッド・trait impl の項目) と衝突した。
    ///
    /// `x.bar(..)` を「メンバ `bar` (関数型) の値の呼び出し」か「メソッド `bar` の呼び出し」かに
    /// 一意に決めるためである (`docs/function-as-the-first-class-type.md`)。
    /// 関数型でないメンバは呼び先になり得ないので、関連アイテムと同じ名前でもよい。
    StructMemberNameConflict {
        name: InternedIdent,
        span: Span,
    },

    UnexpectedSelfType {
        span: Span,
    },
    /// パスが指す項目は見つかったが、パスを書いたモジュールからは見えない。
    InvisibleItem {
        segment: PathSegment,
        kind: DefIdKind,
        vis: biwac_hir::Visibility,
    },
    /// 項目のインターフェース (シグネチャ・メンバの型など) に、項目より見えない型・trait が現れた
    /// (private-in-public。`docs/symbol-visibility-impl-status.md` §5.2)。
    PrivateInPublic {
        /// インターフェースの持ち主 (関数・メンバ・型など)。
        item: biwac_ast::Ident,
        /// 持ち主の見える範囲 (の最も広いもの)。
        item_scope: Option<biwac_hir::VisibilityScope>,
        /// 現れた型・trait の名前。
        used: biwac_ast::Ident,
        /// 現れた型・trait の見える範囲 (の最も広いもの)。空なら `None`。
        used_scope: Option<biwac_hir::VisibilityScope>,
        /// 型が書かれた場所。
        span: Span,
    },
    /// re-export (`pub import a::b;`) の可視性が、指すものの可視性の範囲を超えている。
    ReexportBeyondVisibility {
        name: biwac_ast::Ident,
        /// import 宣言。
        span: Span,
        /// import に書いた可視性。
        declared: biwac_hir::Visibility,
        /// 指すものの可視性。
        target: biwac_hir::Visibility,
    },
    /// glob の re-export (`pub import a::*;`) で、書いた可視性まで広げられるものが 1 つも無い。
    GlobReexportsNothing {
        span: Span,
        vis: biwac_hir::Visibility,
    },
    /// glob import (`import a::*;`) の `*` の位置がモジュールでも enum でもない。
    GlobImportOfNonContainer {
        span: Span,
    },
    /// 別々の glob import が、同じ名前で別のものを持ち込んだ。
    ImportedNameConflict {
        name: InternedIdent,
        span1: Span,
        span2: Span,
    },
    /// glob import で入った名前が、そのモジュールの定義・明示した import と重なった。
    GlobImportShadowed {
        name: InternedIdent,
        glob_span: Span,
        /// 明示した import の宣言。モジュールの定義なら `None`。
        other_span: Option<Span>,
    },
    /// ルートモジュールに `pub(super)` と書いた。ルートモジュールには親が無い。
    SuperVisibilityInRoot {
        span: Span,
    },
    /// `super::` がルートモジュールより上を指している。
    SuperBeyondRoot {
        span: Span,
    },
    UnexpectedSelfVariable {
        span: Span,
    },

    /// 無名関数の中から外側の局所変数 (引数・`let`・`self` など) を参照した。
    ///
    /// 捕捉はクロージャになるが、クロージャは未対応である
    /// (`docs/function-as-the-first-class-type.md`)。
    CaptureUnsupported {
        ident: biwac_ast::Ident,
    },

    IdentNotFound {
        ident: biwac_ast::Ident,
    },

    PathResolutionFailed {
        path: Box<Path>,
    },

    GenericTypeWithGenArgs {
        path: Box<Path>,
        def_id: GenDefId,
    },

    TypeNotFoundPackageFound {
        path: Box<Path>,
        pkg_id: PackageId,
    },
    TypeNotFoundModuleFound {
        path: Box<Path>,
        mod_id: ModId,
    },
    TypeNotFoundValueFound {
        path: Box<Path>,
        def_id: ValDefId,
    },
    TypeNotFoundVariableFound {
        path: Box<Path>,
        var_id: VarId,
    },
    ValueNotFoundTypeFound {
        path: Box<Path>,
        def_id: TyDefId,
    },
    DuplicatedGenName {
        name: InternedIdent,
        span1: Span,
        span2: Span,
    },
    DuplicatedLocalGenName {
        name: InternedIdent,
        span1: Span,
        span2: Span,
    },
    DuplicatedVariableName {
        id: InternedIdent,
        var1: Span,
        var2: Span,
    },
    CyclingTypeAlias {
        def_id: Box<TyDefId>,
        detected_position: Box<Span>,
    },

    /// パターンの位置に、バリアントではないものが書かれた。
    VariantExpected {
        path: Box<Path>,
    },

    /// バリアントのフィールドに入れ子のパターンが書かれた。
    ///
    /// 今回はネストを入れていない。
    /// 照合を「タグの一致 + 1 段の束縛」に閉じるためである。
    NestedPatternUnsupported {
        span: Span,
    },

    AssocItemNotFoundForGenArgs {
        segment: PathSegment,
    },
    AmbiguousAssocItem {
        segment: PathSegment,
    },

    // ---- trait ----
    /// 型が要る位置に trait が書かれた。
    TypeNotFoundTraitFound {
        path: Box<Path>,
        def_id: TraitDefId,
    },

    /// 値が要る位置に trait が書かれた。
    ValueNotFoundTraitFound {
        path: Box<Path>,
        def_id: TraitDefId,
    },

    /// `impl Foo: Bar` の `Bar` が trait ではなかった。
    TraitExpected {
        path: Box<Path>,
    },

    /// trait object を書けない場所に書いた。`place` はその場所の説明。
    DynNotAllowed {
        place: &'static str,
        span: Span,
    },

    /// trait object に impl を書いた (`impl dyn Shape: Other`)。
    ImplForDyn {
        span: Span,
    },

    /// 関連型を持つ trait を `dyn` にした (`dyn Iterator`)。関連型の型を書く構文がまだ無い。
    DynTraitWithAssocTy {
        span: Span,
        trait_def_id: TraitDefId,
    },

    /// `dyn Trait[..]` のジェネリック引数の数が trait の宣言と違う。
    DynTraitGenArgCount {
        span: Span,
        trait_def_id: TraitDefId,
        expected: usize,
        found: usize,
    },

    /// trait の項目が 2 回宣言された。
    DuplicatedTraitItem {
        name: InternedIdent,
        span1: Span,
        span2: Span,
    },

    /// 孤児則違反。
    ///
    /// trait 自身か対象の型のいずれかが自パッケージで定義されていなければならない。
    ForeignTraitImpl {
        span: Span,
    },

    /// 同じ型に同じ trait を、重なる特殊化で 2 回実装した。
    DuplicatedTraitImpl {
        span1: Span,
        span2: Span,
    },

    /// trait impl の項目名が、その型の既存の関連名と衝突した。
    ///
    /// biwa は 1 つの型にぶら下がる名前を一意に保つ。
    /// 曖昧さを解消する構文 (`[T as Gyao]::guee()`) がまだ無いためである。
    TraitImplNameConflict {
        name: InternedIdent,
        span: Span,
    },

    /// 関連型の射影 (`T::Item`) の名前を宣言している trait が無い。
    AssocTyNotFound {
        name: biwac_ast::Ident,
    },
    /// 関連型の射影の名前を、複数の trait が宣言している。
    AmbiguousAssocTy {
        name: biwac_ast::Ident,
        candidates: Vec<TraitDefId>,
    },
    /// ジェネリック引数を持つ trait の関連型の射影 (まだ扱えない)。
    AssocTyOfGenericTraitUnsupported {
        name: biwac_ast::Ident,
    },
    /// 関連型の射影にジェネリック引数を付けた (`T::Item[Int]`)。
    GenericArgsOnAssocTy {
        span: Span,
    },
    /// trait impl でない impl に関連型を書いた。
    AssocTyInInherentImpl {
        span: Span,
    },
    /// trait impl が、trait の宣言した関連型を定義していない。
    MissingAssocTy {
        name: InternedIdent,
        span: Span,
    },
    /// trait impl が、trait の宣言していない関連型を定義した。
    UnknownAssocTy {
        name: biwac_ast::Ident,
    },
    /// 同じ関連型を 2 回宣言・定義した。
    DuplicatedAssocTy {
        name: InternedIdent,
        span1: Span,
        span2: Span,
    },

    /// `break` / `continue` がループの外にある (無名関数の本体から外側のループは見えない)。
    LoopControlOutsideLoop {
        is_break: bool,
        span: Span,
    },

    /// バリアントの構築 (`Color::Rgb(xs...)`) に展開を書いた。
    SpreadToVariant {
        span: Span,
    },

    /// 可変長引数 (`xs: T...`) を書けない場所に書いた。`place` はその場所の説明。
    VariadicNotAllowed {
        place: &'static str,
        span: Span,
    },

    /// trait が宣言した項目が実装されていない。
    MissingTraitItem {
        name: InternedIdent,
        span: Span,
    },

    /// trait が宣言していない項目が実装されている。
    UnknownTraitItem {
        name: InternedIdent,
        span: Span,
    },

    /// 実装のシグニチャが trait の宣言と食い違っている。
    TraitItemSignatureMismatch {
        name: InternedIdent,
        span: Span,
        /// 宣言の側の位置。
        decl_span: Span,
        detail: String,
    },

    /// スコープにある trait のどれにも関連アイテムが見つからなかった。
    TraitAssocNotFound {
        segment: PathSegment,
    },

    /// 複数の trait が同じ名前を提供していて絞れない。
    AmbiguousTraitAssoc {
        segment: PathSegment,
        candidates: Vec<TraitDefId>,
    },

    /// 型定義のジェネリック引数に制限が書かれた。
    ///
    /// 使い道がディスパッチではなく検査だけなので、まだ入れていない
    /// (`docs/trait.md` の第 3 段)。
    /// `#-->` (今の scene を終えて次の scene を始める) の後ろに文がある。到達しない。
    StatementAfterSceneGoto {
        /// `#-->` の位置。
        goto: Span,
    },

    TraitBoundOnTypeDefUnsupported {
        span: Span,
    },

    /// 実装はあるが、その trait が import されていない。
    TraitNotInScope {
        segment: PathSegment,
        candidates: Vec<TraitDefId>,
    },
}

/// [`Span`] を診断のラベル位置に変換する。
fn at(span: &Span) -> DiagSpan {
    DiagSpan::new(span.module(), span.begin(), span.end())
}

/// パスのうち、解決に失敗した最初のセグメント。
///
/// 解決を試みていないセグメントは `resolved_id` が空のままなので、
/// それも失敗として扱う (`unwrap` すると内部エラーで落ちてしまう)。
fn first_unresolved(path: &Path) -> Option<&PathSegment> {
    path.segments
        .iter()
        .find(|s| !matches!(s.resolved_id.get(), Some(PathSegmentResolution::Ok(_))))
}

/// パスの最後のセグメント。パスは空にならないので必ず取れる。
fn last_segment(path: &Path) -> &PathSegment {
    path.segments
        .last()
        .expect("compiler bug: path with no segment")
}

fn ident_str<'a>(ctx: &'a ErrorContext, id: &InternedIdent) -> &'a str {
    ctx.interner.get_str(id).unwrap_or("<unknown>")
}

fn assoc_kind_name(kind: &AssocNameTreeItemKind) -> &'static str {
    match kind {
        AssocNameTreeItemKind::Val(_) => "an associated function",
        AssocNameTreeItemKind::Variant(_) => "an enum variant",
    }
}

fn def_id_kind_name(kind: &DefIdKind) -> &'static str {
    match kind {
        DefIdKind::Package(_) => "a package",
        DefIdKind::Mod(_) => "a module",
        DefIdKind::Ty(_) => "a type",
        DefIdKind::Variant(_) => "an enum variant",
        DefIdKind::Val(_) => "a value",
        DefIdKind::Gen(_) | DefIdKind::LocalGen(_) => "a generic parameter",
        DefIdKind::Var(_) => "a variable",
        DefIdKind::Trait(_) => "a trait",
        DefIdKind::TraitAssoc(_) => "a trait item",
    }
}

impl BiwacError for ResolveError {
    fn print_error_message(&self, ctx: &biwac_base::ErrorContext) {
        match self {
            Self::LangItem(e) => {
                let diag = ctx.diagnostic(e.message());
                match e.span() {
                    Some(span) => diag.label(at(span), "here").print(),
                    None => diag.print(),
                }
            }

            Self::HostExport(e) => {
                let diag = ctx
                    .diagnostic(e.message())
                    .label_opt(e.span().map(at), "here");
                match e.note() {
                    Some(note) => diag.note(note).print(),
                    None => diag.print(),
                }
            }

            Self::DuplicatedSymbolAndModuleName {
                name,
                mod_id,
                symbol_span,
            } => {
                let name = ident_str(ctx, name);
                let module = ctx
                    .srcs
                    .mods
                    .get(mod_id)
                    .map(|m| m.modu.file_name())
                    .unwrap_or_else(|| "<unknown>".to_string());

                ctx.diagnostic(format!("`{name}` is defined twice."))
                    .label(at(symbol_span), format!("`{name}` is defined here"))
                    .note(format!("the module `{module}` already takes that name"))
                    .print();
            }

            Self::DuplicatedSymbolName { name, span1, span2 } => {
                let name = ident_str(ctx, name);

                ctx.diagnostic(format!("`{name}` is defined twice."))
                    .label(at(span2), format!("`{name}` is defined again here"))
                    .sub_label(at(span1), "first defined here")
                    .print();
            }

            Self::DuplicatedSymbolAndDefIdName {
                name,
                span,
                def_id_kind,
            } => {
                let name = ident_str(ctx, name);

                ctx.diagnostic(format!("`{name}` is defined twice."))
                    .label(at(span), format!("`{name}` is defined here"))
                    .note(format!(
                        "{} with the same name already exists",
                        def_id_kind_name(def_id_kind)
                    ))
                    .print();
            }

            Self::DuplicatedStructMember { name, span1, span2 } => {
                let name = ident_str(ctx, name);

                ctx.diagnostic(format!("Struct member `{name}` is declared twice."))
                    .label(at(span2), format!("`{name}` is declared again here"))
                    .sub_label(at(span1), "first declared here")
                    .print();
            }

            Self::StructMemberNameConflict { name, span } => {
                let name = ident_str(ctx, name);

                ctx.diagnostic(format!(
                    "Function-typed struct member `{name}` has the same name as an associated item of the type."
                ))
                .label(at(span), format!("`{name}` is also an associated item"))
                .note(
                    "`x.{name}(..)` could not tell whether it calls the member or the method",
                )
                .print();
            }

            Self::DuplicatedAssociatedItemForGenArgs {
                name,
                assoc1,
                assoc2,
            } => {
                let name = ident_str(ctx, name);

                // 名前ツリーの側は span を持たないので、位置は示せない。
                // 種別だけでも書いておくと、
                // バリアントと関連関数の衝突がすぐ分かる。
                ctx.diagnostic(format!("`{name}` is defined twice on this type."))
                    .note(format!(
                        "conflicting definitions: {} and {}",
                        assoc_kind_name(&assoc1.kind),
                        assoc_kind_name(&assoc2.kind)
                    ))
                    .print();
            }

            Self::UnexpectedSelfType { span } => {
                ctx.diagnostic("`Self` is not usable here.")
                    .label(
                        at(span),
                        "`Self` refers to the type of the enclosing impl block",
                    )
                    .note("write the type name instead")
                    .print();
            }

            Self::InvisibleItem { segment, kind, vis } => {
                let name = ident_str(ctx, &segment.ident.id);
                ctx.diagnostic(format!("`{name}` is not visible here."))
                    .label(
                        at(&segment.ident.span),
                        format!(
                            "{} visible only {}",
                            def_id_kind_name(kind),
                            vis.describe_scope(ctx)
                        ),
                    )
                    .note(format!("it is declared {}", vis.describe_declared()))
                    .print();
            }

            Self::PrivateInPublic {
                item,
                item_scope,
                used,
                used_scope,
                span,
            } => {
                let item_name = ident_str(ctx, &item.id);
                let used_name = ident_str(ctx, &used.id);
                let describe = |scope: &Option<biwac_hir::VisibilityScope>| match scope {
                    Some(s) => s.describe(ctx),
                    None => "nowhere".to_string(),
                };
                ctx.diagnostic(format!("`{used_name}` is less visible than `{item_name}`."))
                    .label(
                        at(span),
                        format!("`{used_name}` is visible only {}", describe(used_scope)),
                    )
                    .sub_label(
                        at(&item.span),
                        format!("`{item_name}` is visible {}", describe(item_scope)),
                    )
                    .note(
                        "types and traits in the signature or members of an item \
                         must be at least as visible as the item",
                    )
                    .print();
            }

            Self::ReexportBeyondVisibility {
                name,
                span,
                declared,
                target,
            } => {
                let name = ident_str(ctx, &name.id);
                ctx.diagnostic(format!(
                    "`{name}` cannot be re-exported beyond its own visibility."
                ))
                .label(
                    at(span),
                    format!("this re-exports it {}", declared.describe_scope(ctx)),
                )
                .note(format!(
                    "`{name}` is declared {}, so it is visible only {}",
                    target.describe_declared(),
                    target.describe_scope(ctx)
                ))
                .print();
            }

            Self::GlobReexportsNothing { span, vis } => {
                ctx.diagnostic("This glob re-export re-exports nothing.")
                    .label(
                        at(span),
                        format!(
                            "no imported item can be made visible {}",
                            vis.describe_scope(ctx)
                        ),
                    )
                    .note(
                        "each item is re-exported with the narrower of its own visibility and the \
                         one written here",
                    )
                    .print();
            }

            Self::GlobImportOfNonContainer { span } => {
                ctx.diagnostic("Only a module or an enum can be glob-imported.")
                    .label(at(span), "`*` must follow a module or an enum")
                    .print();
            }

            Self::ImportedNameConflict { name, span1, span2 } => {
                let name = ident_str(ctx, name);
                ctx.diagnostic(format!("`{name}` is imported twice by glob imports."))
                    .label(at(span2), format!("`{name}` is imported here"))
                    .sub_label(at(span1), "and here, as a different item")
                    .print();
            }

            Self::GlobImportShadowed {
                name,
                glob_span,
                other_span,
            } => {
                let name = ident_str(ctx, name);
                let d = ctx
                    .diagnostic(format!(
                        "`{name}` imported by a glob conflicts with another name in this module."
                    ))
                    .label(at(glob_span), format!("this imports `{name}`"));
                match other_span {
                    Some(other) => {
                        d.sub_label(at(other), format!("`{name}` is also imported here"))
                    }
                    None => d.note(format!("this module defines `{name}`")),
                }
                .print();
            }

            Self::SuperVisibilityInRoot { span } => {
                ctx.diagnostic("`pub(super)` is not allowed in the root module.")
                    .label(at(span), "the root module has no parent module")
                    .note("use `pub(package)` to make it visible in the whole package")
                    .print();
            }

            Self::SuperBeyondRoot { span } => {
                ctx.diagnostic("`super` goes beyond the root module.")
                    .label(at(span), "the root module has no parent module")
                    .print();
            }

            Self::UnexpectedSelfVariable { span } => {
                ctx.diagnostic("`self` is not usable here.")
                    .label(at(span), "`self` is only available in a method")
                    .print();
            }

            Self::CaptureUnsupported { ident } => {
                let name = if ident.id == InternedIdent::SELF {
                    "self"
                } else {
                    ident_str(ctx, &ident.id)
                };

                ctx.diagnostic(format!(
                    "`{name}` is a local variable outside this anonymous function; closures are not supported yet."
                ))
                .label(at(&ident.span), "captured here")
                .note(
                    "an anonymous function can only refer to its own arguments and variables, \
                     and to global items such as functions",
                )
                .print();
            }

            Self::IdentNotFound { ident } => {
                let name = ident_str(ctx, &ident.id);

                ctx.diagnostic("Identifier not found.")
                    .label(
                        at(&ident.span),
                        format!("`{name}` is not found in current scope."),
                    )
                    .print();
            }

            Self::PathResolutionFailed { path } => {
                let diag = ctx.diagnostic("Path resolution failed.");

                match first_unresolved(path) {
                    Some(segment) => {
                        let name = ident_str(ctx, &segment.ident.id);
                        diag.label(at(&segment.ident.span), format!("`{name}` is not found."))
                            .print();
                    }
                    // 全部解決できているのにこのエラーが立つのは、
                    // 解決した種別が要求と食い違っている場合である。
                    None => {
                        let segment = last_segment(path);
                        let name = ident_str(ctx, &segment.ident.id);
                        diag.label(
                            at(&segment.ident.span),
                            format!("`{name}` does not resolve to what is needed here."),
                        )
                        .print();
                    }
                }
            }

            Self::GenericTypeWithGenArgs { path, .. } => {
                let segment = last_segment(path);
                let name = ident_str(ctx, &segment.ident.id);

                ctx.diagnostic("Generic parameter cannot take generic arguments.")
                    .label(
                        at(&segment.ident.span),
                        format!("`{name}` is a generic parameter, not a generic type"),
                    )
                    .print();
            }

            Self::TypeNotFoundPackageFound { path, .. } => {
                print_expected_ty_but(ctx, path, "a package");
            }
            Self::TypeNotFoundModuleFound { path, .. } => {
                print_expected_ty_but(ctx, path, "a module");
            }
            Self::TypeNotFoundValueFound { path, .. } => {
                print_expected_ty_but(ctx, path, "a value");
            }
            Self::TypeNotFoundVariableFound { path, .. } => {
                print_expected_ty_but(ctx, path, "a variable");
            }

            Self::ValueNotFoundTypeFound { path, .. } => {
                let segment = last_segment(path);
                let name = ident_str(ctx, &segment.ident.id);

                ctx.diagnostic("Value expected, but a type was found.")
                    .label(at(&segment.ident.span), format!("`{name}` is a type"))
                    .print();
            }

            Self::DuplicatedGenName { name, span1, span2 } => {
                let name = ident_str(ctx, name);

                ctx.diagnostic(format!("Generic parameter `{name}` is declared twice."))
                    .label(at(span2), format!("`{name}` is declared again here"))
                    .sub_label(at(span1), "first declared here")
                    .print();
            }

            Self::DuplicatedLocalGenName { name, span1, span2 } => {
                let name = ident_str(ctx, name);

                ctx.diagnostic(format!("Generic parameter `{name}` is declared twice."))
                    .label(at(span2), format!("`{name}` is declared again here"))
                    .sub_label(at(span1), "first declared here")
                    .print();
            }

            Self::DuplicatedVariableName { id, var1, var2 } => {
                let name = ident_str(ctx, id);

                ctx.diagnostic(format!("Variable `{name}` is declared twice."))
                    .label(at(var2), format!("`{name}` is declared again here"))
                    .sub_label(at(var1), "first declared here")
                    .print();
            }

            Self::CyclingTypeAlias {
                detected_position, ..
            } => {
                ctx.diagnostic("Type alias refers to itself.")
                    .label(
                        at(detected_position),
                        "expanding this alias never terminates",
                    )
                    .print();
            }

            Self::VariantExpected { path } => {
                let segment = last_segment(path);
                let name = ident_str(ctx, &segment.ident.id);

                ctx.diagnostic("Enum variant expected in this pattern.")
                    .label(
                        at(&segment.ident.span),
                        format!("`{name}` is not an enum variant"),
                    )
                    .print();
            }

            Self::NestedPatternUnsupported { span } => {
                ctx.diagnostic("Nested patterns are not supported yet.")
                    .label(at(span), "only a binding or `_` can appear here")
                    .note("bind the value first, then match on it again")
                    .print();
            }

            Self::AssocItemNotFoundForGenArgs { segment } => {
                let name = ident_str(ctx, &segment.ident.id);

                ctx.diagnostic("Associated item not found.")
                    .label(
                        at(&segment.ident.span),
                        format!("no impl provides `{name}` for these generic arguments"),
                    )
                    .print();
            }

            Self::AmbiguousAssocItem { segment } => {
                let name = ident_str(ctx, &segment.ident.id);

                ctx.diagnostic("Associated item is ambiguous.")
                    .label(
                        at(&segment.ident.span),
                        format!("more than one impl provides `{name}` here"),
                    )
                    .print();
            }

            // ---- trait ----
            Self::TypeNotFoundTraitFound { path, .. } => {
                let segment = last_segment(path);
                let name = ident_str(ctx, &segment.ident.id);

                ctx.diagnostic(format!("`{name}` is a trait, not a type."))
                    .label(at(&segment.ident.span), "a type is expected here")
                    .note("a trait describes how a type behaves; it cannot be used as one")
                    .print();
            }

            Self::ValueNotFoundTraitFound { path, .. } => {
                let segment = last_segment(path);
                let name = ident_str(ctx, &segment.ident.id);

                ctx.diagnostic(format!("`{name}` is a trait, not a value."))
                    .label(at(&segment.ident.span), "a value is expected here")
                    .print();
            }

            Self::TraitExpected { path } => {
                let segment = last_segment(path);
                let name = ident_str(ctx, &segment.ident.id);

                ctx.diagnostic(format!("`{name}` is not a trait."))
                    .label(
                        at(&segment.ident.span),
                        "only a trait can be written here (after `:` or `dyn`)",
                    )
                    .print();
            }

            Self::DynNotAllowed { place, span } => {
                ctx.diagnostic(format!("{place} cannot use trait objects (`dyn`)."))
                    .label(at(span), "a trait object is used here")
                    .print();
            }

            Self::ImplForDyn { span } => {
                ctx.diagnostic("A trait object cannot have an impl.")
                    .label(at(span), "this is a trait object type")
                    .note("implement the trait (or the methods) for the concrete types instead")
                    .print();
            }

            Self::DynTraitWithAssocTy { span, .. } => {
                ctx.diagnostic("A trait with associated types cannot be used as `dyn` yet.")
                    .label(at(span), "this trait declares associated types")
                    .note(
                        "the types of its associated types cannot be written yet \
                         (`dyn Iterator[Item = Int]` is planned)",
                    )
                    .print();
            }

            Self::DynTraitGenArgCount {
                span,
                expected,
                found,
                ..
            } => {
                ctx.diagnostic(format!(
                    "This trait takes {expected} generic argument(s), but {found} were given."
                ))
                .label(at(span), format!("expected {expected} generic argument(s)"))
                .print();
            }

            Self::DuplicatedTraitItem { name, span1, span2 } => {
                let name = ident_str(ctx, name);

                ctx.diagnostic(format!("`{name}` is declared twice in this trait."))
                    .label(at(span2), format!("`{name}` is declared again here"))
                    .sub_label(at(span1), "first declared here")
                    .print();
            }

            Self::ForeignTraitImpl { span } => {
                ctx.diagnostic("Neither the trait nor the type is defined in this package.")
                    .label(at(span), "this impl is not allowed")
                    .note(
                        "a trait can be implemented only where the trait itself \
                         or the type it is implemented for is defined",
                    )
                    .print();
            }

            Self::DuplicatedTraitImpl { span1, span2 } => {
                ctx.diagnostic("This trait is implemented twice for the same type.")
                    .label(at(span2), "implemented again here")
                    .sub_label(at(span1), "first implemented here")
                    .print();
            }

            Self::AssocTyNotFound { name } => {
                let n = ident_str(ctx, &name.id);
                ctx.diagnostic(format!("No associated type `{n}` is found."))
                    .label(
                        at(&name.span),
                        "no trait in the bounds declares this associated type",
                    )
                    .print();
            }

            Self::AmbiguousAssocTy { name, .. } => {
                let n = ident_str(ctx, &name.id);
                ctx.diagnostic(format!("The associated type `{n}` is ambiguous."))
                    .label(
                        at(&name.span),
                        "more than one trait in the bounds declares it",
                    )
                    .print();
            }

            Self::AssocTyOfGenericTraitUnsupported { name } => {
                let n = ident_str(ctx, &name.id);
                ctx.diagnostic(format!(
                    "The associated type `{n}` of a trait with generic arguments cannot be referred to yet."
                ))
                .label(at(&name.span), "the trait declaring this has generic arguments")
                .print();
            }

            Self::GenericArgsOnAssocTy { span } => {
                ctx.diagnostic("An associated type does not take generic arguments.")
                    .label(at(span), "remove the generic arguments")
                    .print();
            }

            Self::AssocTyInInherentImpl { span } => {
                ctx.diagnostic("An associated type can only be defined in a trait impl.")
                    .label(at(span), "this impl does not implement a trait")
                    .print();
            }

            Self::MissingAssocTy { name, span } => {
                let n = ident_str(ctx, name);
                ctx.diagnostic(format!("The associated type `{n}` is not defined."))
                    .label(at(span), format!("add `type {n} = ..;` to this impl"))
                    .print();
            }

            Self::UnknownAssocTy { name } => {
                let n = ident_str(ctx, &name.id);
                ctx.diagnostic(format!(
                    "The trait does not declare the associated type `{n}`."
                ))
                .label(at(&name.span), "not declared in the trait")
                .print();
            }

            Self::DuplicatedAssocTy { name, span1, span2 } => {
                let n = ident_str(ctx, name);
                ctx.diagnostic(format!("The associated type `{n}` is written twice."))
                    .label(at(span2), "written again here")
                    .sub_label(at(span1), "first written here")
                    .print();
            }

            Self::LoopControlOutsideLoop { is_break, span } => {
                let kw = if *is_break { "break" } else { "continue" };
                ctx.diagnostic(format!("`{kw}` is outside of a loop."))
                    .label(at(span), format!("`{kw}` can only be used inside `while` or `for`"))
                    .note("the body of an anonymous function is a separate function, so it cannot leave a loop around it")
                    .print();
            }

            Self::SpreadToVariant { span } => {
                ctx.diagnostic("A variant cannot take a spread argument.")
                    .label(at(span), "`...` spreads a list into variadic arguments")
                    .note("variant fields are fixed; write each field as its own argument")
                    .print();
            }

            Self::VariadicNotAllowed { place, span } => {
                ctx.diagnostic(format!("{place} cannot take variadic arguments."))
                    .label(at(span), "variadic argument declared here")
                    .note("variadic arguments (`xs: T...`) can be used by functions, methods and anonymous functions")
                    .print();
            }

            Self::TraitImplNameConflict { name, span } => {
                let name = ident_str(ctx, name);

                ctx.diagnostic(format!("`{name}` is already defined on this type."))
                    .label(at(span), format!("`{name}` is defined again here"))
                    .note(
                        "every associated name on a type must be unique, \
                         whether it comes from a direct impl, a trait impl, or an enum variant",
                    )
                    .print();
            }

            Self::MissingTraitItem { name, span } => {
                let name = ident_str(ctx, name);

                ctx.diagnostic(format!("`{name}` is not implemented."))
                    .label(at(span), format!("the trait declares `{name}`"))
                    .print();
            }

            Self::UnknownTraitItem { name, span } => {
                let name = ident_str(ctx, name);

                ctx.diagnostic(format!("The trait does not declare `{name}`."))
                    .label(at(span), format!("`{name}` is implemented here"))
                    .print();
            }

            Self::TraitItemSignatureMismatch {
                name,
                span,
                decl_span,
                detail,
            } => {
                let name = ident_str(ctx, name);

                let diag = ctx
                    .diagnostic(format!(
                        "The signature of `{name}` does not match the trait."
                    ))
                    .label(at(span), detail.clone());

                // 外部パッケージの trait は宣言の位置を持たない
                // (`.biwameta` は自パッケージのファイルしか知らない)。
                if decl_span.is_dummy() {
                    diag.print();
                } else {
                    diag.sub_label(at(decl_span), "declared here").print();
                }
            }

            Self::StatementAfterSceneGoto { goto } => {
                ctx.diagnostic("A statement cannot follow `-->` in a scene.")
                    .label(
                        at(goto),
                        "this ends the scene; nothing after it would run",
                    )
                    .note("move the statements before `-->`, or put `-->` at the end of an `if` branch")
                    .print();
            }

            Self::TraitBoundOnTypeDefUnsupported { span } => {
                ctx.diagnostic("A trait bound cannot be written on a type definition yet.")
                    .label(at(span), "this bound is not supported here")
                    .note(
                        "bounds are supported on `fn` and `impl` generic parameters; \
                         on a type definition they would only be checked, never dispatched on",
                    )
                    .print();
            }

            Self::TraitAssocNotFound { segment } => {
                let name = ident_str(ctx, &segment.ident.id);

                ctx.diagnostic(format!("`{name}` is not found."))
                    .label(at(&segment.ident.span), "no impl provides this name")
                    .print();
            }

            Self::AmbiguousTraitAssoc { segment, .. } => {
                let name = ident_str(ctx, &segment.ident.id);

                ctx.diagnostic(format!("`{name}` is ambiguous."))
                    .label(
                        at(&segment.ident.span),
                        format!("more than one trait in scope provides `{name}`"),
                    )
                    .print();
            }

            Self::TraitNotInScope { segment, .. } => {
                let name = ident_str(ctx, &segment.ident.id);

                ctx.diagnostic(format!(
                    "`{name}` is provided by a trait that is not in scope."
                ))
                .label(at(&segment.ident.span), format!("`{name}` is used here"))
                .note("import the trait that implements it to make this name visible")
                .print();
            }
        }
    }
}

fn print_expected_ty_but(ctx: &ErrorContext, path: &Path, found: &str) {
    let segment = last_segment(path);
    let name = ident_str(ctx, &segment.ident.id);

    ctx.diagnostic("Type expected, but something else was found.")
        .label(at(&segment.ident.span), format!("`{name}` is {found}"))
        .print();
}
