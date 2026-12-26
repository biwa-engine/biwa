//! ウィンドウを出して動かす。
//!
//! 部品をつなぐだけである:
//! - `platform` のイベントループから来るイベントを、エンジン (`core`) への操作に直す
//! - `vm` からの知らせ (syscall) をエンジンに当て、止まる syscall の返事を保留する
//! - エンジンの画像の読み込みの依頼を `image` に渡し、読めた画像をエンジン (大きさ) と `render` (テクスチャ) に渡す
//! - エンジンの音の読み込みの依頼を `audio-decode` に渡し、読めた音をエンジン (長さ) と `audio-kira` (PCM) に渡す。
//!   エンジンのミキサーの論理状態の変化 (`AudioCommand`) は `audio-kira` に当てる
//! - 描き直しが要るときだけ、エンジンの描画の指示を `render` で描く (文字は `text`)
//!
//! ゲームは決まった大きさ (論理ピクセル。既定は 1280x720) の画面として組み、ウィンドウに収まるよう
//! 縦横比を保って拡大・縮小する。余りは黒い帯 (レターボックス)。ウィンドウの大きさや全画面のモニタの
//! 比が違っても、レイアウトは変わらない。ウィンドウの縦横比も、できる OS (Windows / macOS) では固定する。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use biwa_player_core::engine::{CallStatus, Engine};
use biwa_player_core::geometry::{Rect, Viewport};
use biwa_player_core::image::{DecodedImage, ImageHandle};
use biwa_player_audio_decode::SoundLoader;
use biwa_player_audio_kira::AudioOutput;
use biwa_player_image::ImageLoader;
use biwa_player_video::VideoStream;
use biwa_player_layout::TaffyLayouter;
use biwa_player_platform::{App, Event, Flow, Waker, WheelUnit, Window, WindowOptions, WindowSize};
use biwa_player_render::{FrameStatus, Renderer};
use biwa_player_text::TextSystem;
use biwa_player_vm::{CallReply, Collector, Vm, VmEvent, VmOptions};

use crate::dev::{self, DevCommand};
use crate::options::Options;

/// 1 フレームで進める時間の上限。描画が詰まったときに文字送りが一気に飛ばないように。
const MAX_FRAME_STEP: Duration = Duration::from_millis(100);

pub fn run(options: &Options, wasm: Vec<u8>) -> Result<(), String> {
    let screen = options.screen;
    let window = WindowOptions {
        title: options.title.clone(),
        width: f64::from(screen.0),
        height: f64::from(screen.1),
        aspect_ratio: Some(screen),
    };
    let game = GameSource {
        wasm: options.wasm.clone(),
        assets: options.assets.clone(),
        collector: options.collector,
        save_dir: crate::saves::resolve(&options.game_id, options.save_dir.as_deref()),
    };
    if game.assets.is_none() {
        eprintln!("[biwa] no assets directory found; images will not be shown (pass --assets)");
    }
    let trace = options.trace;
    let dev_mode = options.dev;
    let mut spawn_error = None;
    let result = biwa_player_platform::run(window, |waker| {
        let dev = dev_mode.then(|| {
            let waker = waker.clone();
            dev::listen(move || waker.wake())
        });
        let mut player = Player::new(waker, game, screen, trace, dev);
        if let Err(e) = player.start(wasm) {
            spawn_error = Some(e);
        }
        player
    });
    if let Some(e) = spawn_error {
        return Err(e);
    }
    result.map_err(|e| e.to_string())
}

/// ゲームの在りか。開発モードで読み直すときに使う。
struct GameSource {
    wasm: PathBuf,
    assets: Option<PathBuf>,
    collector: Collector,
    /// ゲームのファイルの置き場所 (起動時に 1 度だけ決める)。
    save_dir: Option<PathBuf>,
}

