//! Reuse a clean check or a closed image under exact source comparison.
//! Only trusted local compiler generations can supply the input comparison.
//! A rejected candidate is disposable. No installation or verification seal
//! crosses the build boundary.

mod inputs;

use crate::{
    bytecode::compact_emit::emit_patch,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions, program::lower_changes,
    },
};
use blake3::Hasher;
use inputs::Layout;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    observe,
};
use kagari_bytecode::{
    artifact::{
        AdmissionMode, ArtifactKind, CompactArtifact, CompactArtifactError, PackageBytes,
        verify_delivery,
    },
    patch::Contracts,
    verify::VerifiedCompactProgram,
    wire::CompactCodecError,
};
use kagari_hir::imports::SourceUnit;
use kagari_sema::{
    db::{ProjectView, persistence::BodySession},
    program::ProgramCheckError,
};
use kagari_source::{identity::FileId, source_database::SourceSnapshot};
use std::{collections::BTreeSet, iter, num::NonZeroUsize};

/// A previously committed, exact delivery and its matching private input record.
/// No field may come from an untrusted supplier.
#[derive(Clone, Copy, Default)]
pub struct Previous<'a> {
    /// Storage budget for the next private record, including its binding.
    pub limit: Option<usize>,
    pub jobs: Option<NonZeroUsize>,
    record: Option<&'a [u8]>,
    root: &'a [u8],
    dependencies: &'a [&'a [u8]],
}

/// A dirty package is only a scheduling hint until both checked block
/// classifications and the previous verified image match the entire root.
pub struct Projection<'a> {
    layout: Layout<'a>,
    root: SourceUnit,
    record: &'a [u8],
    admitted: (VerifiedCompactProgram, NonZeroUsize),
    options: &'a MirLoweringOptions,
}

impl<'a> Previous<'a> {
    /// Bind the ordered delivery once. A corrupt or unrelated generation
    /// supplies no candidate for either a projection or full-root lowering.
    pub fn new(
        inputs: &'a [u8],
        root: &'a [u8],
        dependencies: &'a [&'a [u8]],
        limit: Option<usize>,
        cancel: &CancellationToken,
    ) -> Self {
        let record = inputs
            .split_last_chunk::<32>()
            .and_then(|(record, digest)| {
                let delivery = iter::once(root).chain(dependencies.iter().copied());
                if binding(record, delivery, cancel).ok()? != *digest {
                    return None;
                }
                BodySession::bound_verdict(record)
            });
        Self {
            record,
            root,
            dependencies,
            limit,
            jobs: None,
        }
    }

    pub fn has_record(&self) -> bool {
        self.record.is_some()
    }

    fn budget(self) -> Option<usize> {
        self.limit
            .unwrap_or(usize::MAX)
            .checked_sub(32 + BodySession::FRAME_OVERHEAD)
    }

    fn admit(self, options: &MirLoweringOptions) -> Option<(VerifiedCompactProgram, NonZeroUsize)> {
        let cancel = &options.cancel;
        let _stage = observe::span("reuse.admit");
        let jobs = self.jobs.unwrap_or(NonZeroUsize::MIN);
        let (_, verified) = verify_delivery(
            self.root,
            self.dependencies,
            AdmissionMode::Tooling,
            jobs,
            cancel,
        )
        .ok()?;
        // Fresh emission can restore stripped watches. Never promote a
        // graph which lost optional evidence during independent admission.
        if !verified.diagnostics_preserved()
            || verified.program().source_manifest.is_none()
            || verified.program().overflow != options.overflow
        {
            return None;
        }
        Some((verified, jobs))
    }

    /// Schedule a dependency only after comparing the current physical inputs.
    pub fn project<'view>(
        &mut self,
        source: &'view SourceSnapshot,
        root: FileId,
        options: &'view MirLoweringOptions,
        session: &BodySession,
        analyze: impl FnOnce(SourceSnapshot) -> Option<ProjectView>,
    ) -> Option<(Projection<'view>, ProjectView)>
    where
        'a: 'view,
    {
        let stage = observe::span("reuse.select");
        let cancel = &options.cancel;
        let record = self.record?;
        let mut layout = Layout::new(
            source.files().map(AsRef::as_ref),
            source.file(root)?.module_identity(),
            Some(options),
            session,
            self.budget()?,
            cancel,
        )?;
        let selected = layout.select(record, cancel)??;
        drop(stage);
        let view = dependency(source, root, selected, session, cancel, analyze)?;
        // Never reopen the same image on a full retry.
        self.record = None;
        let root = view
            .module_graph()
            .catalog
            .source_unit(view.module(selected)?.identity())?;
        Some((
            Projection {
                layout,
                root,
                record,
                admitted: self.admit(options)?,
                options,
            },
            view,
        ))
    }
}

