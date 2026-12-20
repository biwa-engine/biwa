use std::collections::HashMap;

use biwac_ast::VariantShape;
use biwac_base::InternedIdent;
use biwac_span::{
    GenDefId, LocalGenDefId, Span, TraitAssocDefId, TraitDefId, TyDefId, VarId, VariantDefId,
};

use crate::{DecledVar, Expr, ExprId, Ident, Stmt, Ty, Visibility};

// 値名前空間のシンボル
#[derive(Debug, Clone)]
pub enum ValDefKind {
    Fn(Box<FnDef>),
    Native(Box<NativeFnDef>),
    NovelScene(Box<NovelSceneDef>),
    // ExternalFn(Box<FnSignature>),
}

// impl block 内での
// 値名前空間のシンボル
#[derive(Debug, Clone)]
pub enum AssocValDefKind {
    Fn(Box<FnDef>),
    NativeFn(Box<NativeFnDef>),
}

/// function and method
#[derive(Debug, Clone)]
pub struct FnDef {
    pub name: Ident,
    pub vis: Visibility,

    // signature
    pub signature: FnSignature,

    // body
    // needs type inferrence
    pub body: FnBody,

    // 型推論された結果の式に対する型が記録される
    pub expr_tys: HashMap<ExprId, Ty>,
    pub var_tys: HashMap<VarId, Ty>,

    // 呼び出し式ごとの、呼び先のジェネリック型への割り当て。
    //
    // 単相化 (monomorphization) を行うターゲットでは、
    // 呼び出し位置でどの型が代入されたのかを知る必要がある。
    // 推論の途中でしか計算されない情報なので、ここに残しておく。
    //
    // 位置ではなく LocalGenDefId との組で持つのは、
    // 具体化が Ty::embody_by_loc_gen_ty_id で行われるためである。
    // LocalGenDefId 順に並ぶ。
    pub call_genargs: HashMap<ExprId, Vec<(LocalGenDefId, Ty)>>,

    // trait 越しの呼び出し (`MethodTarget::Trait` / `CallTarget::TraitItem`) ごとの、
    // trait のジェネリック引数 (`Into[A]` の `[A]`)。
    //
    // 単相化が、同じ trait の impl のうちどれを呼ぶかを選ぶのに使う
    // (`impl W: Into[A]` と `impl W: Into[B]` は trait の引数でしか区別できない)。
    // 受け手がジェネリック引数なら制限に書かれた引数、具体の型なら推論で決まった引数。
    pub call_trait_genargs: HashMap<ExprId, Vec<Ty>>,

    // trait object への変換 (`docs/trait-object.md`)。式 → 変換先の `dyn Trait` の型。
    //
    // `expr_tys` の型は変換前の値の型のままで、MIR の構築がここを見て `DynCoerce` を挟む。
    pub coercions: HashMap<ExprId, Ty>,
}

#[derive(Debug, Clone)]
pub struct FnArgDecl {
    pub id: Ident,
    pub ty: Ty,
    pub var_id: VarId,
}

// ```
//  fn foo[T](x: T, y: Int) -> Bar[T] { ... }
//        ^^^^^^^^^^^^^^^^^^^^^^^^^^^
//        signature
// ```
#[derive(Debug, Clone)]
pub struct FnSignature {
    /// 引数。メソッドなら**先頭が `self`** である。
    ///
    /// メソッドは「第一引数が `self` の関連関数」として扱う
    /// (`docs/function-as-the-first-class-type.md`)。
    /// `Foo::bar(x, a)` と呼べ、`Foo::bar` を `fn(Foo, A) -> B` の値として使えるのはこのため。
    /// `self` の引数の `var_id` は [`biwac_span::VarId::SELF_VARIABLE`]。
    pub args: Vec<FnArgDecl>,

    /// 第一引数が `self` か (メソッドか)。
    ///
    /// `x.bar(..)` で呼べるのはこれが真のものだけである。
    /// また trait の宣言と実装の突き合わせでは、`self` の型は比べない
    /// (宣言の `Self` は実装の対象型そのものなので)。
    pub has_self: bool,

    /// 最後の引数が可変長引数か (`fn f(xs: T...)`)。
    ///
    /// 真なら `args` の最後の型は `VarArgs[T]` (lang item `varargs`) である。
    pub variadic: bool,

