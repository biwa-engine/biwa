# ドキュメント生成 (biwadoc)

`///` と `//!` に書いた Markdown を読み、パッケージの項目の木を JSON と Markdown に出す。実装は `tools/doc`。次の 2 つから使える。

- `biwa doc [--json <file>] [--markdown <dir>] [--private] [<package dir>]` (CLI のサブコマンド)
- `biwadoc [--json <file>] [--markdown <dir>] [--private] [<package dir>]` (単体の実行ファイル)

- `<package dir>` を省くと、今のディレクトリから親をたどって最初に見つけた `biwa-package.json` のパッケージを読む。
- 出力先を省くと、パッケージのルートの `.biwa_build/docs/docs.json` (JSON) と `.biwa_build/docs/md/` (Markdown) に出す。JSON と Markdown は常に両方作る。
- `--private` を付けると、公開されていない項目 (`pub(package)`・`pub(super)`・private) も載せる。
- 書き方に問題があれば警告を標準エラーに出す (`warning: src/lib.biwa:5:1: ..`)。警告があってもドキュメントは作る。

出力は**ドキュメントの情報だけを持ち、デザインの情報は持たない**。HTML は、Web を作る側が JSON から作る。

## doc コメント

```biwa
//! パッケージ (このファイルのモジュール) の説明。
//!
//! 2 段落目。

/// 2 次元の点。
[[serialize]]
pub struct Point {
    /// x 座標。
    pub x: Int,
    pub y: Int,
}

impl Point {
    /// 原点。
    pub fn origin() -> Self {
        Self { x = 0, y = 0 }
    }
}
```

- `///` は、直後の項目の doc になる。
  - 続けて書いた `///` の行をつなぐ。各行の `///` の後ろの、すべての行に共通する字下げを取り除く (rustdoc と同じ)。
  - 項目との間に属性 (`[[..]]`) や普通のコメント (`//`) があってもよい。属性の後ろ (`[[..]]` と項目の間) に書いた `///` もつなぐ。
- `//!` は、そのファイルのモジュールの doc になる。ファイルの先頭 (最初の項目より前) に書く。
  - `lib.biwa` / `main.biwa` の `//!` がパッケージの doc になる。
- `////` (スラッシュ 4 つ以上) は普通のコメント (Rust と同じ)。
- 中身は Markdown のまま出す (解釈しない)。
- コンパイラは doc コメントを普通のコメントとして読み飛ばす。
- scene の中の `///` は普通のコメント。

### doc を付けられるもの

| 項目 | 例 |
| --- | --- |
| モジュール | ファイルの先頭の `//!` |
| struct とそのフィールド | `pub struct Point { /// .. pub x: Int }` |
| enum とその variant、variant のフィールド | `pub enum Shape { /// .. Round(Float) }` |
| trait とその関数・関連型 | `pub trait Iterator { /// .. type Item; }` |
| 型エイリアス | `pub type Handle = ..;` |
| 関数 | `pub fn add(..)` |
| impl の関数・関連型 | `impl Point { /// .. pub fn origin() .. }` |
| re-export | `/// .. pub import inner::Hidden;` (展開するとき、元の doc の後ろに足す) |

次のものに付けた `///` は無視して警告する。

- `mod foo;`: モジュールの doc は `foo.biwa` の先頭に `//!` で書く。
- impl ブロック: ブロックそのものには意味が無いので、中の項目に書く。
- 関数の本体の中など、上のどれにも付かない場所。
- ファイルの先頭でない `//!`。

## 載る項目

- 既定では、パッケージの外から見えるものだけを載せる。
  - `pub` の項目で、ルートからその項目までのモジュールがすべて `pub` のもの。
  - struct のフィールドと inherent impl の関数は、`pub` のものだけ。
  - enum の variant、trait の項目、trait impl の項目は、外側と同じ扱い (可視性を書けないため)。
- `--private` なら、すべてを定義した場所に載せる。
- scene は載せない (library package には書かない予定のため)。

### re-export

