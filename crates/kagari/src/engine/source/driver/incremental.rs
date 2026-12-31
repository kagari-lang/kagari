//! One complete source package build. Incremental inputs are optional local
//! compiler products. They never stand in for source acquisition or admission.

use super::{Driver, emit};
use crate::{
    CompileResult,
    engine::{
        packages::PackageBuildInput,
        source::{
            ArtifactOptions, CheckedModule, SourceSession,
            analysis::{SourceAnalysis, program_error},
            analysis_error,
            compilation::{prepare_mir, verify_mir},
            exports::artifact,
            inputs::{diagnostic_source, source_error},
            observer::{CompileObserver, CompileStage},
        },
    },
    error::EmbeddingError,
};
use blake3::Hasher;
use kagari_base::{cancellation::CancellationToken, identity::PackageId, observe};
use kagari_bytecode::{
    artifact::{ArtifactKind, CompactArtifact, CompactArtifactError, PackageBytes},
    verify::VerifiedCompactProgram,
    wire::CompactCodecError,
};
use kagari_compiler::source::{
    COMPILER_FINGERPRINT,
    reuse::{self, Previous, Record},
};
use kagari_package::{
    identity::PackageSelection,
    snapshot::{CapturedPackage, ProgramInputs},
};
use kagari_sema::db::{
    ProjectView,
    persistence::{BodySession, BodyStats},
    supplier::CheckedSupplier,
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    num::NonZeroUsize,
    sync::{Arc, Weak},
};

/// Shared checked packages for one acquisition. Each root keeps a separate
/// catalog, concrete instance queue, compiler session and delivery.
pub struct PackageBatch {
    shared: BTreeMap<PackageSelection, Slot>,
}

struct Slot {
    source: Weak<CapturedPackage>,
    remaining: usize,
    checked: Option<CheckedSupplier>,
}

impl Slot {
    fn matches(&self, package: &Arc<CapturedPackage>) -> bool {
        self.source.as_ptr() == Arc::as_ptr(package)
    }

    fn participates(&self, package: &Arc<CapturedPackage>) -> bool {
        self.matches(package) && (self.remaining > 1 || self.checked.is_some())
    }
}

impl PackageBatch {
    /// Count recipients of each immutable capture. Cancellation discards
    /// the plan. Independently acquired packages fall back to normal checks.
    pub fn new<'a>(
        roots: impl ExactSizeIterator<Item = &'a ProgramInputs>,
        cancel: &CancellationToken,
    ) -> CompileResult<Self> {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let mut shared = BTreeMap::new();
        if roots.len() > 1 {
            for root in roots {
                for (selection, package) in root.packages() {
                    cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
                    let slot = shared.entry(selection.clone()).or_insert_with(|| Slot {
                        source: Arc::downgrade(package),
                        remaining: 0,
                        checked: None,
                    });
                    if slot.matches(package) {
                        slot.remaining += 1;
                    }
                }
            }
            shared.retain(|_, slot| slot.remaining > 1);
        }
        Ok(Self { shared })
    }

    /// Select each planned root once, including a root served by an exact hit.
    /// Dropping a request releases its share even after errors or cancellation.
    pub fn select<'a>(&'a mut self, inputs: &'a ProgramInputs) -> PackageRequest<'a> {
        PackageRequest {
            inputs,
            batch: Some(self),
            previous: None,
            require_entry: false,
        }
    }
}

/// A single build's captured inputs and optional shared suppliers.
pub struct PackageRequest<'a> {
    inputs: &'a ProgramInputs,
    batch: Option<&'a mut PackageBatch>,
    previous: Option<Previous<'a>>,
    require_entry: bool,
}

impl<'a> From<&'a ProgramInputs> for PackageRequest<'a> {
    fn from(inputs: &'a ProgramInputs) -> Self {
        Self {
            inputs,
            batch: None,
            previous: None,
            require_entry: false,
        }
    }
}

impl<'a> PackageRequest<'a> {
    /// Require a runnable root and diagnose invalid source entries before lowering.
    pub fn requiring_entry(mut self) -> Self {
        self.require_entry = true;
        self
    }

    /// Root projection must not bypass a live supplier shared by this batch.
    pub fn can_project(&self) -> bool {
        self.batch.as_ref().is_none_or(|batch| {
            batch.shared.is_empty()
                || !self.inputs.packages().iter().any(|(selection, package)| {
                    batch
                        .shared
                        .get(selection)
                        .is_some_and(|slot| slot.participates(package))
                })
        })
    }

