//! 動画のアセット (WebM) を読み、決めた時刻の絵 (RGBA) を裏のスレッドで作る。
//!
//! 外から見えるのは [`probe`]・[`VideoStream`] と `core` の型 (`DecodedImage`) だけである。
//!
//! - 形式は WebM (Matroska) の AV1 (`docs/media-object-model.md` の「動画」)。VP9 はまだ読まない (誤りを返す)。
//!   音は同じファイルを音として鳴らす (`audio-decode` が Opus を読む) ので、ここでは絵だけを扱う。
//! - 時刻を決めるのはエンジン (`core::canvas`) で、ここは言われた時刻の絵を出すだけである。前へ進むときは
//!   順に復号し、戻るとき・大きく飛ぶときはキーフレームまで戻ってから進める (シーク)。
//! - 復号と色の変換は動画ごとの専用のスレッドで行う (1080p の 1 枚で数 ms かかる)。

mod av1;
mod yuv;

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use biwa_player_core::image::DecodedImage;
use matroska_demuxer::{Frame, MatroskaFile, TrackType};

use crate::av1::{Av1Decoder, Picture};

/// 動画の大きさと長さ。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    /// 長さ [ms]。
    pub duration: f64,
}

/// 開いた動画の絵の列。
struct Track {
    file: MatroskaFile<File>,
    number: u64,
    /// 時刻の 1 目盛りが何 ms か。
    tick_ms: f64,
    info: VideoInfo,
}

fn open(path: &Path) -> Result<Track, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let file = MatroskaFile::open(file).map_err(|e| format!("not a WebM file ({e})"))?;
    let tick_ms = file.info().timestamp_scale().get() as f64 / 1_000_000.0;
    let track = file
        .tracks()
        .iter()
        .find(|t| t.track_type() == TrackType::Video)
        .ok_or("the file has no video track")?;
    match track.codec_id() {
        "V_AV1" => {}
        "V_VP9" => {
            return Err("VP9 is not supported by the native player yet; encode the video with AV1 (WebM)".into());
        }
        other => return Err(format!("unsupported video codec {other}; use AV1 in WebM")),
    }
    let video = track.video().ok_or("the video track has no size")?;
    let info = VideoInfo {
        width: video.pixel_width().get() as u32,
        height: video.pixel_height().get() as u32,
        duration: file.info().duration().map_or(0.0, |d| d * tick_ms),
    };
    Ok(Track { number: track.track_number().get(), file, tick_ms, info })
}

/// 動画の大きさと長さを調べる (headless で使う)。
pub fn probe(path: &Path) -> Result<VideoInfo, String> {
    open(path).map(|t| t.info)
}

/// 裏のスレッドと分け合う状態。
struct Shared {
    /// 出してほしい時刻 [ms]。
    target: f64,
    /// 出来た絵 (取られるまで置いておく。新しいものが出来たら差し替える)。
    frame: Option<DecodedImage>,
    /// 開いた結果 (取られたら `None`)。
    opened: Option<Result<VideoInfo, String>>,
    closed: bool,
}

/// 1 つの動画の絵を作る者。落とすと裏のスレッドも終わる。
pub struct VideoStream {
    shared: Arc<(Mutex<Shared>, Condvar)>,
}

impl VideoStream {
    /// `path` を開き始める。`notify` は開けたとき・新しい絵が出来たときに (裏のスレッドから) 呼ばれる。
    pub fn open(path: PathBuf, notify: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new((
            Mutex::new(Shared { target: 0.0, frame: None, opened: None, closed: false }),
            Condvar::new(),
        ));
        let worker = shared.clone();
        let spawned = std::thread::Builder::new().name("biwa-video".into()).spawn(move || run(&path, &worker, &notify));
        if let Err(e) = spawned {
            shared.0.lock().expect("lock").opened = Some(Err(format!("failed to start a video thread: {e}")));
        }
        Self { shared }
    }

    /// 開いた結果 (1 度だけ返す)。
    pub fn take_opened(&self) -> Option<Result<VideoInfo, String>> {
        self.shared.0.lock().expect("lock").opened.take()
    }

    /// 出してほしい時刻を決める。
    pub fn set_time(&self, time: f64) {
        let (lock, wake) = &*self.shared;
        let mut s = lock.lock().expect("lock");
        if s.target != time {
            s.target = time;
            wake.notify_one();
        }
    }

    /// 出来た新しい絵 (無ければ `None`)。
    pub fn take_frame(&self) -> Option<DecodedImage> {
        self.shared.0.lock().expect("lock").frame.take()
    }
}

impl Drop for VideoStream {
    fn drop(&mut self) {
        let (lock, wake) = &*self.shared;
        lock.lock().expect("lock").closed = true;
        wake.notify_one();
    }
}