impl Projection<'_> {
    /// The current view must check this root with its ordinary dependencies.
    pub fn root(&self) -> FileId {
        self.root.file
    }

    /// Discard the projection on any miss. It cannot seed a fresh program.
    pub fn rebuild(
        self,
        program: &mut CheckedCompilation<'_>,
        before_mir: impl FnOnce(),
        before_emit: impl FnOnce(),
    ) -> Option<(Record, VerifiedCompactProgram)> {
        // Shared physical text alone cannot identify a semantic snapshot.
        if program.source_module(self.root)?.source().module_identity() != program.root() {
            return None;
        }
        let (next, edits) =
            self.layout
                .capture(program, self.record, &self.options.cancel, true)?;
        let record = Record::new(next, &self.options.cancel)?;
        let verified = try_edit(
            program,
            self.options,
            edits?,
            self.admitted,
            before_mir,
            before_emit,
        )?;
        Some((record, verified))
    }
}

/// Private evidence cannot be persisted separately from its successful output.
pub struct Record(Vec<u8>);

impl Record {
    fn new(proof: Vec<u8>, cancel: &CancellationToken) -> Option<Self> {
        let frame = BodySession::verdict_frame(proof, cancel).ok()?;
        (!frame.is_empty()).then_some(Self(frame))
    }

    /// Keep the encoder's output private until the ordered binding is complete.
    pub fn encode_delivery(
        slot: &mut Option<Self>,
        artifact: &CompactArtifact,
        kind: ArtifactKind,
        verify: bool,
        cancel: &CancellationToken,
    ) -> Result<Delivery, CompactArtifactError> {
        let (files, exact) = artifact.encode_delivery(kind, verify || cfg!(test), cancel)?;
        let bound = if exact && let Some(record) = slot {
            let digest = binding(
                &record.0,
                files.iter().map(|file| file.bytes.as_slice()),
                cancel,
            )
            .map_err(|_| CompactCodecError::Cancelled)?;
            record
                .0
                .try_reserve(digest.len())
                .map_err(|_| CompactCodecError::Limit("record binding"))?;
            record.0.extend(digest);
            slot.take().map(|record| record.0)
        } else {
            None
        };
        Ok((files, bound))
    }
}

type Delivery = (Vec<PackageBytes>, Option<Vec<u8>>);

fn binding<'a>(
    record: &'a [u8],
    delivery: impl Iterator<Item = &'a [u8]>,
    cancel: &CancellationToken,
) -> Result<[u8; 32], Cancelled> {
    let _stage = observe::span("reuse.binding");
    let mut key = Hasher::new_derive_key("kagari local sources and ordered delivery");
    for bytes in iter::once(record).chain(delivery) {
        cancel.check()?;
        key.update(&(bytes.len() as u64).to_le_bytes());
        for chunk in bytes.chunks(64 * 1024) {
            cancel.check()?;
            key.update(chunk);
        }
    }
    cancel.check()?;
    Ok(*key.finalize().as_bytes())
}

/// Produce the next local record and try to rebuild independent edits.
/// The domain binds the running compiler, provider environment, package
/// resolution and options. Always check cancellation after a miss.
pub fn rebuild(
    program: &mut CheckedCompilation<'_>,
    options: &MirLoweringOptions,
    session: &BodySession,
    previous: Previous<'_>,
    before_mir: impl FnOnce(),
    before_emit: impl FnOnce(),
) -> Option<(Record, Option<VerifiedCompactProgram>)> {
    let _stage = observe::span("reuse.inputs");
    let record = previous.record.unwrap_or_default();
    let layout = Layout::new(
        program.modules().iter().map(|m| m.source()),
        program.root(),
        Some(options),
        session,
        previous.budget()?,
        &options.cancel,
    )?;
    let (next, edits) = layout.capture(program, record, &options.cancel, false)?;
    drop(_stage);
    let record = Record::new(next, &options.cancel)?;
    let output = edits.and_then(|edits| {
        try_edit(
            program,
            options,
            edits,
            previous.admit(options)?,
            before_mir,
            before_emit,
        )
    });
    Some((record, output))
}

