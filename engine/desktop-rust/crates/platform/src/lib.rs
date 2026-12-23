//! ウィンドウ・入力・イベントループ (winit)。
//!
//! 外から見えるのは自前の型だけで、winit の型は出さない。
//!
//! - [`run`] がイベントループを回し、[`App`] に [`Event`] を渡す。
//! - [`Window`] は描画 (`biwa-player-render`) が要る raw-window-handle のトレイトだけを実装する。
//! - [`Waker`] は別のスレッド (wasm の vm) からイベントループを起こす。
//!
//! - 全画面の切り替え (F11・Alt+Enter、macOS は Cmd+Ctrl+F も) はここで済ませ、アプリには大きさの変化だけが届く。
//! - ウィンドウの縦横比の固定は `aspect.rs` (OS ごと)。
//!
//! 描き直しはオンデマンドで、[`App::frame_done`] が「まだ動いているものがある」と答えたときだけ
//! 次のフレームを要求する。何も動いていなければイベントが来るまで眠る (常時 60 fps で回さない)。

mod aspect;

use std::fmt;
use std::sync::Arc;

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle,
};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, KeyEvent, Modifiers, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Fullscreen, WindowId};

/// プラットフォームのエラー。
#[derive(Debug, Clone)]
pub struct PlatformError(String);

impl fmt::Display for PlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PlatformError {}

/// ウィンドウの大きさ。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowSize {
    /// 物理ピクセル。
    pub width: u32,
    pub height: u32,
    /// 論理ピクセル 1 つが物理ピクセルいくつか。
    pub scale: f64,
}

impl WindowSize {
    /// 論理ピクセルでの幅と高さ。
    pub fn logical(&self) -> (f64, f64) {
        (f64::from(self.width) / self.scale, f64::from(self.height) / self.scale)
    }
}



/// ホイールの量の単位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelUnit {
    /// ノッチ (行)。マウスのホイール。端数もありうる (細かく刻むホイール)。
    Lines,
    /// 論理ピクセル。トラックパッドなど。
    Pixels,
}

/// アプリに届くイベント。
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// 大きさ (か HiDPI の倍率) が変わった。
    Resized(WindowSize),
    /// マウスのボタン (0 左・1 中・2 右・3 戻る・4 進む)。位置は論理ピクセル (ウィンドウの左上が原点)。
    Pointer { button: i32, down: bool, x: f32, y: f32 },
    /// キー。`code` は物理的なキーの名前 (W3C の `KeyboardEvent.code` と同じ。`KeyA`・`Enter` など)。
    Key { code: String, down: bool, repeat: bool },
    /// ホイール。下・右が正。
    Wheel { dy: f32, dx: f32, unit: WheelUnit },
    /// ポインタが動いた。位置は論理ピクセル (ウィンドウの左上が原点)。
    PointerMove { x: f32, y: f32 },
    /// ポインタがウィンドウの外に出た。
    PointerLeft,
    /// ウィンドウがフォーカスを失った。
    FocusLost,
    /// F5。開発モードでゲームを読み直す。
    Reload,
    /// 描く時が来た。
    Redraw,
    /// ウィンドウが (隠れていた状態から) 見えるようになった。
    /// macOS では見えていない間は描けない (描いても捨てられる) ので、ここで描き直す。
    Shown,
    /// [`Waker::wake`] で起こされた。
    Woken,
    /// ウィンドウが閉じられようとしている。
    CloseRequested,
}

/// 最初のウィンドウの設定。
#[derive(Debug, Clone)]
pub struct WindowOptions {
    pub title: String,
    /// 論理ピクセル。
    pub width: f64,
    pub height: f64,
    /// 中身の縦横比を `width : height` に固定する (できる OS だけ。`aspect.rs`)。
    pub aspect_ratio: Option<(u32, u32)>,
}

/// ウィンドウ。描画に渡すために raw-window-handle のトレイトを実装する。
pub struct Window(winit::window::Window);

impl Window {
    /// ウィンドウを見せる。Windows ではウィンドウを隠したまま作るので、最初のフレームを描いたら呼ぶこと
    /// (描く前のウィンドウは中身が白いまま見えてしまう)。他の OS では初めから見えているので何もしない。
    pub fn show(&self) {
        if !self.0.is_visible().unwrap_or(true) {
            self.0.set_visible(true);
        }
    }

    /// 次のフレームを描いてほしい。
    pub fn request_redraw(&self) {
        self.0.request_redraw();
    }

