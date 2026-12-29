# セーブ・ロード

設計の経緯は Biwa の開発メモ (`biwa-save-data-spec.md`) にある。ここは実装の規則をまとめる。

## ゲームの側でやること

- ゲームの状態 `S` (`Game[S]`) に `[[serialize]]` を付ける (`serialize.md`)。`Game::exec` / `Game::load` は `S: Serialize + Deserialize` を要求する。
- セーブ・ロードの画面は UI の Page で作り、ハンドラから `window.save_slots()` を使う (`ui-event-loop.md`)。
  - `save_slots().save_on_id(id)`: 実行中のゲームの今待っているところを、`id` のスロットにセーブする。ゲームの外では何もしない。
  - `save_slots().get_by_id(id) -> Option[SaveData]`。
    `SaveData::checkpoint_record() -> CheckpointRecord` はセーブしたチェックポイントの記録 (スロットの見出しに使う)。
  - `window.load_scene_page(Some(save))`: ロード。ゲームの外ならゲームの画面を見せ、その `on_load` にセーブを渡す
    (そこで `Game::load(window, save).unwrap().exec(scene)`)。ゲームの中なら、そのまま今のゲームをそのセーブに戻す。
- バックログの画面も UI の Page で作り、`window.backlog()` を使う (下の「バックログ」)。
- `CheckpointRecord` (`std::game::save`): チェックポイントの記録。セーブの見出しとバックログで同じ型を使う。
  - `Normal { message }`: `>>`。`message` はそのチェックポイントまでの本文 (素の文字列。色などは落ちる)。
  - `Selection { message, selections, chosen }`: `#select`。`message` は直前の本文 (問いの文。無ければ None)、
    `selections` は選択肢ごとの文字 (`Selector::description`。文字で表せない選択肢は None)、
    `chosen` は選んだ番号 (0 から)。選択肢で待っているところのセーブでは None、バックログではいつも Some。
  - 見せ方 (選択肢をどう書くか・長い本文をどこで切るか・言語) はゲームの UI が決める。std は固定の文字を足さない。
- 選択肢は scene の `#select` 文 (`select.md`)。選ばれた番号は記録され、ロードの早送りでは記録の番号で進む。
- **規則:** scene の流れ (チェックポイントの並び) は、`S` と入力 (選択) だけで決まること。設定 (`Config`) や時刻で変えない。
  ロードは scene の先頭からの早送りで同じ流れをたどる。

## プレイヤーの操作 (`>>` で待っている間)

既読を飛ばす・オート。どの入力で何をするかは `KeyBindings` で変えられる (既定の一覧は `events.md`)。
セーブ・ロード・バックログ・メニューはキーには無く、ゲームが UI で作る。

## バックログ

- `window.backlog().entries() -> Vec[BacklogEntry]` (`std::game::backlog`): 通ったチェックポイント。古いほうから並び、
  今待っているチェックポイントは入らない。ゲームの外では空。
  - `BacklogEntry::record() -> CheckpointRecord`: そのチェックポイントの記録。
  - `BacklogEntry::resume_point() -> SaveData`: そのチェックポイントから再開するセーブ。`window.load_scene_page(Some(..))` に渡すと、
    そこまで戻る (ロードと同じく、その scene の先頭から早送りで再実行する。選択肢なら選ぶところに戻る)。
- 残す数は `DeveloperConfig::with_backlog_limit(BacklogLimit)`: `Unlimited` (すべて) か `Checkpoints(n)` (新しいほうから n 個)。
  既定は `Checkpoints(100)`。
- scene をまたいで残り、どのチェックポイントからでも再開できる (scene の記録はスタックの位置と `#-->` の下の段の記録を持つので、
  セーブと同じ経路で戻れる)。
- ロードすると数え直す: ロードした scene の先頭から、早送りで通ったチェックポイントだけになる。それより前はセーブに書かない。
- 一覧の UI は、要素の `on_load` で `entries()` を読み、`UiHandle::set_children` で行を並べて作る (`ui-event-loop.md`。例は `examples/example` の LOG)。

