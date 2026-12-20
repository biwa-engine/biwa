use std::collections::HashMap;

use biwac_ast::{BinOperator, UnOperator, VariantShape};
use biwac_base::{BiwacError, DiagSpan, InternedIdent};
use biwac_hir::{
    AssignStmt, Expr, FnTy, Ident, MemberAccess, StructLiteral, Ty, TyKind, TyVar, Visibility,
};
use biwac_span::{Span, TyDefId};

#[derive(Debug, Clone)]
pub enum TyError {
    StructLiteralMemberConfliced {
        member1: Box<Ident>,
        member2: Box<Ident>,
    },
    StructLiteralAssignToInexsistentMember {
        def_id: Box<TyDefId>,
        member: Box<Ident>,
    },
    StructLiteralMemberInsufficient {
        sliteral: Box<StructLiteral>,
        insufficient_members: Vec<InternedIdent>,
    },
    InvalidStructLiteralOnAliasType {
        ty: Box<Ty>,
        sliteral: Box<StructLiteral>,
    },
    StructNotHasMember {
        def_id: TyDefId,
        access: Box<MemberAccess>,
    },
    /// フィールド・メソッドは見つかったが、その式を書いたモジュールからは見えない。
    InvisibleMember {
        /// フィールド・メソッドを引いた式の型 (受け手の型)。
        ty: Box<Ty>,
        member: Box<Ident>,
        is_method: bool,
        vis: Visibility,
    },
    /// struct リテラルで作ろうとしたが、見えないメンバがある。
    /// メンバがすべて見えなければ struct リテラルでは作れない (書かなかったメンバも含む)。
    InvisibleFieldInLiteral {
        def_id: TyDefId,
        field: InternedIdent,
        span: Span,
        vis: Visibility,
    },
    ExprNotHasMember {
        ty: Box<Ty>,
        access: Box<MemberAccess>,
    },
    InvalidBinaryOperationForType {
        ty: Box<Ty>,
        op: BinOperator,
        expr: Box<Expr>,
    },
    InvalidUnaryOperationForType {
        ty: Box<Ty>,
        op: UnOperator,
        expr: Box<Expr>,
    },
    /// `as` で変換できない型の組。いまは `Int` / `Uint` / `Float` どうしだけ。
    InvalidCast {
        from: Box<Ty>,
        to: Box<Ty>,
        expr: Box<Expr>,
    },
    InvalidAssignOperation {
        ass: Box<AssignStmt>,
        // only variable and struct member access left hand side is assignable
    },

    FnArgLenMismatched(FnTy, FnTy),
    FnGenArgLenMismatched(FnTy, FnTy),

    TypeConfliced {
        t1: Box<Ty>,
        t2: Box<Ty>,
    },
    OccursCheckFailed {
        tv: Box<TyVar>,
        ty: Box<Ty>,
    },
    InsufficientContext,
    /// 関数の推論を終えても型が決まらなかった式。
    ///
    /// 例えばペイロードを持たないバリアント (`Transition::None`) は、
    /// 型引数がどこからも決まらないことがある。
    TypeNotInferable {
        ty: Box<Ty>,
    },
    ReturnTypeRequired {
        rty: Box<Ty>, // 関数が要求する戻り値
    },

    /// 関数型でない値を呼ぼうとした。`ty` の span は呼び先の位置。
    NotCallable {
        ty: Box<Ty>,
    },

    /// 受け手付きのメソッド (`x.bar`) を値として使った。
    ///
    /// 受け手を含んだ値は実質クロージャなので作れない。`Foo::bar` なら値にできる。
    BoundMethodAsValue {
        ty: Box<Ty>,
        method: Box<Ident>,
    },

    /// `self` を取らない関連関数を `x.bar(..)` の形で呼んだ。
    NotAMethod {
        ty: Box<Ty>,
        method: Box<Ident>,
    },

    /// trait 越しの項目 (`T::guee`) を値として使った。まだ値にできない。
    TraitItemAsValue {
        span: Span,
    },

