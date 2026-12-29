# scene の連結 (`-->`) と scene のドライバ

scene を値として扱い、つないで実行する仕組み。セーブ・ロード (`save-data.md`) の土台でもある。

## 書き方

```biwa
fn main() {
    // scene の名前は `Scene[S]` の値になる。`-->` でつなぐと、前の scene が返した `Game[S]` で次が始まる。
    Window::new(prologue --> chapter1 --> ending, scene_page, pages).show();
}

scene chapter1(g: MyGame) -> MyGame {{
    ...
    #if bad_end(g) {
        // 今の scene をここで終え、bad_end_scene を始める。それが終わると外側の連結の続き (ending) へ進む。
        #--> bad_end_scene
    }
    ...
    #endscene g
}}
```

- `a --> b` (2 項演算子): `Scene[S]` を 2 つ取って `Scene[S]` を返す。最も優先順位が低く、左結合である。
  連結は平たくする (`(a --> b) --> c` も `a --> (b --> c)` も [a, b, c])。
- `#--> x` (scene の中の文): 今の scene の残りを捨て、`x` (`Scene[S]`。`#--> s2 --> s3` も書ける) を始める。
  `x` が終わると、外側の連結の続きへ進む。`#-->` の後ろ (同じ文の列の中) に文を書くとエラーになる。
- **scene を関数として直接呼ぶことはできない** (`s(g)` は「`Scene[S]` は関数ではない」という型エラー)。
  scene を実行できるのは `-->` と `Game::exec` だけである。
- 依存パッケージの scene も値にできる。
- `#-->` で終わる scene は `#endscene` を書かなくてよい (書けない)。戻り値はコンパイラが補う (到達しない)。

### 連結で scene を定義する

```biwa
scene chapter1 = ch1_intro --> ch1_main --> ch1_end;
scene story = prologue --> chapter1 --> ending;
```

- 右辺には scene のパス (と、連結で定義した別の scene) を `-->` でつないだものだけを書ける。
- 普通の scene の名前と同じく、`-->` の両辺・`#-->`・`Window::new` に書ける。使う位置で葉の連結に展開される。
- 連結で定義した scene 自体には id と版が無い (`scenes.json` に載らない)。セーブ・ロード・既読は葉の scene で記録するので影響しない。
- 循環 (`scene a = b --> a;`) と、scene でないものを右辺に書くのはエラー。
- 今は `.biwameta` に載せないので、依存パッケージから使うことはできない。

## 出力は scene をまたがない

ドライバは葉の scene が終わるたびに、その scene の出力を消す。

- MessageArea の文章 (`sys_message_clear`)
- Canvas のオブジェクト (`sys_canvas_clear`。消す予定のものも今すぐ消す)
- 音: 標準のバス bgm・ambient・se・voice の音を止める (system は止めない)。`Game` の BGM の状態も空にする
  (次の scene で同じ曲を `change_bgm` すると頭から鳴る)。
- MessageArea の見た目: scene が `g.message_area().set_*` で変えていれば、`MessageArea` で宣言した見た目に戻す
  (`MessageAreaHandle::reset_look`。宣言で省いたものは std の既定の値。状態ごとの見た目・遷移はそのまま)。

scene をまたいで背景や BGM を続けたいときは、次の scene の先頭で出し直す
(ロードがその scene の先頭から再実行するため。`save-data.md`)。

## 仕組み

### コンパイラ

- 字句: `-->` は 3 文字の記号 (`->` より先に見る)。コードの字句解析と、scene の本文の字句解析の両方にある。
- 構文: `BinOperator::SceneChain` と、novel の文 `NovelStmt::SceneGoto`。
- 連結の定義は `NovelScene` の AST の `chain` に右辺の式を持つ。名前の登録・可視性・import は普通の scene と同じ経路を通り、
  lowering は本体の代わりに右辺の変数の式を `hir.scene_chains` に置く (`vals` には入らない)。
  `biwac_scene` が使う位置で `scene_chain(scene_new(..), ..)` に展開し、循環と scene でない右辺を検査する。
- 名前解決の lowering: `#--> x` は lang item `scene_goto(game, x)` の文になる。`#-->` の後ろに文があればエラー。
- `biwac_scene::lower_scene_values` (名前解決の後・型推論の前):
  - scene の名前を値として使う位置 → `scene_new(id, version, <scene の本体の関数>)`
  - `a --> b` → `scene_chain(a, b)`
  - scene の値の型は `Scene[S]` になるので、`s(g)` は型推論で「関数ではない」エラーになる。
- lang item: `scene` (型)、`scene_new`、`scene_chain`、`scene_goto`。no_std のパッケージ (std) は定義しなければならない。

### scene の id と版

- id: `<パッケージ>::<モジュール>::<scene の名前>` (ルートのモジュールなら `<パッケージ>::<名前>`)。
- 版: scene のソース (`scene` から `}}` まで) から行コメントを除き、空白をまとめてから FNV-1a でハッシュした 31 bit の値。
  空白やコメントを変えただけでは変わらない。呼んでいる関数の変更は含めない。
- 依存の scene は、`.biwameta` の関数のシンボルに立つ `SYMBOL_FLAG_SCENE` と、記録されたソース (`def_raw_code`) から同じように作る。
- ビルドは自パッケージの scene の id と版の表を `.biwa_build/<arch>/scenes.json` に書く。

### std (`game/driver.biwa`)

- `Scene[S]` は葉 (`SceneLeaf { id, version, body }`) か葉の列。
- `Game::exec(root)` がドライバの入口 (ゲームの画面の `on_load` などから呼ぶ。`ui-event-loop.md`)。
  ゲームをやめる例外 (`$biwa.game_exit`。`quit_game`・閉じる要求) もここで受ける。
  ホストは `on_click` が作った `Game[S]` と根の scene でこれを呼ぶ。
- ドライバは「連結の位置」(`Frame { leaves, next }`) のスタックを持ち、葉を 1 つずつ `call_leaf` で呼ぶ。
- `#-->` は native で `throw $biwa.scene_goto` (値は `(Game[S], Scene[S])` を anyref で) し、`call_leaf` の `try_table` が受ける。
  ドライバは行き先を Frame として積み、今の葉の代わりに辿る。
- tag と、受けた値を置く global は `game/runtime.biwa` にある (wasm の tag と global は import より後に置く必要がある)。

### ランタイム

- 例外処理 (wasm の exception handling。`try_table` / `throw`) が要る。wasmtime 50 は既定で有効。
  V8 (Chrome / Node.js)、JavaScriptCore (Safari 18.2 以上、WebKitGTK 2.52) で動く。
- ABI 6: `main_scene` を `(Game[S], Scene[S])` で呼ぶ。値の種類 `WindowRootScene` (1)。syscall `sys_canvas_clear`。
- ABI 7: `main_scene` と値を預ける仕組みを消した。scene は `Game::exec` が wasm の中で実行する。