## 仕組み

- **基点は scene の先頭。** ドライバ (`game/driver.biwa`) は葉の scene を始めるたびに、ジャーナル (`game/journal.biwa`) に
  その scene の記録を作る: id と版、先頭の `Game[S]` の名前と状態を直列化したもの、ドライバのスタックの各段の位置、
  スタックの上の段を積んだ (`#-->` した) scene の記録。積んだ記録は自分の下の段の記録を持たない
  (持つと `#-->` のたびに入れ子で写され、セーブの大きさが段数の指数で増える。読むのはセーブした scene の記録の列だけである)。
- scene の中では、チェックポイント (`>>` と `#select`) の数・選択の番号・各チェックポイントの記録 (`CheckpointRecord`。選択肢の文字と選んだ番号も) を記録する。
- バックログは、チェックポイントの記録とその scene の記録・チェックポイントの番号を、scene をまたいで並べたもの。
- **セーブ** は今の scene の記録と、今のチェックポイントの番号と、根の scene (`exec` に渡したもの) の葉の id の列をファイルに書く
  (`saves/<id>.sav`。id は `A-Za-z0-9.-` 以外のバイトを `_` と 16 進 2 桁にしたもの)。形式の版は 4
  (3 で見出しの文字列をチェックポイントの記録に替え、4 でチェックポイントごとの記録を本文の文字列から `CheckpointRecord` に替えた。古い版のセーブは読めず、空きに見える)。
- **ロード** は std の例外 (`$biwa.scene_load`) でドライバまで戻り、スタックを組み直す:
  1. 0 段目は根の scene の葉の列。
  2. 1 段目以降は `#-->` の行き先。その下の段の今の葉 (`#-->` した scene) を基点から早送りで再実行し、投げられた行き先を受け取る。
  3. 一番上の段の今の葉 (セーブした scene) を基点から、セーブしたチェックポイントの 1 つ前まで早送りで再実行する。選択は記録の値を返す。
     そこからセーブしたチェックポイントまでは普通に流す。
     2 と 3 の早送りは切らずに続ける (切れ目で途中の画面が出ないように)。
  4. scene の id か版が違えば、その scene の先頭から普通に始める (今は知らせない。std にログの手段が無い)。
  5. 根の scene の葉の id の列が違えば (別の物語のセーブ)、先頭から始める。
- バックログからの再開は、そのチェックポイントの scene の記録へのロードである。
- 既読は scene (`id#版`) ごとの読んだチェックポイントの最大で、`read.dat` に残す (プレイをまたぐ)。
- 出力は scene をまたがない (`scene-chain.md`) ので、早送りで出力はすべて作り直される。BGM などの無限の音は、早送りを終えたときに頭から鳴る。

## ランタイム (ABI 7)

- 入力は `sys_timeline_wait_event` が意味を付けずに返す (`events.md`)。
- `sys_timeline_set_skip(on)`: 早送りモード。待たずに返り (入力待ちは「進む」)、エンジン時計を大きく進めて時間で動くものを終端にし、
  音は鳴らさない (論理状態だけ進める)。終えるときに、鳴り続けている無限の音を頭から鳴らす。両エンジンで同じ規則。
  ランタイムは早送りの間も届いた状態を描く。途中の状態を見せないのは std の仕事で、早送りの間は Window の一番手前に
  読み込み中の画面 (黒地の中央に白で `Now Loading...`。`game::ui::LoadingScreen`) を出す。覆っている間は下の要素を押せない。
- ネイティブのヘッドレス (`--headless`) は `--inputs key:Enter,key:KeyS,..` で入力を与えられる (テスト用。`events.md`)。

## 制限 (今は扱わない)

- Window の寿命のもの (音量の設定・ゲームが作ったバス) と、経路の副作用は保存しない。
- セーブの日時は無い (時刻の syscall が無い)。見出しはチェックポイントの記録から作る。
- 選択肢はキーで選べない (UI に focus の仕組みを入れるときに足す)。
