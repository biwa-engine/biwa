//! Biwa のネイティブのプレイヤーの、エンジンの論理。
//!
//! 外部の crate に依存しない。ウィンドウ・GPU・文字の整形・wasm ランタイムはどれも
//! ここが決めたインターフェース (型とトレイト) の向こう側にいる。
//!
//! - [`syscall`]: ゲーム (wasm) からエンジンへの依頼
//! - [`engine`]: それを受けて状態を変え、1 フレームの描画の指示を組み立てる
//! - [`content`]: Message Window の中身と文字送り
//! - [`canvas`]: canvas オブジェクトと遷移 ([`transition`] はその番号と曲線、[`effect`] は効果)
//! - [`image`]: 画像の番号と読み込みの依頼
//! - [`ui`]: UI Element の木 (Page の切り替え・Link・SceneStartButton・文字の書式の継承)
//! - [`layout`]: UI のレイアウトのインターフェース
//! - [`text`]: 文字の整形とラスタライズのインターフェース
//! - [`font`]: フォントの候補の列 (`text_font`)
//! - [`draw`]: 描画の指示

pub mod animation;
pub mod automation;
pub mod canvas;
pub mod draw;
pub mod effect;
pub mod engine;
pub mod event;
pub mod expr;
pub mod figure;
pub mod font;
pub mod geometry;
pub mod image;
pub mod layout;
pub mod message;
pub mod shader;
pub mod shards;
pub mod video;
pub mod sound;
pub mod syscall;
pub mod text;
pub mod transition;
pub mod ui;