struct Player {
    waker: Waker,
    game: GameSource,
    /// 開発モードの指示 (`--dev` のときだけ)。
    dev: Option<Receiver<DevCommand>>,
    vm: Option<Vm>,
    images: Option<ImageLoader>,
    sounds: Option<SoundLoader>,
    /// 音を鳴らす側。ゲームをやり直すたびに作り直す (出力も閉じ直す)。
    audio: AudioOutput,
    /// 読めたが、描画の準備 (ウィンドウ) の前に届いた画像。
    unuploaded: Vec<(ImageHandle, DecodedImage)>,
    /// 開いた動画 (絵を書き込むテクスチャの番号ごと)。
    videos: HashMap<ImageHandle, VideoStream>,
    engine: Engine,
    text: TextSystem,
    layouter: TaffyLayouter,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    size: Option<WindowSize>,
    /// ゲームの画面の大きさ (論理ピクセル)。
    screen: (u32, u32),
    /// 描けないまま (ウィンドウが見えていない) の変更がある。見えるようになったら描く。
    stale: bool,
    /// 返事を保留している止まる syscall。
    pending: Option<CallReply>,
    /// 最後にエンジン時計を進めた時刻。動いているものが無い間は `None`。
    last_tick: Option<Instant>,
    trace: bool,
    /// ゲーム (std) が答えていない閉じる要求 (×) の時刻。
    close_requested_at: Option<Instant>,
    /// 最後に vm から知らせ (syscall) が届いた時刻。
    last_vm_activity: Instant,
}

/// × を押してからこの時間、ゲームから syscall も `main` の終了も無ければ、次の × で強制的に閉じる。
const FORCE_CLOSE_AFTER: std::time::Duration = std::time::Duration::from_millis(5000);

impl Player {
    fn new(
        waker: Waker,
        game: GameSource,
        screen: (u32, u32),
        trace: bool,
        dev: Option<Receiver<DevCommand>>,
    ) -> Self {
        Self {
            waker,
            game,
            dev,
            vm: None,
            images: None,
            sounds: None,
            audio: AudioOutput::new(),
            unuploaded: Vec::new(),
            videos: HashMap::new(),
            engine: Engine::new(),
            text: TextSystem::new(),
            layouter: TaffyLayouter::new(),
            window: None,
            renderer: None,
            size: None,
            screen,
            stale: false,
            pending: None,
            last_tick: None,
            trace,
            close_requested_at: None,
            last_vm_activity: Instant::now(),
        }
    }

    /// ゲームを最初から始める (前のゲームがあれば捨てる)。ウィンドウ・文字・描画の準備はそのまま使う。
    fn start(&mut self, wasm: Vec<u8>) -> Result<(), String> {
        // 前の vm と画像の読み込みは、チャネルが閉じれば終わる (vm は次のホスト呼び出しで trap する)。
        self.vm = None;
        self.images = None;
        self.sounds = None;
        self.audio = AudioOutput::new();
        self.pending = None;
        self.unuploaded.clear();
        self.videos.clear();
        self.last_tick = None;
        // 画像の番号はエンジンごとに 1 から振り直すので、前のテクスチャは捨てる。
        self.engine = Engine::new();
        if let Some(renderer) = &mut self.renderer {
            renderer.clear_images();
        }

        // 同梱したフォントは、初めて使われたときに text が `assets/` から読む (登録したものは次のゲームでも使い回す)。
        self.text.set_asset_root(self.game.assets.clone());
        self.images = self.game.assets.clone().and_then(|dir| {
            let waker = self.waker.clone();
            ImageLoader::new(dir, move || waker.wake())
                .map_err(|e| eprintln!("[biwa] failed to start the image loader: {e}"))
                .ok()
        });
        self.sounds = self.game.assets.clone().and_then(|dir| {
            let waker = self.waker.clone();
            SoundLoader::new(dir, move || waker.wake())
                .map_err(|e| eprintln!("[biwa] failed to start the sound loader: {e}"))
                .ok()
        });
        let waker = self.waker.clone();
        let vm = Vm::spawn(wasm, VmOptions { collector: self.game.collector, save_dir: self.game.save_dir.clone() }, move || waker.wake())
            .map_err(|e| format!("failed to start the vm thread: {e}"))?;
        self.vm = Some(vm);
        self.request_redraw();
        Ok(())
    }

