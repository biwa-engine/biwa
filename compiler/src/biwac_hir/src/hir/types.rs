use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use biwac_span::{GenDefId, LocalGenDefId, Span, TyDefId};

use crate::FnSignature;

// Ty は 型 を表す
// ただし、型の種類そのものは TyKind が表し、
// Ty は型エラー発生時にその場所を提示するために、
// span を持つ
//
// span の位置は以下のようになる
// - シグニチャやアノテーションで型が明示されている場合はその位置を
// - 式の型について言及したい場合は、式そのもののspanを
// 指す。
//
//  ```biwa
//  fn foo[T](x: Int, y: T) -> Bool {
//         ^     ^^^     ^     ^^^^
//
//      let a: Float = bar();
//             ^^^^^   ^^^^^
//
//      baz(a)
//          ^  // ここで型エラーの場合 fn baz() のシグニチャ側も指される
//  }
//  ```
#[derive(Debug, Clone)]
pub struct Ty {
    pub kind: TyKind,
    pub span: Span,
}

impl PartialEq for Ty {
    // TyKind が一致していれば ==
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
    }
}

impl Eq for Ty {}

impl Hash for Ty {
    // TyKind のみhash計算に利用
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.kind.hash(state);
    }
}

// TyKind はAST以降各種の検査を行う上での 型 の種類 を表す
//  1. 名前解決(biwac_name_resolver)によって、はじめてTyKindの形で現れる
//      この時点で本来明示的に型が書かれる部分は具体な型が(fnの定義, structのメンバの定義など)、
//      そうでない部分は推論の必要性を表す型などが割り当てられる
//  2. 型推論(biwac_type_inferrer)によって、すべてからTyKind::Infer(InferTy)が取り除かれる
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TyKind {
    Int,
    /// 符号なし 32 bit 整数。wasm では `Int` と同じ `i32` で、演算の命令 (`div_u` など) だけが違う。
    Uint,
    Float,
    Bool,

    // Void は関数の戻り値などがない(空である, voidである)ことを表す
    // for function return type
    Void,

    // Fn は関数を表す
    //
    // 以下のようにラムダ関数(無名関数, クロージャ)として定義されたものも、
    // ```
    //  let f = (x, y) -> { x + y };
    // ```
    // 以下のようにグローバルシンボルな関数(関数, 関連関数, メソッド)として定義されたものも、
    // ```
    //  fn foo[T](x: Bar[T], y: Int) -> T { ... }
    // ```
    // いずれも型推論上の計算のための型表現としては FnTy に落とし込まれる
    //
    // なお、ラムダ関数は定義された位置において一意な型であり、ジェネリクスの概念はない
    // 型が書いていなくても多相性があるわけではなく、推論により一意に確定される必要があるだけである
    Fn(FnTy),

    // Defined は定義された型を表す
    // DefinedTy.TyIdでパッケージレベルの文脈から型の具体的な定義を取得できる
    Defined(DefinedTy),

    // Gen は型定義におけるジェネリック型を表す
    //
    // `Foo[T, Int]` のようにジェネリック引数列に型を代入している場合、
    // GenTyId -> TyKind のマップが作られ、メンバなど各種型はそれにより解決される
    // これはその結果解決される型が`Int`のように完全に具体であるか、
    // `T`のようにジェネリック型(`TyKind::LocGen(LocalGenDefId)`)であるか、
    // 推論を必要とする型(`TyKind::Infer(InferTy)`)であるか、
    // にかかわらず機能する
    //
    // e.g.) `T`, `U`
    // ```
    //  struct Foo[T, U] {
    //            ^^^^^^ 定義位置
    //      x: T,
    //         ^ 使用位置の例
    //      y: Bar[U],
    //            ^^^ 使用位置の例
    //      z: Int,
    //  }
    // ```
    Gen(GenDefId),

    // LocGen は(impl block や fn の)ローカルでのジェネリック型を表す
    // impl block レベルでの文脈と,
    // fn レベルでの文脈の、それぞれはそこで定義したジェネリック型のリストを持つ
    // impl block から fn へ実質的な通し番号である GenTyId が順に振られる
    //
    // e.g.) `T`, `U`
    // ```
    //  impl[T] Foo[T, Int] {
    //       ^      ^ 使用位置の例
    //       | 定義位置
    //      fn bar[U](self) -> (T, U) {
    //             ^           ^^^^^^ 使用位置の例
    //             | 定義位置
    //
    //          let x: U = baz;
    //                 ^ 使用位置の例
    //      }
    //  }
    // ```
    LocGen(LocalGenDefId),

    // Infer は型推論で用いられる
    Infer(InferTy),

    /// 関連型の射影 `<base as Trait>::Name` (`T::Item`、`Self::Iter`)。
    ///
    /// 基が具体の型なら、その型の trait impl の `type Name = ..` に正規化される
    /// ([`Ty::normalize_projections`])。基がジェネリック引数 (やその射影) なら単相化まで射影のまま残る。
    Proj(Box<ProjTy>),

    /// trait object `dyn Trait[Args]` (`docs/trait-object.md`)。
    ///
    /// 値は「元の値」と「その型の trait の実装の表 (vtable)」の組で、
    /// メソッドは実行時に表から引いて呼ぶ。関連型を持つ trait はまだ dyn にできない (名前解決が拒む)。
    Dyn(DynTy),
}