/// 裏のスレッド。
fn run(path: &Path, shared: &Arc<(Mutex<Shared>, Condvar)>, notify: &(impl Fn() + Send)) {
    let (lock, wake) = &**shared;
    let mut player = match open(path).and_then(|track| Ok(Player { decoder: Av1Decoder::new()?, track, pending: None, shown: None, ended: false })) {
        Ok(p) => {
            lock.lock().expect("lock").opened = Some(Ok(p.track.info));
            notify();
            p
        }
        Err(e) => {
            lock.lock().expect("lock").opened = Some(Err(e));
            notify();
            return;
        }
    };
    let mut done = None;
    loop {
        let target = {
            let mut s = lock.lock().expect("lock");
            while !s.closed && done == Some(s.target) {
                s = wake.wait(s).expect("lock");
            }
            if s.closed {
                return;
            }
            s.target
        };
        match player.show(target) {
            Ok(Some(picture)) => {
                let image = picture_to_image(&picture);
                lock.lock().expect("lock").frame = Some(image);
                notify();
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("[biwa] {}: {e}", path.display());
                return;
            }
        }
        done = Some(target);
    }
}

fn picture_to_image(picture: &Picture) -> DecodedImage {
    let planes = picture.planes();
    DecodedImage { width: planes.width as u32, height: planes.height as u32, rgba: planes.to_rgba() }
}

/// 復号の状態。
struct Player {
    decoder: Av1Decoder,
    track: Track,
    /// 先に読んだ、まだ復号していない絵のデータ。
    pending: Option<Frame>,
    /// 最後に出した絵の時刻 [ms]。
    shown: Option<f64>,
    /// 終わりまで読んだ。
    ended: bool,
}

/// 大きく先へ飛ぶとき (これより先) は、順に復号せずにシークする [ms]。
const SEEK_AHEAD: f64 = 2000.0;

impl Player {
    fn ms(&self, frame: &Frame) -> f64 {
        frame.timestamp as f64 * self.track.tick_ms
    }

    /// 次の絵のデータ (音などほかの列は飛ばす)。
    fn next_packet(&mut self) -> Result<Option<Frame>, String> {
        if let Some(f) = self.pending.take() {
            return Ok(Some(f));
        }
        let mut frame = Frame::default();
        loop {
            if !self.track.file.next_frame(&mut frame).map_err(|e| format!("broken WebM data ({e})"))? {
                return Ok(None);
            }
            if frame.track == self.track.number {
                return Ok(Some(frame));
            }
        }
    }

    /// 時刻 `target` の絵 (前に出したものと同じなら `None`)。
    fn show(&mut self, target: f64) -> Result<Option<Picture>, String> {
        let backward = self.shown.is_some_and(|s| target + 0.5 < s);
        let far = self.shown.is_some_and(|s| target > s + SEEK_AHEAD) || (self.shown.is_none() && target > SEEK_AHEAD);
        if backward || far {
            self.seek(target)?;
        }
        // 時刻が `target` 以下の絵を順に復号し、最後のものを出す。
        let mut latest: Option<Picture> = None;
        loop {
            let Some(packet) = self.next_packet()? else {
                self.ended = true;
                break;
            };
            let at = self.ms(&packet);
            // 最初の絵はいつでも出す (始まる前は 1 枚目を見せる)。
            let first = self.shown.is_none() && latest.is_none();
            if at > target + 0.5 && !first {
                self.pending = Some(packet);
                break;
            }
            for picture in self.decoder.decode(&packet.data, packet.timestamp as i64)? {
                latest = Some(picture);
            }
        }
        let Some(picture) = latest else { return Ok(None) };
        self.shown = Some(picture.pts() as f64 * self.track.tick_ms);
        Ok(Some(picture))
    }

    /// `target` の前のキーフレームへ戻る (次の `show` がそこから進める)。
    fn seek(&mut self, target: f64) -> Result<(), String> {
        let mut back = 0.0;
        loop {
            let at = (target - back).max(0.0);
            let ticks = (at / self.track.tick_ms) as u64;
            self.track.file.seek(ticks).map_err(|e| format!("failed to seek ({e})"))?;
            self.pending = None;
            let packet = self.next_packet()?;
            let key = packet.as_ref().is_none_or(|p| p.is_keyframe != Some(false));
            if key || at <= 0.0 {
                self.pending = packet;
                break;
            }
            back = if back == 0.0 { 500.0 } else { back * 2.0 };
        }
        self.decoder.flush();
        self.shown = None;
        self.ended = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn sample() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/clip-av1.webm")
    }

    fn wait_frame(stream: &VideoStream) -> DecodedImage {
        let start = Instant::now();
        loop {
            if let Some(f) = stream.take_frame() {
                return f;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "no frame");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn probes_size_and_duration() {
        let info = probe(&sample()).unwrap();
        assert_eq!((info.width, info.height), (640, 360));
        assert!((info.duration - 4000.0).abs() < 100.0, "{}", info.duration);
    }

    #[test]
    fn decodes_frames_forward_and_after_seeking_back() {
        let stream = VideoStream::open(sample(), || {});
        let first = wait_frame(&stream);
        assert_eq!((first.width, first.height, first.rgba.len()), (640, 360, 640 * 360 * 4));
        stream.set_time(2000.0);
        let later = wait_frame(&stream);
        assert_ne!(first.rgba, later.rgba, "the picture moves (the clip zooms in)");
        // 戻ると (ループ) 1 枚目と同じ絵になる。
        stream.set_time(0.0);
        let again = wait_frame(&stream);
        assert_eq!(first.rgba, again.rgba);
    }

    #[test]
    fn rejects_vp9_for_now() {
        let vp9 = sample().with_file_name("clip-vp9.webm");
        assert!(probe(&vp9).unwrap_err().contains("VP9"));
    }
}
