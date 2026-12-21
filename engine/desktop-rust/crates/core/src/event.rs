//! イベント (`docs/events.md`)。入力 (キー・ホイール・クリック) とエンジンの知らせ (文字送り・演出の終わり)。
//!
//! ランタイムは入力に意味を付けない。キー・ホイール・クリックをそのまま `sys_timeline_wait_event` で返し、
//! 何をするか (進む・セーブ・文字送りを畳む…) は std が決める。
//!
//! 返す値は `(kind, a, b, x, y)` の 5 つ (wasm の multi-value)。std の `game::runtime::timeline` と同じ取り決め。

/// イベントの種類 (`kind`)。`sys_timeline_wait_event` の `mask` は `1 << kind` の和。
pub mod kind {
    pub const TIMEOUT: i32 = 0;
    /// `a` = キー (USB HID の Keyboard/Keypad Usage ID)、`b` = リピートなら 1。
    pub const KEY_DOWN: i32 = 1;
    /// `a` = キー。
    pub const KEY_UP: i32 = 2;
    /// `a` = 縦のノッチ数 (下が正)、`b` = 横のノッチ数 (右が正)。
    pub const WHEEL: i32 = 3;
    /// `a` = ボタン (下位 8 bit) と当たったものの種類 (次の 8 bit)、`b` = 当たったものの id、
    /// `x, y` = 当たった要素の中の座標 (中央が原点、-50〜50、y は上が正)。
    pub const CLICK_DOWN: i32 = 4;
    pub const CLICK_UP: i32 = 5;
    /// `a` = 何が終わったか ([`super::notify`])、`b` = その対象 (MessageArea の ui_id など)。
    pub const NOTIFY: i32 = 6;
    /// ウィンドウを閉じる要求 (× など)。閉じるかは std が決める (`main` が返ったら終わる)。
    pub const CLOSE: i32 = 7;
    /// ボタンを押したままポインタを動かした。`a`・`b`・`x, y` はクリックと同じで、要素は押したときの要素 (つかんだ要素)。
    pub const POINTER_MOVE: i32 = 8;
    /// ポインタの下の一番手前の要素が変わった (ABI 10)。`a` = 当たったものの種類 (次の 8 bit。クリックと同じ形)、
    /// `b` = その id (無ければ 0)。溜まっている Hover は新しいもので置き換える (最新のものだけが意味を持つ)。
    pub const HOVER: i32 = 9;
}

/// `NOTIFY` の `a`。
pub mod notify {
    /// MessageArea の文字送りが終わった (`b` = MessageArea)。
    pub const REVEAL_FINISHED: i32 = 1;
    /// sync 印の演出 (canvas と音) がすべて終わった。
    pub const SYNC_FINISHED: i32 = 2;
}

/// クリックで当たったものの種類。
pub mod target {
    pub const NONE: i32 = 0;
    pub const UI: i32 = 1;
    /// 今は返さない (canvas のオブジェクトの当たり判定は後で足す)。
    pub const CANVAS_OBJECT: i32 = 2;
}

/// マウスのボタン (DOM の `MouseEvent.button` と同じ番号)。
pub mod button {
    pub const LEFT: i32 = 0;
    pub const MIDDLE: i32 = 1;
    pub const RIGHT: i32 = 2;
    pub const BACK: i32 = 3;
    pub const FORWARD: i32 = 4;
}

/// 溜めておくイベントの上限。溢れたら古いものから捨てる。
pub const QUEUE_LIMIT: usize = 64;

/// 1 つのイベント。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Event {
    pub kind: i32,
    pub a: i32,
    pub b: i32,
    pub x: f32,
    pub y: f32,
}

impl Event {
    pub fn new(kind: i32, a: i32, b: i32) -> Self {
        Self { kind, a, b, x: 0.0, y: 0.0 }
    }

    pub const TIMEOUT: Self = Self { kind: kind::TIMEOUT, a: 0, b: 0, x: 0.0, y: 0.0 };

    /// `mask` (`1 << kind` の和) に入るか。
    pub fn matches(&self, mask: i32) -> bool {
        mask & (1 << self.kind) != 0
    }
}

/// 止まる syscall の返す値。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum CallValue {
    #[default]
    Unit,
    Int(i32),
    Event(Event),
}

