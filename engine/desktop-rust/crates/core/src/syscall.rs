//! ゲーム (wasm) からエンジンへの依頼。
//!
//! std の `[[native(arch="wasm")]]` が import する `biwa:engine` の syscall のうち、
//! エンジンに用があるものを、引数を Rust の値に直した形で持つ。
//! 番号や引数の並びは `engine/nodejs/src/engine/vm/wasm/contract.ts` と同じ取り決めで、
//! wasm の値 (externref / anyref) を触るだけのもの (文字列の連結や Vec・Map) は
//! vm の中で済むのでここには来ない。
//!
//! どれを止める (結果を待つ) かは [`Syscall::blocks`] が決める。

/// ui_id。UI Element と canvas オブジェクトの識別子 (どちらも vm が採番する)。
pub type UiId = u32;

/// エンジンへの依頼 1 つ。
#[derive(Debug, Clone, PartialEq)]
pub enum Syscall {
    /// Message Window に content を積む。描画は始まらない。
    MessagePushText {
        ui: UiId,
        text: String,
        /// 秒間何文字出るか。0 以下なら送らずに一度に出す。
        speed: f32,
        /// 0 = vw, 1 = vh。
        size_unit: i32,
        size_value: f32,
        /// 100〜900。
        weight: i32,
        r: i32,
        g: i32,
        b: i32,
        a: i32,
        /// フォントの候補の列 ([`crate::font`] の形式)。空なら MessageArea の `text_font` を受け継ぐ。
        font: String,
    },
    /// 積まれた content を出し始める。
    MessageFlush {
        ui: UiId,
    },
    /// 枠を空にする。
    MessageClear {
        ui: UiId,
    },
    /// イベント ([`crate::event`]) が来るまで止まり、それを返す。`mask` (`1 << kind` の和) に入るものだけを返す
    /// (入らないものは溜めたまま)。`timeout` [ms] が過ぎたら Timeout。負なら時間切れ無し、0 ならすぐ返る。
    WaitEvent {
        timeout: i32,
        mask: i32,
    },
    /// MessageArea の文字送りを完了させる。進行中だったかを返す。
    RevealAll {
        ui: UiId,
    },
    /// MessageArea が文字送りの途中か。
    IsRevealing {
        ui: UiId,
    },
    /// sync 印の演出 (canvas と音) を終端にする。進行中だったかを返す。
    CompleteSynced,
    /// sync 印の演出が進行中か。
    HasSynced,
    /// 早送りモードを切り替える (`docs/save-data.md`)。早送りの間は待たず、時間で動くものは終端まで進め、音は鳴らさない。
    SetSkip {
        on: bool,
    },