    MethodNotFound {
        ty: Box<Ty>,
        method: Box<Ident>,
    },

    /// 実装はあるが、その trait が import されていない。
    MethodNotInScope {
        ty: Box<Ty>,
        method: Box<Ident>,
    },

    /// 複数の trait が同じ名前のメソッドを提供していて絞れない。
    AmbiguousMethod {
        ty: Box<Ty>,
        method: Box<Ident>,
    },

    /// trait object の上で呼べない項目を呼んだ (`self` を取らない、`self` 以外に `Self` が現れる、
    /// 項目自身のジェネリック引数を持つ)。その項目は vtable に載らない。
    NotDispatchable {
        ty: Box<Ty>,
        method: Box<Ident>,
    },

    /// trait object にできない値を `dyn Trait` にしようとした (その trait を実装していない)。
    NotCoercibleToDyn {
        from: Box<Ty>,
        to: Box<Ty>,
        span: Span,
    },

    /// `dyn Trait` を `T: Trait` に渡そうとしたが、trait に dyn の上で呼べない項目があるので
    /// `dyn Trait` は `Trait` を満たさない。
    DynTraitNotSatisfied {
        ty: Box<Ty>,
        span: Span,
    },

    /// ジェネリック引数に付いた制限が満たされていない。
    TraitBoundNotSatisfied {
        ty: Box<Ty>,
        trait_def_id: biwac_span::TraitDefId,
        span: Span,
    },

    /// バリアントの書き方が宣言と食い違う
    /// (`Rgb(Int)` を `Rgb { .. }` で作るなど)。
    VariantShapeMismatched {
        declared: VariantShape,
        found: VariantShape,
        span: Span,
    },

    /// タプル形式のバリアントに渡した値の個数が合わない。
    VariantFieldCountMismatched {
        expected: usize,
        found: usize,
        span: Span,
    },

    /// 宣言に無いフィールドが書かれた。
    VariantFieldNotFound {
        field: Box<Ident>,
    },

    /// 書かれていないフィールドがある。
    VariantFieldInsufficient {
        missing: Vec<InternedIdent>,
        span: Span,
    },

    /// `match` の対象が enum ではない。
    MatchOnNonEnum {
        ty: Box<Ty>,
        span: Span,
    },

    /// アームのパターンが、対象の enum のバリアントではない。
    VariantOfAnotherEnum {
        ty: Box<Ty>,
        span: Span,
    },

    /// 網羅していないバリアントがある。
    NonExhaustiveMatch {
        missing: Vec<InternedIdent>,
        span: Span,
    },

    /// 前のアームで既に当たるので、このアームには到達しない。
    UnreachableMatchArm {
        span: Span,
    },

    /// コンパイラが必要とする lang item が定義されていない。
    ///
    /// no_std パッケージのビルドでは回収パスが完全性を検証するため、
    /// ここに到達するのは依存パッケージが lang item を提供していない場合
    /// (例: std に依存していない、または推移的依存の先にしか std がない) である。
    MissingLangItem {
        item: biwac_lang_item::LangItem,
    },

    /// 可変長の関数型と、そうでない関数型を同じとした (`fn(T...)` と `fn(VarArgs[T])`)。
    FnVariadicMismatched(FnTy, FnTy),

    /// 可変長でない関数の呼び出しに展開 `xs...` を書いた。
    SpreadToNonVariadic {
        span: Span,
    },

    /// 展開 `xs...` の前の実引数の数が、呼び先の固定の引数の数と合わない。
    ///
    /// 展開は可変長の部分の全部を表すので、普通の値と混ぜられない (`f(1, xs...)`)。
    SpreadArgCount {
        fixed: usize,
        found: usize,
        span: Span,
    },
}