/// W3C `KeyboardEvent.code` の名前 (winit の `KeyCode` の名前も同じ) から USB HID の Usage ID。
/// 表に無いキーは返さない。Web の `api/input.ts` の表と同じ。
pub fn hid_of_code(name: &str) -> Option<i32> {
    if let Some(c) = name.strip_prefix("Key")
        && c.len() == 1
        && let Some(ch) = c.chars().next()
        && ch.is_ascii_uppercase()
    {
        return Some(0x04 + (ch as i32 - 'A' as i32));
    }
    if let Some(d) = name.strip_prefix("Digit")
        && let Ok(n) = d.parse::<i32>()
        && (0..=9).contains(&n)
    {
        return Some(if n == 0 { 0x27 } else { 0x1E + n - 1 });
    }
    if let Some(f) = name.strip_prefix('F')
        && let Ok(n) = f.parse::<i32>()
        && (1..=12).contains(&n)
    {
        return Some(0x3A + n - 1);
    }
    if let Some(d) = name.strip_prefix("Numpad")
        && let Ok(n) = d.parse::<i32>()
        && (0..=9).contains(&n)
    {
        return Some(if n == 0 { 0x62 } else { 0x59 + n - 1 });
    }
    let id = match name {
        "Enter" => 0x28,
        "Escape" => 0x29,
        "Backspace" => 0x2A,
        "Tab" => 0x2B,
        "Space" => 0x2C,
        "Minus" => 0x2D,
        "Equal" => 0x2E,
        "BracketLeft" => 0x2F,
        "BracketRight" => 0x30,
        "Backslash" => 0x31,
        "Semicolon" => 0x33,
        "Quote" => 0x34,
        "Backquote" => 0x35,
        "Comma" => 0x36,
        "Period" => 0x37,
        "Slash" => 0x38,
        "CapsLock" => 0x39,
        "PrintScreen" => 0x46,
        "ScrollLock" => 0x47,
        "Pause" => 0x48,
        "Insert" => 0x49,
        "Home" => 0x4A,
        "PageUp" => 0x4B,
        "Delete" => 0x4C,
        "End" => 0x4D,
        "PageDown" => 0x4E,
        "ArrowRight" => 0x4F,
        "ArrowLeft" => 0x50,
        "ArrowDown" => 0x51,
        "ArrowUp" => 0x52,
        "NumLock" => 0x53,
        "NumpadDivide" => 0x54,
        "NumpadMultiply" => 0x55,
        "NumpadSubtract" => 0x56,
        "NumpadAdd" => 0x57,
        "NumpadEnter" => 0x58,
        "NumpadDecimal" => 0x63,
        "IntlBackslash" => 0x64,
        "ContextMenu" => 0x65,
        "IntlRo" => 0x87,
        "KanaMode" => 0x88,
        "IntlYen" => 0x89,
        "Convert" => 0x8A,
        "NonConvert" => 0x8B,
        "Lang1" => 0x90,
        "Lang2" => 0x91,
        "ControlLeft" => 0xE0,
        "ShiftLeft" => 0xE1,
        "AltLeft" => 0xE2,
        "MetaLeft" | "SuperLeft" => 0xE3,
        "ControlRight" => 0xE4,
        "ShiftRight" => 0xE5,
        "AltRight" => 0xE6,
        "MetaRight" | "SuperRight" => 0xE7,
        _ => return None,
    };
    Some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_map_to_hid_usage_ids() {
        assert_eq!(hid_of_code("KeyA"), Some(0x04));
        assert_eq!(hid_of_code("KeyZ"), Some(0x1D));
        assert_eq!(hid_of_code("Digit1"), Some(0x1E));
        assert_eq!(hid_of_code("Digit0"), Some(0x27));
        assert_eq!(hid_of_code("Enter"), Some(0x28));
        assert_eq!(hid_of_code("Space"), Some(0x2C));
        assert_eq!(hid_of_code("F12"), Some(0x45));
        assert_eq!(hid_of_code("ArrowUp"), Some(0x52));
        assert_eq!(hid_of_code("Numpad0"), Some(0x62));
        assert_eq!(hid_of_code("SuperLeft"), Some(0xE3));
        assert_eq!(hid_of_code("Keyboard"), None);
        assert_eq!(hid_of_code("MediaPlayPause"), None);
    }
}