    /// canvas に画像を置く。`id` は vm が採番済み。`parent` が 0 なら canvas の直下、そうでなければそのグループの中。
    CreateObject {
        id: UiId,
        canvas: UiId,
        parent: UiId,
        path: String,
        z_index: i32,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        alpha: f32,
        theta: f32,
        /// x / y / w / h のどれがグループの単位か (`canvas::UNIT_*` のビット)。
        units: i32,
        /// 0: w / h のとおり (負は指定しない)、1: 縦横比を保って w × h に収める。
        fit: i32,
        /// 0 でなければ描かない物体 (参照。ABI 18)。
        reference: i32,
    },
    /// canvas に図形を置く (ABI 18)。`x` / `y` は図形の位置 (箱の中心)、`half_w` / `half_h` は箱の半分の幅・高さで、単位は
    /// `size_units` (ビット 0〜1 が幅・2〜3 が高さ。0 cw・1 ch・2 gw・3 gh)。`primitive` は 0 パス・1 楕円。
    CreateFigure {
        id: UiId,
        canvas: UiId,
        parent: UiId,
        z_index: i32,
        x: f32,
        y: f32,
        units: i32,
        half_w: f32,
        half_h: f32,
        size_units: i32,
        primitive: i32,
        reference: i32,
    },
    /// 図形のパスに命令を足す。`op`: 0 移動 (x, y)・1 直線 (x, y)・2 2 次 (制御点, 点)・3 3 次 (制御点 2 つ, 点)・
    /// 4 円弧 (x, y, rx, ry)・5 閉じる。点は図形の位置からのずれ (y は上が正)。`units` は値ごとの長さの単位
    /// (値 i がビット 2i〜2i+1。0 cw・1 ch・2 gw・3 gh) と、ビット 12 が大きい方の弧・13 が時計回り。
    FigurePath {
        id: UiId,
        op: i32,
        values: [f32; 6],
        units: i32,
    },
    /// 図形の書式。`fill`: 0 塗らない・1 nonzero・2 evenodd。`stroke_unit` が負なら線を引かない。`cap`: 0 butt・1 round・
    /// 2 square。`join`: 0 miter・1 round・2 bevel。長さの単位は `CreateFigure` と同じ番号。
    FigureStyle {
        id: UiId,
        fill: i32,
        stroke_width: f32,
        stroke_unit: i32,
        cap: i32,
        join: i32,
        miter_limit: f32,
        corner: f32,
        corner_unit: i32,
        softness: f32,
        softness_unit: i32,
    },
    /// 物体 `object` に、物体 `source` を元にしたマスクを付ける (ABI 18)。`mode`: 0 alpha・1 luminance・2 色キー。
    /// 色キーは `key_rgb` (0xRRGGBB)・`key_a` (0〜255) と、距離のしきい値・ぼかしの幅 (どれも 0〜1)。
    CreateNodeMask {
        id: UiId,
        object: UiId,
        source: UiId,
        mode: i32,
        invert: i32,
        key_rgb: i32,
        key_a: f32,
        color_range: f32,
        alpha_range: f32,
        color_softness: f32,
        alpha_softness: f32,
    },
    /// canvas に文字を置く。`size` は文字の大きさ (canvas の高さの単位)、`max_width` は折り返す幅 (canvas の幅の単位。
    /// 負なら折り返さない)、`align` は 0 左・1 中央・2 右。`font` は `sys_message_push_text` と同じ形式 (空なら既定)。
    CreateText {
        id: UiId,
        canvas: UiId,
        parent: UiId,
        text: String,
        z_index: i32,
        x: f32,
        y: f32,
        units: i32,
        size: f32,
        weight: i32,
        rgb: i32,
        font: String,
        max_width: f32,
        align: i32,
        reference: i32,
    },
    /// canvas に動画を置く (絵は WebM の AV1。音は std が同じファイルを `video` バスの音として鳴らす)。まだ流れない。
    CreateVideo {
        id: UiId,
        canvas: UiId,
        parent: UiId,
        path: String,
        z_index: i32,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        alpha: f32,
        units: i32,
        fit: i32,
        reference: i32,
    },
    /// 動画の開始を積む (次の発火で始まる)。`offset` [ms] から `repeat` 回 (0 ならずっと)。
    VideoAddStart {
        id: UiId,
        after: i32,
        offset: i32,
        repeat: i32,
    },
    /// 動画の停止を積む (その絵で止まる)。
    VideoAddStop {
        id: UiId,
        after: i32,
    },
    /// 文字の物体の文字列を変える。
    SetText {
        id: UiId,
        text: String,
    },
    /// canvas にグループ (オブジェクトの入れ物) を置く。`width` / `height` が負なら箱は子から決まる。
    CreateGroup {
        id: UiId,
        canvas: UiId,
        parent: UiId,
        z_index: i32,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        alpha: f32,
        theta: f32,
        units: i32,
        reference: i32,
    },
    /// 物体 `object` のマスクを置く。`path` が空なら画像なし (ワイプ)。`kind` は 0 alpha・1 luminance・2 rule・3 wipe。
    CreateMask {
        id: UiId,
        object: UiId,
        path: String,
        kind: i32,
        invert: i32,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        theta: f32,
        units: i32,
        fit: i32,
    },
    /// 箱の外を切るか (0 切らない・1 切る)。
    SetOverflow {
        id: UiId,
        clip: i32,
    },
    /// パラメータの落ち着いた値をすぐ変える (物体でも効果でもよい)。
    SetParam {
        id: UiId,
        param: i32,
        value: f32,
    },
    /// 効果を物体の列の末尾に足す。`id` は vm が採番済み (物体と同じ空間)。
    CreateEffect {
        id: UiId,
        object: UiId,
        kind: i32,
        params: [f32; 4],
    },
    DeleteEffect {
        id: UiId,
    },
    /// メッシュの効果を足す。`expr` は頂点の位置 (根が `Pack(2)`)。`cols` / `rows` が 0 なら格子は自動。
    CreateMeshEffect {
        id: UiId,
        object: UiId,
        expr: u32,
        cols: i32,
        rows: i32,
        margin: [f32; 2],
    },
    /// 破片の効果を足す。`expr` は破片のずれ・回転・拡大率・不透明度 (根が `Pack(5)`)。
    CreateShatterEffect {
        id: UiId,
        object: UiId,
        expr: u32,
        kind: i32,
        a: i32,
        b: i32,
        seed: f32,
        margin: [f32; 2],
    },
    /// 決めた多角形の破片に頂点を足す。
    AddShatterPoint {
        effect: UiId,
        polygon: i32,
        x: f32,
        y: f32,
    },
    /// パーティクルの発生源を置く。粒は物体 `source` の姿 (ABI 18)。`expr` は粒の位置 (x, y)・拡大率・回転・不透明度・
    /// 色に掛ける (r, g, b, a)・ぼかし (根が `Pack(10)`)。`emit_for` が負ならずっと生む。
    CreateParticles {
        id: UiId,
        canvas: UiId,
        parent: UiId,
        source: UiId,
        z_index: i32,
        x: f32,
        y: f32,
        units: i32,
        expr: u32,
        interval: i32,
        lifetime: i32,
        emit_for: i32,
        height: f32,
    },
    /// ピクセルの式の効果を足す。`expr` は色の式 (根が `Pack(4)`) で、ここで使い切る。
    CreateShaderEffect {
        id: UiId,
        object: UiId,
        expr: u32,
    },
    /// グループの中身を写し取る (グループの転換の前)。
    FreezeGroup {
        id: UiId,
    },
    /// 次の発火で始めるグループの転換。
    AddGroupTransition {
        id: UiId,
        kind: i32,
        rule: String,
        param: f32,
        duration: i32,
    },
    /// 合成方法 (0 normal・1 add・2 multiply・3 screen)。
    SetBlend {
        id: UiId,
        blend: i32,
    },
    DeleteObject {
        id: UiId,
        after: i32,
    },
    /// 出力先の Canvas のオブジェクトをすべて今すぐ消す。
    ClearCanvas {
        canvas: UiId,
    },
    /// アニメーションの式を作り始める。`expr` は vm が採番済み。
    CreateExpression {
        expr: u32,
    },
    /// 式に命令を 1 つ積む (後置記法)。`value` は定数の命令だけが使う。
    PushExpression {
        expr: u32,
        op: i32,
        value: f32,
    },
    /// 式をアニメーションにしてオブジェクトのパラメータに積む (次の発火で始まる)。式はここで使い切る。
    /// `handle` は vm が採番済み。`duration` が負ならずっと続く。
    AttachAnimation {
        handle: u32,
        id: UiId,
        param: i32,
        composite: i32,
        expr: u32,
        after: i32,
        duration: i32,
        flags: i32,
    },
    /// アニメーションをすぐ止める。
    DetachAnimation {
        handle: u32,
    },
    /// 今の canvas を写し取り、転換が終わるまで写しを描く。
    FreezeCanvas {
        canvas: UiId,
    },
    /// 次の発火で始める転換。`rule` はルール画像のパス (ルール画像の転換のときだけ)。
    AddCanvasTransition {
        canvas: UiId,
        kind: i32,
        rule: String,
        param: f32,
        duration: i32,
    },
    StartTransitions {
        sync: i32,
    },

