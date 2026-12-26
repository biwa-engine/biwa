//! AV1 の復号 (rav1d。dav1d の C の API をそのまま Rust に移したもの)。
//!
//! rav1d の公開 API は C の API と同じ形 (`unsafe extern "C"`) なので、ここに閉じ込めて安全な形にする。

use std::mem::MaybeUninit;
use std::ptr::NonNull;

use rav1d::include::dav1d::data::Dav1dData;
use rav1d::include::dav1d::dav1d::{Dav1dContext, Dav1dSettings};
use rav1d::include::dav1d::headers::{
    DAV1D_MC_BT2020_NCL, DAV1D_MC_BT470BG, DAV1D_MC_BT601, DAV1D_MC_BT709, DAV1D_MC_IDENTITY, DAV1D_PIXEL_LAYOUT_I400,
    DAV1D_PIXEL_LAYOUT_I420, DAV1D_PIXEL_LAYOUT_I422,
};
use rav1d::include::dav1d::picture::Dav1dPicture;
use rav1d::src::lib::{
    dav1d_close, dav1d_data_create, dav1d_default_settings, dav1d_flush, dav1d_get_picture, dav1d_open,
    dav1d_picture_unref, dav1d_send_data,
};

use crate::yuv::{ChromaLayout, Matrix, Planes};

/// rav1d の「もう一度呼んで」(EAGAIN)。rav1d は C の errno の値を負にして返す (OS で値が違う: Linux 11・macOS 35)。
const AGAIN: i32 = -libc::EAGAIN;

pub struct Av1Decoder {
    context: Option<Dav1dContext>,
}

// SAFETY: rav1d の文脈は 1 つのスレッドからしか触らない (動画ごとの裏のスレッドが持つ)。
unsafe impl Send for Av1Decoder {}

/// 復号した 1 枚 (rav1d の絵への参照。落とすと返す)。
pub struct Picture {
    raw: Dav1dPicture,
}

impl Av1Decoder {
    pub fn new() -> Result<Self, String> {
        let mut context: Option<Dav1dContext> = None;
        // SAFETY: 既定の設定で埋めてから開く。どちらも書き込み先は生きている。
        let result = unsafe {
            let mut settings = MaybeUninit::<Dav1dSettings>::uninit();
            dav1d_default_settings(NonNull::new(settings.as_mut_ptr()).expect("not null"));
            let mut settings = settings.assume_init();
            // 遅れなく 1 枚ずつ出す (先読みは呼ぶ側がする)。スレッドは少なめにする (動画は同時に複数あり得る)。
            settings.n_threads = 2;
            settings.max_frame_delay = 1;
            dav1d_open(NonNull::new(&mut context), NonNull::new(&mut settings))
        };
        if result.0 != 0 || context.is_none() {
            return Err(format!("failed to start the AV1 decoder ({})", result.0));
        }
        Ok(Self { context })
    }

