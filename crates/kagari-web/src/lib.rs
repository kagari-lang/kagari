//! Browser-owned, bounded JSON adapter over verified entry execution.
mod diagnostics;
mod output;
mod protocol;
mod session;
#[cfg(test)]
mod tests;

use crate::session::Session;
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
use wasm_bindgen::prelude::wasm_bindgen;

const ARTIFACT_BYTES: usize = 16 * 1024 * 1024;
#[cfg(feature = "source")]
const SOURCE_BYTES: usize = 256 * 1024;

/// One runtime and at most one active root, confined to its owning browser Worker.
/// Ordinary errors are JSON; construction errors throw a bounded JSON string in JS.
/// A Rust panic or fatal WASM fault invalidates the entire instance.
#[cfg_attr(all(target_arch = "wasm32", target_os = "unknown"), wasm_bindgen)]
pub struct BrowserSession {
    session: Session,
}

#[cfg_attr(all(target_arch = "wasm32", target_os = "unknown"), wasm_bindgen)]
impl BrowserSession {
    /// Install the standard library and a bounded `std::io` output sink.
    #[cfg_attr(
        all(target_arch = "wasm32", target_os = "unknown"),
        wasm_bindgen(constructor)
    )]
    pub fn new() -> Result<BrowserSession, String> {
        Ok(Self {
            session: Session::new()?,
        })
    }

    /// Compile `memory://main.kgr`; a rejected candidate leaves the previous program intact.
    #[cfg(feature = "source")]
    pub fn compile(&mut self, source: &str) -> String {
        self.session.compile(source)
    }

    /// Decode, verify and load the current artifact without requiring source support.
    pub fn load_artifact(&mut self, bytes: &[u8]) -> String {
        self.session.load_artifact(bytes)
    }

    /// Queue the verified, zero-argument entry, not a public export alias.
    pub fn start(&mut self) -> String {
        self.session.start()
    }

    /// Drive ready work to quiescence. Non-returning code blocks the owning Worker.
    pub fn drive(&mut self) -> String {
        self.session.drive()
    }

    /// Cancel queued or parked work; drive again to observe termination.
    /// This cannot interrupt a synchronous call already executing in this Worker.
    pub fn cancel(&mut self) {
        self.session.cancel();
    }

    /// Cancel and release the current actor and program. This is not panic recovery.
    pub fn reset(&mut self) -> String {
        self.session.reset()
    }

    /// Drain pending output without advancing execution.
    pub fn drain_output(&mut self) -> String {
        self.session.drain_output()
    }
}
