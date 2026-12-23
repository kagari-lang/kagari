//! Reuse a closed image across edits which cannot alter the demand sequence.
//! Only trusted local compiler generations can supply the input comparison.
//! A rejected candidate is disposable. No installation or verification seal
//! crosses the build boundary.

mod inputs;

use crate::{
    bytecode::compact_emit::{emit_patch, replace},
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions, program::lower_changes,
    },
};
use blake3::{Hasher, hash};
use kagari_base::{cancellation::CancellationToken, observe};
use kagari_bytecode::{
    artifact::{CompactArtifact, verify_delivery},
    patch::Directory,
    verify::VerifiedCompactProgram,
};

use std::num::NonZeroUsize;

/// A previously committed, exact delivery and its matching private input record.
/// No field may come from an untrusted supplier.
#[derive(Default)]
pub struct Previous<'a> {
    /// Storage budget for the next private record, including its binding.
    pub limit: Option<usize>,
    pub jobs: Option<NonZeroUsize>,
    pub inputs: &'a [u8],
    pub root: &'a [u8],
    pub dependencies: &'a [&'a [u8]],
}

/// Private evidence cannot be persisted separately from its successful output.
pub struct Record(Vec<u8>);

impl Record {
    pub fn bind(
        mut self,
        artifact: &CompactArtifact,
        cancel: &CancellationToken,
    ) -> Option<Vec<u8>> {
        self.0.extend(binding(artifact, cancel)?);
        self.0.extend(*hash(&self.0).as_bytes());
        Some(self.0)
    }
}

fn binding(artifact: &CompactArtifact, cancel: &CancellationToken) -> Option<[u8; 32]> {
    let image = artifact.program().program();
    // A fresh emission could restore previously stripped local watches.
    if !artifact.program().diagnostics_preserved() {
        return None;
    }
    let mut key = Hasher::new();
    key.update(&artifact.executable_fingerprint().to_le_bytes());
    for doc in &image.source_manifest.as_ref()?.documents {
        cancel.check().ok()?;
        key.update(&doc.byte_length.to_le_bytes());
        key.update(&doc.fingerprint);
        key.update(&(doc.uri.len() as u64).to_le_bytes());
        key.update(doc.uri.as_bytes());
    }
    Some(*key.finalize().as_bytes())
}

/// Produce the next local record and try to rebuild independent edits.
/// The domain binds the running compiler, provider environment, package
/// resolution and options. Always check cancellation after a miss.
pub fn rebuild(
    program: &mut CheckedCompilation<'_>,
    options: &MirLoweringOptions,
    domain: &[u8; 32],
    previous: Previous<'_>,
    before_mir: impl FnOnce(),
    before_emit: impl FnOnce(),
) -> Option<(Record, Option<VerifiedCompactProgram>)> {
    let _stage = observe::span("reuse.inputs");
    let (record, seal) = previous
        .inputs
        .split_last_chunk::<32>()
        .filter(|(r, s)| hash(r).as_bytes() == *s)
        .and_then(|(r, _)| r.split_last_chunk::<32>())
        .map(|(r, s)| (r, Some(s)))
        .unwrap_or_default();
    let limit = previous.limit.unwrap_or(usize::MAX).checked_sub(64)?;
    let (next, edits) = inputs::capture(program, options, domain, record, limit)?;
    drop(_stage);
    let output = edits.and_then(|edits| {
        try_edit(
            program,
            options,
            edits,
            previous,
            seal?,
            before_mir,
            before_emit,
        )
    });
    Some((Record(next), output))
}

fn try_edit(
    program: &mut CheckedCompilation<'_>,
    options: &MirLoweringOptions,
    edits: inputs::Edits,
    previous: Previous<'_>,
    seal: &[u8; 32],
    before_mir: impl FnOnce(),
    before_emit: impl FnOnce(),
) -> Option<VerifiedCompactProgram> {
    let cancel = &options.cancel;
    observe::count("reuse.changed", edits.changes.changed.len());
    let _stage = observe::span("reuse.admit");
    let jobs = previous.jobs.unwrap_or(NonZeroUsize::MIN);
    let (_, product) = verify_delivery(previous.root, previous.dependencies, jobs, cancel).ok()?;
    let artifact = CompactArtifact::from_verified(product, cancel).ok()?;
    if &binding(&artifact, cancel)? != seal {
        return None;
    }
    let (verified, _) = artifact.into_parts();
    if verified.program().overflow != options.overflow {
        return None;
    }
    let base = Directory::new(&verified, cancel).ok()??;
    drop(_stage);
    let _stage = observe::span("reuse.lower");
    program.pin_current(cancel).ok()?;
    before_mir();
    cancel.check().ok()?;
    let mir = lower_changes(program, options, &base, &edits.changes).ok()?;
    before_emit();
    cancel.check().ok()?;
    let patch = emit_patch(&mir, &base, options.optimization.level, cancel)
        .ok()?
        .patch;
    drop(base);
    drop(_stage);
    let _stage = observe::span("reuse.assemble");
    let reused = verified
        .body_count()
        .checked_sub(edits.changes.changed.len())?;
    if patch.functions.len() != edits.changes.changed.len()
        || patch
            .functions
            .iter()
            .any(|f| !edits.changes.changed.contains(&f.identity().declaration))
    {
        return None;
    }
    let raw = replace::assemble(
        verified.into_parts().program,
        patch,
        &edits.documents,
        cancel,
    )?;
    let result = VerifiedCompactProgram::with_jobs(raw, jobs, cancel).ok()?;
    observe::count("reuse.functions", reused);
    Some(result)
}
