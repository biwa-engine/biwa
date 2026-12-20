/// .biwameta ファイルのディスク上フォーマット定義
///
/// 物理レイアウト:
///   [MAGIC: 4B][version: u32 LE]
///   [sym_hdr_count: u32][DiskSymbolHeader; sym_hdr_count]
///     └─ 各ヘッダ: [kind: u32][vis: u32][offset: u32][flags: u32]
///   [root_sym_idx: u32]
///   [sym_body_total_bytes: u32][body_data: sym_body_total_bytes B]
///     └─ 各エントリ: [body_size: u32][body: body_size B]
///   [source_file_count: u32][DiskSourceInfo; source_file_count]
///   [string_table_total_bytes: u32][string_data: string_table_total_bytes B]
///     └─ 各文字列: null 終端 UTF-8
///   [lang_item_count: u32][DiskLangItem; lang_item_count]
///   [svh: u64]
///   [dep_svh_count: u32][DiskDepSvh; dep_svh_count]
///   [ext_sym_count: u32][DiskExternalSymbol; ext_sym_count]
use super::codec::{DiskDecode, DiskEncode, DiskVec, impl_u32_newtype_codec};
use crate::error::DepMetadataError;

pub const BIWAC_DEPENDENCY_METADATA_MAGIC: &[u8; 4] = b"bwmt";
pub const BIWAC_DEPENDENCY_METADATA_FORMAT_VERSION: u32 = 21;

// --- インデックス / オフセット型 ---

/// sym_body_data 先頭からのバイトオフセット (body_size プレフィックスを指す)
#[derive(Debug, Clone, Copy)]
pub struct DiskBodyOffset(pub u32);

/// string_table_data 先頭からのバイトオフセット
#[derive(Debug, Clone, Copy)]
pub struct DiskStringOffset(pub u32);

/// source_file_table 内のインデックス
#[derive(Debug, Clone, Copy)]
pub struct DiskFileIndex(pub u32);

/// sym_hdr_table 内のインデックス
#[derive(Debug, Clone, Copy)]
pub struct DiskSymbolIndex(pub u32);

impl_u32_newtype_codec!(DiskBodyOffset);
impl_u32_newtype_codec!(DiskStringOffset);
impl_u32_newtype_codec!(DiskFileIndex);
impl_u32_newtype_codec!(DiskSymbolIndex);

// --- DiskSymbolKind ---

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum DiskSymbolKind {
    Mod = 0,
    Struct = 1,
    Fn = 2,
    NativeTypeAlias = 3,
    Enum = 4,
    /// enum のバリアント。
    ///
    /// バリアント単体を `import` できるように、独立したシンボルにする。
    /// `ExternalChildRef::sym_idx` がそのまま `PackageLocalDefId` になるので、
    /// シンボル番号が無いと `VariantDefId` を組み立てられない。
    Variant = 5,
    /// trait の宣言。
    Trait = 6,
    /// trait が宣言した項目。
    ///
    /// `TraitAssocDefId` を組み立てるのにシンボル番号が要るので、
    /// バリアントと同じく独立したシンボルにする。
    TraitAssoc = 7,
    /// 1 つの trait impl ブロック。
    ///
    /// 対象の型が別パッケージのこともあるので、
    /// 型のシンボルからは辿れない。読む側はシンボル表を走査して集める。
    TraitImpl = 8,
    /// 型エイリアス (`type IntFn = fn(Int) -> Int;`)。
    ///
    /// 依存元は名前解決でこれを型として引き、HIR の段で右辺に展開する。
    /// 右辺は書き出す時点で展開済み (他のエイリアスを含まない)。
    TypeAlias = 9,
}

impl TryFrom<u32> for DiskSymbolKind {
    type Error = DepMetadataError;
    fn try_from(v: u32) -> Result<Self, Self::Error> {
        match v {
            0 => Ok(Self::Mod),
            1 => Ok(Self::Struct),
            2 => Ok(Self::Fn),
            3 => Ok(Self::NativeTypeAlias),
            4 => Ok(Self::Enum),
            5 => Ok(Self::Variant),
            6 => Ok(Self::Trait),
            7 => Ok(Self::TraitAssoc),
            8 => Ok(Self::TraitImpl),
            9 => Ok(Self::TypeAlias),
            _ => Err(DepMetadataError::UnknownSymbolKind(v)),
        }
    }
}

// --- DiskVisibility ---

/// 書かれた可視性 (`biwac_hir::DeclaredVisibility`)。
///
/// シンボルヘッダと struct のメンバが持つ。可視性を書けない項目は持ち主と同じものを書く
/// (variant は enum、trait の項目と trait impl の項目は trait)。
/// trait impl ブロックそのもの (`TraitImpl`) は名前で引かれないので `Public` を書く。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum DiskVisibility {
    Private = 0,
    SuperModulePublic = 1, // pub(super)
    PackagePublic = 2,     // pub(package)
    Public = 3,            // pub
}

impl From<biwac_hir::DeclaredVisibility> for DiskVisibility {
    fn from(value: biwac_hir::DeclaredVisibility) -> Self {
        match value {
            biwac_hir::DeclaredVisibility::Private => Self::Private,
            biwac_hir::DeclaredVisibility::Super => Self::SuperModulePublic,
            biwac_hir::DeclaredVisibility::Package => Self::PackagePublic,
            biwac_hir::DeclaredVisibility::Public => Self::Public,
        }
    }
}

impl From<DiskVisibility> for biwac_hir::DeclaredVisibility {
    fn from(value: DiskVisibility) -> Self {
        match value {
            DiskVisibility::Private => Self::Private,
            DiskVisibility::SuperModulePublic => Self::Super,
            DiskVisibility::PackagePublic => Self::Package,
            DiskVisibility::Public => Self::Public,
        }
    }
}