    /// 圧縮した 1 枚を渡し、出てきた絵を返す (`pts` は絵にそのまま付いて出る)。
    pub fn decode(&mut self, packet: &[u8], pts: i64) -> Result<Vec<Picture>, String> {
        let mut out = Vec::new();
        // SAFETY: rav1d が持つバッファを作って中身を写し、送る。送れなかった (EAGAIN) 間は絵を取り出してから送り直す。
        unsafe {
            let mut data = MaybeUninit::<Dav1dData>::zeroed().assume_init();
            let ptr = dav1d_data_create(NonNull::new(&mut data), packet.len());
            if ptr.is_null() {
                return Err("out of memory in the AV1 decoder".into());
            }
            std::ptr::copy_nonoverlapping(packet.as_ptr(), ptr, packet.len());
            data.m.timestamp = pts;
            loop {
                let sent = dav1d_send_data(self.context, NonNull::new(&mut data));
                if sent.0 != 0 && sent.0 != AGAIN {
                    return Err(format!("broken AV1 data ({})", sent.0));
                }
                while let Some(p) = self.receive()? {
                    out.push(p);
                }
                if sent.0 != AGAIN {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// 出せる絵があれば 1 枚。
    fn receive(&mut self) -> Result<Option<Picture>, String> {
        // SAFETY: 書き込み先は零で初期化した Dav1dPicture。取れなければ触らない。
        unsafe {
            let mut raw = MaybeUninit::<Dav1dPicture>::zeroed().assume_init();
            let got = dav1d_get_picture(self.context, NonNull::new(&mut raw));
            if got.0 == 0 {
                Ok(Some(Picture { raw }))
            } else if got.0 == AGAIN {
                Ok(None)
            } else {
                Err(format!("failed to decode AV1 ({})", got.0))
            }
        }
    }

    /// 中にためた状態を捨てる (シークの後)。
    pub fn flush(&mut self) {
        // SAFETY: 開いた文脈。
        unsafe { dav1d_flush(self.context.expect("open")) };
    }
}

impl Drop for Av1Decoder {
    fn drop(&mut self) {
        // SAFETY: 開いた文脈を 1 度だけ閉じる。
        unsafe { dav1d_close(NonNull::new(&mut self.context)) };
    }
}

impl Picture {
    pub fn pts(&self) -> i64 {
        self.raw.m.timestamp
    }

    /// 平面の並び (YUV の値の読み方)。
    pub fn planes(&self) -> Planes<'_> {
        let p = &self.raw.p;
        let (w, h) = (p.w.max(0) as usize, p.h.max(0) as usize);
        let layout = if p.layout == DAV1D_PIXEL_LAYOUT_I400 {
            ChromaLayout::Gray
        } else if p.layout == DAV1D_PIXEL_LAYOUT_I420 {
            ChromaLayout::Half
        } else if p.layout == DAV1D_PIXEL_LAYOUT_I422 {
            ChromaLayout::HalfWidth
        } else {
            ChromaLayout::Full
        };
        let high = p.bpc > 8;
        let bytes = if high { 2 } else { 1 };
        let (cw, ch) = layout.chroma_size(w, h);
        // SAFETY: rav1d の絵の平面は stride × 高さだけ読める (絵を持っている間)。
        let plane = |i: usize, stride: isize, rows: usize, cols: usize| -> &[u8] {
            match self.raw.data[i] {
                Some(ptr) if rows > 0 && cols > 0 => unsafe {
                    std::slice::from_raw_parts(ptr.as_ptr() as *const u8, stride.unsigned_abs() * (rows - 1) + cols * bytes)
                },
                _ => &[],
            }
        };
        let (ys, cs) = (self.raw.stride[0], self.raw.stride[1]);
        let (matrix, full_range) = match self.raw.seq_hdr {
            // SAFETY: 絵の列の見出しは絵を持っている間生きている。
            Some(seq) => unsafe {
                let seq = seq.as_ref();
                let m = seq.mtrx;
                let matrix = if m == DAV1D_MC_BT709 {
                    Matrix::Bt709
                } else if m == DAV1D_MC_BT601 || m == DAV1D_MC_BT470BG {
                    Matrix::Bt601
                } else if m == DAV1D_MC_BT2020_NCL {
                    Matrix::Bt2020
                } else if m == DAV1D_MC_IDENTITY {
                    Matrix::Identity
                } else if h >= 720 {
                    Matrix::Bt709
                } else {
                    Matrix::Bt601
                };
                (matrix, seq.color_range != 0)
            },
            None => (if h >= 720 { Matrix::Bt709 } else { Matrix::Bt601 }, false),
        };
        Planes {
            width: w,
            height: h,
            layout,
            high_bit_depth: if high { Some(p.bpc as u32) } else { None },
            y: plane(0, ys, h, w),
            u: if layout == ChromaLayout::Gray { &[] } else { plane(1, cs, ch, cw) },
            v: if layout == ChromaLayout::Gray { &[] } else { plane(2, cs, ch, cw) },
            y_stride: ys.unsigned_abs(),
            c_stride: cs.unsigned_abs(),
            matrix,
            full_range,
        }
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        // SAFETY: 取り出した絵を 1 度だけ返す。
        unsafe { dav1d_picture_unref(NonNull::new(&mut self.raw)) };
    }
}
