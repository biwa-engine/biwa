//! 生成物の import (`biwa:engine`) の実装。
//!
//! 取り決めは `engine/nodejs/src/engine/vm/wasm/contract.ts` と同じで、
//! 型 (引数の並び) は std の `.wat` の import 宣言が正である。
//!
//! 区分は JS 版より少ない。止まるか (`call`) 止まらないか (`cast`) だけである。
//! JS 版の `alloc` (id をこちらで採番して止まらずに返す) は形を変えずに残している。
//! 関数・値を預かる仕組み (`retain`) は ABI 7 で無くなった (UI のハンドラは std が持つ)。
//!
//! 文字列は wasm の線形メモリ上の UTF-8 の `(ptr, byte_len)` で来る ([`read_str`])。
//! 動的な文字列は std のスクラッチ領域にあり、syscall から戻ると捨てられるので、呼ばれたその場で写す。

use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use biwa_player_core::syscall::Syscall;
use wasmtime::{Caller, Linker, Result};

use crate::fs::GameFiles;
use crate::{VmEvent, VmStats, reply_channel};
use biwa_player_core::event::{CallValue, Event};

/// std が書くエンジン API の import 名前空間。
const ENGINE: &str = "biwa:engine";

/// まとめておける止まらない syscall の数。超えたら送り出す (走り続けるシーンへの保険)。
const BATCH_LIMIT: usize = 64;

/// wasm のスレッドの状態 (`Store` のデータ)。
pub(crate) struct HostState {
    events: Sender<VmEvent>,
    notify: Arc<dyn Fn() + Send + Sync>,
    batch: Vec<Syscall>,
    /// UI Element と canvas オブジェクトの id の連番 (JS 版の `alloc`)。
    next_id: u32,
    /// 音の id の連番。SoundObject・Bus・Effect で空間を分ける (`docs/sound.md`)。
    next_sound: u32,
    next_bus: u32,
    next_effect: u32,
    /// canvas のアニメーションの式とハンドルの連番 (空間を分ける)。
    next_expression: u32,
    next_animation: u32,
    pub(crate) stats: VmStats,
    /// 最後にホスト関数から wasm に戻った時刻。
    last_return: Instant,
    /// ゲームのファイルの置き場所 (`sys_fs_*`)。
    files: GameFiles,
}

impl HostState {
    pub(crate) fn new(
        events: Sender<VmEvent>,
        notify: Arc<dyn Fn() + Send + Sync>,
        files: GameFiles,
    ) -> Self {
        Self {
            events,
            notify,
            batch: Vec::new(),
            next_id: 1,
            next_sound: 1,
            next_bus: 1,
            next_effect: 1,
            next_expression: 1,
            next_animation: 1,
            stats: VmStats::default(),
            last_return: Instant::now(),
            files,
        }
    }

    /// エンジンへ知らせる。
    pub(crate) fn send(&mut self, event: VmEvent) {
        let _ = self.events.send(event);
        (self.notify)();
    }

    /// 止まらない syscall を積む。
    pub(crate) fn cast(&mut self, syscall: Syscall) {
        let flush = syscall.flushes_batch();
        self.batch.push(syscall);
        if flush || self.batch.len() >= BATCH_LIMIT {
            self.flush();
        }
    }

    /// 積んである syscall を送り出す。
    pub(crate) fn flush(&mut self) {
        if !self.batch.is_empty() {
            let batch = std::mem::take(&mut self.batch);
            self.send(VmEvent::Batch(batch));
        }
    }

    /// 止まる syscall。エンジンの返事が来るまでこのスレッドを止める。
    fn call_int(&mut self, syscall: Syscall) -> Result<i32> {
        match self.call(syscall)? {
            CallValue::Int(v) => Ok(v),
            other => Err(wasmtime::format_err!(
                "the engine returned {other:?} where an integer was expected"
            )),
        }
    }

    fn call_event(&mut self, syscall: Syscall) -> Result<Event> {
        match self.call(syscall)? {
            CallValue::Event(e) => Ok(e),
            other => Err(wasmtime::format_err!(
                "the engine returned {other:?} where an input event was expected"
            )),
        }
    }

    fn call(&mut self, syscall: Syscall) -> Result<CallValue> {
        // 先に積んだものを追い越さないよう、必ず流してから止まる。
        self.flush();
        let name = syscall.name();
        let (reply, rx) = reply_channel();
        self.send(VmEvent::Call(syscall, reply));
        match rx.recv() {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(message)) => Err(wasmtime::format_err!("syscall `{name}` failed: {message}")),
            Err(_) => Err(wasmtime::format_err!(
                "the engine went away while `{name}` was waiting"
            )),
        }
    }

    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn alloc_in(counter: &mut u32) -> u32 {
        let id = *counter;
        *counter += 1;
        id
    }

    /// ホスト関数に入った。前に wasm へ戻ってからの時間を数える。
    fn enter(&mut self) {
        let gap = self.last_return.elapsed();
        let s = &mut self.stats;
        s.host_calls += 1;
        s.running += gap;
        s.max_gap = s.max_gap.max(gap);
        if gap > Duration::from_millis(1) {
            s.gaps_over_1ms += 1;
        }
    }

    /// ホスト関数から wasm へ戻る。
    fn leave(&mut self) {
        self.last_return = Instant::now();
    }

    /// wasm を呼び始める直前 (ホストから wasm へ入る)。
    pub(crate) fn start_running(&mut self) {
        self.last_return = Instant::now();
    }

    /// wasm から戻った直後。最後の区間を数える。
    pub(crate) fn stop_running(&mut self) {
        self.stats.running += self.last_return.elapsed();
    }
}