impl TryFrom<u32> for DiskVisibility {
    type Error = DepMetadataError;
    fn try_from(v: u32) -> Result<Self, Self::Error> {
        match v {
            0 => Ok(Self::Private),
            1 => Ok(Self::SuperModulePublic),
            2 => Ok(Self::PackagePublic),
            3 => Ok(Self::Public),
            _ => Err(DepMetadataError::UnknownVisibility(v)),
        }
    }
}

// --- DiskSymbolHeader (固定長 16B) ---
//
// sym_hdr_table の各エントリ。固定長なので O(1) ランダムアクセス可能。

/// `[[host_export="..."]]` が付いた関数であることを示す [`DiskSymbolHeader::flags`] のビット。
///
/// 依存側はボディをデコードせずにヘッダの走査だけで host export を拾える。
/// export 名そのものは [`DiskFnData::host_export`] にある。
pub const SYMBOL_FLAG_HOST_EXPORT: u32 = 1 << 0;

/// scene (`scene foo(..) {{ .. }}`) であることを示す [`DiskSymbolHeader::flags`] のビット。
///
/// 依存側は、依存の scene を値として使う位置を `scene_new(id, version, ..)` に置き換えるのに使う
/// (`biwac_scene`)。版は [`DiskFnData::def_raw_code`] から作る。
pub const SYMBOL_FLAG_SCENE: u32 = 1 << 1;

#[derive(Debug, Clone, Copy)]
pub struct DiskSymbolHeader {
    pub kind: u32,              // DiskSymbolKind として解釈
    pub vis: u32,               // DiskVisibility として解釈
    pub offset: DiskBodyOffset, // sym_body_data 内の body_size プレフィックスへのオフセット
    pub flags: u32,             // SYMBOL_FLAG_* のビット集合
}

impl DiskSymbolHeader {
    pub const BYTE_SIZE: usize = 16;

    pub fn is_host_export(&self) -> bool {
        self.flags & SYMBOL_FLAG_HOST_EXPORT != 0
    }

    pub fn is_scene(&self) -> bool {
        self.flags & SYMBOL_FLAG_SCENE != 0
    }

    pub fn kind(&self) -> Result<DiskSymbolKind, DepMetadataError> {
        DiskSymbolKind::try_from(self.kind)
    }

    pub fn vis(&self) -> Result<DiskVisibility, DepMetadataError> {
        DiskVisibility::try_from(self.vis)
    }
}

impl DiskDecode for DiskSymbolHeader {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        if bytes.len() < Self::BYTE_SIZE {
            return Err(DepMetadataError::UnexpectedEnd {
                needed: Self::BYTE_SIZE,
                available: bytes.len(),
            });
        }
        Ok((
            Self {
                kind: u32::from_le_bytes(bytes[0..4].try_into().unwrap()),
                vis: u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
                offset: DiskBodyOffset(u32::from_le_bytes(bytes[8..12].try_into().unwrap())),
                flags: u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
            },
            Self::BYTE_SIZE,
        ))
    }
}

impl DiskEncode for DiskSymbolHeader {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.kind.encode(buf);
        self.vis.encode(buf);
        self.offset.encode(buf);
        self.flags.encode(buf);
    }
}

// --- DiskSpan (固定長 12B) ---

#[derive(Debug, Clone, Copy)]
pub struct DiskSpan {
    pub file: DiskFileIndex,
    pub begin: u32,
    pub end: u32,
}

impl DiskSpan {
    pub const BYTE_SIZE: usize = 12;
}

impl DiskDecode for DiskSpan {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        if bytes.len() < Self::BYTE_SIZE {
            return Err(DepMetadataError::UnexpectedEnd {
                needed: Self::BYTE_SIZE,
                available: bytes.len(),
            });
        }
        Ok((
            Self {
                file: DiskFileIndex(u32::from_le_bytes(bytes[0..4].try_into().unwrap())),
                begin: u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
                end: u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            },
            Self::BYTE_SIZE,
        ))
    }
}

impl DiskEncode for DiskSpan {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.file.encode(buf);
        self.begin.encode(buf);
        self.end.encode(buf);
    }
}

// --- DiskTyKind ---

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum DiskTyKind {
    Int = 0,
    Float = 1,
    Bool = 2,
    Void = 3,
    Defined = 4, // sym_id が参照先シンボルを指す
    Gen = 5,     // struct/type 定義のジェネリクス引数 (sym_id = 宣言シンボル)
    LocGen = 6,  // fn/impl のローカルジェネリクス引数 (sym_id = 宣言シンボル)
    Fn = 7,      // 関数型 (genargs はないが args + rty が続く)
    /// 依存パッケージで定義された型。
    ///
    /// `Defined` の `sym_id` が「このファイル内の」シンボルインデックスなのに対し、
    /// こちらの `sym_id` は **ext_sym_table のインデックス** である。
    /// そこから `(PackageId, DiskSymbolIndex)` を引く。
    ///
    /// `DiskTyHeader` は `sym_id` を u32 1 個しか持てず、
    /// `(パッケージ, シンボル)` の組を直接埋め込むと固定長 20B が崩れるため、
    /// 表を 1 段挟んでいる。同じ外部シンボルへの複数の参照が 1 エントリを共有できる利点もある。
    ExternalDefined = 8,
    /// 符号なし整数 `Uint`。形式 18 で足した (それまで `Uint` は `Int` に落ちていた)。
    Uint = 9,
    /// 関連型の射影 `<基 as Trait>::Name`。形式 19 で足した。
    /// `genargs = [基, trait への参照 (Defined / ExternalDefined の形)]`、`sym_id` は trait の中での関連型の位置 (宣言順)。
    Proj = 10,
    /// 最後の引数が可変長引数の関数型 `fn(A, B...) -> R`。形式 20 で足した。並びは `Fn` と同じ。
    VariadicFn = 11,
    /// trait object `dyn Trait[A]`。形式 21 で足した。
    /// `genargs = [trait への参照 (Defined / ExternalDefined の形、trait の引数ごと)]`。
    Dyn = 12,
}