    /// UI Element を作る。`id` は vm が採番済み。
    UiCreate {
        id: UiId,
        kind: i32,
    },
    /// property を設定する (ABI 10)。`state` はその値を使う状態 (ビットの和。0 はふつう)。
    /// 文字列の property (`text` など) の値は `s` にある (`u1` / `u2` で渡された文字列を vm が読んだもの)。
    UiSetProperty {
        id: UiId,
        state: i32,
        kind: i32,
        u1: i32,
        u2: i32,
        u3: i32,
        u4: i32,
        i1: i32,
        i2: i32,
        f: f32,
        s: Option<String>,
    },
    /// std が持つ状態 (focus・disabled・checked) を付け外しする (ABI 10)。
    UiSetState {
        ui: UiId,
        state: i32,
        on: bool,
    },
    UiPushChild {
        parent: UiId,
        child: UiId,
    },
    /// Element を子孫ごと木から外して捨てる (ABI 9)。
    UiDelete {
        ui: UiId,
    },
    /// Element にハンドラを預けた。`handle` は vm の表の番号 (関数そのものは vm に残る)。
    /// Element に値を預けた。`handle` は vm の表の番号 (値そのものは vm に残る)。

    // --- 音 (`docs/sound.md`)。id は vm が SoundObject / Bus / Effect の空間ごとに採番済み。 ---
    /// バスを作る。
    SoundBusCreate {
        bus: u32,
    },
    /// バスの effect の列の末尾に、作ってある effect を挿す (繋ぐ前だけ)。
    SoundBusAddEffect {
        bus: u32,
        effect: u32,
    },
    /// effect を作る (まだどのバスにも挿さない)。
    SoundEffectCreate {
        effect: u32,
        kind: i32,
        cfg1: i32,
        cfg2: i32,
    },
    SoundBusAttach {
        bus: u32,
        parent: u32,
    },
    /// 根のバスを出力に繋ぐ。
    SoundOutputAttach {
        bus: u32,
    },
    SoundBusAddStopAll {
        bus: u32,
        after: i32,
    },
    SoundBusDelete {
        bus: u32,
        after: i32,
    },
    SoundBusAddTransition {
        bus: u32,
        param: i32,
        kind: i32,
        value: f32,
        after: i32,
        duration: i32,
    },
    SoundBusSetParam {
        bus: u32,
        param: i32,
        value: f32,
    },
    /// effect にものをぶら下げる (duck の key など)。足した順に index が決まる。使わない引数は 0。
    SoundEffectAddParam {
        effect: u32,
        param: i32,
        i1: i32,
        i2: i32,
        f1: f32,
        f2: f32,
        f3: f32,
    },
    /// `index` は、effect に 1 つだけあるパラメータなら 0、ぶら下げたもののパラメータならぶら下げた順。
    SoundEffectAddTransition {
        effect: u32,
        param: i32,
        index: i32,
        kind: i32,
        value: f32,
        after: i32,
        duration: i32,
    },
    SoundEffectSetParam {
        effect: u32,
        param: i32,
        index: i32,
        value: f32,
    },
    /// SoundObject を作る。まだ鳴らない。`loop_end_ms` = 0 はファイルの終わり。
    SoundCreate {
        id: u32,
        path: String,
        bus: u32,
        volume_db: f32,
        x: f32,
        y: f32,
        loop_start_ms: i32,
        loop_end_ms: i32,
        normalize: i32,
    },
    /// 開始を積む。`repeat` = 0 は無限。
    SoundAddStart {
        id: u32,
        after: i32,
        offset_ms: i32,
        repeat: i32,
    },
    SoundAddStop {
        id: u32,
        after: i32,
    },
    SoundAddTransition {
        id: u32,
        param: i32,
        kind: i32,
        value: f32,
        after: i32,
        duration: i32,
    },
    SoundPreload {
        path: String,
    },
}