    pub fn size(&self) -> WindowSize {
        let s = self.0.inner_size();
        WindowSize { width: s.width, height: s.height, scale: self.0.scale_factor() }
    }
}

impl fmt::Debug for Window {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Window").finish()
    }
}

impl HasWindowHandle for Window {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        self.0.window_handle()
    }
}

impl HasDisplayHandle for Window {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        self.0.display_handle()
    }
}

/// 別のスレッドからイベントループを起こす。
#[derive(Clone)]
pub struct Waker(EventLoopProxy<()>);

impl Waker {
    pub fn wake(&self) {
        // 送れないのはイベントループが終わったあとで、そのときは起こす必要が無い。
        let _ = self.0.send_event(());
    }
}

/// ループを続けるか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Exit,
}

/// ウィンドウの持ち主。
pub trait App {
    /// ウィンドウができた (描画の準備などをする)。
    fn started(&mut self, window: Arc<Window>) -> Flow;
    /// イベントが来た。
    fn event(&mut self, event: Event) -> Flow;
    /// 溜まったイベントを処理し終えた。動いているものが残っていれば true を返す
    /// (次のフレームを要求する)。
    fn frame_done(&mut self) -> bool;
}

/// Windows のリリースビルドはコンソールを持たない (`windows_subsystem = "windows"`) ので、
/// コマンドラインから起動されたときは、その親のコンソールに標準出力・標準エラーを出す。
/// ダブルクリックで起動されたとき (親がコンソールを持たない) は何もしない。他の OS では何もしない。
pub fn attach_parent_console() {
    #[cfg(windows)]
    // SAFETY: 引数を取らない Win32 の呼び出しで、失敗しても何も起きない。
    unsafe {
        windows_sys::Win32::System::Console::AttachConsole(windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS);
    }
}

/// イベントループを回す。`make_app` はウィンドウより先に、[`Waker`] を受け取ってアプリを作る。
/// ウィンドウが閉じられるか、アプリが [`Flow::Exit`] を返すと戻る。
pub fn run<A: App>(options: WindowOptions, make_app: impl FnOnce(Waker) -> A) -> Result<(), PlatformError> {
    let event_loop = EventLoop::<()>::with_user_event()
        .build()
        .map_err(|e| PlatformError(format!("failed to start the event loop: {e}")))?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let app = make_app(Waker(event_loop.create_proxy()));
    let mut handler =
        Handler { options, app, window: None, cursor: (0.0, 0.0), modifiers: Modifiers::default(), error: None };
    event_loop
        .run_app(&mut handler)
        .map_err(|e| PlatformError(format!("the event loop failed: {e}")))?;
    handler.error.map_or(Ok(()), Err)
}

struct Handler<A> {
    options: WindowOptions,
    app: A,
    window: Option<Arc<Window>>,
    /// マウスの位置 (物理ピクセル)。
    cursor: (f64, f64),
    modifiers: Modifiers,
    error: Option<PlatformError>,
}

impl<A: App> Handler<A> {
    fn dispatch(&mut self, event_loop: &ActiveEventLoop, flow: Flow) {
        if flow == Flow::Exit {
            event_loop.exit();
        }
    }

    /// 全画面と窓を切り替える。全画面は今いるモニタの「枠なしの全画面」(macOS は OS の全画面)。
    fn toggle_fullscreen(&self) {
        if let Some(window) = &self.window {
            let next = match window.0.fullscreen() {
                Some(_) => None,
                None => Some(Fullscreen::Borderless(None)),
            };
            window.0.set_fullscreen(next);
        }
    }

    /// 全画面の切り替えのキーか。F11・Alt+Enter、macOS は Cmd+Ctrl+F も。
    fn is_fullscreen_key(&self, key: &Key) -> bool {
        let state = self.modifiers.state();
        match key {
            Key::Named(NamedKey::F11) => true,
            Key::Named(NamedKey::Enter) => state.alt_key(),
            Key::Character(c) if cfg!(target_os = "macos") => {
                c.eq_ignore_ascii_case("f") && state.super_key() && state.control_key()
            }
            _ => false,
        }
    }
}

