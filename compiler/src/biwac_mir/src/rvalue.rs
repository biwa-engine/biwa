use biwac_span::{TyDefId, ValDefId};

use biwac_base::InternedIdent;

use crate::{GenArgs, Place};

/// 1 つの値を作る計算。
#[derive(Debug, Clone)]
pub enum Rvalue {
    /// そのまま使う。
    Use(Operand),

    BinaryOp(BinOp, Operand, Operand),

    UnaryOp(UnOp, Operand),

    /// 数値の型の変換 (`x as T`)。変換元の型は被演算子の型で決まる。
    ///
    /// いまは `Int` / `Uint` / `Float` どうしだけ。意味は Rust の `as` と同じで、
    /// 整数どうしはビット列をそのまま、浮動小数点から整数へは 0 方向への切り捨てで飽和する
    /// (`NaN` は 0)。
    Cast(Operand, biwac_hir::Ty),

    /// struct literal と enum のバリアント構築。
    ///
    /// フィールドは名前と値の組で持つ。
    /// struct はメンバ名の順、enum のバリアントは**宣言順**に正規化する
    /// (バリアントのフィールドは位置で対応するので並べ替えられない)。
    Aggregate(AggregateKind, Vec<(InternedIdent, Operand)>),

    /// enum のタグを読む。
    ///
    /// `match` はこれを `SwitchInt` の判別値に使う。
    Discriminant(Place),

    /// 要素の型が `.0` の列 `Array[.0]` (lang item `array`) を、被演算子を並べて作る。
    ///
    /// 可変長引数の呼び出しが、可変長の部分をまとめるのに使う (wasm では `array.new_fixed`)。
    Array(biwac_hir::Ty, Vec<Operand>),

    /// 値を trait object にする (`docs/trait-object.md`)。`.1` は元の値の型、`.2` は `dyn Trait` の型。
    ///
    /// 単相化が (元の型, trait) の組の vtable を作る。元の型が単相化で `dyn` そのものになったら
    /// (`T := dyn Trait`)、単相化が [`Rvalue::Use`] に置き換える。
    DynCoerce(Operand, biwac_hir::Ty, biwac_hir::Ty),
}

/// 何を組み立てるか。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AggregateKind {
    Struct(TyDefId),
    /// (enum の型, 宣言順の添字)。添字がそのままタグの値になる。
    Enum(TyDefId, u32),
}

impl AggregateKind {
    pub fn def_id(&self) -> TyDefId {
        match self {
            Self::Struct(def_id) | Self::Enum(def_id, _) => *def_id,
        }
    }
}

/// 計算の入力。
///
/// rustc の `Copy` / `Move` の区別は持たない。
/// biwa には所有権が無く、区別が意味を持たないためである。
#[derive(Debug, Clone)]
pub enum Operand {
    Place(Place),
    Const(Const),
}

impl Operand {
    pub fn from_local(local: crate::Local) -> Self {
        Self::Place(Place::from_local(local))
    }
}

#[derive(Debug, Clone)]
pub enum Const {
    Int(i64),
    /// `Uint` の値。整数リテラルの型が `Uint` に決まったもの。
    Uint(u64),
    Float(f64),
    Bool(bool),

    /// 値を返さないこと。`Void` 型の場所への代入に使う。
    Void,

    /// 文字列リテラル。実体は [`StringPool`] にある。
    Str(StrId),

    /// 関数そのものを値として扱うとき。
    ///
    /// `genargs` は [`crate::Callee::Direct`] と同じ意味である。
    FnDef(ValDefId, GenArgs),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    BitAnd,
    BitOr,
    BitXor,
    /// 左シフト。シフト量は下位 5 bit を使う (wasm と同じ)。
    Shl,
    /// 右シフト。左辺が `Int` なら算術シフト、`Uint` なら論理シフト。
    Shr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    /// `Bool` の論理否定。
    Not,
}

/// 文字列リテラルの番号。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StrId(u32);

impl StrId {
    #[inline]
    pub fn index(&self) -> usize {
        self.0 as usize
    }

    #[inline]
    pub fn value(&self) -> u32 {
        self.0
    }
}

/// パッケージ内の文字列リテラルの集合。
///
/// 同じ内容のリテラルは 1 つにまとめる。
#[derive(Debug, Clone, Default)]
pub struct StringPool {
    strings: Vec<String>,
}

impl StringPool {
    pub fn intern(&mut self, s: &str) -> StrId {
        if let Some(idx) = self.strings.iter().position(|existing| existing == s) {
            return StrId(idx as u32);
        }
        let idx = self.strings.len() as u32;
        self.strings.push(s.to_string());
        StrId(idx)
    }

    /// 索引から [`StrId`] を引く。ディスク形式から読み戻すのに使う。
    pub fn id(&self, idx: u32) -> Option<StrId> {
        ((idx as usize) < self.strings.len()).then_some(StrId(idx))
    }

    pub fn get(&self, id: StrId) -> Option<&str> {
        self.strings.get(id.index()).map(|s| s.as_str())
    }

    pub fn iter(&self) -> impl Iterator<Item = (StrId, &str)> + use<'_> {
        self.strings
            .iter()
            .enumerate()
            .map(|(i, s)| (StrId(i as u32), s.as_str()))
    }

    pub fn len(&self) -> usize {
        self.strings.len()
    }

    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }
}
