//! Single-actor Debug Adapter Protocol sessions. The host owns admission,
//! source validation, program selection and the actor's execution thread.
//! No client path is opened by this crate.
//!
//! Use [`transport::stdio`] with [`Adapter::launch`] or bind a Listening
//! [`Target`] with [`transport::TcpServer::bind`]. A stop covers the actor;
//! only the active thread can step, resume or evaluate. Task IDs survive
//! await, but frames and their variables belong to one stop. Before the
//! first stop, thread 1 addresses the actor for pause.
//! A stopped event includes an optional guard for subsequent
//! requests: echo `stopId` to reject control of a different occurrence.
//!
//! `runToCursor` accepts `threadId` and either an `instructionReference` or
//! `source`, `line` and optional `column`. Hit filters accept `N`, `== N`,
//! `>= N` and `% N`. Use `namedVariables` and `indexedVariables` to page
//! variables before editing by name. On handle exhaustion, refetch the stack,
//! scopes and desired page at the same stop as directed by the error.
//! Pass a row's opaque `valueReference` to `setVariable` for a reference
//! edit, even for an empty array. The runtime checks the exact source and
//! target. Replacement expires previous variable IDs, including aliases.
//! `invokeGetters` on a child request requires independent host permission.

mod actor;
mod breakpoints;
mod inspection;
mod session;
mod sources;
mod threads;
pub mod transport;
mod wire;

#[cfg(test)]
mod tests;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::SyncSender,
};

use kagari_runtime::debugger::{Breakpoint, DebugEndpoint, FrameOrigin, MAX_TEXT};

use crate::actor::Actor;

/// One-based DAP coordinates in a host-verified source snapshot.
pub struct Location {
    pub path: String,
    /// Exact captured text, if available through `Sources::source`.
    pub fingerprint: Option<[u8; 32]>,
    pub line: u32,
    pub column: u32,
}

/// Only map admitted sites and matching snapshots. Paths are opaque client
/// keys, not authority to access the filesystem. Return `None` if uncertain.
pub trait Sources: Send + Sync + 'static {
    fn location(&self, site: Breakpoint, origin: Option<&FrameOrigin>) -> Option<Location>;

    fn resolve(&self, path: &str, line: u32, column: Option<u32>) -> Option<Breakpoint>;

    /// True only when the actor has a matching Runtime `DebugSources` index.
    fn tracks_reload(&self) -> bool {
        false
    }

    /// Only the captured text for this exact URI and fingerprint, never disk.
    fn source(&self, _uri: &str, _fingerprint: &[u8; 32]) -> Option<Arc<str>> {
        None
    }

    fn resolve_revision(
        &self,
        _uri: &str,
        _fingerprint: &[u8; 32],
        _line: u32,
        _column: Option<u32>,
    ) -> Option<Breakpoint> {
        None
    }

    /// Authorize additional executable word PCs, even without source. Sites
    /// observed directly on this actor's stack are already known to be valid.
    fn executable(&self, _site: Breakpoint) -> bool {
        false
    }
}

/// A preselected Listening actor. Clones share one attachment lease until
/// the owning transport returns, even after an early detach wakes the actor.
#[derive(Clone)]
pub struct Target {
    actor: Arc<dyn Actor>,
    claimed: Arc<AtomicBool>,
    sources: Option<Arc<dyn Sources>>,
}

impl Target {
    pub fn new(endpoint: DebugEndpoint) -> Self {
        Self {
            actor: Arc::new(endpoint),
            claimed: Arc::default(),
            sources: None,
        }
    }

    pub fn with_sources(mut self, sources: impl Sources) -> Self {
        self.sources = Some(Arc::new(sources));
        self
    }
}

/// The task is run once on a separate host thread after configurationDone.
/// It may capture the actor. Dropping the actor ends debugging; call
/// [`Notifications::terminated`] explicitly if the actor outlives the launch.
pub struct Launch {
    target: Target,
    run: Box<dyn FnOnce() + Send>,
}

impl Launch {
    pub fn new(target: Target, run: impl FnOnce() + Send + 'static) -> Self {
        Self {
            target,
            run: Box::new(run),
        }
    }
}

/// Host notifications for one launch. Output is lossy under backpressure;
/// termination and cancellation do not compete for output capacity.
#[derive(Clone)]
pub struct Notifications {
    output: SyncSender<(&'static str, String)>,
    finished: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
}

impl Notifications {
    /// Returns false on truncation, saturation or disconnection.
    pub fn output(&self, text: &str) -> bool {
        self.emit("stdout", text)
    }

    pub fn stderr(&self, text: &str) -> bool {
        self.emit("stderr", text)
    }

    fn emit(&self, category: &'static str, text: &str) -> bool {
        if self.is_cancelled() || self.finished.load(Ordering::Acquire) {
            return false;
        }
        let end = text.floor_char_boundary(MAX_TEXT);
        self.output.try_send((category, text[..end].into())).is_ok() && end == text.len()
    }

    pub fn terminated(&self) {
        self.finished.store(true, Ordering::Release);
    }

    /// Cooperative cancellation for host work. Detaching never kills a process.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

type Launcher = Box<dyn FnOnce(String, Notifications) -> Result<Launch, String> + Send>;

/// Select exactly one session policy. A launch callback runs on a host worker;
/// it must validate the untrusted program key before loading anything.
pub struct Adapter(Mode);

enum Mode {
    Launch(Launcher),
    Attach(Target),
}

impl Adapter {
    pub fn launch(
        host: impl FnOnce(String, Notifications) -> Result<Launch, String> + Send + 'static,
    ) -> Self {
        Self(Mode::Launch(Box::new(host)))
    }

    pub fn attach(target: Target) -> Self {
        Self(Mode::Attach(target))
    }
}

/// DAP instruction references are exact image:body:word coordinates, not
/// addresses. Nonzero byte offsets are unsupported.
pub fn instruction_reference(site: Breakpoint) -> String {
    format!("{}:{}:{}", site.image_id, site.body_index, site.pc)
}