impl TryFrom<u32> for DiskTyKind {
    type Error = DepMetadataError;
    fn try_from(v: u32) -> Result<Self, Self::Error> {
        match v {
            0 => Ok(Self::Int),
            1 => Ok(Self::Float),
            2 => Ok(Self::Bool),
            3 => Ok(Self::Void),
            4 => Ok(Self::Defined),
            5 => Ok(Self::Gen),
            6 => Ok(Self::LocGen),
            7 => Ok(Self::Fn),
            9 => Ok(Self::Uint),
            8 => Ok(Self::ExternalDefined),
            10 => Ok(Self::Proj),
            11 => Ok(Self::VariadicFn),
            12 => Ok(Self::Dyn),
            _ => Err(DepMetadataError::UnknownTyKind(v)),
        }
    }
}

// --- DiskTyHeader (固定長 20B) ---

#[derive(Debug, Clone, Copy)]
pub struct DiskTyHeader {
    pub kind: u32, // DiskTyKind として解釈
    // 意味は kind ごとに異なる:
    //   Defined         → このファイル内のシンボルインデックス
    //   ExternalDefined → ext_sym_table のインデックス
    //   Gen / LocGen    → 宣言側の genargs 内での序数
    //   Fn / VariadicFn → 引数の数
    //   それ以外        → 0
    pub sym_id: DiskSymbolIndex,
    pub span: DiskSpan,
}

impl DiskTyHeader {
    pub const BYTE_SIZE: usize = 4 + 4 + DiskSpan::BYTE_SIZE; // 20

    pub fn kind(&self) -> Result<DiskTyKind, DepMetadataError> {
        DiskTyKind::try_from(self.kind)
    }
}

impl DiskDecode for DiskTyHeader {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let mut pos = 0;
        let (kind, n) = u32::decode(&bytes[pos..])?;
        pos += n;
        let (sym_id, n) = DiskSymbolIndex::decode(&bytes[pos..])?;
        pos += n;
        let (span, n) = DiskSpan::decode(&bytes[pos..])?;
        pos += n;
        Ok((Self { kind, sym_id, span }, pos))
    }
}

impl DiskEncode for DiskTyHeader {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.kind.encode(buf);
        self.sym_id.encode(buf);
        self.span.encode(buf);
    }
}

// --- DiskTy (可変長、再帰的) ---
//
// ディスク上レイアウト:
//   [DiskTyHeader (20B)]
//   [genargs_len: u32]
//   [DiskTy; genargs_len]  ← 再帰
//
// `DiskVec<DiskTy>` は使わず手動再帰デコードすることで
// size_of::<DiskTy>() への依存を完全に排除している。

#[derive(Debug, Clone)]
pub struct DiskTy {
    pub hdr: DiskTyHeader,
    pub genargs: Vec<DiskTy>,
}

impl DiskDecode for DiskTy {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let mut pos = 0;
        let (hdr, n) = DiskTyHeader::decode(&bytes[pos..])?;
        pos += n;
        let (genargs_len, n) = u32::decode(&bytes[pos..])?;
        pos += n;
        let mut genargs = Vec::with_capacity(genargs_len as usize);
        for _ in 0..genargs_len {
            let (ty, n) = DiskTy::decode(&bytes[pos..])?;
            pos += n;
            genargs.push(ty);
        }
        Ok((DiskTy { hdr, genargs }, pos))
    }
}

impl DiskEncode for DiskTy {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.hdr.encode(buf);
        (self.genargs.len() as u32).encode(buf);
        for ty in &self.genargs {
            ty.encode(buf);
        }
    }
}

// --- DiskGenArg (可変長): ジェネリクス引数名と宣言位置と制限 ---
//
// 制限 (`DiskTy`) が可変長なので固定長ではない。

#[derive(Debug)]
pub struct DiskGenArg {
    pub name: DiskStringOffset,
    pub name_span: DiskSpan,
    /// この引数に付いた制限。
    ///
    /// trait は型ではないが、参照の運び方は型とまったく同じなので
    /// [`DiskTy`] を使う ([`DiskFnData::trait_of`] と同じ理由)。
    /// ジェネリック引数も一緒に運べる。
    pub bounds: DiskVec<DiskTy>,
}

impl DiskDecode for DiskGenArg {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let mut pos = 0;
        let (name, n) = DiskStringOffset::decode(&bytes[pos..])?;
        pos += n;
        let (name_span, n) = DiskSpan::decode(&bytes[pos..])?;
        pos += n;
        let (bounds, n) = DiskVec::<DiskTy>::decode(&bytes[pos..])?;
        pos += n;
        Ok((
            Self {
                name,
                name_span,
                bounds,
            },
            pos,
        ))
    }
}

impl DiskEncode for DiskGenArg {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.name.encode(buf);
        self.name_span.encode(buf);
        self.bounds.encode(buf);
    }
}

// --- DiskArg (可変長): 関数引数 ---
//
// DiskTy が可変長のため #[repr(C)] を使わず、
// DiskDecode で順次フィールドを読む。