impl Syscall {
    /// 結果を待つ (ゲームを止めて返事を受け取る) syscall か。
    pub fn blocks(&self) -> bool {
        matches!(
            self,
            Self::WaitEvent { .. }
                | Self::RevealAll { .. }
                | Self::IsRevealing { .. }
                | Self::CompleteSynced
                | Self::HasSynced
        )
    }

    /// 発行した直後にまとめを送り出すべきか。
    ///
    /// 止まらない syscall はまとめて 1 通で送る。遷移の発火だけは待たせたくないので区切る。
    /// 1 通に収まるので、エンジンが発火の途中でフレームを描くことも無い
    /// (`contract.ts` の `FLUSH_AFTER_CAST` と同じ)。
    pub fn flushes_batch(&self) -> bool {
        matches!(self, Self::StartTransitions { .. })
    }

    /// ログに出す短い名前 (std の import 名)。
    pub fn name(&self) -> &'static str {
        match self {
            Self::MessagePushText { .. } => "sys_message_push_text",
            Self::MessageFlush { .. } => "sys_message_flush",
            Self::MessageClear { .. } => "sys_message_clear",
            Self::WaitEvent { .. } => "sys_timeline_wait_event",
            Self::RevealAll { .. } => "sys_message_reveal_all",
            Self::IsRevealing { .. } => "sys_message_is_revealing",
            Self::CompleteSynced => "sys_timeline_complete_synced",
            Self::HasSynced => "sys_timeline_has_synced",
            Self::SetSkip { .. } => "sys_timeline_set_skip",
            Self::CreateObject { .. } => "sys_canvas_object_create",
            Self::CreateFigure { .. } => "sys_canvas_figure_create",
            Self::FigurePath { .. } => "sys_canvas_figure_path",
            Self::FigureStyle { .. } => "sys_canvas_figure_style",
            Self::CreateNodeMask { .. } => "sys_canvas_mask_node_create",
            Self::CreateGroup { .. } => "sys_canvas_group_create",
            Self::CreateText { .. } => "sys_canvas_text_create",
            Self::SetText { .. } => "sys_canvas_text_set",
            Self::CreateVideo { .. } => "sys_canvas_video_create",
            Self::VideoAddStart { .. } => "sys_canvas_video_add_start",
            Self::VideoAddStop { .. } => "sys_canvas_video_add_stop",
            Self::SetBlend { .. } => "sys_canvas_object_set_blend",
            Self::CreateMask { .. } => "sys_canvas_mask_create",
            Self::SetOverflow { .. } => "sys_canvas_object_set_overflow",
            Self::SetParam { .. } => "sys_canvas_param_set",
            Self::CreateEffect { .. } => "sys_canvas_effect_create",
            Self::DeleteEffect { .. } => "sys_canvas_effect_delete",
            Self::CreateShaderEffect { .. } => "sys_canvas_effect_shader_create",
            Self::CreateMeshEffect { .. } => "sys_canvas_effect_mesh_create",
            Self::CreateShatterEffect { .. } => "sys_canvas_effect_shatter_create",
            Self::AddShatterPoint { .. } => "sys_canvas_effect_shatter_point",
            Self::CreateParticles { .. } => "sys_canvas_particles_create",
            Self::FreezeGroup { .. } => "sys_canvas_group_transition_freeze",
            Self::AddGroupTransition { .. } => "sys_canvas_group_transition_add",
            Self::DeleteObject { .. } => "sys_canvas_object_delete",
            Self::ClearCanvas { .. } => "sys_canvas_clear",
            Self::CreateExpression { .. } => "sys_canvas_animation_create_expression",
            Self::PushExpression { .. } => "sys_canvas_animation_push_expression",
            Self::AttachAnimation { .. } => "sys_canvas_animation_attach",
            Self::DetachAnimation { .. } => "sys_canvas_animation_detach",
            Self::FreezeCanvas { .. } => "sys_canvas_transition_freeze",
            Self::AddCanvasTransition { .. } => "sys_canvas_transition_add",
            Self::StartTransitions { .. } => "sys_timeline_fire",
            Self::UiCreate { .. } => "sys_ui_create",
            Self::UiSetProperty { .. } => "sys_ui_set_property",
            Self::UiSetState { .. } => "sys_ui_set_state",
            Self::UiPushChild { .. } => "sys_ui_push_child",
            Self::UiDelete { .. } => "sys_ui_delete",
            Self::SoundBusCreate { .. } => "sys_sound_bus_create",
            Self::SoundBusAddEffect { .. } => "sys_sound_bus_add_effect",
            Self::SoundEffectCreate { .. } => "sys_sound_effect_create",
            Self::SoundBusAttach { .. } => "sys_sound_bus_attach",
            Self::SoundOutputAttach { .. } => "sys_sound_output_attach",
            Self::SoundBusAddStopAll { .. } => "sys_sound_bus_add_stop_all",
            Self::SoundBusDelete { .. } => "sys_sound_bus_delete",
            Self::SoundBusAddTransition { .. } => "sys_sound_bus_add_transition",
            Self::SoundBusSetParam { .. } => "sys_sound_bus_set_param",
            Self::SoundEffectAddParam { .. } => "sys_sound_effect_add_param",
            Self::SoundEffectAddTransition { .. } => "sys_sound_effect_add_transition",
            Self::SoundEffectSetParam { .. } => "sys_sound_effect_set_param",
            Self::SoundCreate { .. } => "sys_sound_object_create",
            Self::SoundAddStart { .. } => "sys_sound_object_add_start",
            Self::SoundAddStop { .. } => "sys_sound_object_add_stop",
            Self::SoundAddTransition { .. } => "sys_sound_object_add_transition",
            Self::SoundPreload { .. } => "sys_sound_preload",
        }
    }
}