    /// 開発モード: wasm とアセットを読み直してやり直す。読めなければ今のゲームを続ける。
    fn reload(&mut self) {
        let wasm = match std::fs::read(&self.game.wasm) {
            Ok(wasm) => wasm,
            Err(e) => {
                eprintln!("[biwa] failed to reload {}: {e}", self.game.wasm.display());
                return;
            }
        };
        println!("[biwa] reloading");
        if let Err(e) = self.start(wasm) {
            eprintln!("[biwa] {e}");
        }
    }

    /// 開発モードの指示を処理する。
    fn drain_dev(&mut self) -> Flow {
        let mut reload = false;
        while let Some(command) = self.dev.as_ref().and_then(|rx| rx.try_recv().ok()) {
            match command {
                DevCommand::Reload => reload = true,
                // `biwa dev` が終わった。
                DevCommand::Quit => return Flow::Exit,
            }
        }
        if reload {
            self.reload();
        }
        Flow::Continue
    }

    /// ×。閉じるかはゲーム (std) が決めるので、`Close` イベントとして渡すだけにする (`main` が返ったら閉じる)。
    /// ゲームが動いていなければ閉じる。前の × から 5 秒以上ゲームから何も来ていなければ、強制的に閉じる。
    fn close_requested(&mut self) -> Flow {
        if self.vm.is_none() {
            return Flow::Exit;
        }
        let now = Instant::now();
        match self.close_requested_at {
            Some(at) if self.last_vm_activity <= at && now.duration_since(at) >= FORCE_CLOSE_AFTER => {
                eprintln!("[biwa] the game did not respond to the close request; closing anyway");
                return Flow::Exit;
            }
            Some(at) if self.last_vm_activity <= at => {}
            _ => self.close_requested_at = Some(now),
        }
        self.engine.close_requested();
        self.after_input();
        Flow::Continue
    }

    /// vm から届いている知らせを全部処理する。
    fn drain_vm(&mut self) -> Flow {
        loop {
            let Some(event) = self.vm.as_ref().and_then(Vm::try_recv) else {
                return Flow::Continue;
            };
            self.last_vm_activity = Instant::now();
            match event {
                VmEvent::Batch(calls) => {
                    for call in calls {
                        if self.trace {
                            println!("  {call:?}");
                        }
                        if let Err(e) = self.engine.apply(call) {
                            eprintln!("[biwa] {e}");
                        }
                    }
                    self.request_images();
                    self.request_sounds();
                    self.request_videos();
                    self.flush_audio();
                }
                VmEvent::Call(call, reply) => {
                    if self.trace {
                        println!("  {call:?}");
                    }
                    match self.engine.begin_call(&call) {
                        CallStatus::Done => reply.done_with(self.engine.take_call_result()),
                        CallStatus::Pending => self.pending = Some(reply),
                    }
                }
                // `main` が返った: ゲームが終わったので閉じる。
                VmEvent::Exited(_) => {
                    println!("[biwa] the game finished");
                    return Flow::Exit;
                }
                VmEvent::Failed(message) => {
                    eprintln!("error: {message}");
                    self.vm = None;
                }
            }
            self.request_redraw();
        }
    }


    /// エンジンの画像の読み込みの依頼を、読む者に渡す。
    fn request_images(&mut self) {
        let requests = self.engine.take_image_requests();
        if let Some(images) = &self.images {
            for request in requests {
                images.request(request);
            }
        }
    }

    /// エンジンの音の読み込みの依頼を、読む者に渡す。読む者がいなければ (アセットが無い) 長さ 0 の音にする。
    fn request_sounds(&mut self) {
        for request in self.engine.take_sound_requests() {
            match &self.sounds {
                Some(sounds) => sounds.request(request),
                None => self.engine.sound_loaded(request.sound, None),
            }
        }
    }