#[derive(Debug, Clone)]
pub struct DiskArg {
    pub name: DiskStringOffset,
    pub name_span: DiskSpan,
    pub ty: DiskTy,
}

impl DiskDecode for DiskArg {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let mut pos = 0;
        let (name, n) = DiskStringOffset::decode(&bytes[pos..])?;
        pos += n;
        let (name_span, n) = DiskSpan::decode(&bytes[pos..])?;
        pos += n;
        let (ty, n) = DiskTy::decode(&bytes[pos..])?;
        pos += n;
        Ok((
            Self {
                name,
                name_span,
                ty,
            },
            pos,
        ))
    }
}

impl DiskEncode for DiskArg {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.name.encode(buf);
        self.name_span.encode(buf);
        self.ty.encode(buf);
    }
}

// --- DiskStructMember (可変長) ---

#[derive(Debug, Clone)]
pub struct DiskStructMember {
    pub name: DiskStringOffset,
    pub name_span: DiskSpan,
    pub ty: DiskTy,
    /// DiskVisibility として解釈
    pub vis: u32,
}

impl DiskDecode for DiskStructMember {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let mut pos = 0;
        let (name, n) = DiskStringOffset::decode(&bytes[pos..])?;
        pos += n;
        let (name_span, n) = DiskSpan::decode(&bytes[pos..])?;
        pos += n;
        let (ty, n) = DiskTy::decode(&bytes[pos..])?;
        pos += n;
        let (vis, n) = u32::decode(&bytes[pos..])?;
        pos += n;
        Ok((
            Self {
                name,
                name_span,
                ty,
                vis,
            },
            pos,
        ))
    }
}

impl DiskEncode for DiskStructMember {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.name.encode(buf);
        self.name_span.encode(buf);
        self.ty.encode(buf);
        self.vis.encode(buf);
    }
}

// --- シンボルボディ ---
//
// sym_body_data 内の各エントリ:
//   [body_size: u32][body bytes: body_size B]
//
// body bytes の内容はシンボル種別 (DiskSymbolKind) によって異なる。

// --- DiskFnData ---

#[derive(Debug)]
pub struct DiskFnData {
    pub name: DiskStringOffset,
    pub name_span: DiskSpan,
    pub def_raw_code: DiskStringOffset, // シグニチャ部分のソース文字列
    pub def_span: DiskSpan,             // def_raw_code のspan
    pub genargs: DiskVec<DiskGenArg>,
    pub args: DiskVec<DiskArg>,
    pub rty: DiskTy,
    /// impl の self 型。トップレベル関数なら空、関連関数・メソッドなら 1 要素。
    ///
    /// `impl Pair[Int, Int]` なら Defined(Pair) + genargs [Int, Int] になる。
    /// DiskTy はプリミティブも定義された型も表現できるので、
    /// 「どの型の impl か」と「impl の対象ジェネリック引数」をこれ 1 つで運べる。
    ///
    /// codegen のシンボル名マングリングと、
    /// 特殊化された impl のメソッド解決に使う。
    pub impl_self_ty: DiskVec<DiskTy>,
    /// レシーバ (`self`) を取るか。メソッドなら 1、関連関数なら 0。
    ///
    /// `impl_self_ty` は関連関数にも入る (impl の対象型を運ぶため) ので、
    /// それだけではメソッドかどうかを区別できない。
    /// trait の宣言と実装の突き合わせがこの区別を必要とする。
    pub has_self: u32,
    /// trait impl の項目なら、その trait。直接の impl なら空。
    ///
    /// `impl_self_ty` と同じく、0 個か 1 個で `Option` を表す。
    /// trait は型ではないが、参照の運び方は型とまったく同じ
    /// (自パッケージならシンボル索引、外部なら `ext_syms` 経由) なので
    /// [`DiskTy`] をそのまま使う。ジェネリック引数も一緒に運べる。
    ///
    /// 名前解決の可視性 (import 規則) と、
    /// マングル名に trait 成分を挟むかどうかを決めるのに使う。
    pub trait_of: DiskVec<DiskTy>,
    /// `[[host_export="..."]]` の export 名。付いていなければ空。
    ///
    /// `trait_of` と同じく、0 個か 1 個で `Option` を表す。
    /// 付いているかどうかはヘッダの [`SYMBOL_FLAG_HOST_EXPORT`] にも立つ。
    pub host_export: DiskVec<DiskStringOffset>,
    /// scene なら 1。ヘッダの [`SYMBOL_FLAG_SCENE`] にも立つ。
    pub is_scene: u32,
    /// 最後の引数が可変長引数 (`xs: T...`) なら 1。形式 20 で足した。
    /// そのとき `args` の最後の型は `VarArgs[T]` (lang item `varargs`) である。
    pub variadic: u32,
}

impl DiskDecode for DiskFnData {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let mut pos = 0;
        let (name, n) = DiskStringOffset::decode(&bytes[pos..])?;
        pos += n;
        let (name_span, n) = DiskSpan::decode(&bytes[pos..])?;
        pos += n;
        let (def_raw_code, n) = DiskStringOffset::decode(&bytes[pos..])?;
        pos += n;
        let (def_span, n) = DiskSpan::decode(&bytes[pos..])?;
        pos += n;
        let (genargs, n) = DiskVec::<DiskGenArg>::decode(&bytes[pos..])?;
        pos += n;
        let (args, n) = DiskVec::<DiskArg>::decode(&bytes[pos..])?;
        pos += n;
        let (rty, n) = DiskTy::decode(&bytes[pos..])?;
        pos += n;
        let (impl_self_ty, n) = DiskVec::<DiskTy>::decode(&bytes[pos..])?;
        pos += n;
        let (has_self, n) = u32::decode(&bytes[pos..])?;
        pos += n;
        let (trait_of, n) = DiskVec::<DiskTy>::decode(&bytes[pos..])?;
        pos += n;
        let (host_export, n) = DiskVec::<DiskStringOffset>::decode(&bytes[pos..])?;
        pos += n;
        let (is_scene, n) = u32::decode(&bytes[pos..])?;
        pos += n;
        let (variadic, n) = u32::decode(&bytes[pos..])?;
        pos += n;
        Ok((
            Self {
                name,
                name_span,
                def_raw_code,
                def_span,
                genargs,
                args,
                rty,
                impl_self_ty,
                has_self,
                trait_of,
                host_export,
                is_scene,
                variadic,
            },
            pos,
        ))
    }
}

