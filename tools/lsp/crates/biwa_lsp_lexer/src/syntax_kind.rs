/// すべての構文要素を表す kind。rowan の Language::Kind に対応する u16 newtype。
/// 通常モードとノベルモードの両方のトークンを1つの enum にまとめる。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum SyntaxKind {
    // ── trivia ──────────────────────────────────────────────────────────────
    Whitespace,
    Newline,
    LineComment,

    // ── literals ────────────────────────────────────────────────────────────
    IntLiteral,
    FloatLiteral,
    StringLiteral,
    TrueLiteral,
    FalseLiteral,
    NoneLiteral,

    // ── keywords ────────────────────────────────────────────────────────────
    KwImport,
    KwAs,
    /// `dyn` (trait object の型 `dyn Trait`)。
    KwDyn,
    KwFn,
    KwStruct,
    KwType,
    KwImpl,
    KwScene,
    KwLet,
    KwIf,
    KwElse,
    KwWhile,
    KwFor,
    /// `select` (scene の `#select { .. }` だけ。scene の外では書けない)。
    KwSelect,
    KwIn,
    /// `break` (最も内側のループを抜ける)。
    KwBreak,
    /// `continue` (最も内側のループの次の周回へ)。
    KwContinue,
    KwSelf,
    /// `Self` (大文字)。値としての `self` (`KwSelf`) とは別トークン。
    KwSelfType,
    KwReturn,
    /// `endscene` (novel モードの `#endscene <expr>` 専用)。
    KwEndScene,
    KwPackage,
    /// `pub` (可視性。`pub(super)` / `pub(package)` も)。
    KwPub,
    /// `super` (パスの先頭の親モジュール、`pub(super)`)。
    KwSuper,
    /// `mod` (子モジュールの宣言 `mod foo;`)。
    KwMod,
    KwEnum,
    KwMatch,
    KwTrait,
    /// `_` 単体のみ。`_probe` のような識別子には影響しない
    /// (biwac_lexer と同じ扱い。`docs/enum-and-match.md` 参照)。
    KwUnderscore,

    // ── built-in types ───────────────────────────────────────────────────────
    // `Void` は無い。実コンパイラに `Void` キーワードは存在せず、
    // 戻り値注釈 (`-> T`) を省略することで void を表す
    // (`parse_function_def` などの `->` 省略可能な扱いを参照)。
    KwInt,
    KwUint,
    KwFloat,
    KwBool,

    // ── identifiers ─────────────────────────────────────────────────────────
    Ident,

    // ── punctuation ─────────────────────────────────────────────────────────
    Semi,         // ;
    Colon,        // :
    ColonColon,   // ::
    Comma,        // ,
    Dot,          // .
    Ellipsis,     // ...  (可変長引数・展開)
    Arrow,        // ->
    SceneArrow,   // -->  (scene の連結)
    FatArrow,     // =>
    Eq,           // =
    EqEq,         // ==
    BangEq,       // !=
    Bang,         // !
    Plus,         // +
    Minus,        // -
    Star,         // *
    Slash,        // /
    Percent,      // %
    Lt,           // <
    LtEq,         // <=
    Gt,           // >
    GtEq,         // >=
    AmpAmp,       // &&
    PipePipe,     // ||
    Amp,          // &
    Pipe,         // |
    Caret,        // ^
    LtLt,         // <<
    GtGt,         // >>
    PlusEq,       // +=
    MinusEq,      // -=
    StarEq,       // *=
    SlashEq,      // /=
    PercentEq,    // %=
    AmpEq,        // &=
    PipeEq,       // |=
    CaretEq,      // ^=
    LtLtEq,       // <<=
    GtGtEq,       // >>=
    LParen,       // (
    RParen,       // )
    LBrace,       // {
    RBrace,       // }
    LBracket,     // [
    RBracket,     // ]
    DoubleLBrace, // {{  (novel mode open)
    DoubleRBrace, // }}  (novel mode close, only valid at line-start)
    /// native 実装 (`[[native(..)]]` の付いた fn・type・コード片) の `{{` と `}}` の間の生の中身。
    /// 実コンパイラの `DslLiteral` と同じ範囲 (`{{` の直後から `}}` の直前まで)。
    NativeBody,

    // ── novel mode tokens ────────────────────────────────────────────────────
    NovelText,   // プレーンなテキスト行
    NovelAt,     // @ (キャラクター指定)
    NovelHash,   // # (コマンド行の導入記号。中身は通常コードのトークンで続く)
    NovelDollar, // $ (埋め込み式の導入記号。中身は通常コードのトークンで続く)
    NovelWait,   // >> (積んだ内容をまとめて出してクリックを待つ)

    // ── special ─────────────────────────────────────────────────────────────
    Error,
    Eof,

    // ── composite nodes (leaf でない CST ノード) ─────────────────────────────
    // parser が使用する。lexer は生成しない。
    Root,
    ImportDecl,
    /// 子モジュールの宣言 `<visibility>? mod <ident> ;`。
    ModDecl,
    /// 可視性 `pub` / `pub(super)` / `pub(package)`。宣言ノードの先頭の子になる。
    Visibility,
    /// 属性 `[[name]]` / `[[name = <値>]]` / `[[name(key = <値>, ..)]]`。宣言ノードの先頭の子になる。
    Attribute,
    /// 属性の引数 1 つ (`key` / `key = <値>`)。
    AttrArg,
    /// native のコード片 `[[native(..)]] {{ .. }}` (名前を持たない、ファイルの先頭に展開されるもの)。
    NativeCodeDef,
    FunctionDef,
    MethodDef,
    StructDef,
    EnumDef,
    VariantDecl,
    TraitDef,
    TraitItemDecl,
    TypeAliasDef,
    ImplBlock,
    SceneDef,
    NovelMode,
    NovelModeBody,
    /// ノベルモードの `#` コマンド行。中身 (`#` の次から、継続が終わるまで) は
    /// 通常コードの文と同じ子ノード/トークンで構成される。
    NovelCommandLine,
    /// ノベルモードの `$` 埋め込み式。`docs/content-api.md` の EBNF に対応する。
    NovelEmbeddedExpr,
    /// ノベルモードの `@` 行 (キャラクター指定)。`NovelAt` とその行の内容
    /// (地の文と同じ `NovelText`/`NovelEmbeddedExpr`/`NovelWait`) をまとめる。
    /// 実コンパイラ (`biwac_novel_parser`) 側もまだ `NovelStmt` へ変換する
    /// 文法を持たない (`CharaCommand => todo!()`) ので、lowering では
    /// 中身を読み捨てる。
    NovelCharaLine,
    /// ノベルモードの `#endscene <expr>`。
    NovelEndSceneStmt,
    /// ノベルモードの `#--> <expr>` (今の scene を終えて別の scene を始める)。
    NovelSceneGotoStmt,
    /// `#select { <式> => { .. } .. }`。
    NovelSelectStmt,
    /// `#select` の腕 `<式> => { .. }`。
    NovelSelectArm,
    FunctionArgDecl,
    MethodArgDecl,
    GenericsArgDecl,
    GenericsArgItem,
    GenericsArgList,
    TypeRepr,
    BlockStmt,
    BlockExpr,
    /// 無名関数 `fn(x, y: Int) -> Int { .. }`。
    FnLiteral,
    /// 無名関数の引数 1 つ (`x` / `x: Int`)。
    FnLiteralArg,
    ExprStmt,
    VarDefStmt,
    AssignStmt,
    IfStmt,
    WhileStmt,
    ForStmt,
    /// `break;` (ノベルの `#break` は `;` 無し)。
    BreakStmt,
    /// `continue;` (ノベルの `#continue` は `;` 無し)。
    ContinueStmt,
    /// `return <式>;`。
    ReturnStmt,
    /// trait の関連型の宣言 `type Name: Bound && Bound;`。
    TraitAssocTyDecl,
    /// trait impl の関連型の定義 `type Name = Type;`。
    ImplAssocTyDef,
    IfExpr,
    MatchStmt,
    MatchExpr,
    MatchArm,
    /// パターン。`_`、識別子/バリアントパス、`Path(..)`、`Path { .. }`。
    Pattern,
    PatternTupleFields,
    PatternStructFields,
    PatternField,
    BinaryExpr,
    UnaryExpr,
    /// 型変換 `<式> as <型>`。
    CastExpr,
    PostfixExpr,
    CallArgList,
    PrimaryExpr,
    StructLiteral,
    StructLiteralField,
    IdentPath,
    Literal,
    ParenExpr,
}

impl From<SyntaxKind> for rowan::SyntaxKind {
    fn from(kind: SyntaxKind) -> Self {
        rowan::SyntaxKind(kind as u16)
    }
}
