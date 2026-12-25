# if / else if / else

## コード

```bnf
<if-statement> ::= "if" <expression> <block-statement>
                   ( "else" "if" <expression> <block-statement> )*
                   ( "else" <block-statement> )?
```

```biwa
fn classify(x: Int) -> Int {
    if x < 0 {
        0 - 1
    } else if x == 0 {
        0
    } else {
        1
    }
}
```

- `else if ..` は `else { if .. }` の糖衣構文。AST では、`else` のブロックの中身が入れ子の `if` 1 つだけになる。
- 文の形 (枝がブロック文) では、最後の `else` は無くてもよい。
- 式の形 (枝が値を返す) では、最後は `else` で終わらなければならない。
- 条件式は構造体リテラルを取らない (`if x {` の `x {` を構造体リテラルと読まないため)。

## scene

scene の中では `#` を付けて同じものが書ける。

```biwa
scene s(g: MyGame) -> MyGame {{
    #if g.flag("a") {
        A の場合。
    } else if g.flag(
        "b") {
        B の場合。
    } else {
        それ以外。
    }
}}
```

- 本体は `}` で始まる行で閉じる。
- **`else` は閉じの `}` と同じ行に書く。** `else if` の `if` と条件式と `{` も、その行に書く。次の行に書いた `else` は地の文になる。
- 条件式は、ほかの `#` 行と同じく、行が `(` `[` `,` `.` `::` で終わると次の行に続く。`{` はその行の最後に置く。
- `}` の行には `else ..` のほかは書けない (行コメントは書ける)。
- 地の文のインデントの深さは、`else` の中も `then` の中と同じ (`docs/lexical.md` の「地の文のインデント」)。
