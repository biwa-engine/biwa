//! 動画 (WebM) の音 (Opus) を読む。
//!
//! Opus は 48 kHz で読む (Opus の内部の周波数)。`OpusHead` (RFC 7845) の pre-skip の分を頭から捨てる。

use std::fs::File;
use std::path::Path;

use biwa_player_core::sound::DecodedSound;
use matroska_demuxer::{Frame, MatroskaFile, TrackType};

/// Opus の 1 パケットの最大のサンプル数 (1 チャンネルあたり。120 ms)。
const MAX_FRAME: usize = 5760;
const RATE: u32 = 48_000;

pub fn decode(path: &Path) -> Result<DecodedSound, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut mkv = MatroskaFile::open(file).map_err(|e| format!("not a WebM file ({e})"))?;
    let track = mkv
        .tracks()
        .iter()
        .find(|t| t.track_type() == TrackType::Audio)
        .ok_or("the file has no audio track")?;
    if track.codec_id() != "A_OPUS" {
        return Err(format!("unsupported audio codec {} in WebM; use Opus", track.codec_id()));
    }
    let channels = track.audio().map_or(2, |a| a.channels().get() as usize);
    if channels == 0 || channels > 2 {
        return Err(format!("{channels}-channel audio is not supported yet (use mono or stereo)"));
    }
    // pre-skip (48 kHz のサンプル数) は OpusHead の 10..12 バイト目。
    let pre_skip = track
        .codec_private()
        .filter(|h| h.len() >= 12 && h.starts_with(b"OpusHead"))
        .map_or(0, |h| usize::from(u16::from_le_bytes([h[10], h[11]])));
    let number = track.track_number().get();

    let mut error = 0;
    // SAFETY: 48 kHz・1 / 2 チャンネルは libopus が受け付ける組。失敗すれば null が返り、下で調べる。
    let decoder = unsafe { unsafe_libopus::opus_decoder_create(RATE as i32, channels as i32, &mut error) };
    if decoder.is_null() || error != 0 {
        return Err(format!("failed to start the Opus decoder ({error})"));
    }
    let mut pcm = vec![0f32; MAX_FRAME * channels];
    let mut out = Vec::new();
    let mut frame = Frame::default();
    let result = (|| -> Result<(), String> {
        while mkv.next_frame(&mut frame).map_err(|e| format!("broken WebM data ({e})"))? {
            if frame.track != number {
                continue;
            }
            // SAFETY: 入力は 1 つのパケット、出力は MAX_FRAME サンプル分の領域。
            let n = unsafe {
                unsafe_libopus::opus_decode_float(
                    decoder,
                    frame.data.as_ptr(),
                    frame.data.len() as i32,
                    pcm.as_mut_ptr(),
                    MAX_FRAME as i32,
                    0,
                )
            };
            // 壊れたパケットは飛ばす。
            if n < 0 {
                continue;
            }
            crate::push_stereo(&mut out, &pcm[..n as usize * channels], channels);
        }
        Ok(())
    })();
    // SAFETY: 作った復号器を 1 度だけ捨てる。
    unsafe { unsafe_libopus::opus_decoder_destroy(decoder) };
    result?;
    let skip = (pre_skip * 2).min(out.len());
    out.drain(..skip);
    if out.is_empty() {
        return Err("the file contains no audio".into());
    }
    Ok(DecodedSound { sample_rate: RATE, samples: out })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    #[test]
    fn decodes_the_opus_audio_of_a_webm_video() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../video/tests/fixtures/clip-av1.webm");
        let sound = crate::decode_file(&path).unwrap();
        assert_eq!(sound.sample_rate, 48_000);
        // 4 秒の音 (ステレオで交互)。
        let seconds = sound.samples.len() as f64 / 2.0 / 48_000.0;
        assert!((seconds - 4.0).abs() < 0.05, "{seconds}");
        assert!(sound.samples.iter().any(|s| s.abs() > 0.01), "not silent");
    }
}