    /// 読めた音を、鳴らす側 (PCM) とエンジン (長さ) に渡す。
    fn drain_sounds(&mut self) {
        let mut any = false;
        while let Some((sound, result)) = self.sounds.as_ref().and_then(SoundLoader::try_recv) {
            any = true;
            match result {
                Ok(decoded) => {
                    let length = decoded.length_ms();
                    self.audio.load(sound, decoded);
                    self.engine.sound_loaded(sound, Some(length));
                }
                Err(e) => {
                    eprintln!("[biwa] {e}");
                    self.engine.sound_loaded(sound, None);
                }
            }
        }
        if any {
            self.flush_audio();
            self.request_redraw();
        }
    }

    /// エンジンのミキサーの論理状態の変化を、鳴らす側に当てる。
    fn flush_audio(&mut self) {
        let commands = self.engine.take_audio_commands();
        if !commands.is_empty() {
            self.audio.apply(commands);
        }
    }

    /// エンジンの動画の読み込みの依頼で、動画を開く (絵は裏のスレッドが作る)。
    fn request_videos(&mut self) {
        for request in self.engine.take_video_requests() {
            match &self.game.assets {
                Some(dir) => {
                    let waker = self.waker.clone();
                    let stream = VideoStream::open(dir.join(&request.path), move || waker.wake());
                    self.videos.insert(request.image, stream);
                }
                None => self.engine.video_loaded(request.image, None),
            }
        }
    }

    /// 開けた動画の大きさと長さをエンジンに渡し、届いた絵を描画に上げる。
    fn drain_videos(&mut self) {
        let mut any = false;
        for (image, stream) in &self.videos {
            if let Some(result) = stream.take_opened() {
                any = true;
                match result {
                    Ok(info) => self.engine.video_loaded(*image, Some((info.width, info.height, info.duration))),
                    Err(e) => {
                        eprintln!("[biwa] {e}");
                        self.engine.video_loaded(*image, None);
                    }
                }
            }
            if let Some(frame) = stream.take_frame()
                && let Some(renderer) = &mut self.renderer
            {
                renderer.update_image(*image, &frame);
                any = true;
            }
        }
        if any {
            self.request_redraw();
        }
    }

    /// 今見せる時刻を動画に伝える。消えた動画は閉じる。
    fn seek_videos(&mut self) {
        let times = self.engine.video_times();
        self.videos.retain(|image, _| times.iter().any(|(i, _)| i == image));
        for (image, time) in times {
            if let Some(stream) = self.videos.get(&image) {
                stream.set_time(time);
            }
        }
    }

    /// 読めた画像を、エンジン (大きさ) と描画 (テクスチャ) に渡す。
    fn drain_images(&mut self) {
        while let Some((image, result)) = self.images.as_ref().and_then(ImageLoader::try_recv) {
            match result {
                Ok(decoded) => {
                    self.engine.image_loaded(image, decoded.width, decoded.height);
                    self.unuploaded.push((image, decoded));
                }
                Err(e) => eprintln!("[biwa] {e}"),
            }
        }
        if let Some(renderer) = &mut self.renderer {
            for (image, decoded) in self.unuploaded.drain(..) {
                renderer.upload_image(image, &decoded);
            }
        }
        self.request_redraw();
    }

    /// 保留中の止まる syscall が終わっていれば返事をする。
    fn settle_call(&mut self) {
        if self.engine.take_finished_call()
            && let Some(reply) = self.pending.take()
        {
            reply.done_with(self.engine.take_call_result());
        }
    }

