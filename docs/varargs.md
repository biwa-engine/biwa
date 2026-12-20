# 可変長引数 (variadic arguments)

最後の引数を可変個にする `fn f(xs: T...)` と、既にある列を渡す展開 `f(xs...)`。
呼ばれる側の型は `std::varargs::VarArgs[T]`。
設計の経緯 (他の言語との比較、決めたこと) は `~/memo/biwa-variadic-args.md`。
将来のオプション引数との兼ね合いは `~/memo/biwa-optional-args.md`。

## 構文

```bnf
<argument-list> ::= "(" (<identifier> ":" <type-representation> ",")*
                        (<identifier> ":" <type-representation> "..."? )? ")"
<call-arguments> ::= "(" (<expression> ",")* (<expression> ","? | <expression> "...")? ")"
<fn-type>       ::= "fn" "(" (<type-representation> ",")* (<type-representation> ","? | <type-representation> "...")? ")" ("->" <type-representation>)?
```

- 最後の引数の型の後ろに `...` を付けると、その引数は可変長引数になる。`...` の後ろに `,` は書けない
  (`...` が行末に来るので、1 引数 1 行の書き方でも見た目は揃う)。
- 呼ぶ側で最後の実引数の後ろに `...` を付けると展開になる。これも後ろに `,` は書けない。
- 関数型も可変長を表せる (`fn(Int, String...) -> R`)。

```biwa
fn sum(values: Int...) -> Int {
  let total = 0;
  for v in values {
    total += v;
  }
  total
}

sum(1, 2, 3);          // 6
sum();                 // 0 個でもよい
fn log(tag: String, values: Int...) { .. }
log("t", 1, 2);        // 固定の引数の後ろが可変長の部分

fn wrap(values: Int...) -> Int {
  sum(values...)       // 受け取った列をそのまま渡す
}
let v = vec(4, 5);
sum(v...);             // `Vec` などの `Iterable` も展開できる (写してから渡す)
```

## 意味

### 呼ばれる側

可変長引数 `xs: T...` の型は `VarArgs[T]` (lang item `varargs`)。読むだけの列で、

- `std::iter::Iterable` (要素 `T`) なので `for x in xs { .. }` で回せる
- `len()` / `is_empty()` / `get(i)` を持つ

利用者が `VarArgs` を直接作る手段は無い。要るなら `fn args[T](xs: T...) -> VarArgs[T] { xs }` を挟む。

### 呼ぶ側

型推論が「実引数のどこから先が可変長の部分か」を決め、次のどれかで `VarArgs[T]` 1 つにまとめて渡す。

| 書き方                         | 渡し方                                                                  |
| ------------------------------ | ----------------------------------------------------------------------- |
| `f(a, 1, 2)`                   | 可変長の部分を列にする (`array.new_fixed`) → `va_from_array` で包む     |
| `f(a, xs...)` (`xs: VarArgs[T]`) | そのまま渡す (写さない)                                               |
| `f(a, v...)` (`v` が他の `Iterable`) | `va_from_iterable` で写して渡す                                   |

- 可変長の部分の実引数は、それぞれ要素の型 `T` と同じ型でなければならない (`sum(1, 2.0)` はエラー)。
  型の違う値を混ぜるには、将来の `dyn` (動的ディスパッチ) が要る。
- 展開は可変長の部分の全部を表す。普通の値と混ぜられない (`f(1, xs...)` はエラー)。
  展開の前の実引数は、ちょうど固定の引数の数だけ要る。
- 展開しない実引数は、常に要素 1 個として扱う。`fn f[T](xs: T...)` に `VarArgs[U]` をそのまま渡すと
  `T = VarArgs[U]` の要素 1 個になる (Java の `Object...` のような曖昧さは無い)。
- `VarArgs` でない列を展開するとき、要素の型は `C::Iter::Item` で決まる。ジェネリックな `C` のままでは
  `T` と同じか分からないのでエラーになる (関連型の等式制約が入れば書けるようになる)。
- 実引数は今まで通り左から順に評価し、全部を評価してから列を作る。

### 関数の値

可変長の関数は値にしても可変長の関数型になり、値として呼ぶときも `g(1, 2, 3)` と書ける。