/// ホスト関数の入口と出口で統計を取る。
fn traced<R>(
    caller: &mut Caller<'_, HostState>,
    f: impl FnOnce(&mut Caller<'_, HostState>) -> R,
) -> R {
    caller.data_mut().enter();
    let r = f(caller);
    caller.data_mut().leave();
    r
}

pub(crate) fn define(linker: &mut Linker<HostState>) -> Result<()> {
    define_content(linker)?;
    define_canvas(linker)?;
    define_ui(linker)?;
    define_sound(linker)?;
    define_fs(linker)?;
    Ok(())
}

/// FileSystem SubSystem (`docs/filesystem.md`)。エンジンには頼まず、このスレッドで読み書きして返す (止まる syscall)。
fn define_fs(linker: &mut Linker<HostState>) -> Result<()> {
    linker.func_wrap(
        ENGINE,
        "sys_fs_read",
        |mut caller: Caller<'_, HostState>,
         path_ptr: i32,
         path_len: i32,
         out_ptr: i32,
         out_cap: i32|
         -> Result<i32> {
            traced(&mut caller, |caller| {
                let path = read_str(caller, path_ptr, path_len)?;
                let result = caller.data().files.read(&path);
                answer_bytes(caller, result, out_ptr, out_cap)
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_fs_list",
        |mut caller: Caller<'_, HostState>,
         dir_ptr: i32,
         dir_len: i32,
         out_ptr: i32,
         out_cap: i32|
         -> Result<i32> {
            traced(&mut caller, |caller| {
                let dir = read_str(caller, dir_ptr, dir_len)?;
                let result = caller.data().files.list(&dir);
                answer_bytes(caller, result, out_ptr, out_cap)
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_fs_write",
        |mut caller: Caller<'_, HostState>,
         path_ptr: i32,
         path_len: i32,
         data_ptr: i32,
         data_len: i32|
         -> Result<i32> {
            traced(&mut caller, |caller| {
                let path = read_str(caller, path_ptr, path_len)?;
                let data = memory_slice(caller, data_ptr, data_len)?;
                Ok(match caller.data().files.write(&path, &data) {
                    Ok(()) => 0,
                    Err(code) => code,
                })
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_fs_remove",
        |mut caller: Caller<'_, HostState>, path_ptr: i32, path_len: i32| -> Result<i32> {
            traced(&mut caller, |caller| {
                let path = read_str(caller, path_ptr, path_len)?;
                Ok(match caller.data().files.remove(&path) {
                    Ok(()) => 0,
                    Err(code) => code,
                })
            })
        },
    )?;
    Ok(())
}

/// 読みの syscall の返事。全体の長さを返し、`out_cap` に収まるときだけ `out_ptr` に書く。
fn answer_bytes(
    caller: &mut Caller<'_, HostState>,
    result: std::result::Result<Vec<u8>, i32>,
    out_ptr: i32,
    out_cap: i32,
) -> Result<i32> {
    let bytes = match result {
        Ok(bytes) => bytes,
        Err(code) => return Ok(code),
    };
    let len =
        i32::try_from(bytes.len()).map_err(|_| wasmtime::format_err!("the file is too large"))?;
    if len <= out_cap {
        let memory = guest_memory(caller)?;
        let start = out_ptr as u32 as usize;
        memory
            .data_mut(&mut *caller)
            .get_mut(start..start + bytes.len())
            .ok_or_else(|| {
                wasmtime::format_err!(
                    "the output buffer is out of the linear memory ({start}+{len})"
                )
            })?
            .copy_from_slice(&bytes);
    }
    Ok(len)
}

/// 線形メモリの `[ptr, ptr + len)` を写し取る (syscall の引数のバイト列)。
fn memory_slice(caller: &mut Caller<'_, HostState>, ptr: i32, len: i32) -> Result<Vec<u8>> {
    let memory = guest_memory(caller)?;
    let (start, len) = (ptr as u32 as usize, len as u32 as usize);
    Ok(memory
        .data(&*caller)
        .get(start..start + len)
        .ok_or_else(|| {
            wasmtime::format_err!("a byte argument is out of the linear memory ({start}+{len})")
        })?
        .to_vec())
}

fn guest_memory(caller: &mut Caller<'_, HostState>) -> Result<wasmtime::Memory> {
    caller
        .get_export("memory")
        .and_then(|e| e.into_memory())
        .ok_or_else(|| wasmtime::format_err!("the generated module does not export its memory"))
}

/// 音 (`docs/sound.md`)。止まる syscall は無い。id は空間ごとにこちらで採番して返す (`alloc`)。
fn define_sound(linker: &mut Linker<HostState>) -> Result<()> {
    linker.func_wrap(
        ENGINE,
        "sys_sound_bus_create",
        |mut caller: Caller<'_, HostState>| -> i32 {
            traced(&mut caller, |c| {
                let state = c.data_mut();
                let bus = HostState::alloc_in(&mut state.next_bus);
                state.cast(Syscall::SoundBusCreate { bus });
                bus as i32
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_sound_effect_create",
        |mut caller: Caller<'_, HostState>, kind: i32, cfg1: i32, cfg2: i32| -> i32 {
            traced(&mut caller, |c| {
                let state = c.data_mut();
                let effect = HostState::alloc_in(&mut state.next_effect);
                state.cast(Syscall::SoundEffectCreate {
                    effect,
                    kind,
                    cfg1,
                    cfg2,
                });
                effect as i32
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_sound_bus_add_effect",
        |mut caller: Caller<'_, HostState>, bus: i32, effect: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::SoundBusAddEffect {
                    bus: bus as u32,
                    effect: effect as u32,
                })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_sound_bus_attach",
        |mut caller: Caller<'_, HostState>, bus: i32, parent: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::SoundBusAttach {
                    bus: bus as u32,
                    parent: parent as u32,
                })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_sound_output_attach",
        |mut caller: Caller<'_, HostState>, bus: i32| {
            traced(&mut caller, |c| {
                c.data_mut()
                    .cast(Syscall::SoundOutputAttach { bus: bus as u32 })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_sound_bus_add_stop_all",
        |mut caller: Caller<'_, HostState>, bus: i32, after: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::SoundBusAddStopAll {
                    bus: bus as u32,
                    after,
                })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_sound_bus_delete",
        |mut caller: Caller<'_, HostState>, bus: i32, after: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::SoundBusDelete {
                    bus: bus as u32,
                    after,
                })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_sound_bus_add_transition",
        |mut caller: Caller<'_, HostState>,
         bus: i32,
         param: i32,
         kind: i32,
         value: f32,
         after: i32,
         duration: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::SoundBusAddTransition {
                    bus: bus as u32,
                    param,
                    kind,
                    value,
                    after,
                    duration,
                })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_sound_bus_set_param",
        |mut caller: Caller<'_, HostState>, bus: i32, param: i32, value: f32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::SoundBusSetParam {
                    bus: bus as u32,
                    param,
                    value,
                })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_sound_effect_add_param",
        |mut caller: Caller<'_, HostState>,
         effect: i32,
         param: i32,
         i1: i32,
         i2: i32,
         f1: f32,
         f2: f32,
         f3: f32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::SoundEffectAddParam {
                    effect: effect as u32,
                    param,
                    i1,
                    i2,
                    f1,
                    f2,
                    f3,
                })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_sound_effect_add_transition",
        |mut caller: Caller<'_, HostState>,
         effect: i32,
         param: i32,
         index: i32,
         kind: i32,
         value: f32,
         after: i32,
         duration: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::SoundEffectAddTransition {
                    effect: effect as u32,
                    param,
                    index,
                    kind,
                    value,
                    after,
                    duration,
                })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_sound_effect_set_param",
        |mut caller: Caller<'_, HostState>, effect: i32, param: i32, index: i32, value: f32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::SoundEffectSetParam {
                    effect: effect as u32,
                    param,
                    index,
                    value,
                })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_sound_object_create",
        |mut caller: Caller<'_, HostState>,
         path_ptr: i32,
         path_len: i32,
         bus: i32,
         volume_db: f32,
         x: f32,
         y: f32,
         loop_start_ms: i32,
         loop_end_ms: i32,
         normalize: i32|
         -> Result<i32> {
            traced(&mut caller, |caller| {
                let path = read_str(caller, path_ptr, path_len)?;
                let state = caller.data_mut();
                let id = HostState::alloc_in(&mut state.next_sound);
                state.cast(Syscall::SoundCreate {
                    id,
                    path,
                    bus: bus as u32,
                    volume_db,
                    x,
                    y,
                    loop_start_ms,
                    loop_end_ms,
                    normalize,
                });
                Ok(id as i32)
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_sound_object_add_start",
        |mut caller: Caller<'_, HostState>, id: i32, after: i32, offset_ms: i32, repeat: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::SoundAddStart {
                    id: id as u32,
                    after,
                    offset_ms,
                    repeat,
                })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_sound_object_add_stop",
        |mut caller: Caller<'_, HostState>, id: i32, after: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::SoundAddStop {
                    id: id as u32,
                    after,
                })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_sound_object_add_transition",
        |mut caller: Caller<'_, HostState>,
         id: i32,
         param: i32,
         kind: i32,
         value: f32,
         after: i32,
         duration: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::SoundAddTransition {
                    id: id as u32,
                    param,
                    kind,
                    value,
                    after,
                    duration,
                })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_sound_preload",
        |mut caller: Caller<'_, HostState>, path_ptr: i32, path_len: i32| -> Result<()> {
            traced(&mut caller, |caller| {
                let path = read_str(caller, path_ptr, path_len)?;
                caller.data_mut().cast(Syscall::SoundPreload { path });
                Ok(())
            })
        },
    )?;
    Ok(())
}