可視性を書いた import (`pub import ..;`) は re-export として扱う。規則は Rust (rustdoc) と同じ。

- 指す先が自分の場所で載る (公開されたモジュールにある) なら、展開せずリンクにする (モジュールの `reexports`)。
- 指す先が載らない (private なモジュールにある) なら、re-export した場所に**展開する**。そこで定義されたように見せる。
  - 展開した項目の Id は外から見える場所のパスにする。`std::game::ui::Window` であり、`std::game::ui::window::Window` ではない。
  - 中の項目 (フィールド・関数など) の Id も、その下になる。
  - re-export に書いた doc は、元の doc の後ろに空行を挟んで足す。
- glob (`pub import inner::*;`) も同じ規則で、private なモジュールなら中の公開された項目をすべて展開する。
- 依存パッケージのものを指す re-export はリンクにする。

## Id

項目の Id は、パッケージ名から始まる完全パスの文字列。

| 項目 | Id |
| --- | --- |
| パッケージ (ルートモジュール) | `std` |
| モジュール・型・関数 | `std::option::Option` |
| variant | `std::option::Option::Some` |
| inherent impl の関数 | `std::option::Option::unwrap` |
| trait の関数・関連型 | `std::iter::Iterator::next` |
| trait impl の関数・関連型 | `std::collections::Vec::{impl Iterable}::iter` |
| このパッケージに無い型の trait impl の関数 | `std::serialize::{impl Serialize for Int}::serialize` (impl を書いたモジュールの下) |
| フィールド | `std::time::Duration::{field}::ms` |
| variant のフィールド | `sample::Shape::Rect::{field}::w` |

- trait impl の関数は、同じ型に同じ名前の関数を持つ trait が複数ありうる (`Into[A]` と `Into[B]`) ので、`{impl <trait>}` を挟む。trait は書いたままの形 (型引数を含む)。
- フィールドはメソッドと同じ名前を持てる (`String` の `byte_len` フィールドと `byte_len()`) ので、`{field}` を挟む。
- Id が依存パッケージの名前 (`external_packages` のキー) で始まる参照は、そのパッケージの項目を指す。

## JSON

rustdoc の JSON (`--output-format json`) にならい、全項目を平たい `index` に持ち、木はモジュールの `items` で表す。形を変えたら `format_version` を上げる。型の定義は `tools/doc/src/model.rs`。

```json
{
  "format_version": 1,
  "name": "std",
  "version": "0.1.0",
  "description": "biwa language standard library",
  "root": "std",
  "includes_private": false,
  "index": {
    "std::option::Option": {
      "id": "std::option::Option",
      "name": "Option",
      "kind": "enum",
      "visibility": "public",
      "docs": "..",
      "attrs": ["serialize", "lang=\"option\""],
      "source": { "file": "src/option.biwa", "line": 9 },
      "signature": "pub enum Option[T]",
      "inner": {
        "enum": {
          "generics": [{ "name": "T" }],
          "variants": ["std::option::Option::None", "std::option::Option::Some"],
          "impls": [
            {
              "generics": [{ "name": "T" }],
              "for": { "kind": "path", "path": "Option", "id": "std::option::Option", "args": [{ "kind": "generic", "name": "T" }] },
              "items": ["std::option::Option::is_some", ".."],
              "source": { "file": "src/option.biwa", "line": 16 }
            }
          ]
        }
      }
    }
  },
  "external_packages": {}
}
```

### 項目 (`index` の値)

| キー | 意味 |
| --- | --- |
| `id`・`name` | Id と名前 (展開した re-export なら re-export の名前) |
| `kind` | `module`・`struct`・`enum`・`variant`・`field`・`trait`・`type_alias`・`function`・`assoc_type` |
| `visibility` | `public`・`package`・`super`・`private`・`inherited` (variant・trait の項目・trait impl の項目) |
| `docs` | doc コメントの Markdown。無ければキーが無い |
| `attrs` | 属性の中身 (`serialize`、`native(arch="wasm")`) |
| `source` | 定義の位置 (パッケージのルートからの相対パスと行) |
| `signature` | 宣言の 1 行。biwafmt で整える (`pub fn map[U](self, f: fn(T) -> U) -> Option[U]`) |
| `inner` | 種類ごとの中身 (下)。キーは `kind` と同じ |