    /// Request local output reuse. Supply empty slices to seed a generation.
    /// Only pair a private compiler record with its exact successful delivery.
    /// Never use data from a downloaded artifact or an untrusted build directory.
    pub fn with_previous_output(
        mut self,
        inputs: &'a [u8],
        root: &'a [u8],
        dependencies: &'a [&'a [u8]],
        limit: Option<usize>,
        cancel: &CancellationToken,
    ) -> Self {
        self.previous = Some(Previous::new(inputs, root, dependencies, limit, cancel));
        self
    }
}

impl Drop for PackageRequest<'_> {
    fn drop(&mut self) {
        let Some(batch) = &mut self.batch else { return };
        if batch.shared.is_empty() {
            return;
        }
        for (selection, package) in self.inputs.packages() {
            if let Some(slot) = batch.shared.get_mut(selection)
                && slot.matches(package)
            {
                slot.remaining -= 1;
                if slot.remaining == 0 {
                    batch.shared.remove(selection);
                }
            }
        }
    }
}

impl PackageRequest<'_> {
    fn check(
        mut self,
        driver: Driver<'_>,
        session: &SourceSession,
        retain: bool,
        cancel: &CancellationToken,
    ) -> CompileResult<Option<CheckedModule>> {
        let mut suppliers = Vec::new();
        let mut pending = BTreeMap::new();
        if let Some(batch) = self
            .batch
            .as_deref()
            .filter(|batch| !batch.shared.is_empty())
        {
            for (selection, package) in self.inputs.packages() {
                cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
                let Some(slot) = batch
                    .shared
                    .get(selection)
                    .filter(|slot| slot.participates(package))
                else {
                    continue;
                };
                if let Some(checked) = &slot.checked {
                    suppliers.push(checked);
                } else {
                    pending.insert(selection.family.package_id(), selection);
                }
            }
        }
        let driver = driver.with_suppliers(&suppliers);
        if !retain && pending.is_empty() {
            let (source, root) = driver.package_sources(session, self.inputs, cancel)?;
            let jobs = driver.jobs.unwrap_or(NonZeroUsize::MIN);
            let report = |snapshot: &ProjectView, error| {
                let package = self.inputs.root().family.package_id();
                program_error(snapshot, error, |file| {
                    diagnostic_source(file, &package, &session.source_providers, None)
                })
            };
            let mut snapshots = driver.snapshots(session, cancel);
            let mut observer = driver.observer;
            if let Some(bodies) = driver.bodies
                && suppliers.is_empty()
                && let Some(result) = reuse::check(
                    &source,
                    root,
                    bodies,
                    cancel,
                    |part| snapshots(part).ok(),
                    jobs,
                    || notify(&mut observer, CompileStage::TypeChecking),
                )
            {
                return result
                    .map(|()| None)
                    .map_err(|(view, error)| report(&view, error));
            }
            let snapshot = snapshots(source)?;
            let _stage = observe::span("driver.check");
            notify(&mut observer, CompileStage::TypeChecking);
            snapshot
                .check_diagnostics(root, jobs, cancel)
                .map_err(|error| report(&snapshot, error))?;
            if let Some(bodies) = driver.bodies {
                reuse::save_check(&snapshot, root, bodies, cancel);
            }
            return Ok(None);
        }
        let analysis = driver.analyze_package(session, self.inputs, cancel)?;
        let checked = driver.check(&analysis, cancel)?;
        if !pending.is_empty() {
            let detached = CheckedSupplier::capture(
                checked.program(),
                pending.keys(),
                &checked.inputs.source_reuse,
                cancel,
            )
            .map_err(|_| EmbeddingError::Cancelled)?;
            observe::count("project.shared_packages", detached.len());
            let batch = self.batch.as_deref_mut().expect("planned suppliers");
            for (owner, supplier) in detached {
                batch
                    .shared
                    .get_mut(pending[&owner])
                    .expect("planned supplier")
                    .checked = Some(supplier);
            }
        }
        Ok(retain.then_some(checked))
    }
}

