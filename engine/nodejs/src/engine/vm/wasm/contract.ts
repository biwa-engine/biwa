/**
 * wasm 生成物とエンジンの境界の定義。
 *
 * ここが std (`library/std/src/game/runtime.biwa` の `[[native(arch="wasm")]]`)
 * との唯一の合意点である。
 *
 * std は `(import "biwa:engine" "sys_*" ...)` を自分で書き、コンパイラはそれを
 * そのまま生成物の先頭に置く。つまり import の名前空間と名前は
 * std とエンジンの取り決めであって、コンパイラは関知しない。
 */

/** std が書くエンジン API の import 名前空間。 */
export const ENGINE_NAMESPACE = "biwa:engine";

/**
 * syscall の実行のされ方。
 *
 * wasm 本体は Worker で走り、描画はメインスレッドにある。
 * どこで実行するか、そして呼び出し元を止めるかどうかがこの区分である。
 * wasm 側から見ればどれも普通の同期呼び出しで、違いは見えない。
 */
export type SyscallKind =
  /**
   * メインスレッドへ投げて、結果を待たずに返る。
   *
   * 「処理をキューに積んで直ちにリターンする」API。
   * 同じポートへの postMessage は順序が保たれるので、
   * 後続の syscall との前後関係は崩れない。
   */
  | "cast"
  /**
   * メインスレッドへ投げるが、戻り値 (新しい id) は Worker 内で採番して返す。
   *
   * `cast` と同じく止まらないのに戻り値を持てる。
   * 素直に `call` にすると、オブジェクトを 1 つ作るたびに
   * `Atomics.wait` でスレッドが往復してしまう。
   * 採番は単調増加なので決定的で、セーブ・ロードの記録再生とも噛み合う。
   */
  | "alloc"
  /**
   * メインスレッドへ投げて、完了するまで Worker を止める。
   *
   * クリック待ちのように完了までブロックする API。
   * 止まるのは Worker だけなので、描画は動き続ける。
   */
  | "call"
  /**
   * メインスレッドへは投げず、Worker の中で答える (`worker.ts` の `LOCAL_SYSCALLS`)。
   *
   * エンジンの状態に関わらない値 (OS の乱数) を返すもの。
   */
  | "local";

/**
 * `biwa:engine` の各 import をどう捌くか。
 *
 * ここに載っていない import を生成物が要求したら、Worker は
 * その名前を挙げて失敗する (不透明な LinkError にはしない)。
 */
