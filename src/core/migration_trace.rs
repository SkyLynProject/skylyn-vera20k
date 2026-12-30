//! Opt-in diagnostic wrapper. No extra command, no synthetic receipt. Guest
//! builds emit only with the diagnostic cargo feature, never on normal seats.
use super::{ActorId, CommandSink, ExecutionProtocol, NativeTicket, Tick};
use std::fmt::{Arguments, Debug};

pub(crate) fn enabled(tick: Tick) -> bool {
    #[cfg(all(target_arch="wasm32",feature="wasm-api-log"))]
    {
        // Env is deliberately ignored inside a guest. wasm-api-log is only
        // supplied by a dedicated trace adapter, never ordinary game seats.
        return tick <= 1800;
    }
    #[cfg(not(all(target_arch="wasm32",feature="wasm-api-log")))]
    if std::env::var("SKYLYN_M02_TRACE").ok().as_deref() != Some("1") {
        return false;
    }
    let bound = |key: &str, default: Tick| {
        std::env::var(key).ok().and_then(|s| s.parse().ok()).unwrap_or(default)
    };
    tick >= bound("SKYLYN_M02_FROM", 0) && tick <= bound("SKYLYN_M02_TO", Tick::MAX)
}

pub(crate) fn emit(stream: u64, tick: Tick, stage: &str, payload: Arguments<'_>) {
    // Debug-escape the payload so each record occupies one physical line.
    #[cfg(all(target_arch="wasm32",feature="wasm-api-log"))]
    vera20k_sdk::log(&format!("SKYLYN_WASM_TRACE tick={tick} stage={stage} {payload}"));
    #[cfg(not(all(target_arch="wasm32",feature="wasm-api-log")))]
    eprintln!("SKYLYN_M02\t1\tskylyn\t{stream}\t{tick}\t{stage}\t{:?}", payload.to_string());
    let _=stream;
}

pub(crate) struct TraceSink<'a, S> {
    pub inner: &'a mut S,
    pub stream: u64,
    pub tick: Tick,
}

impl<A: Debug, S: CommandSink<A>> CommandSink<A> for TraceSink<'_, S> {
    fn execution_protocol(&self) -> ExecutionProtocol {
        self.inner.execution_protocol()
    }
    fn submit(&mut self, actor: ActorId, action: &A) -> bool {
        let accepted = self.inner.submit(actor, action);
        emit(self.stream, self.tick, "sink", format_args!(
            "actor={actor:?} action={action:?} immediate_accept={accepted}"
        ));
        accepted
    }
    fn submit_with_ticket(&mut self, actor: ActorId, action: &A)
        -> (bool, Option<NativeTicket>)
    {
        let (accepted, ticket) = self.inner.submit_with_ticket(actor, action);
        emit(self.stream, self.tick, "sink", format_args!(
            "actor={actor:?} action={action:?} immediate_accept={accepted} ticket={ticket:?}"
        ));
        (accepted, ticket)
    }
}