impl<A: App> ApplicationHandler for Handler<A> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        // 最小の大きさは幅 320 で、縦横比を固定するならそれに合わせる。
        let min_height = match self.options.aspect_ratio {
            Some((w, h)) if w > 0 => 320.0 * f64::from(h) / f64::from(w),
            _ => 180.0,
        };
        let attributes = winit::window::Window::default_attributes()
            .with_title(self.options.title.clone())
            .with_inner_size(winit::dpi::LogicalSize::new(self.options.width, self.options.height))
            .with_min_inner_size(winit::dpi::LogicalSize::new(320.0, min_height))
            // Windows は最初のフレームを描くまで隠す ([`Window::show`])。macOS は見えていないウィンドウに描けない
            // (`Event::Shown` で描き直す) ので、他の OS は初めから見せる。
            .with_visible(!cfg!(windows));
        let window = match event_loop.create_window(attributes) {
            Ok(window) => {
                if let Some((w, h)) = self.options.aspect_ratio {
                    aspect::lock(&window, w, h);
                }
                Arc::new(Window(window))
            }
            Err(e) => {
                self.error = Some(PlatformError(format!("failed to create a window: {e}")));
                event_loop.exit();
                return;
            }
        };
        self.window = Some(window.clone());
        let flow = self.app.started(window.clone());
        self.dispatch(event_loop, flow);
        window.request_redraw();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let event = match event {
            // 外から壊されたとき (ウィンドウマネージャの無い X など) も、閉じられたのと同じに扱う。
            WindowEvent::CloseRequested | WindowEvent::Destroyed => Event::CloseRequested,
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                let Some(window) = &self.window else { return };
                // macOS: winit は角や辺をつまむたびに contentResizeIncrements を設定し直し、
                // それと両立しない contentAspectRatio が消える。大きさが変わるたびに付け直す。
                #[cfg(target_os = "macos")]
                if let Some((w, h)) = self.options.aspect_ratio {
                    aspect::lock(&window.0, w, h);
                }
                Event::Resized(window.size())
            }
            WindowEvent::RedrawRequested => Event::Redraw,
            WindowEvent::Occluded(false) => Event::Shown,
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers;
                return;
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = (position.x, position.y);
                let scale = self.window.as_ref().map_or(1.0, |w| w.size().scale);
                Event::PointerMove { x: (position.x / scale) as f32, y: (position.y / scale) as f32 }
            }
            WindowEvent::CursorLeft { .. } => Event::PointerLeft,
            WindowEvent::MouseWheel { delta, .. } => {
                // 下・右を正にする (winit は上・左が正)。ピクセルは論理ピクセルにする。
                // ノッチにまとめるのはアプリの側 (スクロールする要素はピクセルのまま動かす)。
                match delta {
                    winit::event::MouseScrollDelta::LineDelta(x, y) => {
                        Event::Wheel { dy: -y, dx: -x, unit: WheelUnit::Lines }
                    }
                    winit::event::MouseScrollDelta::PixelDelta(p) => {
                        let scale = self.window.as_ref().map_or(1.0, |w| w.size().scale);
                        Event::Wheel { dy: (-p.y / scale) as f32, dx: (-p.x / scale) as f32, unit: WheelUnit::Pixels }
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => 0,
                    MouseButton::Middle => 1,
                    MouseButton::Right => 2,
                    MouseButton::Back => 3,
                    MouseButton::Forward => 4,
                    MouseButton::Other(_) => return,
                };
                let scale = self.window.as_ref().map_or(1.0, |w| w.size().scale);
                Event::Pointer {
                    button,
                    down: state == ElementState::Pressed,
                    x: (self.cursor.0 / scale) as f32,
                    y: (self.cursor.1 / scale) as f32,
                }
            }
            WindowEvent::Focused(false) => Event::FocusLost,
            WindowEvent::KeyboardInput { event: KeyEvent { state, logical_key, physical_key, repeat, .. }, .. } => {
                let down = state == ElementState::Pressed;
                // ウィンドウの操作 (全画面) と開発モードの読み直しはプレイヤーが扱い、ゲームには渡さない。
                if down && !repeat && self.is_fullscreen_key(&logical_key) {
                    self.toggle_fullscreen();
                    return;
                }
                if down && !repeat && logical_key == Key::Named(NamedKey::F5) {
                    Event::Reload
                } else {
                    // 配列によらない物理的なキー。名前は W3C の `KeyboardEvent.code` と同じ。
                    let winit::keyboard::PhysicalKey::Code(code) = physical_key else { return };
                    Event::Key { code: format!("{code:?}"), down, repeat }
                }
            }
            _ => return,
        };
        let flow = self.app.event(event);
        self.dispatch(event_loop, flow);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, _: ()) {
        let flow = self.app.event(Event::Woken);
        self.dispatch(event_loop, flow);
    }

    fn about_to_wait(&mut self, _: &ActiveEventLoop) {
        if self.app.frame_done()
            && let Some(window) = &self.window
        {
            window.request_redraw();
        }
    }
}
