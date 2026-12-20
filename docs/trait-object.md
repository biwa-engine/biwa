# trait object (`dyn Trait`)

`dyn Trait` は「`Trait` を実装したいずれかの型の値」を表す型である。
値は「元の値」と「その型の `Trait` の実装の表 (vtable)」の組で、メソッドは実行時に表から引いて呼ぶ。

設計の経緯 (単相化との比較、他の言語の調査、決めたこと) は `~/memo/biwa-trait-object-and-dynamic-generics.md`。

## 構文

```bnf
<type> ::= ... | "dyn" <qualified-identifier> <generic-args>?
<cast> ::= <expression> "as" <type>
```

```biwa
trait Shape {
  fn area(self) -> Int;
}

fn area_of(s: dyn Shape) -> Int { s.area() }   // vtable から `area` を引いて呼ぶ

area_of(Square { side = 2 });                   // 引数で変換する
area_of(Rect { w = 2, h = 3 });

fn total(shapes: dyn Shape...) -> Int { .. }    // 型の違う値を 1 つの列に入れる
total(Square { side = 2 }, Rect { w = 2, h = 3 });

let c: dyn Conv[Int] = Square { side = 3 };     // ジェネリック引数を持つ trait
```

`dyn` は型を書けるところならどこにでも書ける (引数、戻り値、`let` の注釈、フィールド、
型引数 `Vec[dyn Shape]`、関数型 `fn(dyn Shape) -> Int`、scene の `#` 行)。

## 変換

`Trait` を実装した型の値は `dyn Trait` に変換できる。プリミティブ (`Int` など) や std の型 (`String` など) も、
`Trait` を実装していれば変換できる。

### 暗黙の変換

期待する型が `dyn Trait` だと分かっている場所では、書かなくても変換する。

| 場所                         | 例                                                  |
| ---------------------------- | --------------------------------------------------- |
| 引数 (関数・メソッド・関数の値) | `area_of(sq)`                                      |
| 可変長引数の値               | `total(sq, rect)` (`shapes: dyn Shape...`)          |
| 注釈のある `let`             | `let s: dyn Shape = sq;`                            |
| 代入                         | `s = rect;`                                         |
| `return` と末尾の式          | `fn pick() -> dyn Shape { sq }`                     |
| struct のフィールド・バリアントの値 | `Holder { shape = sq }`                       |
| `if` 式の枝                  | 片方の枝が `dyn Shape` なら、もう片方を変換する      |

### `as dyn`

期待する型が無い場所では `as dyn Trait` と書く。

```biwa
let s = sq as dyn Shape;                         // 注釈の無い let
let shapes = vec(sq as dyn Shape, rect);         // 最初の値で要素の型が決まると、後ろの値も変換される
let c = if big { sq as dyn Shape } else { rect }; // 片方の枝で決める
twice(s as dyn Shape);                           // `fn twice[T: Shape](x: T)` を `T = dyn Shape` の 1 つにまとめる
```

### 変換しないもの

- 入れ物の中身は変換しない。`Vec[Square]` は `Vec[dyn Shape]` にならない (書き換えを共有するので、変換すると型が壊れる)。
- ジェネリックな型の値も変換しない。`let o: Option[dyn Shape] = Option::Some(sq);` は通らず、
  `Option::Some(sq as dyn Shape)` と書く (`Some` の引数の型は `T` で、`dyn` ではないため)。
- 別の trait の `dyn` どうしは変換できない (`dyn A` → `dyn B`)。スーパートレイトが無いため。
- 呼び先のジェネリック引数を含む `dyn` (`fn f[T](x: dyn Conv[T])`) への暗黙の変換はしない。`as dyn` を書く。

## dyn の上で呼べる項目

vtable に載るのは、次をすべて満たす項目 (メソッド) である。

- `self` を取る
- `self` 以外の引数と戻り値に `Self` が現れない
- 項目自身のジェネリック引数を持たない

満たさない項目は **自動で vtable から外す**。外した項目は dyn の上では呼べないが、残りの項目は呼べる
(Rust は外す項目に `where Self: Sized` を書かせるが、biwa は書かせない)。

```biwa
trait Make {
  fn make(n: Int) -> Self;           // self が無い → 外す
  fn same(self, other: Self) -> Bool; // 引数に Self → 外す
  fn get(self) -> Int;               // dyn の上で呼べる
}

let m: dyn Make = Square::make(8);
m.get();        // 呼べる
m.same(m);      // エラー: `same` は dyn の上で呼べない
```

`dyn Trait` のメソッドを呼ぶのに、`Trait` の `import` は要らない (型に trait が書いてあるため。Rust と同じ)。

## `dyn Trait` も `Trait` を満たす

`dyn Trait` は `Trait` を満たすので、`T: Trait` のジェネリクスに渡せる。
ただし **全項目が dyn の上で呼べる trait に限る** (外した項目には実装が無いため)。