/// 型の名前引き表。
///
/// [`TyError`] は [`Ty`] を持つが、型の名前は [`TyDefId`] からしか辿れず、
/// その対応は HIR と依存パッケージのメタデータにしか無い。
/// 診断を出す [`biwac_base::ErrorContext`] はどちらも持っていないので、
/// 型推論を抜けるところで必要な名前だけ引いて畳んでおく。
#[derive(Debug, Clone, Default)]
pub struct TyNames {
    pub tys: HashMap<TyDefId, String>,
    /// ジェネリック引数の宣言名。`GenDefId` / `LocalGenDefId` の生の値で引く。
    pub gens: HashMap<u64, String>,
    /// 関連型の名前。(trait, 宣言順の位置) で引く。
    pub assoc_tys: HashMap<(biwac_span::TraitDefId, u32), String>,
    /// trait の名前 (`dyn Trait` の表示と、trait object のエラーに使う)。
    pub traits: HashMap<biwac_span::TraitDefId, String>,
}

impl TyNames {
    /// 型を biwa の表記に近い形の文字列にする。
    pub fn render(&self, kind: &TyKind) -> String {
        match kind {
            TyKind::Int => "Int".to_string(),
            TyKind::Uint => "Uint".to_string(),
            TyKind::Float => "Float".to_string(),
            TyKind::Bool => "Bool".to_string(),
            TyKind::Void => "void".to_string(),
            // 未確定の型変数。利用者から見れば「まだ決まっていない」でしかない。
            TyKind::Infer(_) => "_".to_string(),
            TyKind::Gen(id) => self.gen_name(id.value()),
            TyKind::LocGen(id) => self.gen_name(id.value()),
            // 関連型の名前は表に無いので、何番目の関連型かで見せる。
            TyKind::Proj(p) => {
                let name = self
                    .assoc_tys
                    .get(&(p.trait_def_id, p.assoc_index))
                    .cloned()
                    .unwrap_or_else(|| format!("<associated type #{}>", p.assoc_index));
                format!("{}::{name}", self.render(&p.base.kind))
            }
            TyKind::Defined(defined_ty) => {
                let name = self
                    .tys
                    .get(&defined_ty.def_id)
                    .cloned()
                    .unwrap_or_else(|| "<unknown type>".to_string());

                if defined_ty.genargs.is_empty() {
                    name
                } else {
                    let genargs = defined_ty
                        .genargs
                        .iter()
                        .map(|g| self.render(&g.kind))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("{name}[{genargs}]")
                }
            }
            TyKind::Dyn(d) => {
                let name = self.trait_name(d.trait_def_id);
                if d.genargs.is_empty() {
                    format!("dyn {name}")
                } else {
                    let genargs = d
                        .genargs
                        .iter()
                        .map(|g| self.render(&g.kind))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("dyn {name}[{genargs}]")
                }
            }
            TyKind::Fn(fty) => {
                let last = fty.args.len().wrapping_sub(1);
                let args = fty
                    .args
                    .iter()
                    .enumerate()
                    .map(|(i, a)| match &a.kind {
                        // 可変長引数 `VarArgs[T]` は `T...` と書く (書いたとおりに見せる)。
                        TyKind::Defined(dt)
                            if fty.variadic && i == last && dt.genargs.len() == 1 =>
                        {
                            format!("{}...", self.render(&dt.genargs[0].kind))
                        }
                        _ => self.render(&a.kind),
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("fn({args}) -> {}", self.render(&fty.rty.kind))
            }
        }
    }

    /// trait の名前。表に無ければ `<trait>`。
    pub fn trait_name(&self, def_id: biwac_span::TraitDefId) -> String {
        self.traits
            .get(&def_id)
            .cloned()
            .unwrap_or_else(|| "<trait>".to_string())
    }

    fn gen_name(&self, value: u64) -> String {
        self.gens
            .get(&value)
            .cloned()
            .unwrap_or_else(|| "_".to_string())
    }
}

/// [`TyError`] にソース抜粋つきの表示を与えるための包み。
///
/// 型推論の中では名前を引く手段が無い箇所からもエラーを作るので、
/// 表示に要る名前は境界でまとめて解決して持たせる。
#[derive(Debug, Clone)]
pub struct TyErrorReport {
    pub error: TyError,
    pub names: TyNames,
}

impl TyErrorReport {
    pub fn new(error: TyError, names: TyNames) -> Self {
        Self { error, names }
    }
}

fn at(span: &Span) -> DiagSpan {
    DiagSpan::new(span.module(), span.begin(), span.end())
}

/// 引数の個数が食い違ったときに指す位置。
///
/// [`FnTy`] 自体は span を持たないので、引数か戻り値のものを借りる。
/// 呼び出し側の型は実際のソース位置を持っている。
fn fn_ty_span(fty: &FnTy) -> &Span {
    fty.args
        .first()
        .map(|a| &a.span)
        .unwrap_or(&fty.rty.as_ref().span)
}

impl BiwacError for TyErrorReport {
    fn print_error_message(&self, ctx: &biwac_base::ErrorContext) {
        let names = &self.names;
        let ident_str = |id: &InternedIdent| -> String {
            ctx.interner.get_str(id).unwrap_or("<unknown>").to_string()
        };

        match &self.error {
            TyError::StructLiteralMemberConfliced { member1, member2 } => {
                let name = ident_str(&member1.id);

                ctx.diagnostic(format!("Member `{name}` is assigned twice."))
                    .label(
                        at(&member2.span),
                        format!("`{name}` is assigned again here"),
                    )
                    .sub_label(at(&member1.span), "first assigned here")
                    .print();
            }

            TyError::StructLiteralAssignToInexsistentMember { def_id, member } => {
                let name = ident_str(&member.id);
                let ty = names
                    .tys
                    .get(def_id)
                    .cloned()
                    .unwrap_or_else(|| "the struct".to_string());

                ctx.diagnostic(format!("`{ty}` has no member `{name}`."))
                    .label(
                        at(&member.span),
                        format!("`{name}` is not a member of `{ty}`"),
                    )
                    .print();
            }

            TyError::StructLiteralMemberInsufficient {
                sliteral,
                insufficient_members,
            } => {
                let missing = insufficient_members
                    .iter()
                    .map(|m| format!("`{}`", ident_str(m)))
                    .collect::<Vec<_>>()
                    .join(", ");

                ctx.diagnostic("Struct literal is missing members.")
                    .label(at(&sliteral.span), format!("{missing} not assigned"))
                    .print();
            }

            TyError::InvalidStructLiteralOnAliasType { ty, sliteral } => {
                ctx.diagnostic("Struct literal cannot be used for this type.")
                    .label(
                        at(&sliteral.span),
                        format!("`{}` is not a struct", names.render(&ty.kind)),
                    )
                    .print();
            }

            TyError::StructNotHasMember { def_id, access } => {
                let name = ident_str(&access.member.id);
                let ty = names
                    .tys
                    .get(def_id)
                    .cloned()
                    .unwrap_or_else(|| "the struct".to_string());

                ctx.diagnostic(format!("`{ty}` has no member `{name}`."))
                    .label(at(&access.member.span), format!("no member `{name}`"))
                    .print();
            }

            TyError::InvisibleMember {
                ty,
                member,
                is_method,
                vis,
            } => {
                let name = ident_str(&member.id);
                let owner = names.render(&ty.kind);
                let what = if *is_method { "Method" } else { "Field" };

                ctx.diagnostic(format!("{what} `{name}` of `{owner}` is not visible here."))
                    .label(
                        at(&member.span),
                        format!("visible only {}", vis.describe_scope(ctx)),
                    )
                    .note(format!("it is declared {}", vis.describe_declared()))
                    .print();
            }

            TyError::InvisibleFieldInLiteral {
                def_id,
                field,
                span,
                vis,
            } => {
                let name = ident_str(field);
                let ty = names
                    .tys
                    .get(def_id)
                    .cloned()
                    .unwrap_or_else(|| "the struct".to_string());

                ctx.diagnostic(format!(
                    "`{ty}` cannot be constructed here because field `{name}` is not visible."
                ))
                .label(
                    at(span),
                    format!("field `{name}` is visible only {}", vis.describe_scope(ctx)),
                )
                .note("a struct literal must set every field, so all of them must be visible")
                .print();
            }

            TyError::ExprNotHasMember { ty, access } => {
                let name = ident_str(&access.member.id);
                let ty = names.render(&ty.kind);

                ctx.diagnostic(format!("`{ty}` has no member `{name}`."))
                    .label(
                        at(&access.member.span),
                        format!("`{ty}` is not a type with members"),
                    )
                    .print();
            }

            TyError::InvalidBinaryOperationForType { ty, op, expr } => {
                let is_fn = matches!(ty.kind, TyKind::Fn(_));
                let ty = names.render(&ty.kind);

                let diag = ctx
                    .diagnostic(format!("`{op}` cannot be applied to `{ty}`."))
                    .label(at(&expr.span()), format!("this is `{ty}`"));
                if is_fn && matches!(op, BinOperator::Eq | BinOperator::Ne) {
                    diag.note("function values cannot be compared").print();
                } else {
                    diag.print();
                }
            }

            TyError::InvalidUnaryOperationForType { ty, op, expr } => {
                let ty = names.render(&ty.kind);

                ctx.diagnostic(format!("`{op}` cannot be applied to `{ty}`."))
                    .label(at(&expr.span()), format!("this is `{ty}`"))
                    .print();
            }

            TyError::InvalidCast { from, to, expr } => {
                let from = names.render(&from.kind);
                let to = names.render(&to.kind);

                ctx.diagnostic(format!("`{from}` cannot be cast to `{to}` with `as`."))
                    .label(at(&expr.span()), format!("this is `{from}`"))
                    .note("`as` converts only between `Int`, `Uint` and `Float`")
                    .print();
            }

            TyError::InvalidAssignOperation { ass } => {
                ctx.diagnostic("This expression cannot be assigned to.")
                    .label(
                        at(&ass.span),
                        "only a variable or a struct member is assignable",
                    )
                    .print();
            }

            TyError::FnArgLenMismatched(callee, caller) => {
                ctx.diagnostic(format!(
                    "This call takes {} argument(s), but {} were given.",
                    callee.args.len(),
                    caller.args.len()
                ))
                .label(at(fn_ty_span(caller)), "in this call")
                .print();
            }

            TyError::FnGenArgLenMismatched(callee, caller) => {
                ctx.diagnostic(format!(
                    "This call takes {} generic argument(s), but {} were given.",
                    callee.genargs.len(),
                    caller.genargs.len()
                ))
                .label(at(fn_ty_span(caller)), "in this call")
                .print();
            }

            TyError::TypeConfliced { t1, t2 } => {
                let n1 = names.render(&t1.kind);
                let n2 = names.render(&t2.kind);

                // `unify` の第 1 引数は要求している側、第 2 引数は実際の型、
                // という向きに呼び出し側を揃えてある。
                let diag = ctx
                    .diagnostic(format!("Expected `{n1}`, but found `{n2}`."))
                    .label(at(&t2.span), format!("this is `{n2}`"));

                // 期待している型がソースに書かれていない場合
                // (`if` の条件に要求する `Bool` など) は、
                // 位置を実際の型から借りている。同じ場所を 2 度指しても仕方がない。
                if t1.span == t2.span {
                    diag.print();
                } else {
                    diag.sub_label(at(&t1.span), format!("`{n1}` is required here"))
                        .print();
                }
            }

            TyError::OccursCheckFailed { ty, .. } => {
                ctx.diagnostic("This type would contain itself.")
                    .label(
                        at(&ty.span),
                        format!(
                            "inferred as `{}`, which refers to itself",
                            names.render(&ty.kind)
                        ),
                    )
                    .print();
            }

            TyError::InsufficientContext => {
                ctx.diagnostic("Not enough context to determine a type.")
                    .print();
            }

            TyError::TypeNotInferable { ty } => {
                let rendered = names.render(&ty.kind);

                ctx.diagnostic(format!(
                    "The type of this expression cannot be determined: `{rendered}`."
                ))
                .label(
                    at(&ty.span),
                    "its type parameters are not determined by anything",
                )
                .note(
                    "a generic value whose type parameters do not appear in its contents \
                     (e.g. a variant without payload) needs them determined by how it is used",
                )
                .print();
            }

            TyError::NotCallable { ty } => {
                let rendered = names.render(&ty.kind);

                ctx.diagnostic(format!(
                    "`{rendered}` is not a function and cannot be called."
                ))
                .label(at(&ty.span), format!("this is `{rendered}`"))
                .print();
            }

            TyError::BoundMethodAsValue { ty, method } => {
                let name = ident_str(&method.id);
                let ty = names.render(&ty.kind);

                ctx.diagnostic(format!(
                    "The method `{name}` cannot be used as a value together with its receiver."
                ))
                .label(at(&method.span), format!("`{name}` is a method of `{ty}`"))
                .note(format!(
                    "a value bound to its receiver would be a closure; \
                     use the associated function `{ty}::{name}` (it takes the receiver as its first argument)"
                ))
                .print();
            }

            TyError::NotAMethod { ty, method } => {
                let name = ident_str(&method.id);
                let ty = names.render(&ty.kind);

                ctx.diagnostic(format!("`{name}` is not a method of `{ty}`."))
                    .label(
                        at(&method.span),
                        "this associated function does not take `self`",
                    )
                    .note(format!("call it as `{ty}::{name}(..)`"))
                    .print();
            }

            TyError::NotDispatchable { ty, method } => {
                let name = ident_str(&method.id);
                let ty = names.render(&ty.kind);

                ctx.diagnostic(format!("`{name}` cannot be called on `{ty}`."))
                    .label(
                        at(&method.span),
                        "this item is not in the trait object's table",
                    )
                    .note(
                        "only methods that take `self`, do not use `Self` elsewhere \
                         and have no generic arguments of their own can be called on `dyn`",
                    )
                    .print();
            }

            TyError::NotCoercibleToDyn { from, to, span } => {
                let from = names.render(&from.kind);
                let to = names.render(&to.kind);

                ctx.diagnostic(format!("`{from}` cannot be turned into `{to}`."))
                    .label(at(span), format!("`{from}` does not implement the trait"))
                    .print();
            }

            TyError::DynTraitNotSatisfied { ty, span } => {
                let ty = names.render(&ty.kind);

                ctx.diagnostic(format!("`{ty}` does not satisfy its own trait."))
                    .label(at(span), format!("`{ty}` is used here"))
                    .note(
                        "a trait object satisfies its trait only when every item of the trait \
                         can be called on it (methods taking `self`, without `Self` elsewhere \
                         and without generic arguments of their own)",
                    )
                    .print();
            }

            TyError::TraitItemAsValue { span } => {
                ctx.diagnostic(
                    "A trait item reached through a generic type cannot be used as a value yet.",
                )
                .label(
                    at(span),
                    "its implementation is decided at monomorphization",
                )
                .note("it can be called directly: `T::item(..)`")
                .print();
            }

            TyError::ReturnTypeRequired { rty } => {
                let ty = names.render(&rty.kind);

                ctx.diagnostic(format!("This function must return `{ty}`."))
                    .label(at(&rty.span), format!("`{ty}` is declared here"))
                    .print();
            }

            TyError::MethodNotFound { ty, method } => {
                let name = ident_str(&method.id);
                let ty = names.render(&ty.kind);

                ctx.diagnostic(format!("`{ty}` has no method `{name}`."))
                    .label(at(&method.span), format!("no method `{name}` on `{ty}`"))
                    .print();
            }

            TyError::MethodNotInScope { ty, method } => {
                let name = ident_str(&method.id);
                let ty = names.render(&ty.kind);

                ctx.diagnostic(format!(
                    "`{name}` is provided by a trait that is not in scope."
                ))
                .label(at(&method.span), format!("`{name}` is used on `{ty}` here"))
                .note("import the trait that implements it to make this method visible")
                .print();
            }

            TyError::TraitBoundNotSatisfied { ty, span, .. } => {
                let ty = names.render(&ty.kind);

                ctx.diagnostic(format!("`{ty}` does not satisfy the required trait."))
                    .label(at(span), format!("`{ty}` is used here"))
                    .note("the generic parameter it is assigned to declares a trait bound")
                    .print();
            }

            TyError::AmbiguousMethod { ty, method } => {
                let name = ident_str(&method.id);
                let ty = names.render(&ty.kind);

                ctx.diagnostic(format!("`{name}` is ambiguous on `{ty}`."))
                    .label(
                        at(&method.span),
                        format!("more than one trait in scope provides `{name}`"),
                    )
                    .print();
            }

            TyError::VariantShapeMismatched {
                declared,
                found,
                span,
            } => {
                ctx.diagnostic(format!(
                    "This variant is declared in {declared} form, but written in {found} form."
                ))
                .label(at(span), format!("write it in {declared} form"))
                .print();
            }

            TyError::VariantFieldCountMismatched {
                expected,
                found,
                span,
            } => {
                ctx.diagnostic(format!(
                    "This variant takes {expected} field(s), but {found} were given."
                ))
                .label(at(span), "here")
                .print();
            }

            TyError::VariantFieldNotFound { field } => {
                let name = ident_str(&field.id);

                ctx.diagnostic(format!("This variant has no field `{name}`."))
                    .label(at(&field.span), format!("no field `{name}`"))
                    .print();
            }

            TyError::VariantFieldInsufficient { missing, span } => {
                let missing = missing
                    .iter()
                    .map(|m| format!("`{}`", ident_str(m)))
                    .collect::<Vec<_>>()
                    .join(", ");

                ctx.diagnostic("Variant is missing fields.")
                    .label(at(span), format!("{missing} not given"))
                    .print();
            }

            TyError::MatchOnNonEnum { ty, span } => {
                let ty = names.render(&ty.kind);

                ctx.diagnostic(format!("`match` needs an enum, but this is `{ty}`."))
                    .label(at(span), format!("this is `{ty}`"))
                    .print();
            }

            TyError::VariantOfAnotherEnum { ty, span } => {
                let ty = names.render(&ty.kind);

                ctx.diagnostic(format!("This pattern is not a variant of `{ty}`."))
                    .label(at(span), format!("`{ty}` is being matched here"))
                    .print();
            }

            TyError::NonExhaustiveMatch { missing, span } => {
                let missing = missing
                    .iter()
                    .map(|m| format!("`{}`", ident_str(m)))
                    .collect::<Vec<_>>()
                    .join(", ");

                ctx.diagnostic("This `match` is not exhaustive.")
                    .label(at(span), format!("{missing} not covered"))
                    .note("add the missing arms, or a `_` arm")
                    .print();
            }

            TyError::UnreachableMatchArm { span } => {
                ctx.diagnostic("This arm is never reached.")
                    .label(at(span), "an earlier arm already covers it")
                    .print();
            }

            TyError::FnVariadicMismatched(f1, f2) => {
                let n1 = names.render(&TyKind::Fn(f1.clone()));
                let n2 = names.render(&TyKind::Fn(f2.clone()));
                ctx.diagnostic(format!("Function types `{n1}` and `{n2}` do not match."))
                    .label(at(fn_ty_span(f2)), "only one of them takes variadic arguments")
                    .note("`fn(T...)` is called with separate arguments, `fn(VarArgs[T])` with one list; they are different types")
                    .print();
            }

            TyError::SpreadToNonVariadic { span } => {
                ctx.diagnostic("This function does not take variadic arguments.")
                    .label(at(span), "`...` spreads a list into variadic arguments")
                    .print();
            }

            TyError::SpreadArgCount { fixed, found, span } => {
                ctx.diagnostic(format!(
                    "A spread must follow exactly {fixed} fixed argument(s), but {found} were given."
                ))
                .label(at(span), "this spread stands for all the variadic arguments")
                .note("values and a spread cannot be mixed in the variadic part")
                .print();
            }

            TyError::MissingLangItem { item } => {
                ctx.diagnostic(format!(
                    "The lang item `{}` is not provided by any package in the dependency graph.",
                    item.key()
                ))
                .note("depend on `std`, or provide it with `[[lang=\"...\"]]`")
                .print();
            }
        }
    }
}

/// エラーが抱えている型を集める。名前を引く対象を知るために使う。
pub(crate) fn error_tys(error: &TyError) -> Vec<&Ty> {
    match error {
        TyError::InvalidStructLiteralOnAliasType { ty, .. }
        | TyError::ExprNotHasMember { ty, .. }
        | TyError::InvalidBinaryOperationForType { ty, .. }
        | TyError::InvalidUnaryOperationForType { ty, .. }
        | TyError::MethodNotFound { ty, .. }
        | TyError::MethodNotInScope { ty, .. }
        | TyError::AmbiguousMethod { ty, .. }
        | TyError::TraitBoundNotSatisfied { ty, .. }
        | TyError::BoundMethodAsValue { ty, .. }
        | TyError::NotAMethod { ty, .. }
        | TyError::NotDispatchable { ty, .. }
        | TyError::DynTraitNotSatisfied { ty, .. }
        | TyError::OccursCheckFailed { ty, .. } => vec![ty],
        TyError::NotCoercibleToDyn { from, to, .. } => vec![from, to],

        TyError::TypeConfliced { t1, t2 } => vec![t1, t2],
        TyError::InvalidCast { from, to, .. } => vec![from, to],
        TyError::MatchOnNonEnum { ty, .. } | TyError::VariantOfAnotherEnum { ty, .. } => vec![ty],
        TyError::ReturnTypeRequired { rty } => vec![rty],

        TyError::FnArgLenMismatched(f1, f2)
        | TyError::FnGenArgLenMismatched(f1, f2)
        | TyError::FnVariadicMismatched(f1, f2) => f1
            .args
            .iter()
            .chain(std::iter::once(f1.rty.as_ref()))
            .chain(f2.args.iter())
            .chain(std::iter::once(f2.rty.as_ref()))
            .collect(),

        TyError::VariantShapeMismatched { .. }
        | TyError::VariantFieldCountMismatched { .. }
        | TyError::VariantFieldNotFound { .. }
        | TyError::VariantFieldInsufficient { .. }
        | TyError::NonExhaustiveMatch { .. }
        | TyError::UnreachableMatchArm { .. }
        | TyError::StructLiteralMemberConfliced { .. }
        | TyError::StructLiteralAssignToInexsistentMember { .. }
        | TyError::StructLiteralMemberInsufficient { .. }
        | TyError::StructNotHasMember { .. }
        | TyError::InvisibleFieldInLiteral { .. }
        | TyError::InvalidAssignOperation { .. }
        | TyError::InsufficientContext
        | TyError::TraitItemAsValue { .. }
        | TyError::SpreadToNonVariadic { .. }
        | TyError::SpreadArgCount { .. }
        | TyError::MissingLangItem { .. } => Vec::new(),

        TyError::TypeNotInferable { ty }
        | TyError::NotCallable { ty }
        | TyError::InvisibleMember { ty, .. } => vec![ty.as_ref()],
    }
}

/// エラーが型そのものではなく [`TyDefId`] で抱えている型。
/// エラーが名前を見せる trait。
pub(crate) fn error_trait_def_ids(error: &TyError) -> Vec<biwac_span::TraitDefId> {
    match error {
        TyError::TraitBoundNotSatisfied { trait_def_id, .. } => vec![*trait_def_id],
        _ => Vec::new(),
    }
}

pub(crate) fn error_ty_def_ids(error: &TyError) -> Vec<TyDefId> {
    match error {
        TyError::StructLiteralAssignToInexsistentMember { def_id, .. } => vec![**def_id],
        TyError::StructNotHasMember { def_id, .. } => vec![*def_id],
        TyError::InvisibleFieldInLiteral { def_id, .. } => vec![*def_id],
        _ => Vec::new(),
    }
}