export const ENGINE_SYSCALLS: Record<string, SyscallKind> = {
  // Content API の 3 つは第一引数が出力先の MessageArea の ui_id。
  /** Message Window に content を積む。描画は始まらない。 */
  sys_message_push_text: "cast",
  /** 積まれた content を出し始める。 */
  sys_message_flush: "cast",
  /** 枠を空にする。時機を決めるのは std であってエンジンではない。 */
  sys_message_clear: "cast",
  /** クリックが来るまで止まる。 */
  sys_timeline_wait_event: "call",
  sys_timeline_complete_synced: "call",
  sys_timeline_has_synced: "call",
  sys_message_reveal_all: "call",
  sys_message_is_revealing: "call",
  sys_timeline_set_skip: "cast",

  /** canvas に画像・グループを置く。id を返すが、止まらない。 */
  sys_canvas_object_create: "alloc",
  sys_canvas_group_create: "alloc",
  /** canvas に図形を置く (id を返す)・パスと書式を決める (ABI 18)。 */
  sys_canvas_figure_create: "alloc",
  sys_canvas_figure_path: "cast",
  sys_canvas_figure_style: "cast",
  /** canvas に文字を置く (id を返す)・文字列を変える。 */
  sys_canvas_text_create: "alloc",
  sys_canvas_text_set: "cast",
  /** canvas に動画を置く (id を返す)・開始と停止を積む。 */
  sys_canvas_video_create: "alloc",
  sys_canvas_video_add_start: "cast",
  sys_canvas_video_add_stop: "cast",
  /** 物体のマスクを置く (id を返す)。物体を元にしたマスクも (ABI 18)。 */
  sys_canvas_mask_create: "alloc",
  sys_canvas_mask_node_create: "alloc",
  sys_canvas_object_set_blend: "cast",
  sys_canvas_object_set_overflow: "cast",
  /** パラメータの落ち着いた値をすぐ変える。 */
  sys_canvas_param_set: "cast",
  /** 効果を足す (id を返す)・外す。 */
  sys_canvas_effect_create: "alloc",
  /** ピクセルの式の効果を足す (id を返す)。 */
  sys_canvas_effect_shader_create: "alloc",
  /** メッシュ・破片の効果を足す (id を返す)・決めた多角形の破片に頂点を足す。 */
  sys_canvas_effect_mesh_create: "alloc",
  sys_canvas_effect_shatter_create: "alloc",
  sys_canvas_effect_shatter_point: "cast",
  /** パーティクルの発生源を置く (id を返す)。 */
  sys_canvas_particles_create: "alloc",
  sys_canvas_effect_delete: "cast",
  /** OS の乱数から 32 bit (Worker で答える)。 */
  sys_random_seed: "local",
  /** オブジェクトを消す。 */
  sys_canvas_object_delete: "cast",
  sys_canvas_clear: "cast",
  /** アニメーションの式を作り始める (番号を返す)・命令を積む・オブジェクトに積む (ハンドルを返す)・止める。 */
  sys_canvas_animation_create_expression: "alloc",
  sys_canvas_animation_push_expression: "cast",
  sys_canvas_animation_attach: "alloc",
  sys_canvas_animation_detach: "cast",
  /** 転換: 今の canvas を写し取る・次の発火で始める転換を積む。 */
  sys_canvas_transition_freeze: "cast",
  sys_canvas_transition_add: "cast",
  /** グループの転換: 中身を写し取る・次の発火で始める転換を積む。 */
  sys_canvas_group_transition_freeze: "cast",
  sys_canvas_group_transition_add: "cast",
  /** 積まれた遷移を発火する。 */
  sys_timeline_fire: "cast",
  /** sync 印の演出が終わるまで止まる。 */
  /** エンジン時計の上で指定時間止まる。 */

  // UI Element (`docs/ui-api.md`)。kind の番号は `api/ui.ts` が正で、
  // wasm 側の std はそれを `.wat` に直書きしている。
  /** UI Element を作る。id を返すが、止まらない。 */
  sys_ui_create: "alloc",
  /** property を設定する (状態ごと。文字列の property は u1 / u2 が文字列)。 */
  sys_ui_set_property: "cast",
  /** std が持つ状態 (focus・disabled・checked) を付け外しする。 */
  sys_ui_set_state: "cast",
  /** 子 Element を親に積む。 */
  sys_ui_push_child: "cast",
  sys_ui_delete: "cast",

  // 音 (`docs/sound.md`)。id は SoundObject・Bus・Effect の空間ごとに Worker で採番する (`ALLOC_SPACE`)。
  /** バスを作る。 */
  sys_sound_bus_create: "alloc",
  /** バスの effect の列の末尾に、作ってある effect を挿す (繋ぐ前だけ)。 */
  sys_sound_bus_add_effect: "cast",
  sys_sound_bus_attach: "cast",
  /** 根のバスを出力に繋ぐ。根は 1 本だけ。 */
  sys_sound_output_attach: "cast",
  /** バスの部分木で鳴っている音をすべて止める (発火で)。 */
  sys_sound_bus_add_stop_all: "cast",
  /** `after` の後に、バスとその部分木を消す。 */
  sys_sound_bus_delete: "cast",
  sys_sound_bus_add_transition: "cast",
  /** 即座に値を設定する (発火を待たない)。 */
  sys_sound_bus_set_param: "cast",
  /** effect を作る (まだどのバスにも挿さない)。effect の id を返す。 */
  sys_sound_effect_create: "alloc",
  sys_sound_effect_add_param: "cast",
  sys_sound_effect_add_transition: "cast",
  sys_sound_effect_set_param: "cast",
  /** SoundObject を作る。まだ鳴らない (開始は add_start + start_transitions)。 */
  sys_sound_object_create: "alloc",
  sys_sound_object_add_start: "cast",
  sys_sound_object_add_stop: "cast",
  sys_sound_object_add_transition: "cast",
  /** 音のファイルの読み込みを先に始める。 */
  sys_sound_preload: "cast",

  // ファイル (`docs/filesystem.md`)。どれも止まる。wasm の memory との受け渡しがあるので、
  // Worker は区分の汎用の実装ではなく `worker.ts` の `fsSyscall` で捌く (`FS_SYSCALLS`)。
  sys_fs_read: "call",
  sys_fs_write: "call",
  sys_fs_remove: "call",
  sys_fs_list: "call",
};