```biwa
fn twice[T: Shape](x: T) -> Int { x.area() * 2 }

let s: dyn Shape = rect;
twice(s);        // T = dyn Shape。中の `x.area()` は vtable 越しに呼ぶ

fn made[T: Make](x: T) -> Int { x.get() }
let m: dyn Make = sq;
made(m);         // エラー: `make` と `same` が dyn の上で呼べないので、`dyn Make` は `Make` を満たさない
```

ジェネリックな関数の中の変換 (`fn erase[T: Shape](x: T) -> dyn Shape { x }`) は、
`T` が `dyn Shape` に決まった実体では何もしない。

## 値の共有

struct と enum は参照なので、変換しても同じ値を指す。dyn 越しの書き換えは元の値から見える。
プリミティブ (`Int` / `Uint` / `Float` / `Bool`) は箱に入れて写すので、元の変数とは別になる。

```biwa
let c = Counter { n = 0 };
let b: dyn Bump = c;
b.bump();        // c.n も 1 になる
```

## まだできないこと

| できないこと                                    | 理由・予定                                                                 |
| ----------------------------------------------- | -------------------------------------------------------------------------- |
| 関連型を持つ trait の dyn (`dyn Iterator`)       | 関連型の型を書く構文が要る (`dyn Iterator[Item = Int]`)。#46 の後の issue |
| `dyn A + B`、`dyn A` → `dyn B`                   | スーパートレイトが無い                                                     |
| 元の型に戻す (下向きのキャスト、`Any`)           | まだ入れない                                                               |
| dyn の `==`                                      | 演算子の trait が無い                                                      |
| `impl dyn Trait { .. }`、`impl dyn A: B`         | 不可 (エラー)。具体の型に実装する                                          |
| `[[host_export]]` の引数・戻り値                 | 不可 (ホストは vtable を作れない)                                          |
| セーブデータへの直列化                           | `dyn` は `Serialize` を実装しない                                          |

## コンパイラの中

- 字句・構文: キーワード `dyn` (`KwDyn`)。AST は `TypReprVal::Dyn(DynTyp { path, genargs })`。scene のパーサと LSP も同じ。
- 名前解決: パスが trait であること、関連型を持たないこと、ジェネリック引数の数を検査し、`TyKind::Dyn(DynTy { trait_def_id, genargs })` にする。
  `impl` の対象と `[[host_export]]` では拒む。
- HIR: `TraitDef::is_dispatchable` / `vtable_items` / `is_fully_dispatchable` が「dyn の上で呼べる項目」を決める (vtable の並びもこれ)。
- trait solver: `dyn` の受け手のメソッドは、その trait の項目から引く (`solve_in_bounds` と同じ。実装は決めない)。
- 型推論:
  - `coerce_to` が変換できる場所で `dyn` と具体の型が出会ったら、変換を `FnDef::coercions` (式 → `dyn` の型) に記録する。
    元の型が trait を実装しているかは、型が決まってから見る (`solve_coercions`)。
  - `satisfies` は `dyn Trait: Trait` を、全項目が dyn の上で呼べるときだけ認める。
  - 新しいエラー: `NotDispatchable`、`NotCoercibleToDyn`、`DynTraitNotSatisfied`。
- MIR:
  - `Rvalue::DynCoerce(値, 元の型, dyn の型)` (テキスト形式 `todyn`)。MIR の構築が `coercions` を見て挟む。
  - `Callee::Virtual { dyn_ty, slot }` (`v`)。単相化だけが作る。
- 単相化:
  - 受け手が `dyn` に決まった trait 越しの呼び出し (`Callee::TraitAssoc`) を `Callee::Virtual` にする。
  - 変換が出てきたら (元の型, dyn の型) の vtable を登録し、実装の実体を作らせる。
  - 元の型が `dyn` に決まった変換 (`T := dyn Trait`) は `Rvalue::Use` にする。
  - `MonoMir::dyn_tys` (dyn の型と vtable の各項目のシグニチャ) と `MonoMir::vtables` を出す。
- wasm:
  - `dyn Trait` は `(struct (field anyref) (field (ref $vt)))`。vtable は項目ごとの関数参照を持つ不変の struct で、
    (元の型, dyn の型) ごとに 1 つのグローバル (`struct.new` と `ref.func` の定数式) に置く。
  - vtable の項目は中継の関数で、`anyref` の元の値を元の型に戻して (`ref.cast`、プリミティブは箱から出して) 実装を呼ぶ。
  - プリミティブの箱は `$__box.i32` / `$__box.f32`。
  - 呼び出しは「元の値、残りの引数、vtable の項目」を積んで `call_ref`。
- `.biwameta` は形式 21 (`DiskTyKind::Dyn`)、`.biwamir` は形式 7 (`dyn` の型、`todyn`、`v`)。
- マングル: `D <trait> <trait の型引数> E`。
