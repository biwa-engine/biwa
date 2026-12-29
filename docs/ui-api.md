# UI API

> **ABI 7 での変更 (2026-12-03):** UI の意味 (Link・SceneStartButton・ScenePage・Page の切り替え・ハンドラと値をランタイムに預けること) は
> ランタイムから std に移った。今の形は `ui-event-loop.md` にある。本文の Link・SceneStartButton・`main_scene`・`sys_ui_set_handler`・
> `sys_ui_set_value` に関する記述は、書いた当時の記録として残している。

最終的に目指すところ

- Phase1
  - Biwa Language 側からEngineが描画処理するUIを制御できるようにする
    - UI syscall の策定、実装 (engine, std)
    - UI を適切に抽象化した型、関数等のstdにおける実装 (std)
- Phase2
  - UI 記述のためのWebライクなXMLベースの記法 (compiler)
    - Biwa Language のサブsyntaxとして追加されるため、React的なUIとロジックを適切に紐づけた表現が可能になる
- Phase3
  - Event ハンドリングの統合
    - 関数を第一級の値として扱えるようにする (compiler)
    - `funcref` でengine側にWasm関数を渡せるようにする (compiler)

entrypoint に fn app() -> Window; が増える
起動時は一番最初にこれが呼び出され、windowが生成される

```biwa
fn app() -> Window {
  let save_data_list = std::game::load_save_data_list();

  <Window scene_page_id="scene" on_event=(on_event) >
    <Page page_id="main" background_image=(title_image) >
      <Vertical margin_left={vw(60)} >
        <Link text="NEW GAME" on_click_link="scene" />
        <Link text="LOAD" on_click_link="load" />
        <Link text="CONFIG" on_click_link="config" />
      </Vertical>
    </Page>

    <Page page_id="load" >
      <HorizontalGrid>
        save_data_list.
          iter().
          map(fn(d) {
            <Link
              text=(match d.name {
                Some(name) => name,
                None => d.timestamp.to_string(),
              })
              on_click_link=("scene?save_id=".concat(d.id))
              background_image=(d.last_snapshot)
            />
          })
      </HorizontalGrid>
    </Page>

    <Page page_id="config" >
    </Page>

    // Window で指定された scene_page_id="scene" の Page に遷移したとき、
    // fn on_new_game() で Game が生成され、
    // scene main() が開始する。
    //
    // page の link にパラメータという概念を導入(クエリパラメータみたいな)
    // ?save_id= から save_id が取得されるようにする
    // on_new_game() は引数に save_id: Option[SaveId] を受け取り、
    // Some のときは save_data_list からそのデータを使用して Game::load(),
    // None のときは Game::new(), した値を返すべき
    //
    // すべての Element には id: String を設定でき、
    // Page 側からcanvas, message_area を id で設定する。
    // on_new_game() は引数に WindowHandle を受け取る (当初は GameWindow という名前で、ホストが ui_id から組み立てていた)。
    // WindowHandle は Window::show() が作ってホストに預けたもので、この2つの出力先を持つ。
    // 以降そのidを介して Canvas API や Content API の出力先が決定される。
    <Page page_id="scene" canvas=("canvas") message_area=("message_area") >
      <Canvas id=("canvas") />
      <MessageArea id=("message_area") />
    </Page>
  </Window>
}
```

## 改訂版: 最終的に目指すところ

- `Window` にはプロパティが追加される
  - `.main_scene: Scene[S]`: シーンをわたす
    `Scene[S]` は `type Scene[S] = fn(Game[S]) -> Game[S];`
    このゲームのカスタムのための型引数`S`を全体で共有するため`Window`も型引数を取る(`Window[S]`)
  - `.scene_page: ScenePage`: シーン実行時に遷移すべきページのUI
    エンジンのUIとstdに `ScenePage` を新設。以下2つをプロパティにもつ。もう文字列のidでElementが相互に参照し合う必要はない(syscall レベルでは ui_id で設定する)
    - `.canvas: Canvas`
    - `.message_area: MessageArea`
  - `.config: Config`: ゲームの設定 (文字の速さ・大きさ・色など)。省くと `Config::default()`。
    プレイをまたいで続くので `Game` ではなく Window に与え、`WindowHandle` に入れて `Game` と共有する。