fn define_content(linker: &mut Linker<HostState>) -> Result<()> {
    linker.func_wrap(
        ENGINE,
        "sys_message_push_text",
        |mut caller: Caller<'_, HostState>,
         ui: i32,
         text_ptr: i32,
         text_len: i32,
         speed: f32,
         size_unit: i32,
         size_value: f32,
         weight: i32,
         r: i32,
         g: i32,
         b: i32,
         a: i32,
         font_ptr: i32,
         font_len: i32|
         -> Result<()> {
            traced(&mut caller, |caller| {
                let text = read_str(caller, text_ptr, text_len)?;
                let font = read_str(caller, font_ptr, font_len)?;
                caller.data_mut().cast(Syscall::MessagePushText {
                    ui: ui as u32,
                    text,
                    speed,
                    size_unit,
                    size_value,
                    weight,
                    r,
                    g,
                    b,
                    a,
                    font,
                });
                Ok(())
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_message_flush",
        |mut caller: Caller<'_, HostState>, ui: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::MessageFlush { ui: ui as u32 })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_message_clear",
        |mut caller: Caller<'_, HostState>, ui: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::MessageClear { ui: ui as u32 })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_message_reveal_all",
        |mut caller: Caller<'_, HostState>, ui: i32| -> Result<i32> {
            traced(&mut caller, |c| {
                c.data_mut().call_int(Syscall::RevealAll { ui: ui as u32 })
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_message_is_revealing",
        |mut caller: Caller<'_, HostState>, ui: i32| -> Result<i32> {
            traced(&mut caller, |c| {
                c.data_mut()
                    .call_int(Syscall::IsRevealing { ui: ui as u32 })
            })
        },
    )?;
    // イベントを (kind, a, b, x, y) の 5 つで返す (`biwa_player_core::event`)。
    linker.func_wrap(
        ENGINE,
        "sys_timeline_wait_event",
        |mut caller: Caller<'_, HostState>,
         timeout: i32,
         mask: i32|
         -> Result<(i32, i32, i32, f32, f32)> {
            traced(&mut caller, |c| {
                let e = c
                    .data_mut()
                    .call_event(Syscall::WaitEvent { timeout, mask })?;
                Ok((e.kind, e.a, e.b, e.x, e.y))
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_timeline_set_skip",
        |mut caller: Caller<'_, HostState>, on: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::SetSkip { on: on != 0 })
            });
        },
    )?;
    Ok(())
}

/// OS の乱数から 32 bit (`sys_random_seed`)。
fn os_random() -> u32 {
    let mut bytes = [0u8; 4];
    if getrandom::fill(&mut bytes).is_err() {
        // 取れないことはまず無いが、止めずに時刻から作る。
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        return nanos.rotate_left(13) ^ 0x9e37_79b9;
    }
    u32::from_le_bytes(bytes)
}

fn define_canvas(linker: &mut Linker<HostState>) -> Result<()> {
    linker.func_wrap(
        ENGINE,
        "sys_canvas_object_create",
        |mut caller: Caller<'_, HostState>,
         canvas: i32,
         path_ptr: i32,
         path_len: i32,
         parent: i32,
         z_index: i32,
         x: f32,
         y: f32,
         width: f32,
         height: f32,
         alpha: f32,
         theta: f32,
         units: i32,
         fit: i32,
         reference: i32|
         -> Result<i32> {
            traced(&mut caller, |caller| {
                let path = read_str(caller, path_ptr, path_len)?;
                let state = caller.data_mut();
                let id = state.alloc_id();
                state.cast(Syscall::CreateObject {
                    id,
                    canvas: canvas as u32,
                    parent: parent as u32,
                    path,
                    z_index,
                    x,
                    y,
                    width,
                    height,
                    alpha,
                    theta,
                    units,
                    fit,
                    reference,
                });
                Ok(id as i32)
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_text_create",
        |mut caller: Caller<'_, HostState>,
         canvas: i32,
         parent: i32,
         text_ptr: i32,
         text_len: i32,
         z_index: i32,
         x: f32,
         y: f32,
         units: i32,
         size: f32,
         weight: i32,
         rgb: i32,
         font_ptr: i32,
         font_len: i32,
         max_width: f32,
         align: i32,
         reference: i32|
         -> Result<i32> {
            traced(&mut caller, |caller| {
                let text = read_str(caller, text_ptr, text_len)?;
                let font = read_str(caller, font_ptr, font_len)?;
                let state = caller.data_mut();
                let id = state.alloc_id();
                state.cast(Syscall::CreateText {
                    id,
                    canvas: canvas as u32,
                    parent: parent as u32,
                    text,
                    z_index,
                    x,
                    y,
                    units,
                    size,
                    weight,
                    rgb,
                    font,
                    max_width,
                    align,
                    reference,
                });
                Ok(id as i32)
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_video_create",
        |mut caller: Caller<'_, HostState>,
         canvas: i32,
         parent: i32,
         path_ptr: i32,
         path_len: i32,
         z_index: i32,
         x: f32,
         y: f32,
         width: f32,
         height: f32,
         alpha: f32,
         units: i32,
         fit: i32,
         reference: i32|
         -> Result<i32> {
            traced(&mut caller, |caller| {
                let path = read_str(caller, path_ptr, path_len)?;
                let state = caller.data_mut();
                let id = state.alloc_id();
                state.cast(Syscall::CreateVideo {
                    id,
                    canvas: canvas as u32,
                    parent: parent as u32,
                    path,
                    z_index,
                    x,
                    y,
                    width,
                    height,
                    alpha,
                    units,
                    fit,
                    reference,
                });
                Ok(id as i32)
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_video_add_start",
        |mut caller: Caller<'_, HostState>, id: i32, after: i32, offset: i32, repeat: i32| {
            traced(&mut caller, |c| c.data_mut().cast(Syscall::VideoAddStart { id: id as u32, after, offset, repeat }));
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_video_add_stop",
        |mut caller: Caller<'_, HostState>, id: i32, after: i32| {
            traced(&mut caller, |c| c.data_mut().cast(Syscall::VideoAddStop { id: id as u32, after }));
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_text_set",
        |mut caller: Caller<'_, HostState>, id: i32, text_ptr: i32, text_len: i32| -> Result<()> {
            traced(&mut caller, |caller| {
                let text = read_str(caller, text_ptr, text_len)?;
                caller.data_mut().cast(Syscall::SetText { id: id as u32, text });
                Ok(())
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_figure_create",
        |mut caller: Caller<'_, HostState>,
         canvas: i32,
         parent: i32,
         z_index: i32,
         x: f32,
         y: f32,
         units: i32,
         half_w: f32,
         half_h: f32,
         size_units: i32,
         primitive: i32,
         reference: i32|
         -> i32 {
            traced(&mut caller, |caller| {
                let state = caller.data_mut();
                let id = state.alloc_id();
                state.cast(Syscall::CreateFigure {
                    id,
                    canvas: canvas as u32,
                    parent: parent as u32,
                    z_index,
                    x,
                    y,
                    units,
                    half_w,
                    half_h,
                    size_units,
                    primitive,
                    reference,
                });
                id as i32
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_figure_path",
        |mut caller: Caller<'_, HostState>, id: i32, op: i32, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32, units: i32| {
            traced(&mut caller, |caller| {
                caller.data_mut().cast(Syscall::FigurePath { id: id as u32, op, values: [a, b, c, d, e, f], units })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_figure_style",
        |mut caller: Caller<'_, HostState>,
         id: i32,
         fill: i32,
         stroke_width: f32,
         stroke_unit: i32,
         cap: i32,
         join: i32,
         miter_limit: f32,
         corner: f32,
         corner_unit: i32,
         softness: f32,
         softness_unit: i32| {
            traced(&mut caller, |caller| {
                caller.data_mut().cast(Syscall::FigureStyle {
                    id: id as u32,
                    fill,
                    stroke_width,
                    stroke_unit,
                    cap,
                    join,
                    miter_limit,
                    corner,
                    corner_unit,
                    softness,
                    softness_unit,
                })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_mask_node_create",
        |mut caller: Caller<'_, HostState>,
         object: i32,
         source: i32,
         mode: i32,
         invert: i32,
         key_rgb: i32,
         key_a: f32,
         color_range: f32,
         alpha_range: f32,
         color_softness: f32,
         alpha_softness: f32|
         -> i32 {
            traced(&mut caller, |caller| {
                let state = caller.data_mut();
                let id = state.alloc_id();
                state.cast(Syscall::CreateNodeMask {
                    id,
                    object: object as u32,
                    source: source as u32,
                    mode,
                    invert,
                    key_rgb,
                    key_a,
                    color_range,
                    alpha_range,
                    color_softness,
                    alpha_softness,
                });
                id as i32
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_group_create",
        |mut caller: Caller<'_, HostState>,
         canvas: i32,
         parent: i32,
         z_index: i32,
         x: f32,
         y: f32,
         width: f32,
         height: f32,
         alpha: f32,
         theta: f32,
         units: i32,
         reference: i32|
         -> i32 {
            traced(&mut caller, |caller| {
                let state = caller.data_mut();
                let id = state.alloc_id();
                state.cast(Syscall::CreateGroup {
                    id,
                    canvas: canvas as u32,
                    parent: parent as u32,
                    z_index,
                    x,
                    y,
                    width,
                    height,
                    alpha,
                    theta,
                    units,
                    reference,
                });
                id as i32
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_mask_create",
        |mut caller: Caller<'_, HostState>,
         object: i32,
         path_ptr: i32,
         path_len: i32,
         kind: i32,
         invert: i32,
         x: f32,
         y: f32,
         width: f32,
         height: f32,
         theta: f32,
         units: i32,
         fit: i32|
         -> Result<i32> {
            traced(&mut caller, |caller| {
                let path = read_str(caller, path_ptr, path_len)?;
                let state = caller.data_mut();
                let id = state.alloc_id();
                state.cast(Syscall::CreateMask {
                    id,
                    object: object as u32,
                    path,
                    kind,
                    invert,
                    x,
                    y,
                    width,
                    height,
                    theta,
                    units,
                    fit,
                });
                Ok(id as i32)
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_object_set_overflow",
        |mut caller: Caller<'_, HostState>, id: i32, clip: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::SetOverflow {
                    id: id as u32,
                    clip,
                })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_param_set",
        |mut caller: Caller<'_, HostState>, id: i32, param: i32, value: f32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::SetParam {
                    id: id as u32,
                    param,
                    value,
                })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_effect_create",
        |mut caller: Caller<'_, HostState>,
         object: i32,
         kind: i32,
         p0: f32,
         p1: f32,
         p2: f32,
         p3: f32|
         -> i32 {
            traced(&mut caller, |caller| {
                let state = caller.data_mut();
                let id = state.alloc_id();
                state.cast(Syscall::CreateEffect {
                    id,
                    object: object as u32,
                    kind,
                    params: [p0, p1, p2, p3],
                });
                id as i32
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_effect_shader_create",
        |mut caller: Caller<'_, HostState>, object: i32, expr: i32| -> i32 {
            traced(&mut caller, |caller| {
                let state = caller.data_mut();
                let id = state.alloc_id();
                state.cast(Syscall::CreateShaderEffect {
                    id,
                    object: object as u32,
                    expr: expr as u32,
                });
                id as i32
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_effect_mesh_create",
        |mut caller: Caller<'_, HostState>, object: i32, expr: i32, cols: i32, rows: i32, mw: f32, mh: f32| -> i32 {
            traced(&mut caller, |caller| {
                let state = caller.data_mut();
                let id = state.alloc_id();
                state.cast(Syscall::CreateMeshEffect {
                    id,
                    object: object as u32,
                    expr: expr as u32,
                    cols,
                    rows,
                    margin: [mw, mh],
                });
                id as i32
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_effect_shatter_create",
        |mut caller: Caller<'_, HostState>,
         object: i32,
         expr: i32,
         kind: i32,
         a: i32,
         b: i32,
         seed: f32,
         mw: f32,
         mh: f32|
         -> i32 {
            traced(&mut caller, |caller| {
                let state = caller.data_mut();
                let id = state.alloc_id();
                state.cast(Syscall::CreateShatterEffect {
                    id,
                    object: object as u32,
                    expr: expr as u32,
                    kind,
                    a,
                    b,
                    seed,
                    margin: [mw, mh],
                });
                id as i32
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_effect_shatter_point",
        |mut caller: Caller<'_, HostState>, effect: i32, polygon: i32, x: f32, y: f32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::AddShatterPoint { effect: effect as u32, polygon, x, y })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_particles_create",
        |mut caller: Caller<'_, HostState>,
         canvas: i32,
         parent: i32,
         source: i32,
         z_index: i32,
         x: f32,
         y: f32,
         units: i32,
         expr: i32,
         interval: i32,
         lifetime: i32,
         emit_for: i32,
         height: f32|
         -> i32 {
            traced(&mut caller, |caller| {
                let state = caller.data_mut();
                let id = state.alloc_id();
                state.cast(Syscall::CreateParticles {
                    id,
                    canvas: canvas as u32,
                    parent: parent as u32,
                    source: source as u32,
                    z_index,
                    x,
                    y,
                    units,
                    expr: expr as u32,
                    interval,
                    lifetime,
                    emit_for,
                    height,
                });
                id as i32
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_random_seed",
        |mut caller: Caller<'_, HostState>| -> i32 {
            // OS の乱数 (エンジンを通さない。決定的でない値なので、エンジンの状態にしない)。
            traced(&mut caller, |_| os_random() as i32)
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_effect_delete",
        |mut caller: Caller<'_, HostState>, id: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::DeleteEffect { id: id as u32 })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_group_transition_freeze",
        |mut caller: Caller<'_, HostState>, id: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::FreezeGroup { id: id as u32 })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_group_transition_add",
        |mut caller: Caller<'_, HostState>,
         id: i32,
         kind: i32,
         rule_ptr: i32,
         rule_len: i32,
         param: f32,
         duration: i32|
         -> Result<()> {
            traced(&mut caller, |caller| {
                let rule = read_str(caller, rule_ptr, rule_len)?;
                caller.data_mut().cast(Syscall::AddGroupTransition {
                    id: id as u32,
                    kind,
                    rule,
                    param,
                    duration,
                });
                Ok(())
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_object_set_blend",
        |mut caller: Caller<'_, HostState>, id: i32, blend: i32| {
            traced(&mut caller, |c| c.data_mut().cast(Syscall::SetBlend { id: id as u32, blend }));
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_clear",
        |mut caller: Caller<'_, HostState>, canvas: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::ClearCanvas {
                    canvas: canvas as u32,
                })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_object_delete",
        |mut caller: Caller<'_, HostState>, id: i32, after: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::DeleteObject {
                    id: id as u32,
                    after,
                })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_animation_create_expression",
        |mut caller: Caller<'_, HostState>| -> i32 {
            traced(&mut caller, |caller| {
                let state = caller.data_mut();
                let expr = HostState::alloc_in(&mut state.next_expression);
                state.cast(Syscall::CreateExpression { expr });
                expr as i32
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_animation_push_expression",
        |mut caller: Caller<'_, HostState>, expr: i32, op: i32, value: f32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::PushExpression { expr: expr as u32, op, value })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_animation_attach",
        |mut caller: Caller<'_, HostState>,
         id: i32,
         param: i32,
         composite: i32,
         expr: i32,
         after: i32,
         duration: i32,
         flags: i32|
         -> i32 {
            traced(&mut caller, |caller| {
                let state = caller.data_mut();
                let handle = HostState::alloc_in(&mut state.next_animation);
                state.cast(Syscall::AttachAnimation {
                    handle,
                    id: id as u32,
                    param,
                    composite,
                    expr: expr as u32,
                    after,
                    duration,
                    flags,
                });
                handle as i32
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_animation_detach",
        |mut caller: Caller<'_, HostState>, handle: i32| {
            traced(&mut caller, |c| c.data_mut().cast(Syscall::DetachAnimation { handle: handle as u32 }));
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_transition_freeze",
        |mut caller: Caller<'_, HostState>, canvas: i32| {
            traced(&mut caller, |c| c.data_mut().cast(Syscall::FreezeCanvas { canvas: canvas as u32 }));
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_canvas_transition_add",
        |mut caller: Caller<'_, HostState>,
         canvas: i32,
         kind: i32,
         rule_ptr: i32,
         rule_len: i32,
         param: f32,
         duration: i32|
         -> Result<()> {
            traced(&mut caller, |caller| {
                let rule = read_str(caller, rule_ptr, rule_len)?;
                caller.data_mut().cast(Syscall::AddCanvasTransition {
                    canvas: canvas as u32,
                    kind,
                    rule,
                    param,
                    duration,
                });
                Ok(())
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_timeline_fire",
        |mut caller: Caller<'_, HostState>, sync: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::StartTransitions { sync })
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_timeline_complete_synced",
        |mut caller: Caller<'_, HostState>| -> Result<i32> {
            traced(&mut caller, |c| {
                c.data_mut().call_int(Syscall::CompleteSynced)
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_timeline_has_synced",
        |mut caller: Caller<'_, HostState>| -> Result<i32> {
            traced(&mut caller, |c| c.data_mut().call_int(Syscall::HasSynced))
        },
    )?;
    Ok(())
}

/// wasm の値に対する操作。エンジンには行かない。
fn define_ui(linker: &mut Linker<HostState>) -> Result<()> {
    linker.func_wrap(
        ENGINE,
        "sys_ui_create",
        |mut caller: Caller<'_, HostState>, kind: i32| -> i32 {
            traced(&mut caller, |c| {
                let state = c.data_mut();
                let id = state.alloc_id();
                state.cast(Syscall::UiCreate { id, kind });
                id as i32
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_ui_set_property",
        |mut caller: Caller<'_, HostState>,
         id: i32,
         state: i32,
         kind: i32,
         u1: i32,
         u2: i32,
         u3: i32,
         u4: i32,
         i1: i32,
         i2: i32,
         f: f32|
         -> Result<()> {
            traced(&mut caller, |caller| {
                // 文字列の property は (ptr, len) を u1 / u2 で渡す (ABI 10)。どれが文字列かは kind で決まる。
                let s = if biwa_player_core::ui::is_string_property(kind) {
                    Some(read_str(caller, u1, u2)?)
                } else {
                    None
                };
                caller.data_mut().cast(Syscall::UiSetProperty {
                    id: id as u32,
                    state,
                    kind,
                    u1,
                    u2,
                    u3,
                    u4,
                    i1,
                    i2,
                    f,
                    s,
                });
                Ok(())
            })
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_ui_set_state",
        |mut caller: Caller<'_, HostState>, ui: i32, state: i32, on: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::UiSetState {
                    ui: ui as u32,
                    state,
                    on: on != 0,
                });
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_ui_push_child",
        |mut caller: Caller<'_, HostState>, parent: i32, child: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::UiPushChild {
                    parent: parent as u32,
                    child: child as u32,
                });
            });
        },
    )?;
    linker.func_wrap(
        ENGINE,
        "sys_ui_delete",
        |mut caller: Caller<'_, HostState>, ui: i32| {
            traced(&mut caller, |c| {
                c.data_mut().cast(Syscall::UiDelete { ui: ui as u32 });
            });
        },
    )?;
    Ok(())
}

/// 線形メモリの `[ptr, ptr + len)` を UTF-8 の文字列として読む (文字列を取る syscall の引数)。
///
/// 静的プール `[0, __biwa_static_end)` の中なら中身は変わらないので、`ptr` を鍵にしてキャッシュしてもよい
/// (今はしていない)。動的な文字列はスクラッチ領域にあり、syscall から戻ると捨てられる。
fn read_str(caller: &mut Caller<'_, HostState>, ptr: i32, len: i32) -> Result<String> {
    let memory = caller
        .get_export("memory")
        .and_then(|e| e.into_memory())
        .ok_or_else(|| wasmtime::format_err!("the generated module does not export its memory"))?;
    let (start, len) = (ptr as u32 as usize, len as u32 as usize);
    let bytes = memory
        .data(&*caller)
        .get(start..start + len)
        .ok_or_else(|| {
            wasmtime::format_err!("a string argument is out of the linear memory ({start}+{len})")
        })?;
    let text = String::from_utf8(bytes.to_vec())
        .map_err(|e| wasmtime::format_err!("a string argument is not valid UTF-8: {e}"))?;
    caller.data_mut().stats.strings_read += 1;
    Ok(text)
}

#[cfg(test)]
mod fs_tests {
    //! ファイルの syscall (`sys_fs_*`) を、本物の import の定義 ([`define`]) を通して wasm から呼ぶ。
    //! パスと中身が線形メモリの `(ptr, len)` で正しく受け渡されることを確かめる (`fs.rs` の単体テストは読み書きそのもの)。

    use std::sync::mpsc;

    use wasmtime::{Config, Engine, Instance, Memory, Module, Store, TypedFunc};

    use super::*;

    /// `sys_fs_*` を import し、そのまま export し直すだけの生成物。
    const WAT: &str = r#"(module
      (import "biwa:engine" "sys_fs_read" (func $read (param i32 i32 i32 i32) (result i32)))
      (import "biwa:engine" "sys_fs_write" (func $write (param i32 i32 i32 i32) (result i32)))
      (import "biwa:engine" "sys_fs_remove" (func $remove (param i32 i32) (result i32)))
      (import "biwa:engine" "sys_fs_list" (func $list (param i32 i32 i32 i32) (result i32)))
      (memory (export "memory") 8)
      (func (export "read") (param i32 i32 i32 i32) (result i32)
        local.get 0 local.get 1 local.get 2 local.get 3 call $read)
      (func (export "write") (param i32 i32 i32 i32) (result i32)
        local.get 0 local.get 1 local.get 2 local.get 3 call $write)
      (func (export "remove") (param i32 i32) (result i32)
        local.get 0 local.get 1 call $remove)
      (func (export "list") (param i32 i32 i32 i32) (result i32)
        local.get 0 local.get 1 local.get 2 local.get 3 call $list)
    )"#;

    type Four = TypedFunc<(i32, i32, i32, i32), i32>;

    struct Guest {
        store: Store<HostState>,
        memory: Memory,
        read: Four,
        write: Four,
        remove: TypedFunc<(i32, i32), i32>,
        list: Four,
    }

    impl Guest {
        fn new(root: Option<std::path::PathBuf>) -> Self {
            let mut config = Config::new();
            config.wasm_gc(true).wasm_function_references(true);
            let engine = Engine::new(&config).unwrap();
            let module = Module::new(&engine, WAT).unwrap();
            let mut linker = Linker::new(&engine);
            define(&mut linker).unwrap();
            let (events, _rx) = mpsc::channel();
            let mut store = Store::new(
                &engine,
                HostState::new(events, Arc::new(|| {}), GameFiles::new(root)),
            );
            let instance: Instance = linker.instantiate(&mut store, &module).unwrap();
            let memory = instance.get_memory(&mut store, "memory").unwrap();
            Self {
                read: instance.get_typed_func(&mut store, "read").unwrap(),
                write: instance.get_typed_func(&mut store, "write").unwrap(),
                remove: instance.get_typed_func(&mut store, "remove").unwrap(),
                list: instance.get_typed_func(&mut store, "list").unwrap(),
                memory,
                store,
            }
        }

        /// `ptr` に書いて `(ptr, len)` を返す。
        fn put(&mut self, ptr: usize, bytes: &[u8]) -> (i32, i32) {
            self.memory.write(&mut self.store, ptr, bytes).unwrap();
            (ptr as i32, bytes.len() as i32)
        }

        fn get(&self, ptr: usize, len: usize) -> Vec<u8> {
            self.memory.data(&self.store)[ptr..ptr + len].to_vec()
        }

        fn write_file(&mut self, path: &str, data: &[u8]) -> i32 {
            let (p, pl) = self.put(0, path.as_bytes());
            let (d, dl) = self.put(1024, data);
            self.write.call(&mut self.store, (p, pl, d, dl)).unwrap()
        }

        /// 出力先を `out` (容量 `cap`) にして読む。
        fn read_file(&mut self, path: &str, out: usize, cap: i32) -> i32 {
            let (p, pl) = self.put(0, path.as_bytes());
            self.read
                .call(&mut self.store, (p, pl, out as i32, cap))
                .unwrap()
        }
    }

    fn temp_root(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("biwa-host-fs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn files_round_trip_through_the_linear_memory() {
        let mut g = Guest::new(Some(temp_root("roundtrip")));
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        assert_eq!(g.write_file("save/big.dat", &data), 0);

        // 出力先が小さければ、長さだけを返して何も書かない。
        let out = 300_000;
        assert_eq!(g.read_file("save/big.dat", out, 1000), 200_000);
        assert!(g.get(out, 1000).iter().all(|b| *b == 0));
        // 収まれば書く。
        assert_eq!(g.read_file("save/big.dat", out, 200_000), 200_000);
        assert_eq!(g.get(out, 200_000), data);

        // 日本語のパスは規則に合わないが、中身は何でもよい。
        assert_eq!(g.write_file("save/slot1.dat", "琵琶".as_bytes()), 0);
        assert_eq!(g.read_file("save/slot1.dat", out, 100), 6);
        assert_eq!(g.get(out, 6), "琵琶".as_bytes());

        // 一覧
        let (d, dl) = g.put(0, b"save");
        let len = g.list.call(&mut g.store, (d, dl, out as i32, 100)).unwrap();
        assert_eq!(g.get(out, len as usize), b"big.dat\nslot1.dat");

        // 削除 (2 回目も成功) と、消した後の読み込み
        let (p, pl) = g.put(0, b"save/big.dat");
        assert_eq!(g.remove.call(&mut g.store, (p, pl)).unwrap(), 0);
        assert_eq!(g.remove.call(&mut g.store, (p, pl)).unwrap(), 0);
        assert_eq!(g.read_file("save/big.dat", out, 100), crate::fs::NOT_FOUND);
    }

    #[test]
    fn errors_come_back_as_codes() {
        let mut g = Guest::new(Some(temp_root("errors")));
        assert_eq!(g.write_file("../escape.dat", b"x"), crate::fs::INVALID_PATH);
        assert_eq!(g.write_file("琵琶.dat", b"x"), crate::fs::INVALID_PATH);
        assert_eq!(g.read_file("missing.dat", 4096, 100), crate::fs::NOT_FOUND);

        // 置き場所が無ければ、どれも入出力の失敗になる。
        let mut none = Guest::new(None);
        assert_eq!(none.write_file("a.dat", b"x"), crate::fs::IO_ERROR);
        assert_eq!(none.read_file("a.dat", 4096, 100), crate::fs::IO_ERROR);
    }

    #[test]
    fn an_output_buffer_outside_the_memory_traps_instead_of_writing() {
        let mut g = Guest::new(Some(temp_root("bounds")));
        assert_eq!(g.write_file("a.dat", &[1, 2, 3]), 0);
        let (p, pl) = g.put(0, b"a.dat");
        // memory は 8 ページ (512 KiB)。その外を出力先にすると、syscall は trap になる。
        assert!(
            g.read
                .call(&mut g.store, (p, pl, 8 * 65_536 - 1, 100))
                .is_err()
        );
    }
}
