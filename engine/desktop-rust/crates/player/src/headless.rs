//! ウィンドウを出さずに動かす (段 1・段 2 の確認と計測、CI 用)。
//!
//! クリック待ちのたびに Message Window の文字をログに出し、自動でクリックして進める。
//! sleep はエンジン時計をその分だけ進めて終わらせる (実時間は待たない)。演出待ちは演出を飛ばして終わらせる。
//! 画像は読まない (読み込みの依頼は捨てる)。UI は描かないので、最初の SceneStartButton を押したことにして scene を始める。
//! 音は出さない (出力が無い状態)。音のファイルは、アセットがあればその場でデコードして長さだけを使う
//! (読めなければ警告して長さ 0)。音の論理状態 (バスの木・遷移・sync) はそのまま動く。

use std::time::{Duration, Instant};

use biwa_player_core::engine::{CallStatus, Engine};
use biwa_player_core::syscall::Syscall;
use biwa_player_vm::{HostCommand, Vm, VmEvent, VmOptions, VmStats};

use crate::options::Options;

/// vm から何も来ないまま待つ上限。無限ループのシーンで止まらないための保険。
const IDLE_LIMIT: Duration = Duration::from_secs(120);

pub fn run(options: &Options, wasm: Vec<u8>) -> Result<(), String> {
    let started = Instant::now();
    let save_dir = crate::saves::resolve(&options.game_id, options.save_dir.as_deref());
    let vm = Vm::spawn(wasm, VmOptions { collector: options.collector, save_dir }, || {})
        .map_err(|e| format!("failed to start the vm thread: {e}"))?;
    let mut engine = Engine::new();
    let mut waits = 0u32;
    let mut inputs = options.inputs.iter().copied();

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
                let released = engine.take_released();
                if !released.is_empty() {
                    vm.send(HostCommand::Release(released));
                }
            }
            VmEvent::Call(call, reply) => {
                trace(options, &call);
                if call == Syscall::WaitInput {
                    // 入力待ちは `--inputs` の列を順に返す (尽きたら「進む」)。
                    let code = if engine.begin_call(&call) == CallStatus::Pending {
                        waits += 1;
                        // 文字送りを終わらせる (「進む」で畳むと、文字の無いページでは待ちまで終わってしまう)。
                        engine.update(10_000_000.0);
                        println!("[wait #{waits}] {}", engine.scene_text().replace('\n', "\n           "));
                        let code = inputs.next().unwrap_or(biwa_player_core::syscall::input::ADVANCE);
                        if code != biwa_player_core::syscall::input::ADVANCE {
                            println!("[input] {code:#x}");
                        }
                        engine.input(code);
                        engine.take_finished_call();
                        engine.take_call_result()
                    } else {
                        engine.take_call_result()
                    };
                    reply.done_with(code);
                    continue;
                }
                if engine.begin_call(&call) == CallStatus::Pending {
                    drive(&mut engine, &call, &mut waits);
                }
                reply.done();
            }
            VmEvent::AwaitingScene => {
                let start = engine.first_scene_start().map_err(|e| e.to_string())?;
                println!("[biwa] starting the scene (Window {})", start.window);
                vm.send(HostCommand::StartScene(start));
            }
            VmEvent::Exited(stats) => {
                report(&stats, waits, started.elapsed());
                return Ok(());
            }
            VmEvent::Failed(message) => return Err(message),
        }
    }
}

/// 止まっている syscall を、人の代わりに終わらせる。
fn drive(engine: &mut Engine, call: &Syscall, waits: &mut u32) {
    match call {
        Syscall::Wait => {
            *waits += 1;
            // 1 回目で文字送りを畳み、2 回目で進む。
            engine.advance();
            println!("[wait #{waits}] {}", engine.scene_text().replace('\n', "\n           "));
            engine.advance();
        }
        Syscall::Sleep { ms } => engine.update(*ms as f32),
        // sync 印の演出を飛ばして終わらせる (クリックと同じ)。
        Syscall::AwaitTransitions => engine.advance(),
        _ => {}
    }
    if !engine.take_finished_call() {
        eprintln!("[biwa] {} did not finish in headless mode; continuing", call.name());
    }
}

fn trace(options: &Options, call: &Syscall) {
    if options.trace {
        println!("  {call:?}");
    }
}

fn report(stats: &VmStats, waits: u32, total: Duration) {
    println!("[biwa] the scene finished");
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