/// Managed local inputs from a trusted store. Never supply downloaded records,
/// caller-supplied library units or files from an untrusted target directory.
pub struct QueryInputs<'a> {
    /// Full identity of the running compiler build, target and codegen options.
    pub toolchain: [u8; 32],
    /// Up to two earlier generations of the same selected root, newest first.
    /// Transfer disposable buffers to release them immediately after decoding,
    /// or borrow bytes already owned by a longer-lived compiler store.
    pub previous: Cow<'a, [Vec<u8>]>,
    /// Package-owned histories, newest first. An empty history requests
    /// independent publication on a cold build. Omitted owners stay root-local.
    pub suppliers: BTreeMap<PackageId, Vec<Vec<u8>>>,
}

/// A new local query generation. Publish only with its successful delivery.
pub struct Generation {
    /// Private root records. A successful check can include compressed source
    /// for the full closure. Keep the bytes inside the trusted local store.
    pub bytes: Vec<u8>,
    /// Publish each collected supplier once. Keep earlier histories for
    /// owners served entirely from the current acquisition. Root evidence
    /// belongs in `bytes` even when every owner has a supplier history.
    pub suppliers: BTreeMap<PackageId, Vec<u8>>,
    pub bodies: BodyStats,
}

/// The artifact, exact checked package fingerprint and optional reusable facts.
pub struct PackageProduct {
    artifact: CompactArtifact,
    pub fingerprint: String,
    pub generation: Option<Generation>,
    record: Option<Record>,
}

/// Captured package identities, not display names, authorize suppliers.
#[derive(Clone, Copy)]
pub struct ExportPolicy<'a> {
    pub owner: &'a PackageId,
    pub verify: bool,
    pub suppliers: &'a BTreeMap<String, String>,
}

/// Encode a standalone artifact under the same contract as a project build.
pub fn encode_delivery(
    artifact: &CompactArtifact,
    kind: ArtifactKind,
    policy: ExportPolicy<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<PackageBytes>, CompactArtifactError> {
    export(artifact, &mut None, kind, policy, cancel).map(|(files, _)| files)
}

type Delivery = (Vec<PackageBytes>, Option<Vec<u8>>);

fn export(
    artifact: &CompactArtifact,
    record: &mut Option<Record>,
    kind: ArtifactKind,
    policy: ExportPolicy<'_>,
    cancel: &CancellationToken,
) -> Result<Delivery, CompactArtifactError> {
    let program = artifact.program().program();
    cancel.check().map_err(|_| CompactCodecError::Cancelled)?;
    if program.modules[program.root.index()].package() != policy.owner {
        return Err(CompactCodecError::Invalid("missing selected root in bytecode output").into());
    }
    for module in &program.modules {
        cancel.check().map_err(|_| CompactCodecError::Cancelled)?;
        let package = module.package();
        if package != policy.owner && !policy.suppliers.contains_key(package.as_str()) {
            return Err(CompactCodecError::Dependency(format!(
                "bytecode dependency outside captured inputs: {package}"
            ))
            .into());
        }
    }
    Record::encode_delivery(record, artifact, kind, policy.verify || cfg!(test), cancel)
}

impl PackageProduct {
    pub fn artifact(&self) -> &CompactArtifact {
        &self.artifact
    }

    /// Take the verified artifact for linking without decoding its export again.
    pub fn into_artifact(self) -> CompactArtifact {
        self.artifact
    }

    /// Encode the selected delivery and bind its pending record at most once.
    /// Failure, cancellation and diagnostic loss leave the record untouched.
    pub fn encode_delivery(
        &mut self,
        kind: ArtifactKind,
        policy: ExportPolicy<'_>,
        cancel: &CancellationToken,
    ) -> Result<Delivery, CompactArtifactError> {
        export(&self.artifact, &mut self.record, kind, policy, cancel)
    }

    fn finish(
        fingerprint: Option<String>,
        artifact: CompactArtifact,
        record: Option<Record>,
        bodies: Option<BodySession>,
        cancel: &CancellationToken,
    ) -> CompileResult<Self> {
        let fingerprint = fingerprint.ok_or_else(|| source_error("missing package fingerprint"))?;
        Ok(Self {
            artifact,
            fingerprint,
            generation: Generation::finish(bodies, cancel)?,
            record,
        })
    }
}

fn notify(observer: &mut Option<&dyn CompileObserver>, stage: CompileStage) {
    if let Some(sink) = observer.take() {
        sink.observe(stage);
    }
}

impl QueryInputs<'_> {
    pub(in crate::engine::source) fn start(
        self,
        session: &SourceSession,
        inputs: &ProgramInputs,
        cancel: &CancellationToken,
    ) -> CompileResult<BodySession> {
        let _stage = observe::span("session.open");
        let environment = session
            .analysis
            .borrow()
            .environment_fingerprint(cancel)
            .map_err(analysis_error)?;
        let mut hash = Hasher::new_derive_key("kagari physical package inputs and checked bodies");
        hash.update(&self.toolchain);
        hash.update(session.source_providers.fingerprint());
        hash.update(environment.as_bytes());
        hash.update(COMPILER_FINGERPRINT.as_bytes());
        let mut output = hash.clone();
        output.update(inputs.root().fingerprint().as_bytes());
        let mut histories = self.suppliers;
        let mut packages = BTreeMap::new();
        let mut owners = BTreeSet::new();
        for (selection, package) in inputs.packages() {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            let id = selection.family.package_id();
            let mut domain = hash.clone();
            domain.update(b"supplier");
            domain.update(selection.fingerprint().as_bytes());
            for (alias, dependency) in package.dependencies() {
                cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
                domain.update(&(alias.len() as u64).to_le_bytes());
                domain.update(alias.as_bytes());
                domain.update(dependency.fingerprint().as_bytes());
            }
            let key = *domain.finalize().as_bytes();
            output.update(&key);
            if let Some(previous) = histories.remove(&id) {
                packages.insert(id.clone(), (key, previous));
            }
            owners.insert(id);
        }
        BodySession::new(
            *output.finalize().as_bytes(),
            inputs.root().family.package_id(),
            owners,
            self.previous.iter().map(Vec::as_slice),
            packages,
            cancel,
        )
        .map_err(|_| EmbeddingError::Cancelled)
    }
}