- `SceneStartButton` Element を新設。基本的なプロパティは`Button`と同じだが、
  - `on_click: fn(WindowHandle) -> Game[S]`: 押されたときに Engine は Biwa Language 側のこのハンドラ関数をよびだす。
    `WindowHandle` (Window の寿命のものの束。出力先もここにある) は `Window::show()` が作って Engine に預けてあるので、
    Engine はそれを中身を見ずに渡すだけ (`docs/host-function-values.md`)。
    Engine はシーンページに遷移し `Window` 全体に指定された `main_scene` に返ってきた `Game[S]` を渡してシーン本体の処理に入る。

```biwa
fn main() -> Window[S] {
  let save_data_list = std::game::load_save_data_list();

  let window = <Window
    on_event=(on_event)

    // fn(Game[S]) -> Game[S]
    main_scene=(scenario)
    config=(Config::default())
    scene_page=(
      <ScenePage
        canvas=(<Canvas />)
        message_area=(<MessageArea />)
      >
      </ScenePage>
    )
  >
    <Page page_id="main" background_image=(title_image) >
      <Vertical margin_left=(vw(60)) >
        <SceneStartButton
          text=("NEW GAME")
          // fn(WindowHandle) -> Game[S]
          on_click=(fn(window) { Game::new(window, "test game", MyGameStates::new()) })
        />
        <Link text="LOAD" on_click_link="load" />
        <Link text="CONFIG" on_click_link="config" />
      </Vertical>
    </Page>

    <Page page_id="load" >
      <HorizontalGrid>
        save_data_list.
          iter().
          map(fn(d) {
            <SceneStartButton
              text=(match d.name {
                Some(name) => name,
                None => d.timestamp.to_string(),
              })

              // fn(WindowHandle) -> Game[S]
              on_click=(fn(window) { Game::load(window, d) })
              background_image=(d.last_snapshot)
            />
          })
      </HorizontalGrid>
    </Page>

    <Page page_id="config" >
    </Page>
  </Window>;

  window.show();
}
```

シーンの最初からの処理とセーブデータのロードによる再開のいずれもを統一的に扱えるための一歩になる。

エントリポイントは以下の変更により1つのみになる。

- `scene main` は廃止される。 `Window` から関数を渡せるため。
- `fn on_new_game` は廃止される。`Game[S]` オブジェクトの生成は `SceneStartButton` に渡したハンドラ関数で行えるため。
- `fn app` は `fn main` に改名。唯一のエントリポイントであるため `main` という名称でよい。

## Elements

- `Window`
  ウィンドウ。UIのrootとなるElement.
  - Properties:
    - `pages: Page...` (可変長引数。`Window::new(scene_page, page1, page2)`)
    - `scene_page_id: String` property に設定されたPageに遷移するとfn on_new_game()
    - `on_event: fn(Event)`
- `Page`
  ページ。Windowの子ElementはPageのリストである必要がある。
  page_id で区別され、Linkでページ遷移することができる
  - Properties:
    - `children: Element...` (可変長引数。`Page::new("main", a, b)`)
    - `page_id: String`
- `Layers`
  いくつかのレイヤー。
  子 Element は渡された順に上のレイヤーに積み上がっていく。
  - Properties:
    - `children: Element...` (可変長引数。`Layers::new(下, 上)`)
- `Box`
  領域を区切る最も基本的な Element.
  - Properties:
    - `child: Element`
- `Button`
  ボタン
  - Properties:
    - `on_click: fn(Event)` クリック時のハンドラ関数を設定可能
      ハンドラ関数の設定は現時点ではcompilerが関数を第一級の値として扱っていないためできず、しばらくはButtonは実装しない
    - child 持てない
