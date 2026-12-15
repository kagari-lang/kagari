//! Infer both service contracts from the same registrations used by the artifact host.
use kagari::advanced::CancellationToken;

use super::provider::FakeIo;

pub fn artifact_bytes(cancel: &CancellationToken) -> kagari::Result<Vec<u8>> {
    let engine = FakeIo::default().engine(cancel)?;
    engine.export_bytes_with_cancel(include_str!("script.kgr"), cancel)
}