impl Generation {
    /// Drop the delivery binding from a committed local output record.
    /// The compiler validates the enclosed query frame under the current
    /// root domain before any comparison can skip work.
    pub fn from_output(mut record: Vec<u8>) -> Vec<u8> {
        record.truncate(record.len().saturating_sub(32));
        record
    }

    fn finish(
        bodies: Option<BodySession>,
        cancel: &CancellationToken,
    ) -> CompileResult<Option<Self>> {
        let Some(bodies) = bodies else {
            return Ok(None);
        };
        let frames = bodies
            .encode(cancel)
            .map_err(|_| EmbeddingError::Cancelled)?;
        Ok(Some(Self {
            bytes: frames.root,
            suppliers: frames.suppliers,
            bodies: bodies.stats(),
        }))
    }
}

impl Driver<'_> {
    /// Check the captured root, plan demands and emit verified Compact code.
    /// A query hit can avoid body work. It supplies no artifact, diagnostic
    /// text, installation or replay authority. Returns ordinary checking,
    /// lowering or cancellation errors without publishing candidates.
    pub fn build_package<'a>(
        self,
        session: &SourceSession,
        inputs: impl Into<PackageRequest<'a>>,
        options: ArtifactOptions,
        queries: Option<QueryInputs<'_>>,
    ) -> CompileResult<PackageProduct> {
        let _stage = observe::span("driver.build");
        let cancel = &options.lowering.cancel;
        let mut request = inputs.into();
        PackageBuildInput::require_normal(request.inputs)?;
        let require_entry = request.require_entry;
        let mut previous = request.previous.take();
        if let Some(previous) = &mut previous {
            previous.jobs = self.jobs;
        }
        let bodies = queries
            .map(|q| q.start(session, request.inputs, cancel))
            .transpose()?;
        let driver = self.with_bodies(bodies.as_ref());
        let mut prior = previous.zip(bodies.as_ref());
        let mut output_inputs = None;
        let mut optimizer = self.observer;
        let mut exporter = self;
        let checked = if let Some((previous, queries)) = &mut prior
            && previous.has_record()
            && !options.retain_source
            && request.can_project()
        {
            let provenance = PackageBuildInput::capture(session, request.inputs, cancel)?;
            let (source, root) = driver.package_sources(session, request.inputs, cancel)?;
            let jobs = self.jobs.unwrap_or(NonZeroUsize::MIN);
            let mut snapshots = driver.snapshots(session, cancel);
            let mut observer = self.observer;
            if let Some((projection, snapshot)) =
                previous.project(&source, root, &options.lowering, queries, |part| {
                    snapshots(part).ok()
                })
            {
                notify(&mut observer, CompileStage::TypeChecking);
                if let Some((record, verified)) = exporter.check_dependency(
                    session,
                    &snapshot,
                    projection,
                    &mut optimizer,
                    cancel,
                ) && (!require_entry || verified.program().entry.is_some())
                {
                    drop(snapshots);
                    return PackageProduct::finish(
                        Some(provenance.fingerprint().to_owned()),
                        artifact(verified, None, cancel)?,
                        Some(record),
                        bodies,
                        cancel,
                    );
                }
                cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            }
            let snapshot = snapshots(source)?;
            let analysis = SourceAnalysis::capture(
                snapshot,
                root,
                Some(provenance),
                session.source_providers.clone(),
                None,
            )?;
            notify(&mut observer, CompileStage::TypeChecking);
            let _stage = observe::span("driver.check");
            analysis.check_with_jobs(jobs, cancel)?
        } else {
            request
                .check(driver, session, true, cancel)?
                .expect("build requested checked program")
        };
        if require_entry {
            checked.require_entry()?;
        }
        let fingerprint = checked.package_fingerprint().map(str::to_owned);
        let artifact =
            exporter.export_package(checked, &options, prior, &mut output_inputs, optimizer)?;
        PackageProduct::finish(fingerprint, artifact, output_inputs, bodies, cancel)
    }

    fn check_dependency(
        &mut self,
        session: &SourceSession,
        snapshot: &ProjectView,
        projection: reuse::Projection<'_>,
        optimizer: &mut Option<&dyn CompileObserver>,
        cancel: &CancellationToken,
    ) -> Option<(Record, VerifiedCompactProgram)> {
        let jobs = self.jobs.unwrap_or(NonZeroUsize::MIN);
        let program = {
            let _stage = observe::span("driver.check_dependency");
            snapshot
                .check_program_with_jobs(projection.root(), jobs, cancel)
                .ok()?
        };
        let mut compilation = session
            .source_providers
            .admit(&program, jobs, cancel)
            .ok()?;
        let result = projection.rebuild(
            &mut compilation,
            || notify(optimizer, CompileStage::MirOptimization),
            || notify(&mut self.observer, CompileStage::BytecodeEmission),
        )?;
        observe::count("reuse.checked_modules", program.modules().len());
        Some(result)
    }

    /// Validate the same captured inputs and body candidates as a build.
    /// Only a successful check may contribute a new local generation.
    pub fn check_package<'a>(
        self,
        session: &SourceSession,
        inputs: impl Into<PackageRequest<'a>>,
        queries: Option<QueryInputs<'_>>,
        cancel: &CancellationToken,
    ) -> CompileResult<Option<Generation>> {
        let request = inputs.into();
        PackageBuildInput::require_normal(request.inputs)?;
        let bodies = queries
            .map(|q| q.start(session, request.inputs, cancel))
            .transpose()?;
        let driver = self.with_bodies(bodies.as_ref());
        request.check(driver, session, false, cancel)?;
        Generation::finish(bodies, cancel)
    }

    fn export_package(
        self,
        checked: CheckedModule,
        options: &ArtifactOptions,
        prior: Option<(Previous<'_>, &BodySession)>,
        output_inputs: &mut Option<Record>,
        mut optimizer: Option<&dyn CompileObserver>,
    ) -> CompileResult<CompactArtifact> {
        if options.retain_source {
            return self.lower(&checked, &options.lowering)?.into_artifact(true);
        }
        let _stage = observe::span("driver.lower");
        let jobs = self.jobs.unwrap_or(NonZeroUsize::MIN);
        let mut compilation = checked.compilation_input(jobs, &options.lowering.cancel)?;
        let mut driver = self;
        if let Some((previous, queries)) = prior
            && checked.inputs().libraries.is_none()
            && let Some((record, result)) = reuse::rebuild(
                &mut compilation,
                &options.lowering,
                queries,
                previous,
                || notify(&mut optimizer, CompileStage::MirOptimization),
                || notify(&mut driver.observer, CompileStage::BytecodeEmission),
            )
        {
            *output_inputs = Some(record);
            if let Some(verified) = result {
                return artifact(verified, None, &options.lowering.cancel);
            }
        }
        let prepared = prepare_mir(&checked, &compilation, &options.lowering, jobs)?;
        {
            let _release = observe::span("driver.release_checked");
            drop(compilation);
            drop(checked);
        }
        let mir = verify_mir(prepared, optimizer)?;
        drop(_stage);
        let verified = emit(mir, &options.lowering, driver)?;
        artifact(verified, None, &options.lowering.cancel)
    }
}

#[cfg(test)]
mod tests;