`docs`・`attrs`・`source`・`signature` は、無ければキーごと省く。

### `inner`

| 種類 | 中身 |
| --- | --- |
| `module` | `items` (載る項目の Id。子モジュールと展開した re-export を含む)、`reexports` (展開しなかった re-export) |
| `struct` | `generics`、`fields` (Id)、`impls` |
| `enum` | `generics`、`variants` (Id)、`impls` |
| `variant` | `kind` が `unit` / `tuple` (`types`) / `struct` (`fields`: Id) |
| `field` | `type` |
| `trait` | `generics`、`items` (関数と関連型の Id)、`implementors` (この trait の impl) |
| `type_alias` | `generics`、`type` (native の型なら無い)、`native`、`impls` |
| `function` | `generics`、`has_self`、`params` (`name`・`type`・`variadic`)、`return` (無ければ void)、`native` (本体が `{{ .. }}`)、`declaration` (本体を持たない trait の関数) |
| `assoc_type` | trait の宣言なら `bounds`、impl の定義なら `type` |

- re-export: `name` (glob なら無い)、`path` (書いたパス)、`target` (指す先の Id。わからなければ無い)、`glob`、`visibility`、`docs`。
- impl: `generics`、`trait` (trait impl なら)、`for`、`items` (関数と関連型の Id)、`source`。impl は独立した項目にせず、型の `impls` と trait の `implementors` に入れる。
- 型引数: `name`、`bounds`。

### 型

文字列でなく構造で持つ。`kind` で分ける。

| `kind` | 中身 | 例 |
| --- | --- | --- |
| `primitive` | `name` | `Int` |
| `generic` | `name` | `T` |
| `self` | | `Self` |
| `path` | `path` (書いたまま)、`id` (指す項目)、`args` | `Option[T]` |
| `dyn` | `path`、`id`、`args` | `dyn Display` |
| `fn` | `params`、`variadic`、`return` | `fn(Int, String...) -> Bool` |

`id` は、指す先がわかり、ドキュメントに載るときだけ持つ。依存パッケージのものは、そのパッケージの Id (`std::option::Option`) にする。

## Markdown

rustdoc の HTML と同じ並べ方の木を作る。

```
<out>/<package>/index.md            パッケージの doc とルートモジュールの項目の一覧
<out>/<package>/<mod>/index.md      モジュールの doc と項目の一覧 (種類ごと、doc の最初の段落を要約として付ける)
<out>/<package>/<mod>/struct.Foo.md 項目ごとに 1 ページ (struct. / enum. / trait. / type. / fn.)
```

- フィールド・variant・impl の関数・trait の項目・implementors は、型や trait のページの中に並べる。
- trait impl の項目に doc が無ければ、trait の側の項目の doc を代わりに出す (rustdoc と同じ。JSON の `docs` には入れない)。
- struct variant のフィールドは、variant の下に doc を字下げして全部出す。
- ファイル名に種類を付けるので、大文字と小文字を区別しないファイルシステムでも、`Foo` と `foo`、同じ名前の型と関数がぶつからない。
- リンクはページどうしの相対パス。
- 出力先の `<out>/<package>/` は毎回作り直す。

## v1 の制限

- コンパイラの名前解決は使わず、CST だけで読む。型のパスは、同じパッケージの宣言・import・依存パッケージの名前で解決する。
  - 依存パッケージの glob import の中身は読まない (そこから入った名前の型は `id` を持たない)。
  - `[[serialize]]` がコンパイル時に作る impl は載らない (属性は `attrs` に出る)。
- doc の中のリンク (`[Option]` のような項目への参照) は解決しない。
- 後回し: `[[doc(hidden)]]` や `[[deprecated]]` 相当、コードブロックの既定の言語と doctest。
