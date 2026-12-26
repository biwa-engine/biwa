//! ウィンドウを出さずに動かす (段 1・段 2 の確認と計測、CI 用)。
//!
//! クリック待ちのたびに Message Window の文字をログに出し、自動でクリックして進める。
//! sleep はエンジン時計をその分だけ進めて終わらせる (実時間は待たない)。演出待ちは演出を飛ばして終わらせる。
//! 画像は読まない (読み込みの依頼は捨てる)。UI は描かない (当たり判定も無いので、クリックはどの要素にも当たらない)。
//! scene まで進むには、ゲームが Page を渡さない (ScenePage がすぐ始まる) か、`--inputs` で進める。
//! 音は出さない (出力が無い状態)。音のファイルは、アセットがあればその場でデコードして長さだけを使う
//! (読めなければ警告して長さ 0)。音の論理状態 (バスの木・遷移・sync) はそのまま動く。

use std::time::{Duration, Instant};

use biwa_player_core::engine::{CallStatus, Engine};
use biwa_player_core::syscall::Syscall;
use biwa_player_vm::{Vm, VmEvent, VmOptions, VmStats};

use crate::options::{Gesture, Options};

/// 人の入力を待った回数の上限。タイトル画面などで同じ待ちを繰り返し、終わらないのを防ぐ。
const MAX_WAITS: u32 = 10_000;

/// vm から何も来ないまま待つ上限。無限ループのシーンで止まらないための保険。
const IDLE_LIMIT: Duration = Duration::from_secs(120);

pub fn run(options: &Options, wasm: Vec<u8>) -> Result<(), String> {
    let started = Instant::now();
    let save_dir = crate::saves::resolve(&options.game_id, options.save_dir.as_deref());
    let vm = Vm::spawn(wasm, VmOptions { collector: options.collector, save_dir }, || {})
        .map_err(|e| format!("failed to start the vm thread: {e}"))?;
    let mut engine = Engine::new();
    let mut waits = 0u32;
    let mut inputs = options.inputs.clone().into_iter();

    loop {
        let event = vm
            .recv_timeout(IDLE_LIMIT)
            .ok_or_else(|| format!("the game did not respond for {} s", IDLE_LIMIT.as_secs()))?;
        match event {
            VmEvent::Batch(calls) => {
                for call in calls {
                    trace(options, &call);
                    if let Err(e) = engine.apply(call) {
                        eprintln!("[biwa] {e}");
                    }
                }
                engine.take_image_requests();
                for request in engine.take_video_requests() {
                    let info = options.assets.as_ref().and_then(|dir| {
                        biwa_player_video::probe(&dir.join(&request.path))
                            .map_err(|e| eprintln!("[biwa] failed to open the video \"{}\": {e}", request.path))
                            .ok()
                            .map(|i| (i.width, i.height, i.duration))
                    });
                    engine.video_loaded(request.image, info);
                }
                for request in engine.take_sound_requests() {
                    let length = options.assets.as_ref().and_then(|dir| {
                        biwa_player_audio_decode::decode_file(&dir.join(&request.path))
                            .map_err(|e| eprintln!("[biwa] failed to load \"{}\": {e}", request.path))
                            .ok()
                            .map(|decoded| decoded.length_ms())
                    });
                    engine.sound_loaded(request.sound, length);
                }
                engine.take_audio_commands();
            }
            VmEvent::Call(call, reply) => {
                trace(options, &call);
                if engine.begin_call(&call) == CallStatus::Pending {
                    drive(&mut engine, &call, &mut waits, &mut inputs);
                }
                reply.done_with(engine.take_call_result());
                if waits > MAX_WAITS {
                    return Err(format!(
                        "the game waited for the player more than {MAX_WAITS} times; \
                         a game that needs clicks on its UI (a title page) cannot be finished headless without `--inputs`"
                    ));
                }
            }
            VmEvent::Exited(stats) => {
                report(&stats, waits, started.elapsed());
                return Ok(());
            }
            VmEvent::Failed(message) => return Err(message),
        }
    }
}

/// 止まっているイベント待ちを、人の代わりに終わらせる。
///
/// - 時間切れのある待ち (std の `sleep` など) は、エンジン時計をその分だけ進める。
/// - それ以外は、まず時計を大きく進めて文字送りと演出を終わらせる (終わりの Notify で返ることがある)。
/// - それでも待っていれば人の入力を待っているので、Message Window の文字をログに出し、`--inputs` の次の操作を入れる
///   (尽きたら Enter を押す)。
fn drive(engine: &mut Engine, call: &Syscall, waits: &mut u32, inputs: &mut impl Iterator<Item = Gesture>) {
    if let Syscall::WaitEvent { timeout, .. } = *call
        && timeout > 0
    {
        engine.update(timeout as f32);
    } else {
        engine.update(10_000_000.0);
    }
    if !engine.take_finished_call() {
        *waits += 1;
        println!("[wait #{waits}] {}", engine.message_text().replace('\n', "\n           "));
        let gesture = inputs.next().unwrap_or(Gesture::Key(0x28));
        if gesture != Gesture::Key(0x28) {
            println!("[input] {gesture:?}");
        }
        gesture.apply(engine);
        if !engine.take_finished_call() {
            eprintln!("[biwa] {} did not finish in headless mode; continuing", call.name());
        }
    }
}

fn trace(options: &Options, call: &Syscall) {
    if options.trace {
        println!("  {call:?}");
    }
}

fn report(stats: &VmStats, waits: u32, total: Duration) {
    println!("[biwa] the game finished");
    println!("  waits            {waits}");
    println!("  compile          {:.1} ms", ms(stats.compile));
    println!("  wasm running     {:.1} ms", ms(stats.running));
    println!("  host calls       {}", stats.host_calls);
    println!("  strings read     {}", stats.strings_read);
    println!("  max gap          {:.3} ms (between host calls; GC pauses show up here)", ms(stats.max_gap));
    println!("  gaps over 1 ms   {}", stats.gaps_over_1ms);
    println!("  total            {:.1} ms", ms(total));
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}