impl DiskEncode for DiskFnData {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.name.encode(buf);
        self.name_span.encode(buf);
        self.def_raw_code.encode(buf);
        self.def_span.encode(buf);
        self.genargs.encode(buf);
        self.args.encode(buf);
        self.rty.encode(buf);
        self.impl_self_ty.encode(buf);
        self.has_self.encode(buf);
        self.trait_of.encode(buf);
        self.host_export.encode(buf);
        self.is_scene.encode(buf);
        self.variadic.encode(buf);
    }
}

// --- DiskTraitData ---

#[derive(Debug)]
pub struct DiskTraitData {
    pub name: DiskStringOffset,
    pub name_span: DiskSpan,
    pub def_raw_code: DiskStringOffset,
    pub def_span: DiskSpan,
    /// `Self` を表す暗黙のジェネリック引数。`genargs` には含めない。
    pub self_gen: DiskGenArg,
    pub genargs: DiskVec<DiskGenArg>,
    /// 宣言順。添字がそのまま `TraitAssocOwner::index` になる。
    pub item_symbols: DiskVec<DiskSymbolIndex>,
    /// 関連型の宣言 (名前と制限)。宣言順で、添字が射影の `assoc_index` になる。形式 19 で足した。
    ///
    /// 名前と制限の組はジェネリック引数の宣言と同じ形なので [`DiskGenArg`] を使う。
    pub assoc_tys: DiskVec<DiskGenArg>,
}

impl DiskDecode for DiskTraitData {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let mut pos = 0;
        let (name, n) = DiskStringOffset::decode(&bytes[pos..])?;
        pos += n;
        let (name_span, n) = DiskSpan::decode(&bytes[pos..])?;
        pos += n;
        let (def_raw_code, n) = DiskStringOffset::decode(&bytes[pos..])?;
        pos += n;
        let (def_span, n) = DiskSpan::decode(&bytes[pos..])?;
        pos += n;
        let (self_gen, n) = DiskGenArg::decode(&bytes[pos..])?;
        pos += n;
        let (genargs, n) = DiskVec::<DiskGenArg>::decode(&bytes[pos..])?;
        pos += n;
        let (item_symbols, n) = DiskVec::<DiskSymbolIndex>::decode(&bytes[pos..])?;
        pos += n;
        let (assoc_tys, n) = DiskVec::<DiskGenArg>::decode(&bytes[pos..])?;
        pos += n;
        Ok((
            Self {
                name,
                name_span,
                def_raw_code,
                def_span,
                self_gen,
                genargs,
                item_symbols,
                assoc_tys,
            },
            pos,
        ))
    }
}

impl DiskEncode for DiskTraitData {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.name.encode(buf);
        self.name_span.encode(buf);
        self.def_raw_code.encode(buf);
        self.def_span.encode(buf);
        self.self_gen.encode(buf);
        self.genargs.encode(buf);
        self.item_symbols.encode(buf);
        self.assoc_tys.encode(buf);
    }
}

// --- DiskTraitAssocData ---

#[derive(Debug)]
pub struct DiskTraitAssocData {
    /// 親の trait のシンボル。
    pub owner: DiskSymbolIndex,
    /// 宣言順の添字。
    pub index: u32,
    pub fn_data: DiskFnData,
}

impl DiskDecode for DiskTraitAssocData {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let mut pos = 0;
        let (owner, n) = DiskSymbolIndex::decode(&bytes[pos..])?;
        pos += n;
        let (index, n) = u32::decode(&bytes[pos..])?;
        pos += n;
        let (fn_data, n) = DiskFnData::decode(&bytes[pos..])?;
        pos += n;
        Ok((
            Self {
                owner,
                index,
                fn_data,
            },
            pos,
        ))
    }
}

impl DiskEncode for DiskTraitAssocData {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.owner.encode(buf);
        self.index.encode(buf);
        self.fn_data.encode(buf);
    }
}

// --- DiskTraitImplData ---

#[derive(Debug)]
pub struct DiskTraitImplData {
    /// 実装対象の型。ジェネリック引数 (`ty_genargs`) も含む。
    pub self_ty: DiskTy,
    /// 実装した trait。ジェネリック引数 (`trait_genargs`) も含む。
    ///
    /// trait は型ではないが、参照の運び方は同じなので [`DiskTy`] を使う
    /// ([`DiskFnData::trait_of`] と同じ理由)。
    pub trait_ref: DiskTy,
    /// 実装の実体。`Fn` シンボルを指す。名前はその先から引く。
    pub item_symbols: DiskVec<DiskSymbolIndex>,
    /// 関連型の定義。trait の関連型の宣言順 (添字が `assoc_index`)。形式 19 で足した。
    /// 型の中のジェネリック引数は `self_ty` と同じ番号付け (impl ブロックの序数) で書く。
    pub assoc_tys: DiskVec<DiskTy>,
}