    fn redraw(&mut self) {
        // 動いているものがある間だけ時計を進める。止まっていた時間は流さない。
        let now = Instant::now();
        if let Some(last) = self.last_tick {
            let step = (now - last).min(MAX_FRAME_STEP);
            self.engine.update(step.as_secs_f32() * 1000.0);
        }
        self.flush_audio();
        self.seek_videos();
        self.drain_videos();
        self.last_tick = self.engine.is_animating().then_some(now);
        self.settle_call();

        let (Some(renderer), Some(size)) = (&mut self.renderer, self.size) else {
            return;
        };
        let fit = Letterbox::new(self.screen, size);
        let viewport = Viewport::new(self.screen.0 as f32, self.screen.1 as f32, fit.scale);
        let list = self.engine.frame(viewport, &mut self.text, &mut self.layouter);
        let status = renderer.render(&list, &mut self.text, fit.area);
        // Windows は隠したまま作ったウィンドウを、最初に描いたところで見せる。
        if let Some(window) = &self.window {
            window.show();
        }
        match status {
            Ok(FrameStatus::Presented) => self.stale = false,
            // 見えるようになったら (`Event::Shown`) 描く。
            Ok(FrameStatus::Hidden) => self.stale = true,
            Ok(FrameStatus::Retry) => self.request_redraw(),
            Err(e) => eprintln!("[biwa] {e}"),
        }
    }

    /// クリックや「進む」のあと。止まっている syscall を進め、描き直す。
    fn after_input(&mut self) {
        // クリックで畳んだ音 (止めた・すぐ始めた) を鳴らす側に伝える。
        self.flush_audio();
        self.settle_call();
        // 時計 (`last_tick`) はそのまま。動いているもの (遷移など) の時間は入力の間も流れる
        // (マウスを動かし続けている間に hover の遷移が止まっていた)。
        self.request_redraw();
    }

    fn request_redraw(&self) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
}

impl App for Player {
    fn started(&mut self, window: Arc<Window>) -> Flow {
        if self.vm.is_none() {
            // vm を起動できなかった (理由は `run` が返す)。
            return Flow::Exit;
        }
        let size = window.size();
        match Renderer::new(window.clone(), size.width, size.height) {
            Ok(renderer) => {
                println!("[biwa] rendering with {}", renderer.adapter());
                self.renderer = Some(renderer);
            }
            Err(e) => {
                eprintln!("error: {e}");
                return Flow::Exit;
            }
        }
        self.size = Some(size);
        self.window = Some(window);
        self.drain_images();
        self.drain_sounds();
        self.drain_videos();
        let flow = self.drain_vm();
        // 最初のフレームは描き直しの知らせを待たずに描く。Windows は隠したまま作ったウィンドウをここで見せる
        // (隠れているウィンドウには描き直しの知らせが来ないことがある)。
        self.redraw();
        flow
    }

    fn event(&mut self, event: Event) -> Flow {
        match event {
            Event::Resized(size) => {
                self.size = Some(size);
                if let Some(renderer) = &mut self.renderer {
                    renderer.resize(size.width, size.height);
                }
                self.request_redraw();
            }
            Event::Pointer { button, down, x, y } => {
                // ウィンドウの論理ピクセルから、ゲームの画面の論理ピクセルへ。帯の上は画面の外 (何にも当たらない)。
                let (x, y) = match self.size {
                    Some(size) => {
                        Letterbox::new(self.screen, size).to_screen(x, y, size.scale as f32).unwrap_or((-1.0, -1.0))
                    }
                    None => (x, y),
                };
                self.engine.pointer(button, down, x, y);
                self.after_input();
            }
            Event::PointerMove { x, y } => {
                let (x, y) = match self.size {
                    Some(size) => {
                        Letterbox::new(self.screen, size).to_screen(x, y, size.scale as f32).unwrap_or((-1.0, -1.0))
                    }
                    None => (x, y),
                };
                self.engine.pointer_move(x, y);
                self.after_input();
            }
            Event::PointerLeft => {
                self.engine.pointer_left();
                self.after_input();
            }
            Event::Key { code, down, repeat } => {
                // HID に番号の無いキーはゲームに渡さない。
                if let Some(key) = biwa_player_core::event::hid_of_code(&code) {
                    self.engine.key(key, down, repeat);
                    self.after_input();
                }
            }
            Event::Wheel { dy, dx, unit } => {
                match unit {
                    WheelUnit::Lines => self.engine.wheel_lines(dy, dx),
                    WheelUnit::Pixels => {
                        // ウィンドウの論理ピクセルをゲームの画面の論理ピクセルにする (中身が指に付いてくるように)。
                        let k = self.size.map_or(1.0, |size| size.scale as f32 / Letterbox::new(self.screen, size).scale);
                        self.engine.wheel_pixels(dy * k, dx * k);
                    }
                }
                self.after_input();
            }
            Event::FocusLost => {
                self.engine.focus_lost();
                self.after_input();
            }
            Event::Woken => {
                if self.drain_dev() == Flow::Exit {
                    return Flow::Exit;
                }
                self.drain_images();
                self.drain_sounds();
                self.drain_videos();
                return self.drain_vm();
            }
            // F5。開発モードのときだけ読み直す。
            Event::Reload => {
                if self.dev.is_some() {
                    self.reload();
                }
            }
            Event::Redraw => self.redraw(),
            Event::Shown => {
                // macOS は作った直後のウィンドウがまだ見えておらず、最初のフレームが描けていない。
                if self.stale {
                    self.request_redraw();
                }
            }
            Event::CloseRequested => return self.close_requested(),
        }
        Flow::Continue
    }