```biwa
let g: fn(Int...) -> Int = sum;
g(1, 2, 3);
```

`fn(Int...) -> R` と `fn(VarArgs[Int]) -> R` は別の型で、互いに代入できない。
wasm の関数型はどちらも「`VarArgs` 1 つを取る関数」で同じ。

### 書ける場所

| 場所                         | 扱い                                                                       |
| ---------------------------- | -------------------------------------------------------------------------- |
| 関数・関連関数・メソッド     | 書ける (`fn extend(self, xs: T...)` も可)                                  |
| trait の項目と impl          | 書ける。宣言と実装で可変長かどうかが一致しなければエラー                   |
| 無名関数                     | 書ける (`fn(xs: Int...) { .. }`。型を省くと要素の型を推論する)             |
| 関数型                       | 書ける (`fn(Int...) -> R`)                                                 |
| native 関数・メソッド        | 不可                                                                       |
| `[[host_export]]` の関数     | 不可 (ホストは `VarArgs` を作れない)                                       |
| scene の引数                 | 不可                                                                       |
| バリアントの構築             | 展開は不可 (`Color::Rgb(xs...)`)                                           |
| scene の `#f(..)` / `$f(..)` | 普通の呼び出しなので書ける (展開も)                                        |

オーバーロードが無いので、「可変長版と固定版のどちらを呼ぶか」の問題は起きない。

## std で使っているところ

- `Vec::vec(values: T...)`: `import std::collections::Vec::vec;` して `vec(1, 2, 3)`。`Vec::of` は無くなった。
- UI の子: `Vertical` / `Horizontal` / `Layers` / `Page` / `ScenePage` / `HorizontalGrid` の `new` は子を可変長引数で受け取り、
  `Window::new(scene_page, pages: Page...)` も同じ。`push` は無い。中では `Vec` に写して持つ。
  `HorizontalGrid::new(column: Uint, children: UiElement...)` は可変長引数を最後にするため引数の順が変わった。
  実行時に組み立てた子の列は展開して渡す (`Vertical::new(buttons...)`)。

```biwa
let menu = Vertical::new(
    heading("MENU"),
    slot_button("slot1", "label 1", on_save),
    sample_button("戻る", on_back).into()
).width(vw(70.0)).into();
Window::new(scene_page, title_page, menu_page).show();
```

## コンパイラの中

- 字句: `...` (`MarkEllipsis`)。浮動小数点数は `.` の後に数字が要るので、`1...` は `1` と `...` に分かれる。
- AST: `ArgDeclList::variadic` / `MethodArgDeclList::variadic`、`FnLiteral::variadic`、`FnTyp::variadic`、`CallExpr::spread`
  (どれも `...` の位置)。
- HIR: `FnSignature::variadic`、`FnTy::variadic`、`Lambda::variadic`。可変長引数の型はここで `VarArgs[T]` になっている
  (名前解決の HIR への変換が lang item `varargs` で包む)。
  `Call` は `spread` と、列の型を記録するための番号 `varargs_id`、型推論が埋める渡し方 `varargs: VarArgsPass` を持つ。
- 型推論: `pack_varargs` が実引数の型の列を呼び先の引数に揃える。列を作る lang item の呼び出し
  (`va_from_array` / `va_from_iterable`) を普通の呼び出しとして型付けし、そのジェネリック引数と `VarArgs[T]` の型を
  `varargs_id` に記録する。
- MIR: `Rvalue::Array(要素の型, 被演算子)` (テキスト形式 `array <型> <被演算子>..`)。関数型の印は型の表の `fnv`。
  MIR の構築 (`lower_call_args`) が `VarArgsPass` に従って列を作る。

  ```text
  f(a, 1, 2)   _3 = array T int:1 int:2; call _4 = va_from_array[T](_3); call f(a, _4)
  ```

- wasm: `array.new_fixed $<Array[T] の配列型> <個数>`。
- `.biwameta` は形式 20 (シグニチャの `variadic`、関数型の `VariadicFn`)、`.biwamir` は形式 6。
- マングル: 関数名は変わらない。可変長の関数型は `F <戻り値> <引数>.. z E` (`z` は Itanium の `...`)。
- lang item: `varargs` (型、引数 1)、`va_from_array` / `va_from_iterable` (関数、引数 1)。