impl DiskDecode for DiskTraitImplData {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let mut pos = 0;
        let (self_ty, n) = DiskTy::decode(&bytes[pos..])?;
        pos += n;
        let (trait_ref, n) = DiskTy::decode(&bytes[pos..])?;
        pos += n;
        let (item_symbols, n) = DiskVec::<DiskSymbolIndex>::decode(&bytes[pos..])?;
        pos += n;
        let (assoc_tys, n) = DiskVec::<DiskTy>::decode(&bytes[pos..])?;
        pos += n;
        Ok((
            Self {
                self_ty,
                trait_ref,
                item_symbols,
                assoc_tys,
            },
            pos,
        ))
    }
}

impl DiskEncode for DiskTraitImplData {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.self_ty.encode(buf);
        self.trait_ref.encode(buf);
        self.item_symbols.encode(buf);
        self.assoc_tys.encode(buf);
    }
}

// --- DiskStructData ---

#[derive(Debug)]
pub struct DiskStructData {
    pub name: DiskStringOffset,
    pub name_span: DiskSpan,
    pub def_raw_code: DiskStringOffset,
    pub def_span: DiskSpan,
    pub genargs: DiskVec<DiskGenArg>,
    pub members: DiskVec<DiskStructMember>,
    /// 関連関数・メソッドのシンボルインデックス
    pub assoc_symbols: DiskVec<DiskSymbolIndex>,
}

impl DiskDecode for DiskStructData {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let mut pos = 0;
        let (name, n) = DiskStringOffset::decode(&bytes[pos..])?;
        pos += n;
        let (name_span, n) = DiskSpan::decode(&bytes[pos..])?;
        pos += n;
        let (def_raw_code, n) = DiskStringOffset::decode(&bytes[pos..])?;
        pos += n;
        let (def_span, n) = DiskSpan::decode(&bytes[pos..])?;
        pos += n;
        let (genargs, n) = DiskVec::<DiskGenArg>::decode(&bytes[pos..])?;
        pos += n;
        let (members, n) = DiskVec::<DiskStructMember>::decode(&bytes[pos..])?;
        pos += n;
        let (assoc_symbols, n) = DiskVec::<DiskSymbolIndex>::decode(&bytes[pos..])?;
        pos += n;
        Ok((
            Self {
                name,
                name_span,
                def_raw_code,
                def_span,
                genargs,
                members,
                assoc_symbols,
            },
            pos,
        ))
    }
}

impl DiskEncode for DiskStructData {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.name.encode(buf);
        self.name_span.encode(buf);
        self.def_raw_code.encode(buf);
        self.def_span.encode(buf);
        self.genargs.encode(buf);
        self.members.encode(buf);
        self.assoc_symbols.encode(buf);
    }
}

// --- DiskTypeAliasData ---

#[derive(Debug)]
pub struct DiskTypeAliasData {
    pub name: DiskStringOffset,
    pub name_span: DiskSpan,
    /// ジェネリック引数。右辺の `Gen` は (このシンボル, 序数) で指す (struct と同じ)。
    pub genargs: DiskVec<DiskGenArg>,
    /// 右辺。展開済みで、他のエイリアスを含まない。
    pub right: DiskTy,
}

impl DiskDecode for DiskTypeAliasData {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let mut pos = 0;
        let (name, n) = DiskStringOffset::decode(&bytes[pos..])?;
        pos += n;
        let (name_span, n) = DiskSpan::decode(&bytes[pos..])?;
        pos += n;
        let (genargs, n) = DiskVec::<DiskGenArg>::decode(&bytes[pos..])?;
        pos += n;
        let (right, n) = DiskTy::decode(&bytes[pos..])?;
        pos += n;
        Ok((
            Self {
                name,
                name_span,
                genargs,
                right,
            },
            pos,
        ))
    }
}

impl DiskEncode for DiskTypeAliasData {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.name.encode(buf);
        self.name_span.encode(buf);
        self.genargs.encode(buf);
        self.right.encode(buf);
    }
}

// --- DiskEnumData ---
//
// バリアントの並びは宣言順で、その添字がそのままタグの値になる。
// 並べ替えてはならない (struct のメンバを名前順に正準化しているのと逆)。

#[derive(Debug)]
pub struct DiskEnumData {
    pub name: DiskStringOffset,
    pub name_span: DiskSpan,
    pub def_raw_code: DiskStringOffset,
    pub def_span: DiskSpan,
    pub genargs: DiskVec<DiskGenArg>,
    /// バリアントのシンボルインデックス。宣言順。
    pub variant_symbols: DiskVec<DiskSymbolIndex>,
    /// 関連関数・メソッドのシンボルインデックス
    pub assoc_symbols: DiskVec<DiskSymbolIndex>,
}

impl DiskDecode for DiskEnumData {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let mut pos = 0;
        let (name, n) = DiskStringOffset::decode(&bytes[pos..])?;
        pos += n;
        let (name_span, n) = DiskSpan::decode(&bytes[pos..])?;
        pos += n;
        let (def_raw_code, n) = DiskStringOffset::decode(&bytes[pos..])?;
        pos += n;
        let (def_span, n) = DiskSpan::decode(&bytes[pos..])?;
        pos += n;
        let (genargs, n) = DiskVec::<DiskGenArg>::decode(&bytes[pos..])?;
        pos += n;
        let (variant_symbols, n) = DiskVec::<DiskSymbolIndex>::decode(&bytes[pos..])?;
        pos += n;
        let (assoc_symbols, n) = DiskVec::<DiskSymbolIndex>::decode(&bytes[pos..])?;
        pos += n;
        Ok((
            Self {
                name,
                name_span,
                def_raw_code,
                def_span,
                genargs,
                variant_symbols,
                assoc_symbols,
            },
            pos,
        ))
    }
}