- `Link`
  リンク。押されたときにページに飛ぶ
  - Properties:
    - `on_click_link: IntoLink` クリック時の遷移先ページを設定可能
    - child 持てない
- `Image`
  画像
  - Properties:
    - `image: Image`
    - child 持てない
- `Canvas`
  Canvas API により内部に自由に描画が可能な Element.
  通常、ゲーム進行中は1つのCanvasが存在し、描画はそこに行われる。
  Canvas Element として切り出しておくことで、
  将来的に複数キャンバスを使いたい場合やキャンバスのミラーリングをしたい場合に備える。
- `MessageArea`
  Content API によりノベル表現を出力可能な Element.
  通常、ゲーム進行中は1つのMessageAreaが存在し、scene内のノベル表現は Content API を介してそこに行われる。
  枠 (大きさ・余白・背景・枠線・角丸・状態ごとの見た目) は Box と同じ property で、本文の置き方は `text_align`・`align`・`justify`、
  はみ出しは `overflow` で決める (`ui-event-loop.md` の見た目の property)。

### Layout Element

Biwa の UI API は、 Web のように document を記述するためでなく、
当初から UI を表現するために設計される。
したがって、UIの記述に特化した表現を設計に含めて良く、
軽量にUIのレイアウトを記述するための表現の Element として Layout 系 Element を導入する。
また、複数の子Elementを持ちたい場合、 Layout 系 Element を使う必要がある
(レイアウトを特に指定しない領域に対して複数の子Elementを配置可能にすると意図しない配置になりやすいため)。

- `HorizontalLayout`

```
<Horizontal>
  <elem/>
  <elem/>
  <elem/>
</Horizontal>
```

```
-----------------------
       |       |
 elem1 | elem2 | elem3
       |       |
-----------------------
```

- `VerticalLayout`

```
<Vertical>
  <elem/>
  <elem/>
  <elem/>
</Vertical>
```

```
-------|
       |
 elem1 |
       |
-------|
       |
 elem2 |
       |
-------|
       |
 elem3 |
       |
-------|
```

- `HorizontalGridLayout`
  - `column: Uint` の数だけ水平方向に並び、折り返してまた次の行になる

```
<HorizontalGrid column=3>
  <elem/>
  <elem/>
  <elem/>
  <elem/>
  <elem/>
</HorizontalGrid>
```

```
-----------------------
       |       |
 elem1 | elem2 | elem3
       |       |
-----------------------
       |       |
 elem4 | elem5 |
       |       |
----------------
```

// VerticalGridLayout もあるべきだが正直あまり使われないと思われる

## Properties

- `width`
- `height`
- `margin`
- `padding`

units: vw, vh, percent (`width` / `height` は `auto()` も取れる。`UiExtent`。既定は auto)

設定しない property は std の既定の値になる (ランタイムは既定の値を持たない。ABI 18。`ui-event-loop.md`)。

- `text`
  - `text_font`
  - `text_size`
  - `text_weight`
  - `text_color`

- `background_color`
- `background_image`

この2つは排他

### フォント (`text_font`)

`text_font` は `Font` (フォントの候補の列) を取る。子に受け継ぐ。前の候補から順に探し、その候補に無い字は
次の候補で描く (字ごとの代替)。列の最後にはエンジンの既定 (sans-serif) が付く (どの候補にも無い字のため)。
設定しなければ親のものを受け継ぎ、根の Window の既定は std が送る sans-serif である。

```biwa
let body = Font::new(FontFamily::from_file("fonts/KiwiMaru-Regular.ttf")).or(FontFamily::serif());
let code = Font::new(
  FontFamily::from_file("fonts/CourierPrime-Regular.ttf").with_file("fonts/CourierPrime-Bold.ttf"));
Window::new(scene_page, pages).text_font(Font::new(FontFamily::sans_serif()))  // ウィンドウ全体
MessageArea::new().text_font(body)                                              // 本文
Box::new().text("x = 1").text_font(code)                                        // 部分ごと
```

