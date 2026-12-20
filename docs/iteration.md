# for 文とイテレータ

`for` / `break` / `continue`、scene の `#for` / `#break` / `#continue`、`std::iter`。
`for` が要素の型を決めるのに使う関連型は `docs/trait.md` の「関連型」。
設計の経緯 (関連型にした理由など) は `~/memo/biwa-for-loop.md`。

## 構文

```bnf
<for-statement>      ::= "for" <identifier> "in" <expression> <block-statement>
<break-statement>    ::= "break" ";"
<continue-statement> ::= "continue" ";"
```

```biwa
let total = 0;
for x in values {
  if x == 3 { continue; }
  if x == 10 { break; }
  total += x;
}
```

- 反復する式は `while` の条件と同じく構造体リテラルを取らない (`for x in v {` の `v {` を構造体リテラルと読まないため)。
- 反復する式はループ変数より外側で解決する (`for x in x.items()` の右の `x` は外側の `x`)。
  ループ変数は本体の中でだけ見える。
- `break` は最も内側のループ (`while` / `for`) を抜け、`continue` は最も内側のループの次の周回へ進む。
  ループの外、および無名関数の本体 (別の関数なので外側のループは見えない) に書くとエラー。

scene の中では `#` を付けて同じものが書ける。本体は `#if` と同じく単独の `}` 行で閉じる。

```biwa
scene list(g: MyGame) -> MyGame {{
    #for item in g.items() {
        #if item.hidden() {
            #continue
        }
        $(item.name()) を持っている。
    }
    >>
    #endscene g
}}
```

## 意味

`for x in e { .. }` は、`e` の型 `I` が `std::iter::Iterable` であることを要求し、次と同じ意味になる。

```biwa
let iter = iterator_from_iterable(e);   // e.iter()
while TRUE {
  match iterator_next(iter) {          // iter.next()
    Some(x) => { .. }
    None => { break; }
  }
}
```

`iterator_from_iterable` と `iterator_next` は std の lang item で、利用者が直接呼ぶものではない。
`x` の型は `I::Iter::Item` である。

## std::iter

```biwa
pub trait Iterator {
  type Item;
  fn next(self) -> Option[Self::Item];
}

pub trait Iterable {
  type Iter: Iterator;
  fn iter(self) -> Self::Iter;
}
```

要素の型を関連型 (`type Item`) にしているのは、要素の型を決めるのがイテレータの側だからである
(1 つの型が 2 種類の要素のイテレータになることは無い)。変換先を呼ぶ側が選ぶ `Into[T]` がジェネリクスなのと対照的である。
関連型にしたので、制限越しの関数は要素の型を引数に持たずに書ける。

```biwa
fn count[C: Iterable](c: C) -> Int {
  let n = 0;
  for x in c {          // x: C::Iter::Item (射影のまま)
    n += 1;
  }
  n
}
```

いま実装があるのは次の 2 つ (`std::collections`)。

| 型          | イテレータ          | 要素                     | 順番       |
| ----------- | ------------------- | ------------------------ | ---------- |
| `Vec[T]`    | `VecIterator[T]`    | `T`                      | 先頭から   |
| `Map[K, V]` | `MapIterator[K, V]` | `MapIteratorItem[K, V]`  | 入れた順   |

```biwa
pub struct MapIteratorItem[K, V] {
  pub key: K,
  pub value: V,
}

for e in scores {        // scores: Map[String, Int]
  total += e.value;
}
```

既にあるキーへの `insert` は順番を変えない。回している途中で足した要素も、位置がまだ来ていなければ回る。
イテレータ自身も `Iterable` なので、途中まで回したイテレータの続きを `for` で回せる。

「要素が `Int` のイテレータ」を制限として書く方法 (関連型の等式制約 `Iterator[Item = Int]`) はまだ無い。

## コンパイラの中

- `for` は AST でも HIR でも展開せずに `ForStmt` として残す。展開先の 2 つの関数は lang item で、パスとして書けないためである。
  HIR の `ForStmt` は展開先の 2 つの呼び出しの式 id を持ち、型推論がそこに呼び出しのジェネリック引数と型を記録する。
- 型推論は 2 つの呼び出しを普通の呼び出しと同じ経路 (`infer_static_call_with_tys`) で型付けするので、
  制限 `I: Iterable` / `I: Iterator` の検査とジェネリック引数の記録も普通の呼び出しと同じになる。
  ループ変数の型は `Option[..]` の中身。`Some` は lang item `option` の enum からバリアントの名前で引く。
- MIR は次の形になる。`break` は出口、`continue` はループ頭へ飛ぶ。

  ```text
  bb:    iter = iterator_from_iterable(e) -> head
  head:  opt = iterator_next(iter) -> test
  test:  switch discr(opt) == Some ? body : exit
  body:  x = (opt as Some)._0; ..; goto head
  exit:
  ```

- `break` / `continue` は MIR の構築がループの (ループ頭, 出口) の積み上げで解決する。
  wasm の構造化 (`biwac_generator::arch::wasm::structure`) は支配木ベースなので、ループからの複数の出口もそのまま扱える。
- lang item: `option` (型、引数 1)、`iterator_from_iterable` / `iterator_next` (関数、引数 1)。