impl DiskEncode for DiskEnumData {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.name.encode(buf);
        self.name_span.encode(buf);
        self.def_raw_code.encode(buf);
        self.def_span.encode(buf);
        self.genargs.encode(buf);
        self.variant_symbols.encode(buf);
        self.assoc_symbols.encode(buf);
    }
}

// --- DiskVariantData ---

#[derive(Debug)]
pub struct DiskVariantData {
    pub name: DiskStringOffset,
    pub name_span: DiskSpan,
    /// 親 enum のシンボルインデックス。
    pub owner: DiskSymbolIndex,
    /// 親 enum の中での宣言順の添字。そのままタグの値になる。
    pub index: u32,
    /// 書き方 (0 = unit, 1 = tuple, 2 = struct)。
    /// 宣言と構築・パターンの書き方が一致しているかの検査に使う。
    pub shape: u32,
    /// フィールド。宣言順。タプル形式は `_0`, `_1` の名前を持つ。
    pub fields: DiskVec<DiskStructMember>,
}

impl DiskDecode for DiskVariantData {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let mut pos = 0;
        let (name, n) = DiskStringOffset::decode(&bytes[pos..])?;
        pos += n;
        let (name_span, n) = DiskSpan::decode(&bytes[pos..])?;
        pos += n;
        let (owner, n) = DiskSymbolIndex::decode(&bytes[pos..])?;
        pos += n;
        let (index, n) = u32::decode(&bytes[pos..])?;
        pos += n;
        let (shape, n) = u32::decode(&bytes[pos..])?;
        pos += n;
        let (fields, n) = DiskVec::<DiskStructMember>::decode(&bytes[pos..])?;
        pos += n;
        Ok((
            Self {
                name,
                name_span,
                owner,
                index,
                shape,
                fields,
            },
            pos,
        ))
    }
}

impl DiskEncode for DiskVariantData {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.name.encode(buf);
        self.name_span.encode(buf);
        self.owner.encode(buf);
        self.index.encode(buf);
        self.shape.encode(buf);
        self.fields.encode(buf);
    }
}

// --- DiskNativeTypeAliasData ---
//
// native type alias (`type String = {{ string }};`) のボディ。
//
// struct と同じくパッケージ外から参照される型定義であり、
// impl block を持てる (`impl String { fn concat(..) }`) ため
// assoc_symbols を持つ。

#[derive(Debug)]
pub struct DiskNativeTypeAliasData {
    pub name: DiskStringOffset,
    pub name_span: DiskSpan,
    /// `{{ ... }}` の中身 (ターゲット言語のコード)
    pub native: DiskStringOffset,
    pub native_span: DiskSpan,
    pub genargs: DiskVec<DiskGenArg>,
    /// 関連関数・メソッドのシンボルインデックス
    pub assoc_symbols: DiskVec<DiskSymbolIndex>,
}

impl DiskDecode for DiskNativeTypeAliasData {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let mut pos = 0;
        let (name, n) = DiskStringOffset::decode(&bytes[pos..])?;
        pos += n;
        let (name_span, n) = DiskSpan::decode(&bytes[pos..])?;
        pos += n;
        let (native, n) = DiskStringOffset::decode(&bytes[pos..])?;
        pos += n;
        let (native_span, n) = DiskSpan::decode(&bytes[pos..])?;
        pos += n;
        let (genargs, n) = DiskVec::<DiskGenArg>::decode(&bytes[pos..])?;
        pos += n;
        let (assoc_symbols, n) = DiskVec::<DiskSymbolIndex>::decode(&bytes[pos..])?;
        pos += n;
        Ok((
            Self {
                name,
                name_span,
                native,
                native_span,
                genargs,
                assoc_symbols,
            },
            pos,
        ))
    }
}

impl DiskEncode for DiskNativeTypeAliasData {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.name.encode(buf);
        self.name_span.encode(buf);
        self.native.encode(buf);
        self.native_span.encode(buf);
        self.genargs.encode(buf);
        self.assoc_symbols.encode(buf);
    }
}

// --- DiskModData ---

#[derive(Debug)]
pub struct DiskModData {
    pub name: DiskStringOffset,
    pub name_span: DiskSpan,
    /// 子シンボル (子モジュール、型、関数など) のインデックスリスト
    pub children: DiskVec<DiskSymbolIndex>,
    /// このモジュールの re-export (可視性を書いた import が作った名前)。`pub` でないものも書く。名前順。
    pub reexports: DiskVec<DiskReexport>,
}

impl DiskDecode for DiskModData {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let mut pos = 0;
        let (name, n) = DiskStringOffset::decode(&bytes[pos..])?;
        pos += n;
        let (name_span, n) = DiskSpan::decode(&bytes[pos..])?;
        pos += n;
        let (children, n) = DiskVec::<DiskSymbolIndex>::decode(&bytes[pos..])?;
        pos += n;
        let (reexports, n) = DiskVec::<DiskReexport>::decode(&bytes[pos..])?;
        pos += n;
        Ok((
            Self {
                name,
                name_span,
                children,
                reexports,
            },
            pos,
        ))
    }
}

impl DiskEncode for DiskModData {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.name.encode(buf);
        self.name_span.encode(buf);
        self.children.encode(buf);
        self.reexports.encode(buf);
    }
}