/// [`TyKind::Dyn`] の中身。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DynTy {
    pub trait_def_id: biwac_span::TraitDefId,
    /// trait のジェネリック引数 (`dyn Into[String]` の `[String]`)。
    pub genargs: Vec<Ty>,
}

/// [`TyKind::Proj`] の中身。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProjTy {
    pub base: Ty,
    /// `Name` を宣言している trait。名前解決が決める。
    pub trait_def_id: biwac_span::TraitDefId,
    /// その trait のジェネリック引数 (`<T as Add[U]>::Output` の `[U]`)。制限に書かれたものを写す。
    pub trait_genargs: Vec<Ty>,
    /// trait の関連型の宣言順の位置 ([`crate::TraitDef::assoc_tys`] の添字)。
    ///
    /// 名前でなく位置で持つのは、パッケージをまたいでも同じ値になり (`.biwameta` にそのまま書ける)、
    /// 名前の intern に頼らずに済むからである (trait の項目の `TraitAssocOwner::index` と同じ考え方)。
    pub assoc_index: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum InferTy {
    // 型推論の途中で型変数が割り当てられていることを示す
    Var(TyVar),

    // 型がまったく未定で型推論を要することを示す
    Unknown,
}

// DefinedTy は
// ユーザ定義型を使用する側から見て、
// 使用する型情報を保持する
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DefinedTy {
    pub def_id: TyDefId,
    pub genargs: Vec<Ty>, // NOTE: Option ?
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TyVar(usize);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FnTy {
    pub args: Vec<Ty>,

    // if the function does not return value ( = void function),
    // TyKind::Void
    pub rty: Box<Ty>,

    pub genargs: Vec<LocalGenDefId>,

    /// 最後の引数が可変長引数か (`fn(Int, String...) -> R`)。
    ///
    /// 真なら `args` の最後は `VarArgs[T]` (lang item `varargs`) で、呼ぶ側は可変長の部分を
    /// 列にまとめて渡す。`fn(T...)` と `fn(VarArgs[T])` は別の型である (`docs/varargs.md`)。
    pub variadic: bool,
    // グローバルなシンボル(関数、関連関数、メソッド)として定義済みの関数が、
    // 引数や戻り値にジェネリック型が登場する(genargs内にそのLocalGenDefIdがあれば関数自体が多相である)ことを表すためにある
    // なお、ジェネリック引数宣言 genargs: Vec<LocalGenDefId> に登場するLocalGenDefIdが
    // 関数の引数または戻り値に一度以上登場することは保証されなければならない
}

impl TyKind {
    // ジェネリック引数列の重複検査のための重複判定
    //  ```
    //  struct Foo[T, U] { ... }
    //
    //  impl[T, U] Foo[T, U] {
    //                ^^^^^^
    //      fn bar() { ... }
    //         ^^^ 重複(1) Foo[T, Int] も Foo[T, U] に包含される
    //  }
    //
    //  impl[T] Foo[T, Int] {
    //             ^^^^^^^^
    //      fn bar() { ... }
    //         ^^^ 重複(1) Foo[T, Int] も Foo[T, U] に包含される
    //
    //      fn baz() { ... }
    //         ^^^ 重複(2) Foo[Bool, Int] は Foo[T, Int] と Foo[Bool, T] のどちらにも包含される
    //  }
    //
    //  impl[T] Foo[Bool, T] {
    //      fn baz() { ... }
    //         ^^^ 重複(2) Foo[Bool, Int] は Foo[T, Int] と Foo[Bool, T] のどちらにも包含される
    //  }
    //
    //  impl Foo[Int, Float] {
    //      fn qux() { ... }
    //         ^^^ 重複なし
    //  }
    //
    //  impl Foo[Bool, Float] {
    //      fn qux() { ... }
    //         ^^^ 重複なし
    //  }
    //  ```
    /// プリミティブ型の `TyDefId` なら、その種類。
    pub fn from_prim_ty_def_id(def_id: TyDefId) -> Option<Self> {
        Some(match def_id {
            TyDefId::INT_TY_DEF_ID => Self::Int,
            TyDefId::UINT_TY_DEF_ID => Self::Uint,
            TyDefId::FLOAT_TY_DEF_ID => Self::Float,
            TyDefId::BOOL_TY_DEF_ID => Self::Bool,
            TyDefId::VOID_TY_DEF_ID => Self::Void,
            _ => return None,
        })
    }

    pub fn is_duplicated_for_impl_genarg(&self, other: &Self) -> bool {
        self.is_duplicated_for_impl_genarg_with(other, &|_| false)
    }

    /// [`Self::is_duplicated_for_impl_genarg`] と同じだが、`wildcard` が真を返す型は
    /// 何とでも重なるものとして扱う。
    ///
    /// 構造では比べられない型 (名前解決の途中でまだ展開されていない型エイリアスなど) を、
    /// 安全側 (重なる) に倒すのに使う。
    pub fn is_duplicated_for_impl_genarg_with(
        &self,
        other: &Self,
        wildcard: &dyn Fn(&Self) -> bool,
    ) -> bool {
        if wildcard(self) || wildcard(other) {
            return true;
        }
        match (self, other) {
            (Self::Int, Self::Int) => true,
            (Self::Uint, Self::Uint) => true,
            (Self::Float, Self::Float) => true,
            (Self::Bool, Self::Bool) => true,
            (Self::Void, Self::Void) => true,
            (Self::Fn(f1), Self::Fn(f2)) => {
                if f1.genargs.len() == f2.genargs.len() && f1.args.len() == f2.args.len() {
                    // NOTE: 関数のジェネリック引数列はFnTyではVec<LocalGenDefId>として保持しているにすぎず
                    // これを比較することに意味はないので行わない
                    f1.args.iter().zip(f2.args.iter()).all(|(t1, t2)| {
                        t1.kind
                            .is_duplicated_for_impl_genarg_with(&t2.kind, wildcard)
                    }) && f1
                        .rty
                        .kind
                        .is_duplicated_for_impl_genarg_with(&f2.rty.kind, wildcard)
                } else {
                    false
                }
            }
            (Self::Defined(defined_ty), Self::Defined(defined_ty2)) => {
                if defined_ty.def_id == defined_ty2.def_id {
                    if defined_ty.genargs.len() == defined_ty2.genargs.len() {
                        defined_ty
                            .genargs
                            .iter()
                            .zip(defined_ty2.genargs.iter())
                            .all(|(t1, t2)| {
                                t1.kind
                                    .is_duplicated_for_impl_genarg_with(&t2.kind, wildcard)
                            })
                    } else {
                        panic!(
                            "compiler bug: generic arguments length mismatched for the same type"
                        )
                    }
                } else {
                    false
                }
            }
            (Self::Dyn(d1), Self::Dyn(d2)) => {
                d1.trait_def_id == d2.trait_def_id
                    && d1.genargs.len() == d2.genargs.len()
                    && d1.genargs.iter().zip(&d2.genargs).all(|(t1, t2)| {
                        t1.kind
                            .is_duplicated_for_impl_genarg_with(&t2.kind, wildcard)
                    })
            }
            (Self::Gen(_), _) => true, // ジェネリック型がどちらかに含まれている時点で重複
            (_, Self::Gen(_)) => true,
            (Self::LocGen(_), _) => true,
            (_, Self::LocGen(_)) => true,
            (Self::Infer(_), _) => true,
            (_, Self::Infer(_)) => true,
            // 射影は正規化してみるまで何の型か分からないので、安全側に倒す。
            (Self::Proj(_), _) => true,
            (_, Self::Proj(_)) => true,
            // (Self::Infer(_), _) => panic!("compiler bug: inferrence needed type cannot be impled"),
            // (_, Self::Infer(_)) => panic!("compiler bug: inferrence needed type cannot be impled"),
            (_, _) => false,
        }
    }

    // ジェネリック型の具体型への割り当て assigns を受け取り
    // 具体化した型を返す
    fn embody_by_gen_ty_id(self, assigns: &HashMap<GenDefId, Self>) -> Self {
        match self {
            Self::Gen(gid) => {
                if let Some(t) = assigns.get(&gid) {
                    t.clone()
                } else {
                    self
                }
            }
            Self::Fn(fty) => Self::Fn(FnTy {
                args: fty
                    .args
                    .into_iter()
                    .map(|aty| aty.embody_by_gen_ty_id(assigns))
                    .collect(),
                rty: Box::new(fty.rty.embody_by_gen_ty_id(assigns)),
                genargs: fty.genargs,
                variadic: fty.variadic,
            }),
            Self::Defined(defined_ty) => Self::Defined(DefinedTy {
                def_id: defined_ty.def_id,
                genargs: defined_ty
                    .genargs
                    .into_iter()
                    .map(|aty| aty.embody_by_gen_ty_id(assigns))
                    .collect(),
            }),
            Self::Proj(p) => Self::Proj(Box::new(ProjTy {
                base: p.base.embody_by_gen_ty_id(assigns),
                trait_def_id: p.trait_def_id,
                trait_genargs: p
                    .trait_genargs
                    .into_iter()
                    .map(|t| t.embody_by_gen_ty_id(assigns))
                    .collect(),
                assoc_index: p.assoc_index,
            })),
            Self::Dyn(d) => Self::Dyn(DynTy {
                trait_def_id: d.trait_def_id,
                genargs: d
                    .genargs
                    .into_iter()
                    .map(|t| t.embody_by_gen_ty_id(assigns))
                    .collect(),
            }),
            Self::Int
            | Self::Uint
            | Self::Float
            | Self::Bool
            | Self::Void
            | Self::Infer(_)
            | Self::LocGen(_) => self,
        }
    }

    // ジェネリック型の具体型への割り当て assigns を受け取り
    // 具体化した型を返す
    fn embody_by_loc_gen_ty_id(self, assigns: &HashMap<LocalGenDefId, Self>) -> Self {
        match self {
            Self::LocGen(lgid) => {
                if let Some(t) = assigns.get(&lgid) {
                    t.clone()
                } else {
                    self
                }
            }
            Self::Fn(fty) => Self::Fn(FnTy {
                args: fty
                    .args
                    .into_iter()
                    .map(|aty| aty.embody_by_loc_gen_ty_id(assigns))
                    .collect(),
                rty: Box::new(fty.rty.embody_by_loc_gen_ty_id(assigns)),
                genargs: fty.genargs,
                variadic: fty.variadic,
            }),
            Self::Defined(defined_ty) => Self::Defined(DefinedTy {
                def_id: defined_ty.def_id,
                genargs: defined_ty
                    .genargs
                    .into_iter()
                    .map(|aty| aty.embody_by_loc_gen_ty_id(assigns))
                    .collect(),
            }),
            Self::Proj(p) => Self::Proj(Box::new(ProjTy {
                base: p.base.embody_by_loc_gen_ty_id(assigns),
                trait_def_id: p.trait_def_id,
                trait_genargs: p
                    .trait_genargs
                    .into_iter()
                    .map(|t| t.embody_by_loc_gen_ty_id(assigns))
                    .collect(),
                assoc_index: p.assoc_index,
            })),
            Self::Dyn(d) => Self::Dyn(DynTy {
                trait_def_id: d.trait_def_id,
                genargs: d
                    .genargs
                    .into_iter()
                    .map(|t| t.embody_by_loc_gen_ty_id(assigns))
                    .collect(),
            }),
            Self::Int
            | Self::Uint
            | Self::Float
            | Self::Bool
            | Self::Void
            | Self::Infer(_)
            | Self::Gen(_) => self,
        }
    }

    pub fn def_id(&self) -> Option<TyDefId> {
        match self {
            Self::Defined(defined_ty) => Some(defined_ty.def_id),
            Self::Int => Some(TyDefId::INT_TY_DEF_ID),
            Self::Uint => Some(TyDefId::UINT_TY_DEF_ID),
            Self::Float => Some(TyDefId::FLOAT_TY_DEF_ID),
            Self::Bool => Some(TyDefId::BOOL_TY_DEF_ID),
            Self::Void => Some(TyDefId::VOID_TY_DEF_ID),
            Self::Gen(_)
            | Self::LocGen(_)
            | Self::Fn(_)
            | Self::Infer(_)
            | Self::Proj(_)
            | Self::Dyn(_) => None,
        }
    }
}

impl Ty {
    pub fn new(kind: TyKind, span: Span) -> Self {
        Self { kind, span }
    }

    /// 関連型の射影を、引ける限り正規化する。
    ///
    /// `lookup(射影)` (基と trait の引数は正規化済み) が `Some` を返した射影はその型に置き換え、置き換えた先もまた正規化する
    /// (`T::Iter::Item` の内側が決まれば外側も引ける)。引けない射影 (基がジェネリック引数など) は射影のまま残す。
    /// 正規化は「型の trait impl を引く」ことなので、環境を持つ呼び出し側が `lookup` を与える。
    pub fn normalize_projections(self, lookup: &mut dyn FnMut(&ProjTy) -> Option<Ty>) -> Ty {
        let span = self.span;
        let kind = match self.kind {
            TyKind::Proj(p) => {
                let ProjTy {
                    base,
                    trait_def_id,
                    trait_genargs,
                    assoc_index,
                } = *p;
                let proj = ProjTy {
                    base: base.normalize_projections(lookup),
                    trait_def_id,
                    trait_genargs: trait_genargs
                        .into_iter()
                        .map(|t| t.normalize_projections(lookup))
                        .collect(),
                    assoc_index,
                };
                match lookup(&proj) {
                    Some(t) => return t.normalize_projections(lookup),
                    None => TyKind::Proj(Box::new(proj)),
                }
            }
            TyKind::Defined(dt) => TyKind::Defined(DefinedTy {
                def_id: dt.def_id,
                genargs: dt
                    .genargs
                    .into_iter()
                    .map(|t| t.normalize_projections(lookup))
                    .collect(),
            }),
            TyKind::Fn(f) => TyKind::Fn(FnTy {
                args: f
                    .args
                    .into_iter()
                    .map(|t| t.normalize_projections(lookup))
                    .collect(),
                rty: Box::new(f.rty.normalize_projections(lookup)),
                genargs: f.genargs,
                variadic: f.variadic,
            }),
            TyKind::Dyn(d) => TyKind::Dyn(DynTy {
                trait_def_id: d.trait_def_id,
                genargs: d
                    .genargs
                    .into_iter()
                    .map(|t| t.normalize_projections(lookup))
                    .collect(),
            }),
            other => other,
        };
        Ty { kind, span }
    }

    /// 型の中に関連型の射影があるか。
    pub fn contains_proj(&self) -> bool {
        match &self.kind {
            TyKind::Proj(_) => true,
            TyKind::Defined(dt) => dt.genargs.iter().any(Ty::contains_proj),
            TyKind::Fn(f) => f.args.iter().any(Ty::contains_proj) || f.rty.contains_proj(),
            TyKind::Dyn(d) => d.genargs.iter().any(Ty::contains_proj),
            _ => false,
        }
    }

    // ジェネリック型の具体型への割り当て assigns を受け取り
    // 具体化した型を返す
    // span は元のまま、kind のみ具体化する
    pub fn embody_by_gen_ty_id(self, assigns: &HashMap<GenDefId, TyKind>) -> Self {
        Self {
            kind: self.kind.embody_by_gen_ty_id(assigns),
            span: self.span,
        }
    }

    // ジェネリック型の具体型への割り当て assigns を受け取り
    // 具体化した型を返す
    // span は元のまま、kind のみ具体化する
    pub fn embody_by_loc_gen_ty_id(self, assigns: &HashMap<LocalGenDefId, TyKind>) -> Self {
        Self {
            kind: self.kind.embody_by_loc_gen_ty_id(assigns),
            span: self.span,
        }
    }
}

impl FnSignature {
    pub fn as_ty(&self) -> Ty {
        Ty::new(
            TyKind::Fn(FnTy {
                args: self.args.iter().map(|arg| arg.ty.clone()).collect(),
                rty: Box::new(self.rty.clone()),
                genargs: self.genargs.iter().map(|g| g.def_id).collect(),
                variadic: self.variadic,
            }),
            self.span.clone(),
        )
    }
}

impl TyVar {
    pub fn new(id: usize) -> Self {
        Self(id)
    }

    pub fn value(&self) -> usize {
        self.0
    }
}

/// 2 つのジェネリック引数列が重なりうるか。
///
/// 長さが同じで、すべての位置が [`TyKind::is_duplicated_for_impl_genarg`] で重なるとき真。
/// impl どうしの重複 (直接 impl の同じ名前の項目、同じ trait の impl) の判定に使う。
/// 1 つでも重ならない位置があれば、2 つの impl が同じ型に当たることはない。
pub fn genargs_overlap(a: &[Ty], b: &[Ty]) -> bool {
    genargs_overlap_with(a, b, &|_| false)
}

/// [`genargs_overlap`] の、何とでも重なる型を指定できる版
/// ([`TyKind::is_duplicated_for_impl_genarg_with`])。
pub fn genargs_overlap_with(a: &[Ty], b: &[Ty], wildcard: &dyn Fn(&TyKind) -> bool) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(t1, t2)| {
            t1.kind
                .is_duplicated_for_impl_genarg_with(&t2.kind, wildcard)
        })
}