    fn frame_done(&mut self) -> bool {
        let animating = self.engine.is_animating();
        if animating && self.last_tick.is_none() {
            // 止まっていたところから動き始めた。ここから時計を進める。
            self.last_tick = Some(Instant::now());
        }
        animating
    }
}

/// ゲームの画面をウィンドウに収める位置と倍率。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Letterbox {
    /// ゲームの論理ピクセル 1 つが物理ピクセルいくつか。
    scale: f32,
    /// 画面を描く範囲 (ウィンドウの中、物理ピクセル)。
    area: Rect,
}

impl Letterbox {
    fn new(screen: (u32, u32), window: WindowSize) -> Self {
        let (sw, sh) = (screen.0.max(1) as f32, screen.1.max(1) as f32);
        let (ww, wh) = (window.width as f32, window.height as f32);
        let scale = (ww / sw).min(wh / sh).max(f32::MIN_POSITIVE);
        let (w, h) = ((sw * scale).round().min(ww), (sh * scale).round().min(wh));
        // 帯の幅は整数にする (文字をピクセルの格子に合わせたまま動かすため)。
        let (x, y) = (((ww - w) / 2.0).floor(), ((wh - h) / 2.0).floor());
        Self { scale, area: Rect::new(x, y, w, h) }
    }

    /// ウィンドウの論理ピクセルの位置を、ゲームの画面の論理ピクセルの位置にする。帯の上なら `None`。
    fn to_screen(self, x: f32, y: f32, window_scale: f32) -> Option<(f32, f32)> {
        let (px, py) = (x * window_scale - self.area.x, y * window_scale - self.area.y);
        let inside = (0.0..=self.area.width).contains(&px) && (0.0..=self.area.height).contains(&py);
        inside.then(|| (px / self.scale, py / self.scale))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letterbox_keeps_the_aspect_ratio_and_centers() {
        // 16:9 の画面を 4:3 のウィンドウに (上下に帯)。
        let fit = Letterbox::new((1280, 720), WindowSize { width: 1600, height: 1200, scale: 2.0 });
        assert_eq!(fit.scale, 1.25);
        assert_eq!(fit.area, Rect::new(0.0, 150.0, 1600.0, 900.0));
        // ウィンドウの論理ピクセル (800, 600) = 物理 (1600, 1200) は画面の右下の角。
        assert_eq!(fit.to_screen(400.0, 300.0, 2.0), Some((640.0, 360.0)));
        assert_eq!(fit.to_screen(800.0, 525.0, 2.0), Some((1280.0, 720.0)));
        // 帯の上。
        assert_eq!(fit.to_screen(400.0, 10.0, 2.0), None);
    }
}
