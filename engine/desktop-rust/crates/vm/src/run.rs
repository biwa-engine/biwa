//! wasm のスレッドの本体。`engine/nodejs/src/engine/vm/wasm/worker.ts` の `run` と同じ流れで動く。
//!
//! 1. compile して instantiate する (足りない import は名前付きのエラーになる)
//! 2. エントリポイント (`fn main()`) を呼ぶ。std の `Window::show()` がイベントを待ち続け、ハンドラも scene も
//!    その中で (wasm の中で) 走る。`main` が返ったら終わる

use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::Instant;

use wasmtime::{Config, Engine, Func, Linker, Module, Result, Store, Val};

use crate::host::{self, HostState};
use crate::{VmEvent, VmOptions, VmStats};

/// コンパイラがエントリポイント (`fn main()`) に付ける固定の名前。
const ENTRYPOINT: &str = "__biwa_entrypoint";

pub(crate) struct Channels {
    events: Sender<VmEvent>,
    notify: Arc<dyn Fn() + Send + Sync>,
}

impl Channels {
    pub(crate) fn new(events: Sender<VmEvent>, notify: impl Fn() + Send + Sync + 'static) -> Self {
        Self { events, notify: Arc::new(notify) }
    }
}

pub(crate) fn run(wasm: Vec<u8>, options: VmOptions, channels: Channels) {
    let events = channels.events.clone();
    let notify = channels.notify.clone();
    let event = match run_game(&wasm, &options, channels) {
        Ok(stats) => VmEvent::Exited(stats),
        // `{:?}` で wasm のバックトレースも付ける。
        Err(e) => VmEvent::Failed(format!("{e:?}")),
    };
    let _ = events.send(event);
    notify();
}

fn run_game(wasm: &[u8], options: &VmOptions, channels: Channels) -> Result<VmStats> {
    let mut config = Config::new();
    config.wasm_gc(true).wasm_function_references(true).collector(options.collector.to_wasmtime());
    let engine = Engine::new(&config)?;

    // ツールチェインの合わない生成物は、分かりにくい失敗をする前に止める。
    crate::abi::check(wasm).map_err(wasmtime::Error::msg)?;

    let compile_start = Instant::now();
    let module = Module::new(&engine, wasm)?;
    let compile = compile_start.elapsed();

    let mut linker = Linker::new(&engine);
    host::define(&mut linker)?;
    let mut store = Store::new(&engine, HostState::new(channels.events, channels.notify, crate::fs::GameFiles::new(options.save_dir.clone())));
    let instance = linker.instantiate(&mut store, &module)?;

    // 足りないものがあれば、何かを始める前に名前で叱る。
    let entrypoint = export(&instance, &mut store, ENTRYPOINT)?;

    // エントリポイント (`fn main()`) を呼ぶ。UI を出し、`Window::show()` の中でイベントを待ち続ける。
    // `main` が返ったら終わり (ウィンドウを閉じる要求を std が受け入れたとき)。
    invoke(&mut store, entrypoint, &[])?;
    store.data_mut().flush();

    Ok(finish(store, compile))
}

fn finish(store: Store<HostState>, compile: std::time::Duration) -> VmStats {
    let mut stats = store.into_data().stats;
    stats.compile = compile;
    stats
}

fn export(instance: &wasmtime::Instance, store: &mut Store<HostState>, name: &str) -> Result<Func> {
    instance
        .get_func(&mut *store, name)
        .ok_or_else(|| wasmtime::format_err!("the generated module does not export `{name}`"))
}

/// wasm の関数を呼び、戻り値を返す。
fn invoke(store: &mut Store<HostState>, func: Func, params: &[Val]) -> Result<Vec<Val>> {
    let count = func.ty(&*store).results().len();
    let mut results = vec![Val::I32(0); count];
    store.data_mut().start_running();
    let outcome = func.call(&mut *store, params, &mut results);
    store.data_mut().stop_running();
    outcome?;
    Ok(results)
}
