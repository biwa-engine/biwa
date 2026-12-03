# ホストとの関数の受け渡し

> **ABI 7 での変更 (2026-12-03):** UI の意味 (Link・SceneStartButton・ScenePage・Page の切り替え・ハンドラと値をランタイムに預けること) は
> ランタイムから std に移った。今の形は `ui-event-loop.md` にある。本文の Link・SceneStartButton・`main_scene`・`sys_ui_set_handler`・
> `sys_ui_set_value` に関する記述は、書いた当時の記録として残している。

> **注 (2026-11-19)**: TypeScript のターゲットは廃止した (issue #23)。コンパイラ・std・Web runtime から TypeScript の経路は取り除いてある。
> 本文の TypeScript のターゲットに関する記述は、書いた当時の記録として残している。

Biwa の関数の値 (`fn(A) -> R`。名前の付いた関数・scene・無名関数) を syscall でホスト (エンジン) に渡し、
ホストが後でそれを呼ぶときの規定。UI のハンドラ (`Window.main_scene`、`SceneStartButton.on_click`、
いずれ `Button.on_click` / `Window.on_event`) の土台である。

関数の値そのものの言語仕様は `function-as-the-first-class-type.md`、
UI の改訂版の流れは `ui-api.md` と `ui-api-impl-status.md` §19 にある。

## 要約

- Biwa → ホスト: syscall の引数で関数を渡す。wasm では import の引数の型は `funcref`。
- ホストは関数を**ハンドラの表** (番号 → 関数) に預け、番号 (handle) で指す。
  wasm では表は Worker にあり、メインスレッドには番号だけが届く。
- ホスト → Biwa: 預かった関数を、ハンドラの種類ごとに決まった形で呼ぶ。引数・戻り値の中身は見ない。
- 呼んでよいのは Biwa のコードが走っていないときだけ (再入しない)。
- 表の項目は持ち主 (UI Element) が消えるときに手放す。
- 型の安全は Biwa 側が保証する。ホストは型を知らない。
- 関数でない**値** (struct) も同じ表に預けられる (「値を預ける」)。ホストは呼ばず、後で host export の引数として返すだけである。

## Biwa → ホスト

### wasm

std の native が関数の値を `funcref` の引数として import に渡す。

```wat
(import "biwa:engine" "sys_ui_set_handler"
  (func $sys_ui_set_handler (param i32 i32 funcref)))
```

```biwa
[[native(arch="wasm")]]
fn sys_ui_set_handler[A, R](ui_id: Uint, kind: Uint, f: fn(A) -> R) {{
  local.get 0
  local.get 1
  local.get 2
  call $sys_ui_set_handler
}}
```

- 生成物の中で関数の値は `(ref null $F)` (`$F` は関数型ごとの型) である。
  どの `(ref null $F)` も `funcref` の部分型なので、そのまま `funcref` の引数に渡せる。
  std の native は単相化後の型名 (`$__fn.fN`) を知らなくてよく、ジェネリックな native 1 つで済む。
- 単相化に追加の仕組みは要らない。渡す関数は `Const::FnDef` として根から到達するので実体が作られ、
  `ref.func` のための `(elem declare func ..)` も既に出ている。
- JS 側には呼べる関数 (wasm の関数のラッパー、`length` は引数の数) として届く。

### TypeScript

関数の値は普通の JS の関数である。std の native が `retainHandler(f)` (`@biwa/engine/api/handler`) で
メインスレッドの表に預け、番号に替えてから syscall の実装を呼ぶ。
scene (generator function) を預けた場合、呼ぶ側が kernel で回す必要がある (未実装。TypeScript は tier 2)。

## ハンドラの表

関数 (wasm の関数のラッパー) は `postMessage` できず、UI の DOM はメインスレッドにある。
そこで関数は**関数が生きているスレッドの表**に預け、他所には番号だけを渡す。

| ターゲット | 表の場所                          | メインスレッドに届くもの |
| ---------- | --------------------------------- | ------------------------ |
| wasm       | Worker (`vm/wasm/worker.ts`)      | 番号                     |
| TypeScript | メインスレッド (`api/handler.ts`) | 番号                     |

- 番号は 1 から振る単調増加の整数で、0 は「無し」に取っておく。ui_id と同じく決定的である。
- wasm では syscall の区分 `retain` (`vm/wasm/contract.ts`) が、引数のうち関数であるものを表に預けて番号に替え、
  あとは `cast` と同じく積んで返る。
- メインスレッドは番号を UI Element ごとに「ハンドラの種類 → 番号」で持つ (`UIObjects`)。
  関数そのものは持たない。

## 寿命

- 表が関数を握っている間、その関数は GC されない。
- 番号は**持ち主の Element が消えるとき**に手放す。
  - 同じ Element・同じ種類に設定し直したときは、古い番号を手放す。
  - 設定できなかったとき (Element が無い、種類を知らない、その Element には付けられない) は、
    その番号をすぐに手放す。誰も呼ばないのに握り続けないため。
- wasm では、メインスレッドが手放す番号を Worker に `{ kind: "release", handles }` で送り、Worker が表から外す。
  Worker は Biwa のコードを実行している間イベントループに帰らないので、
  知らせが処理されるのは Worker が手すきになってからである。手放すのが遅れるだけで、害は無い。
- Window はいまのところ消える経路が無いので、Window のハンドラはページが閉じるまで生きる。

## ホスト → Biwa

ホストは預かった関数を、ハンドラの種類ごとに決まった形で呼ぶ。

- 引数・戻り値は wasm の型の規則で JS と行き来する。
  - `i32` / `f32` (`Int` / `Uint` / `Float` / `Bool`): JS の数。
  - struct・enum などの GC 参照 (`WindowHandle`、`Game[S]` …): 中身の見えない JS の値。
    ホストは受け取ったものをそのまま次の呼び出しに渡すだけで、中を見ない。
    `S` のような型引数はホストに見えない。
  - `String` は std の struct (中身は wasm の側) なので、他の struct と同じく中身の見えない値である。
    ホストへ文字列を渡す syscall は、線形メモリ上の `(ptr, byte_len)` で渡す (`execution-model.md`)。
- 形の合わない値を渡すと、wasm の境界で `TypeError` になる
  (例: `fn(Game[S]) -> Game[S]` に数を渡す)。`null` は境界を通るが、Biwa 側で使った時点で trap する。
  したがってホストは種類ごとの形を守らなければならない。
- 型の安全は Biwa 側が保証する。std の型付きの API (`Window::new(main_scene: Scene[S], ..)`、
  `SceneStartButton::new(on_click: fn(WindowHandle) -> Game[S])`) が
  種類ごとの形に合う関数しか `sys_ui_set_handler` に渡さず、UI の木の型引数 `S` が
  `main_scene` と `on_click` の `Game[S]` を揃える。ホストは kind の番号しか見ない。

### scene の開始 (今ある唯一の呼び出し)

SceneStartButton が押されると:

1. メインスレッド (`UIObjects`) が、ボタンの `on_click` の番号・Window の `main_scene` の番号・
   Window に預けた `WindowHandle` と根の scene の番号を揃え、Worker に `{ kind: "startScene", .. }` を送る。
   Window の ScenePage の出力先 (Canvas / MessageArea) が ScenePage の子孫に置かれていることも確かめるが、
   その ui_id は `WindowHandle` の中にあるので、ホストからは渡さない。
2. Worker が `game = on_click(window_handle)` で `Game[S]` を作らせる。
3. ScenePage を見せる (Worker 自身が流す cast `__biwa_enter_scene_page`。`on_click` の中の syscall の後に並ぶ)。
4. `main_scene(game, root)` を呼ぶ。`main_scene` は std の scene のドライバ (`game::driver::exec`) で、
   根の scene の木を辿って葉の scene を 1 つずつ実行する (`scene-chain.md`)。終わると (今は) ゲームの実行が終わる。

2 回目以降の開始は未定義で、メインスレッドは最初の 1 回だけ送る (`ui-api-impl-status.md` §19 の R8)。

### 呼んでよいとき

**Worker が Biwa のコードを実行していないときだけ**呼んでよい。

- 今の流れでは、UI を表示した後 (`show` が返った後) にイベントを待っている状態がこれに当たる。
  Worker はイベントループに戻っているので、メインスレッドからの知らせを受けて呼べる。
- scene の実行中は、Worker は止まる syscall (`Atomics.wait`) の中にいる。そこから預かった関数を呼び返すこと
  (再入) はしない。scene の外でしか押されない `SceneStartButton` にはこれで足りる。
  scene の実行中にも押せる `Button.on_click` / `Window.on_event` (`ui-api.md` の Phase3) で、
  再入を許すか、イベントを積んで scene の切れ目で処理するかを決める。
- 呼び出しは Worker の中で同期に行う。呼んだ先が止まる syscall を出せば、そこで Worker が止まるのは
  scene と同じである。

## ハンドラの種類

番号は engine の `src/engine/api/ui.ts` の `HandlerKind` が正。

| kind | 名前                      | 付けられる Element            | 形                                    | 使う段階 |
| ---- | ------------------------- | ----------------------------- | ------------------------------------- | -------- |
| 0    | `WindowMainScene`         | `Window`                      | `fn(Game[S], Scene[S]) -> Game[S]` (std のドライバ) | R4       |
| 1    | `SceneStartButtonOnClick` | `SceneStartButton`            | `fn(WindowHandle) -> Game[S]`         | R6       |

- `WindowMainScene` は**必須**である。std の `Window::show()` が Page より先に設定する。中身はゲームの scene ではなく
  std の scene のドライバで、ゲームの scene (`Window::new(main_scene, ..)`) は値 `WindowRootScene` として別に預ける (ABI 6)。エンジンは、これ (と `scene_page`) が無いまま Window に Page を積まれたら
  ゲームを止める (`UiContractError`)。

種類を足すときは、`HandlerKind` と付けられる Element (`HANDLER_TARGETS`)、
それを設定する std の型付きの API、ホストの呼ぶ側を対で変更する。
今の native は引数 1 つの関数だけを扱う。他の個数が要れば個数ごとに native を足す (import は `funcref` のままでよい)。

## 値を預ける

関数でない Biwa の値 (struct) を、ホストが中身を見ずに預かり、後で預かった関数の引数として渡す。
ホストは値を呼びも読みもしない。

### なぜ要るか

`fn main()` で作ったものを scene (`Game`) まで運ぶ道が、これしか無い。

- `fn main()` は UI を出して返る。scene はその後に、ホストが `on_click` と `main_scene` を呼んで始める。
- クロージャは無い (`function-as-the-first-class-type.md`) ので、`on_click` が `main` の変数を捕まえることはできない。
- そこで std の `Window::show()` が値を Window に預け、ホストが scene を始めるときに `on_click` に渡す。

最初の使い道は、Window (= アプリケーション全体) の寿命のものの束 `WindowHandle` である。
scene の出力先 (Canvas / MessageArea) や、音のバスの木・プレイヤーの設定のように、
1 回のプレイ (`Game`) より長く、Window と同じだけ生きるものを入れる。`Game[S]` はプレイの間これを持ち続け、
Window への副作用の経路にする (struct は参照なので、書き換えは Window の側からも見える)。

ホストとの取り決めは「預かった値を `on_click` に渡す」ことだけなので、`WindowHandle` に何を足しても
ホストと ABI は変わらない (以前は std の host export `__biwa_std_game_window_new` にホストが ui_id を渡して
組み立てさせていたが、引数を変えるたびに std とホストの両方を直すことになるのでやめた)。

### 渡し方と返し方

- Biwa → ホスト: `sys_ui_set_value(ui_id, kind, v)`。wasm の import の型は `anyref`。
  どの struct の参照も `anyref` の部分型なので、std の native は型名を書かずに済む (関数の `funcref` と同じ)。
  値は struct (WasmGC の参照型) に限る。
- 預ける表と番号の空間は関数と共有する。手放し方も同じ (持ち主の Element が消えるとき、置き換えたとき、設定できなかったとき)。
  ただし種類の番号の空間 (`ValueKind`) はハンドラ (`HandlerKind`) と別である。
- ホスト → Biwa: 預かった関数 (`on_click`) の引数として渡す。引数の型は std の struct なので、
  別の値を渡すと wasm の境界で弾かれる (V8 は `TypeError`、wasmtime は型の不一致のエラー)。
- wasm の Worker は表に JS の値として持つ。区分 `retain` の syscall は、型ではなく**引数の位置** (`contract.ts` の `RETAINED_ARG`)
  で預けるものを決める。WasmGC の struct は JS からは `Map` などの externref と同じ「ただのオブジェクト」に見え、区別できないからである。
- ネイティブ (wasmtime) は `OwnedRooted<AnyRef>` で握る (握っている間は回収されない)。

### 値の種類

番号は engine の `src/engine/api/ui.ts` の `ValueKind` が正。

| kind | 名前           | 付けられる Element | 型                     | 渡す先                                   |
| ---- | -------------- | ------------------ | ---------------------- | ---------------------------------------- |
| 0    | `WindowHandle` | `Window`           | std の `WindowHandle`  | `SceneStartButtonOnClick` の引数         |
| 1    | `WindowRootScene` | `Window`        | std の `Scene[S]`      | `WindowMainScene` の 2 つめの引数        |

- `WindowHandle` と `WindowRootScene` は**必須**である。std の `Window::show()` が Page より先に必ず預ける。
  エンジンは、これが無いまま Window に Page を積まれたらゲームを止める (`main_scene` と同じ)。
  ゲームの作者が書くものではないので、無ければ std とエンジンの食い違いである。

## syscall

| syscall              | 引数                                  | wasm の区分 | 説明                                     |
| -------------------- | ------------------------------------- | ----------- | ---------------------------------------- |
| `sys_ui_set_handler` | `ui_id: Uint, kind: Uint, f: funcref` | `retain`    | Element にハンドラを設定する。積んで返る |
| `sys_ui_set_value`   | `ui_id: Uint, kind: Uint, v: anyref`  | `retain`    | Element に値を設定する。積んで返る       |
