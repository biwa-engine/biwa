# 選択肢 (`#select`)

scene の中で選択肢を出し、選んだものに応じて分岐する。設計の経緯は Biwa の開発メモ (`biwa-select-stmt.md`) にある。

## 書き方

```biwa
scene foo(g: MyGame) -> MyGame {{
    もっと知りたくなった?
    #select {
        "はい" => {
            いいね。 >>
            #--> explain_details
        }
        "いいえ" => {
            残念。 >>
        }
    }
    #endscene g
}}
```

- `#select {` で始め、腕を `<式> => {` と書いて、閉じる `}` を置く。**腕の行には `#` を付けない。**
- 腕の中はノベルモード (`#if` の中身と同じ)。`>>`、`#` のコード行、`#-->`、`#endscene` を書ける。
  外側の `#for` に対する `#break` / `#continue` も書ける。
- 腕の式は、上から順にすべて評価してから選択肢を出す。値は `Selector` を実装した型で、
  `dyn Selector` に変換される (`trait-object.md`)。
- `select` は予約語である。scene の外では書けず (`select` は scene の中でしか使えない、というエラー)、名前にも使えない。
- 腕が 1 つも無い `#select` はエラー。

## 選択肢の値 (`Selector`)

```biwa
pub trait Selector {
  fn as_selector_ui(self, config: SelectorUiConfig) -> UiElement;   // 見た目
  fn description(self) -> Option[String];                           // セーブの記録に残す文字
}
```

| 型          | 見た目                                              | `description` |
| ----------- | --------------------------------------------------- | ------------- |
| `String`    | `SelectorArea::item_ui` の関数 (無ければ std の既定) | その文字      |
| `Int`       | 文字にして `String` と同じ                           | その文字      |
| `UiElement` | そのもの (`Box` などは `.into()` を付ける)            | None          |

自分の型に `Selector` を実装すれば、その値をそのまま腕に書ける。文字の見た目は `config.text_ui(text)` で作れる
(`item_ui` の設定に従う)。押したときの動きは std が外側に付けるので、見た目は押せなくてよい。

## 出す場所 (`SelectorArea`)

`MessageArea` と同じく、`SelectorArea::new()` で作り、その ID を `ScenePage::new` の 3 つめの引数に渡し、
実体は ScenePage の子孫として自分で置く。選択肢は縦に並ぶ。

```biwa
let selectors = SelectorArea::new()
    .width(vw(60.0))
    .margin_left(vw(20.0))
    .margin_top(vh(18.0))
    .item_ui(fn (text: String) -> UiElement { Box::new().text(text).into() });
let scene_page = ScenePage::new(
    canvas.canvas_id(), message_area.message_area_id(), selectors.selector_area_id(),
    Layers::new(canvas.into(), message_area.into(), selectors.into()));
```

## 動き

- `#select` は `>>` と同じく**チェックポイント**である。
  - 直前に積んだ本文 (問いの文) を出したまま、選択肢を出して待つ。
  - 選ぶと選択肢を消し、ページを閉じて (メッセージ欄を空にして) 腕の本文へ進む。ボイスは `>>` と同じく止める。
- 選択肢を押すと選ぶ。「進む」の入力と、選択肢の外のクリックでは進まない。
- キーでも選べる (`ui-state.md` の focus)。focus の移動 (既定は矢印・Tab) で選択肢に focus を移し、押す (既定は Enter・Space)。
  focus の無いときは、最初 (前なら最後) の選択肢から始まる。
- 選択肢の見た目の外側の要素に hover・active・focus の状態が付く。既定の見た目は、乗ると明るくなり、押すと少し縮み、
  focus で枠が黄色くなる。`item_ui` で作る見た目は自分で `.style(..)` を付ける。
- 待っている間も UI のイベントは配る。メニューの Page を重ねる、セーブ・ロード・バックログ、設定の変更、閉じる要求はそのまま動く。
- 既読スキップとオートは選択肢に着くと止まる。
- **セーブ・ロード** (`save-data.md`)
  - 選んだ番号はジャーナルに記録され、ロードの早送りでは選択肢を出さずに記録の番号で進む。
  - 選択の途中でセーブすると、ロードはその選択まで早送りして選択肢を出し直す。
  - そのセーブの記録 (`SaveData::checkpoint_record()`) は `CheckpointRecord::Selection` で、問いの文と選択肢の文字を持つ (`chosen` は None)。選んだ後はバックログに、選んだ番号付きで残る。
  - 記録の番号が選択肢の数以上なら (scene を書き換えたなど)、早送りをやめて、そこから普通に選ばせる。
- 選択の待ちをロードや「タイトルへ」で抜けたときは、ドライバが選択肢を消す。
- 選択肢の見た目 (`as_selector_ui` が返した要素) の外側の要素に id `__biwa.select.<番号>` (0 から) が付く
  (見た目に付けた id は置き換わる)。ネイティブのヘッドレスでは `--inputs click:#__biwa.select.0` で選べる。

## コンパイラの中

- 字句: `select` は本体と scene の両方で予約語 (`KwSelect`)。scene の字句に `=>` (`MarkFatArrow`) を足した。
- 構文: scene のパーサが `#select` の直下の行をコードの行として読む (`next_line_as_select_arm`)。
  AST は `NovelStmt::Select(NovelSelectStmt { arms, var_id })`。本体の文の位置の `select` は `SelectOutsideScene`。
- 名前解決: 選択肢の式を `#select` の外側で解決し、選んだ番号を入れる名前の無い変数 (`declare_hidden_variable`) を振る。
  HIR には次の形で下ろす。

  ```text
  { let <隠れた変数> = selection_wait(game, e0, e1, e2);
    if <隠れた変数> == 0 { A } else { if <隠れた変数> == 1 { B } else { C } } }
  ```

- lang item `selection_wait`: `fn[S](game: Game[S], selectors: dyn Selector...) -> Uint`。
  std は `game/journal.biwa` に置く。型推論・MIR・wasm は普通の呼び出しと `if` として扱う。
- ランタイム: ABI 9 で `sys_ui_delete(ui)` を足した (選択肢を消すため)。Web とネイティブの両方。
- LSP: 字句が `#select` の直下の行をコードとして切り出し、構文・下ろしも本体のコンパイラと同じ形にする。