    /// この関数を持つ impl ブロックの対象型。
    ///
    /// `self` の型と違い、レシーバを取らない関連関数でも入る。
    /// impl ブロックの外で定義された関数では `None`。
    ///
    /// ```text
    /// impl[P] Character[P] {
    ///   fn new(..) -> Self { .. }   // has_self: false, impl_self_ty: Some(Character[P])
    ///   fn appear(self) { .. }      // has_self: true (args[0]: Character[P]), impl_self_ty: 同上
    /// }
    /// ```
    ///
    /// 呼び出し位置に書かれた型 ([`crate::VarIdKind::Assoc`] の `self_ty`) と
    /// 単一化して、impl ブロックのジェネリック引数を決めるために使う。
    pub impl_self_ty: Option<Ty>,

    // if the function does not return value ( = void function),
    // Ty::Void
    pub rty: Ty,

    pub genargs: Vec<GenArgDef>,

    /// この関数を持つ impl ブロックのジェネリック引数の宣言。
    ///
    /// `genargs` は関数自身のぶんだけを持つ。
    /// 呼び出し位置で制限を検査するには impl ブロックのぶんも要るので、
    /// シグニチャから辿れるところに置いてある。
    ///
    /// 並びは常に `impl_genargs ++ genargs` で扱う
    /// (`.biwameta` もこの順で 1 本に並べて書く)。
    pub impl_genargs: Vec<GenArgDef>,

    pub span: Span,
}

impl FnSignature {
    /// この関数から見えるジェネリック引数の宣言。
    /// impl ブロックのぶんが先である。
    pub fn all_genargs(&self) -> impl Iterator<Item = &GenArgDef> {
        self.impl_genargs.iter().chain(self.genargs.iter())
    }

    /// メソッドなら `self` の型。
    pub fn self_ty(&self) -> Option<&Ty> {
        self.has_self.then(|| &self.args[0].ty)
    }

    /// `self` を除いた引数 (呼び出しの括弧の中に書く引数)。
    pub fn explicit_args(&self) -> &[FnArgDecl] {
        if self.has_self {
            &self.args[1..]
        } else {
            &self.args
        }
    }
}

#[derive(Debug, Clone)]
pub struct FnBody {
    pub stmts: Vec<Stmt>,
    pub expr: Option<Expr>,

    // VarId for the self receiver (Some for methods, None otherwise)
    pub self_var_id: Option<VarId>,

    // 関数内で宣言された変数のマップ (includes args and self)
    pub vars: HashMap<VarId, DecledVar>,
}

#[derive(Debug, Clone)]
pub struct NativeFnDef {
    pub name: Ident,
    pub vis: Visibility,

    // signature
    pub signature: FnSignature,

    pub native_body: String,

    pub native_span: Span,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct NativeFnArgDecl {
    pub ty: Ty,
    pub id: Ident,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct DecledArg {
    pub id: VarId,
}

// 各種の型の定義
// e.g.) struct, enum
#[derive(Debug, Clone)]
pub enum TyDefKind {
    Struct(Box<StructDef>),
    Enum(Box<EnumDef>),
    NativeTypeAlias(Box<NativeTypeAliasDef>),
}

#[derive(Debug, Clone)]
pub struct StructDef {
    pub name: Ident,
    pub vis: Visibility,

    pub members: HashMap<InternedIdent, Ty>,
    /// メンバの可視性。`members` と同じ名前を持つ。
    pub member_vis: HashMap<InternedIdent, Visibility>,
    pub genargs: Vec<GenDefId>,
    // TODO: その他各種情報
}

#[derive(Debug, Clone)]
pub struct EnumDef {
    pub name: Ident,
    /// variant (とそのフィールド) も常にこの可視性になる。
    pub vis: Visibility,

    /// 宣言順。添字がそのままタグの値になるので、並べ替えてはならない。
    pub variants: Vec<VariantDef>,
    pub genargs: Vec<GenDefId>,
}

impl EnumDef {
    pub fn variant_of(&self, def_id: &VariantDefId) -> Option<(u32, &VariantDef)> {
        self.variants
            .iter()
            .enumerate()
            .find(|(_, v)| v.def_id == *def_id)
            .map(|(i, v)| (i as u32, v))
    }
}

#[derive(Debug, Clone)]
pub struct VariantDef {
    pub name: Ident,
    pub def_id: VariantDefId,
    pub shape: VariantShape,

    /// 宣言順。タプル形式は `_0`, `_1` に正規化済みである。
    /// 名前を持つ形に揃えてあるので、MIR も backend も struct と同じ経路を通れる。
    pub fields: Vec<(Ident, Ty)>,
}

/// バリアントが `Hir` のどこに属するか。
///
/// `VariantDefId` からは親の enum も添字も分からないので、逆引き表を持つ。
/// `Color::Red` ならパスから親を辿れるが、
/// `import ..::Color::Red;` して `Red` と書いた形では辿れないためである。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VariantOwner {
    pub enum_def_id: TyDefId,
    /// 宣言順の添字。そのままタグの値になる。
    pub index: u32,
}

#[derive(Debug, Clone)]
pub struct TypeAliasDef {
    pub name: Ident,
    pub vis: Visibility,