- 候補の出どころは、Web でもネイティブでも同じに扱えるものだけにしている:
  - **同梱したフォントファイル** (`FontFamily::from_file`)。パスは `assets/` 基準の相対パス。形式は TrueType (.ttf) と
    OpenType (.otf)。WOFF / WOFF2 と TrueType Collection (.ttc) は使えない。
    太さ違いのファイルは `with_file` で同じファミリーに足す。太さ・斜体はファイル自身の値を使う。
    太さの合うファイルが無ければ近いものを太らせて (疑似ボールド) 描く。
  - **汎用ファミリー** (`FontFamily::serif()` / `sans_serif()` / `monospace()`。CSS Fonts の汎用ファミリー)。
    実体は端末のフォントで、どちらのエンジンも OS の和文の書体 (Windows は游ゴシック・游明朝、
    macOS はヒラギノ) を先に当てる。
- 端末のフォントを名前で指定すること (CSS の `font-family: "Noto Sans JP"`) と、Google Fonts などの外部の
  フォントは使えない。前者は端末ごとに見た目が変わり、後者は実行時に外部と通信するためである。
- エンジンは同梱したフォントを、ファイルの組ごとに衝突しない名前 (`biwa-asset-N`) で登録する
  (Web は `FontFace`、ネイティブは fontique)。読めないファイルは警告を出して、その候補を飛ばす。
- 読み込みが終わるまで、そのフォントで描く文字は出さない (CSS の `font-display: block` と同じ。
  3 秒経っても終わらなければ代わりのフォントで出し、届いたら差し替わる)。Message Window は読み込みを待ってから
  文字送りを始める。ネイティブは初めて使うときにその場で読むので待たない。
- Message Window の文字は MessageArea (とその祖先) の `text_font` を受け継ぎ、Content API の `fonted` で部分ごとに変えられる。
- 部品 (`RadioGroup` / `NumberInput`) も `text_font` を持つ (中の文字すべてに効く)。

エンジンへは、std が候補の列を次の形の文字列にして送る (CSS の文字列ではない。std の `runtime/font.biwa` だけが作る)。

- 候補を `\n` で区切る。前の候補ほど優先。
- 候補は種類と値を `\t` で区切る:
  - `files\t<path>\t<path>...`: 同梱したフォントファイルの組 (1 つ以上)
  - `generic\t<name>`: `serif` / `sans-serif` / `monospace`
- 空文字列は「指定なし (受け継ぐ)」で、`sys_message_push_text` の `font` でだけ使う。

## Syscall

