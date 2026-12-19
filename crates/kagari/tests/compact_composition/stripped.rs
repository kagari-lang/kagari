//! Visible behavior must survive delivery without source or producer-only facts.

use kagari::engine::source::{SourceSession, export};
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari::engine::with_jit;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact,
    edit::rewrite,
    verify::VerifiedCompactProgram,
    word::{DecodedInstruction, Operands},
};
use kagari_runtime::compact::{Engine, LinkError, SharedProgram, Update};
use kagari_source::source::SourceFile;

pub(super) fn build(session: &SourceSession, uri: &str, source: &str) -> CompactArtifact {
    let checked = session
        .compile_source(SourceFile::new(uri, source))
        .unwrap();
    export(&checked, Default::default()).unwrap()
}

pub(super) fn load(bytes: &[u8], cancel: &CancellationToken) -> VerifiedCompactProgram {
    let (product, source) = CompactArtifact::from_bytes(bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    product
}

pub(super) fn engines(engine: impl Fn() -> Engine) -> impl IntoIterator<Item = (Engine, bool)> {
    [
        (engine(), false),
        #[cfg(all(feature = "jit", not(target_family = "wasm")))]
        (with_jit(engine()).unwrap(), true),
    ]
}

pub(super) fn update(
    program: &SharedProgram,
    bytes: &[u8],
    cancel: &CancellationToken,
) -> Result<Update, LinkError> {
    program.prepare_update_with(cancel, |_| Ok(load(bytes, cancel)))
}

// Rebuild the stripped package directly from the edited instructions.
pub(super) fn change_instruction(
    original: &VerifiedCompactProgram,
    index: usize,
    op: &DecodedInstruction,
    operands: Operands,
    cancel: &CancellationToken,
) -> Vec<u8> {
    let mut draft = original.program().clone();
    rewrite(&mut draft.functions[index], cancel, |item| {
        vec![(
            item.opcode,
            if item.start_pc == op.start_pc {
                operands
            } else {
                item.operands
            },
        )]
    })
    .unwrap();
    let candidate = VerifiedCompactProgram::new(draft, cancel).unwrap();
    CompactArtifact::from_verified(candidate, cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap()
}