    pub genargs: Vec<GenDefId>,
    pub right: Ty,
}

#[derive(Debug, Clone)]
pub struct NativeTypeAliasDef {
    pub name: Ident,
    pub vis: Visibility,
    pub genargs: Vec<Ident>,
    pub native: String,
    pub native_span: Span,
}

//  ```biwa
//  trait Foo[T] {
//    fn bar(self, x: Int) -> T;
//
//    fn baz(t: T) -> Self;
//  }
//  ```
#[derive(Debug, Clone)]
pub struct TraitDef {
    pub name: Ident,
    /// 項目と trait impl の項目も常にこの可視性になる。
    pub vis: Visibility,

    /// `Self` を表す暗黙のジェネリック引数。
    ///
    /// trait の宣言の中では `Self` はまだ何の型でもないので、
    /// 型引数として扱っておき、impl 側の検査で実装対象の型に置き換える
    /// (`Ty::embody_by_gen_ty_id` がそのまま使える)。
    /// `genargs` には含めない。
    pub self_gen: GenDefId,

    /// 宣言順。添字がそのまま [`TraitAssocOwner::index`] になるので、
    /// 並べ替えてはならない (`.biwameta` にも順序が出る)。
    pub items: Vec<TraitItemDef>,
    pub genargs: Vec<GenDefId>,
    /// 関連型の宣言 (`type Item;`、`type Iter: Iterator;`)。宣言順。
    pub assoc_tys: Vec<TraitAssocTyDef>,
}

/// trait の関連型の宣言。
#[derive(Debug, Clone)]
pub struct TraitAssocTyDef {
    pub name: Ident,
    /// 関連型が満たすべき制限。制限の中の `Self` は trait の `self_gen` で表す。
    pub bounds: Vec<crate::TraitCond>,
}

impl TraitDef {
    /// 関連型の宣言を名前で引く。
    pub fn assoc_ty(&self, name: &InternedIdent) -> Option<&TraitAssocTyDef> {
        self.assoc_tys.iter().find(|a| a.name.id == *name)
    }

    pub fn item(&self, name: &InternedIdent) -> Option<(u32, &TraitItemDef)> {
        self.items
            .iter()
            .enumerate()
            .find(|(_, i)| i.name.id == *name)
            .map(|(idx, i)| (idx as u32, i))
    }

    /// その項目を trait object (`dyn Trait`) の上で呼べるか (vtable に載るか)。
    ///
    /// 呼べるのは、`self` を取り、`self` 以外の引数と戻り値に `Self` が現れず、
    /// 項目自身のジェネリック引数を持たないメソッドである。それ以外の項目は vtable から外す
    /// (`docs/trait-object.md`)。外した項目は dyn の上では呼べない。
    pub fn is_dispatchable(&self, item: &TraitItemDef) -> bool {
        let sig = &item.signature;
        sig.has_self
            && sig.genargs.is_empty()
            && !sig
                .explicit_args()
                .iter()
                .any(|a| mentions_gen(&a.ty, self.self_gen))
            && !mentions_gen(&sig.rty, self.self_gen)
    }

    /// vtable に載る項目の、`items` での添字。並びが vtable の並び (slot) になる。
    pub fn vtable_items(&self) -> Vec<usize> {
        self.items
            .iter()
            .enumerate()
            .filter(|(_, i)| self.is_dispatchable(i))
            .map(|(idx, _)| idx)
            .collect()
    }