```
fn sys_ui_create(
  kind: u32, // Element kind
) -> u32; // ui_id

fn sys_ui_set_property(
  ui_id: u32,  // 対象の UI id
  state: u32,  // その値を使う状態 (ビットの和。0 はふつう。ABI 10。`docs/ui-state.md`)
  kind:  u32,  // property kind
  val_u1: u32, val_u2: u32, val_u3: u32, val_u4: u32, // u32 の値 (大きさは val_u1 が単位、色は val_u1..4 が r/g/b/a)
  val_i1: i32, val_i2: i32,                           // val_i1 = 1 はキーワードの値 (ABI 18。auto・親の値・文字の色)。val_i2 は使わない
  val_f: f32,                                         // f32 の値 (大きさの値・倍率など)
);
// 文字列の property (100 番台) は、文字列の (ptr, byte_len) を val_u1 / val_u2 に入れる (ABI 10)。
// どの枠を使うかは property kind ごとに決まっている (`engine/nodejs/src/engine/api/ui.ts` の `PropertyKind`)。
// ランタイムは既定の値を持たない (ABI 18)。push_child の前に種類ごとに要る property が揃っていなければ誤り (`ui-event-loop.md`)。

fn sys_ui_set_state(
  ui_id: u32, // 対象の UI id
  state: u32, // 付け外しする状態 (focus 4・disabled 8・checked 16 の和。hover と active はランタイムが付ける)
  on:    u32, // 1 なら付ける、0 なら外す
);
// ABI 10。`docs/ui-state.md`。

fn sys_ui_push_child(
  parent: u32, // 親 Element
  child: u32,  // 子 Element
);

fn sys_ui_delete(
  ui_id: u32, // 消す Element
);
// Element を子孫ごと木から外して捨てる (ABI 9)。捨てた ui_id はもう使えない。
// std が `#select` の選択肢を出し終えたときに使う (`docs/select.md`)。
// 親 Element が子を
// - 複数持てる場合 => 一番後ろに追加
// - 1つのみ持てる場合 => ないならば追加、あるならば既存のものは削除されて場所を奪う
// - 持てない場合 => 見た目上は何も起こらない。childはEngine上のElementリストから削除される
//
// create と push を分けることで、
// プリミティブなsyscallしかないがElementのpropertyを十分に設定したうえで
// アトミックに UI Element を出現させることができる
```

## UI XML-based Syntax

UI Element 記法は以下のようなEBNFで表せる。
なお、UI Element は式(expression)の1つの形態である。
XMLのタグを閉じるための `>` は引数の値の`<expression>`に後続すると大なりと区別がつかず、
優先度的に大なりとしてパースされてしまうため、引数の値の式にはカッコを必要とした。

```ebnf
<ui-element>
::= `<` <path> (<identifier> `=` `(` <expression> `)` )* `>` (<expression> | <ui-element>* ) `</` <path> `>`
  | `<` <path> (<identifier> `=` `(` <expression> `)` )* `/>`
```

以下のXML-based UI expressionは、

```biwa
<foo::bar baz=(a) qux=(b(1, 2)) >
  <hoge/>
  <fuga/>
</foo::bar>
```

以下の関数呼び出しの糖衣構文にすぎない。

```biwa
foo::bar(
  vec(
    hoge(),
    fuga(),
  ),
  baz = a,
  qux = b(1, 2),
)
```

子要素の位置にある値は第一引数に渡される。

<identifier> `=` `(` <expression> `)` の代入表現は単にその名前の引数に値を渡しているに過ぎない。
導入が検討されているデフォルト引数に対する名前による引数渡しに近い
(ただしデフォルト引数に対する引数渡しが`Some()`でくくる必要がないのに対し、こちらではそのまま渡されるため`Some()`が必要になることが検討されている)。

XML-based UI expression が使えるのは以下のようなシグニチャの関数の呼び出しである
(`UiElement`, `UiPage`, `Window`, `Iterable`, `Vec`, `Vec::vec`(可変長引数により複数の値を渡して`Vec`を生成できる) はいずれも lang item)。

子要素は `Iterable[_]` ならコンパイラにより `vec()`で括られるし、
そうでないならそのまま渡される(コンパイラは当該関数の第一引数の型までは見に行く必要がある)。

関数呼び出しであるため、当該関数のimport状況によってはパスで参照したいことがあるため、
`<` のあとは <path> をパースする。

```biwa
fn(
  // 子Elementは取らないが引数は0個以上取れる
) -> UiElement;

fn(
  child: UiElement,
  // 子Element以外の引数も0個以上取れる
) -> UiElement;

// 子は可変長引数で渡す (`docs/varargs.md`)。可変長引数は最後なので、他の引数は前に置く。
// 実行時に組み立てた列は展開して渡す (`Vertical::new(buttons...)`)。
fn(
  // 子Element以外の引数も0個以上取れる
  children: UiElement...
) -> UiElement;

// UiPage を返す場合も同様
fn(
  // 子Element以外の引数も0個以上取れる
  children: UiElement...
) -> UiPage;

fn(
  // 子Element以外の引数も0個以上取れる
  pages: UiPage...
) -> Window;
```

`UiElement` は `enum` として実装する。
Element の種類ごとに分岐し適切な syscall を発行するため。