// --- DiskReexport (固定長 20B): モジュールの re-export 1 つ ---
//
// `pub import a::b;` (glob で入ったものも) が作った名前。指すシンボルは別のパッケージのものでもよいので、
// 型の参照 (`DiskTyKind::ExternalDefined`) と同じく、外部なら `ext_syms` の番号で指す。

/// re-export が指すシンボルの種類 (`module_view::ExternalChildKind` と同じ並び)。
pub const REEXPORT_KIND_MOD: u32 = 0;
pub const REEXPORT_KIND_TY: u32 = 1;
pub const REEXPORT_KIND_VAL: u32 = 2;
pub const REEXPORT_KIND_VARIANT: u32 = 3;
pub const REEXPORT_KIND_TRAIT: u32 = 4;

#[derive(Debug, Clone)]
pub struct DiskReexport {
    pub name: DiskStringOffset,
    /// `REEXPORT_KIND_*`
    pub kind: u32,
    /// 0 なら `target` はこのパッケージのシンボル番号、1 なら `ext_syms` の番号。
    pub external: u32,
    pub target: u32,
    /// DiskVisibility として解釈 (re-export に書いた可視性)
    pub vis: u32,
}

impl DiskDecode for DiskReexport {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let mut pos = 0;
        let (name, n) = DiskStringOffset::decode(&bytes[pos..])?;
        pos += n;
        let (kind, n) = u32::decode(&bytes[pos..])?;
        pos += n;
        let (external, n) = u32::decode(&bytes[pos..])?;
        pos += n;
        let (target, n) = u32::decode(&bytes[pos..])?;
        pos += n;
        let (vis, n) = u32::decode(&bytes[pos..])?;
        pos += n;
        Ok((
            Self {
                name,
                kind,
                external,
                target,
                vis,
            },
            pos,
        ))
    }
}

impl DiskEncode for DiskReexport {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.name.encode(buf);
        self.kind.encode(buf);
        self.external.encode(buf);
        self.target.encode(buf);
        self.vis.encode(buf);
    }
}

// --- DiskDepSvh (固定長 12B): 依存パッケージの SVH ---
//
// このパッケージをビルドしたとき、依存グラフの推移閉包に居た各パッケージの
// `(PackageId, Svh)` を記録する。
//
// 名前ではなく id で持てるのは、PackageId が (name, version) から導出される
// 安定ハッシュだからである (biwac_span::PackageHashId を参照)。
// 誰がいつビルドしても同じ id になるので、
// 「このファイルの中でだけ通じるパッケージ番号」を名前で解決し直す必要がない。
//
// 用途は 2 つ:
//   - ロード時の整合性検査 (rustc の CrateDep::hash に相当)
//   - 差分ビルドの鮮度判定。前回ビルド時の依存の SVH と今回のそれを突き合わせる
//
// 推移閉包すべてを載せるのは、パッケージのビルドが直接依存だけでなく
// 推移閉包すべてのメタデータを読むからである
// (推移的な依存が定義した lang item も取り込む)。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskDepSvh {
    /// 依存パッケージの [`biwac_base::PackageId`] の生値
    pub pkg: u32,
    /// そのパッケージのインタフェースのハッシュ
    pub svh: u64,
}

impl DiskDepSvh {
    pub const BYTE_SIZE: usize = 12;
}

impl DiskDecode for DiskDepSvh {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let mut pos = 0;
        let (pkg, n) = u32::decode(&bytes[pos..])?;
        pos += n;
        let (svh, n) = u64::decode(&bytes[pos..])?;
        pos += n;
        Ok((Self { pkg, svh }, pos))
    }
}

impl DiskEncode for DiskDepSvh {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.pkg.encode(buf);
        self.svh.encode(buf);
    }
}

// --- DiskExternalSymbol (固定長 8B): 外部シンボル表のエントリ ---
//
// 依存パッケージのシンボル 1 件への参照。
// `DiskTyKind::ExternalDefined` の sym_id がこの表を指す。
//
// `pkg` は [`biwac_base::PackageId`] の生値そのもの。
// `sym` は **相手の .biwameta 内での** シンボルインデックスである。
// したがって依存が再ビルドされて採番が変われば、このファイルの外部参照は無効になる。
// それを検出するのが上の dep_svh_table で、
// SVH にはシンボルインデックスが含まれる (DepMetadata::compute_svh を参照)。

#[derive(Debug, Clone, Copy)]
pub struct DiskExternalSymbol {
    pub pkg: u32,
    pub sym: DiskSymbolIndex,
}

impl DiskExternalSymbol {
    pub const BYTE_SIZE: usize = 8;
}

impl DiskDecode for DiskExternalSymbol {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let mut pos = 0;
        let (pkg, n) = u32::decode(&bytes[pos..])?;
        pos += n;
        let (sym, n) = DiskSymbolIndex::decode(&bytes[pos..])?;
        pos += n;
        Ok((Self { pkg, sym }, pos))
    }
}

impl DiskEncode for DiskExternalSymbol {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.pkg.encode(buf);
        self.sym.encode(buf);
    }
}

// --- DiskSourceInfo (固定長 4B) ---

#[derive(Debug, Clone, Copy)]
pub struct DiskSourceInfo {
    pub file_path: DiskStringOffset,
}

impl DiskSourceInfo {
    pub const BYTE_SIZE: usize = 4;
}

impl DiskDecode for DiskSourceInfo {
    fn decode(bytes: &[u8]) -> Result<(Self, usize), DepMetadataError> {
        let (file_path, n) = DiskStringOffset::decode(bytes)?;
        Ok((Self { file_path }, n))
    }
}

impl DiskEncode for DiskSourceInfo {
    fn encode(&self, buf: &mut Vec<u8>) {
        self.file_path.encode(buf);
    }
}
