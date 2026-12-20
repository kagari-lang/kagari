//! Fuzz entrypoints shared by coverage-guided fuzzing and deterministic replay.

#[cfg(feature = "fuzzing")]
use std::{env, fs, sync::Once};

#[cfg(feature = "verification")]
pub mod async_reentry_stress;
#[cfg(feature = "compact")]
pub mod compact;
#[cfg(feature = "exec")]
pub mod compact_smith;
#[cfg(feature = "differential")]
pub mod differential;
#[cfg(feature = "exec")]
pub mod execution;
#[cfg(feature = "formatter")]
pub mod formatter;
#[cfg(feature = "frontend")]
pub mod frontend;
#[cfg(feature = "verification")]
pub mod jit_cliff;
#[cfg(feature = "metamorphic_jit")]
pub mod metamorphic;
#[cfg(feature = "verification")]
pub mod reload_stress;
#[cfg(feature = "smith")]
pub mod smith;
#[cfg(feature = "syntax")]
mod syntax;
#[cfg(feature = "syntax")]
mod traversal;

#[cfg(all(test, feature = "syntax"))]
mod tests;

/// Checks bounded UTF-8 source through parsing, recovery, traversal and destruction.
///
/// Inputs over 128 KiB or containing invalid UTF-8 are skipped: SourceFile accepts
/// text, and parser limits do not bound source size. Panics are intentionally not
/// caught, so libFuzzer can report and minimize failing source verbatim.
/// Returns true for a nonempty, diagnostic-free default parse.
#[cfg(feature = "syntax")]
pub fn check_input(data: &[u8]) -> bool {
    if data.len() > 128 * 1024 {
        return false;
    }
    str::from_utf8(data).is_ok_and(syntax::check)
}

/// One fuzz target per process. Report the first successful positive input.
#[cfg(feature = "fuzzing")]
pub fn record_reached(target: &str) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if let Some(path) = env::var_os("KAGARI_FUZZ_MARKER") {
            fs::write(path, target).expect("write fuzz coverage marker");
        }
    });
}