    /// 全項目が dyn の上で呼べるか。真のときだけ `dyn Trait` が `Trait` を満たす。
    pub fn is_fully_dispatchable(&self) -> bool {
        self.items.iter().all(|i| self.is_dispatchable(i))
    }
}

/// 型に、ジェネリック引数 `gen` (trait の `Self` など) が現れるか。
fn mentions_gen(ty: &Ty, gen_id: GenDefId) -> bool {
    use crate::TyKind;
    match &ty.kind {
        TyKind::Gen(g) => *g == gen_id,
        TyKind::Defined(dt) => dt.genargs.iter().any(|t| mentions_gen(t, gen_id)),
        TyKind::Fn(f) => {
            f.args.iter().any(|t| mentions_gen(t, gen_id)) || mentions_gen(&f.rty, gen_id)
        }
        TyKind::Proj(p) => {
            mentions_gen(&p.base, gen_id) || p.trait_genargs.iter().any(|t| mentions_gen(t, gen_id))
        }
        TyKind::Dyn(d) => d.genargs.iter().any(|t| mentions_gen(t, gen_id)),
        _ => false,
    }
}

/// trait が宣言した 1 つの項目。本体は持たない。
#[derive(Debug, Clone)]
pub struct TraitItemDef {
    pub name: Ident,
    pub def_id: TraitAssocDefId,
    /// `self_ty` が `Some` ならメソッド形式である。
    /// 宣言の中の `Self` は [`TraitDef::self_gen`] の
    /// [`crate::TyKind::Gen`] になっている。
    pub signature: FnSignature,
}

/// trait の項目が `Hir` のどこに属するか。
///
/// [`TraitAssocDefId`] からは親も添字も分からないので逆引き表を持つ。
/// [`crate::VariantOwner`] と同じ扱いである。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TraitAssocOwner {
    pub trait_def_id: TraitDefId,
    /// 宣言順の添字。
    pub index: u32,
}

//  ```biwa
//  impl[T, U: A[T] && B[T]] Foo[U] { ... }
//  //         ^^^^    ^^^^ trait condition
//  ```
#[derive(Debug, Clone)]
pub struct TraitCond {
    pub def_id: TraitDefId,
    pub genargs: Vec<Ty>,
    /// 制限が書かれた位置。満たされないときの下線に使う。
    pub span: Span,
}

/// ジェネリック引数の**宣言**。
///
/// 名前・id・制限が 1 か所にまとまる。
#[derive(Debug, Clone)]
pub struct GenArgDef {
    pub name: Ident,
    pub def_id: LocalGenDefId,
    /// この引数に付いた制限。無ければ空。
    pub bounds: Vec<TraitCond>,
}

impl GenArgDef {
    /// 制限を持たない宣言。
    pub fn plain(name: Ident, def_id: LocalGenDefId) -> Self {
        Self {
            name,
            def_id,
            bounds: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct NativeCode {
    pub native: String,
    pub native_span: Span,
}

#[derive(Debug, Clone)]
pub struct NovelSceneDef {
    pub name: Ident,
    pub vis: Visibility,

    // signature
    // ただし、
    // (std::game::Game[_]) -> std::game::Game[_]
    // である必要がある
    // これは登録時に検査される
    pub signature: FnSignature,

    // body
    // needs type inferrence
    pub body: FnBody,

    // 型推論された結果の式に対する型が記録される
    pub expr_tys: HashMap<ExprId, Ty>,
    pub var_tys: HashMap<VarId, Ty>,

    // FnDef と同じ。
    pub call_genargs: HashMap<ExprId, Vec<(LocalGenDefId, Ty)>>,
    pub call_trait_genargs: HashMap<ExprId, Vec<Ty>>,
    pub coercions: HashMap<ExprId, Ty>,
}

impl FnDef {
    pub fn new(name: Ident, vis: Visibility, signature: FnSignature, body: FnBody) -> Self {
        Self {
            name,
            vis,
            signature,
            body,
            expr_tys: HashMap::new(),
            var_tys: HashMap::new(),
            call_genargs: HashMap::new(),
            call_trait_genargs: HashMap::new(),
            coercions: HashMap::new(),
        }
    }
}

impl NativeFnDef {
    pub fn new(
        name: Ident,
        vis: Visibility,
        native_span: Span,
        span: Span,
        native_body: String,
        signature: FnSignature,
    ) -> Self {
        Self {
            name,
            vis,
            signature,
            native_body,
            native_span,
            span,
        }
    }
}

impl From<&biwac_ast::NativeCode> for NativeCode {
    fn from(value: &biwac_ast::NativeCode) -> Self {
        Self {
            native: value.native.clone(),
            native_span: value.native_span.clone(),
        }
    }
}

impl NovelSceneDef {
    pub fn new(name: Ident, vis: Visibility, signature: FnSignature, body: FnBody) -> Self {
        Self {
            name,
            vis,
            signature,
            body,
            expr_tys: HashMap::new(),
            var_tys: HashMap::new(),
            call_genargs: HashMap::new(),
            call_trait_genargs: HashMap::new(),
            coercions: HashMap::new(),
        }
    }
}