fn try_edit(
    program: &mut CheckedCompilation<'_>,
    options: &MirLoweringOptions,
    edits: inputs::Edits,
    admitted: (VerifiedCompactProgram, NonZeroUsize),
    before_mir: impl FnOnce(),
    before_emit: impl FnOnce(),
) -> Option<VerifiedCompactProgram> {
    let cancel = &options.cancel;
    observe::count("reuse.changed", edits.changes.changed.len());
    let (verified, jobs) = admitted;
    let contracts = observe::span("reuse.contracts");
    let base = Contracts::for_rebuild(&verified, cancel).ok()??;
    drop(contracts);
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
    let result = verified.rebuild(patch, &edits.documents, jobs, cancel)?;
    observe::count("reuse.functions", reused);
    Some(result)
}

// Use the existing immutable physical projection. Follow every alias, even
// if currently unused, and keep the assembled provider environment unchanged.
fn dependency(
    source: &SourceSnapshot,
    root: FileId,
    selected: FileId,
    session: &BodySession,
    cancel: &CancellationToken,
    analyze: impl FnOnce(SourceSnapshot) -> Option<ProjectView>,
) -> Option<ProjectView> {
    let owner = source.file(selected)?.module_identity().package();
    let mut keep = BTreeSet::new();
    let mut pending = vec![owner];
    while let Some(id) = pending.pop() {
        cancel.check().ok()?;
        if session.contains(id) && keep.insert(id) {
            let scope = source.packages().scope(id)?;
            pending.extend(scope.dependency_aliases.values());
            pending.extend(scope.prelude.iter().map(|key| key.package()));
        }
    }
    if keep.contains(source.file(root)?.module_identity().package()) {
        return None;
    }
    let projected = source
        .project_modules(
            |file| {
                let key = file.module_identity();
                (!session.contains(key.package()) || keep.contains(key.package()))
                    .then(|| key.clone())
            },
            source.packages().clone(),
            cancel,
        )
        .ok()?;
    let view = analyze(projected.clone())?;
    projected
        .same_projection(view.physical_sources())
        .then_some(view)
}

/// Try the previous successful verdict before requesting a full analysis.
/// A miss leaves the caller's complete, immutable input available for retry.
pub fn check(
    source: &SourceSnapshot,
    root: FileId,
    session: &BodySession,
    cancel: &CancellationToken,
    analyze: impl FnOnce(SourceSnapshot) -> Option<ProjectView>,
    jobs: NonZeroUsize,
    before_check: impl FnOnce(),
) -> Option<Result<(), (ProjectView, ProgramCheckError)>> {
    let previous = session.verdict();
    if previous.is_empty() {
        return None;
    }
    let stage = observe::span("session.compare");
    let mut layout = Layout::new(
        source.files().map(AsRef::as_ref),
        source.file(root)?.module_identity(),
        None,
        session,
        u32::MAX as usize,
        cancel,
    )?;
    let Some(selected) = layout.select(previous, cancel)? else {
        session.save_verdict(layout.bytes);
        return Some(Ok(()));
    };
    drop(stage);
    let view = dependency(source, root, selected, session, cancel, analyze)?;
    let (record, selected) = layout.check(&view, session, cancel, true)?;
    let selected = selected?;
    let _stage = observe::span("driver.check");
    before_check();
    match view.check_diagnostics(selected, jobs, cancel) {
        Ok(()) => {
            session.save_verdict(record);
            Some(Ok(()))
        }
        // Export collection depends on the requested root, not just its
        // dependency closure. Only report an error from the original root.
        Err(ProgramCheckError::Exports(_)) => None,
        Err(error) => Some(Err((view, error))),
    }
}

/// Only a successful complete root can establish a new check witness.
pub fn save_check(
    view: &ProjectView,
    root: FileId,
    session: &BodySession,
    cancel: &CancellationToken,
) -> Option<()> {
    let _stage = observe::span("session.compare");
    let key = view.module(root)?.identity();
    session.root_order(view, key, cancel)?;
    let layout = Layout::new(
        view.physical_sources().files().map(AsRef::as_ref),
        key,
        None,
        session,
        u32::MAX as usize,
        cancel,
    )?;
    let (record, _) = layout.check(view, session, cancel, false)?;
    session.save_verdict(record);
    Some(())
}