/**
 * ファイルの syscall。引数の並びは std の import のまま (`(path_ptr, path_len, ..)`) で、
 * Worker がパスを復号し、中身を wasm の memory と受け渡してからメインスレッドへ投げる。
 *
 * - `sys_fs_read` / `sys_fs_list` (`path, out_ptr, out_cap`): メインスレッドは全体の長さだけを返す。
 *   `out_cap` に収まるときだけ、Worker は `FS_TAKE` で中身を 48 KiB ずつ (base64 で) 受け取り、`out_ptr` に写す。
 * - `sys_fs_write` (`path, data_ptr, data_len`): Worker が中身を写し取って `Uint8Array` で送る。
 * - `sys_fs_remove` (`path`)。
 */
export const FS_SYSCALLS: ReadonlySet<string> = new Set([
  "sys_fs_read",
  "sys_fs_write",
  "sys_fs_remove",
  "sys_fs_list",
]);

/** Worker がメインスレッドから読みの中身を少しずつ受け取る内部の syscall (std の import ではない)。 */
export const FS_TAKE = "__biwa_fs_take";

/**
 * `alloc` の syscall がどの id 空間で採番するか。載っていないものは canvas オブジェクトと UI Element の共通の空間。
 *
 * 音は SoundObject・Bus・Effect を別の空間にする (`docs/sound.md`。それぞれ 1 から振る)。
 */
export const ALLOC_SPACE: Record<string, string> = {
  sys_canvas_animation_create_expression: "expression",
  sys_canvas_animation_attach: "animation",
  sys_sound_object_create: "sound",
  sys_sound_bus_create: "bus",
  sys_sound_effect_create: "effect",
};

/**
 * 文字列を取る syscall で、`(ptr, byte_len)` の対が始まる引数の位置 (0 始まり。wasm から見た並びでの位置)。
 * 文字列を 2 つ以上取るものは、その位置をすべて挙げる。
 *
 * 文字列は wasm の線形メモリ上の UTF-8 で、`[ptr, ptr + byte_len)` にある。
 * 静的なもの (リテラル) は静的プール `[0, __biwa_static_end)`、動的なものはスクラッチ領域にあり、
 * スクラッチは syscall から戻ると std が捨てる。だから Worker は**呼ばれたその場で** decode し、
 * 対を 1 つの JS 文字列に置き換えてから区分どおりに扱う (cast は溜めてから送るので、後では読めない)。
 * メインスレッドから見た引数の並びは、文字列が externref だったころと同じになる。
 *
 * 型で見分けないのは、i32 の並びのどこが文字列かを wasm の型からは判別できないからである。
 */
export const STRING_ARGS: Record<string, readonly number[]> = {
  // text と font。
  sys_message_push_text: [1, 11],
  sys_canvas_object_create: [1],
  sys_canvas_mask_create: [1],
  sys_canvas_text_create: [2, 11],
  sys_canvas_text_set: [1],
  sys_canvas_video_create: [2],
  sys_canvas_transition_add: [2],
  sys_canvas_group_transition_add: [2],
  sys_sound_object_create: [0],
  sys_sound_preload: [0],
};


/**
 * kind によって文字列を取ることがある syscall (ABI 10)。
 *
 * `kindAt` の引数が `isString` に当たるときだけ、`at` から始まる `(ptr, byte_len)` を JS の文字列にし、
 * 位置 `at` に置く (`at + 1` は 0 にする。引数の数は変えない)。
 */
export const KINDED_STRING_ARGS: Record<string, { kindAt: number; at: number; isString: (kind: number) => boolean }> = {
  // UI property の 100 番台 (`api/ui.ts` の `PropertyKind`: Text〜Id) が文字列。
  sys_ui_set_property: { kindAt: 2, at: 3, isString: (kind) => kind >= 102 && kind <= 106 },
};

/**
 * cast したあと直ちに送り出す syscall。
 *
 * cast はまとめて 1 通の postMessage で流している (`bridge.ts`)。
 * 遷移の発火だけは待たせたくないので、ここで区切る。
 * ついでにバッチが 1 通に収まるので、**メインスレッドが発火の途中で
 * フレームを描けない** — 揃って始まることが構造として保証される。
 */
export const FLUSH_AFTER_CAST: ReadonlySet<string> = new Set([
  "sys_timeline_fire",
]);

// NOTE: `sys_message_flush` はここに要らない。直後に `sys_timeline_wait_event` が来て、
// `call` は必ず溜めてある cast を先に流すためである (`bridge.ts`)。
// 「flush はするが待たない」API を std が持ったら、ここに足すこと。
