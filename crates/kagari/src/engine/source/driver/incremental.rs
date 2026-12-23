//! One complete source package build. Incremental inputs are optional local
//! compiler products. They never stand in for source acquisition or admission.

use super::{Driver, emit};
use crate::{
    CompileResult,
    engine::source::{
        ArtifactOptions, CheckedModule, SourceSession,
        analysis::{SourceAnalysis, program_error},
        analysis_error,
        compilation::{prepare_mir, verification_error},
        exports::artifact,
        inputs::{diagnostic_source, source_error},
        observer::{CompileObserver, CompileStage},
    },
    error::EmbeddingError,
};
use blake3::Hasher;
use kagari_base::{cancellation::CancellationToken, identity::PackageId, observe};
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_compiler::source::{
    COMPILER_FINGERPRINT,
    reuse::{self, Previous},
};
use kagari_package::{
    identity::PackageSelection,
    snapshot::{CapturedPackage, ProgramInputs},
};
use kagari_sema::db::{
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
        }
    }
}

/// A single build's captured inputs and optional shared suppliers.
pub struct PackageRequest<'a> {
    inputs: &'a ProgramInputs,
    batch: Option<&'a mut PackageBatch>,
    previous: Option<Previous<'a>>,
}

impl<'a> From<&'a ProgramInputs> for PackageRequest<'a> {
    fn from(inputs: &'a ProgramInputs) -> Self {
        Self {
            inputs,
            batch: None,
            previous: None,
        }
    }
}

impl<'a> PackageRequest<'a> {
    /// Request local output reuse. Supply empty slices to seed a generation.
    /// Only pair a private compiler record with its exact successful delivery.
    /// Never use data from a downloaded artifact or an untrusted build directory.
    pub fn with_previous_output(
        mut self,
        inputs: &'a [u8],
        root: &'a [u8],
        dependencies: &'a [&'a [u8]],
        limit: Option<usize>,
    ) -> Self {
        self.previous = Some(Previous {
            jobs: None,
            limit,
            inputs,
            root,
            dependencies,
        });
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
                    .filter(|slot| slot.matches(package))
                else {
                    continue;
                };
                if let Some(checked) = &slot.checked {
                    suppliers.push(checked);
                } else if slot.remaining > 1 {
                    pending.insert(selection.family.package_id(), selection);
                }
            }
        }
        let driver = driver.with_suppliers(&suppliers);
        if !retain && pending.is_empty() {
            let (snapshot, root) = driver.package_snapshot(session, self.inputs, cancel)?;
            let _stage = observe::span("driver.check");
            let jobs = driver.jobs.unwrap_or(NonZeroUsize::MIN);
            match driver.bodies {
                Some(session) => reuse::check(&snapshot, root, jobs, session, cancel, || {
                    if let Some(sink) = driver.observer {
                        sink.observe(CompileStage::TypeChecking);
                    }
                }),
                None => {
                    driver.stage(CompileStage::TypeChecking, cancel)?;
                    snapshot.check_diagnostics(root, jobs, cancel)
                }
            }
            .map_err(|error| {
                let package = self.inputs.root().family.package_id();
                program_error(&snapshot, error, |file| {
                    diagnostic_source(file, &package, &session.source_providers, None)
                })
            })?;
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
    /// owners served entirely from the current acquisition. The selected root
    /// frame can also contain the private source comparison.
    pub suppliers: BTreeMap<PackageId, Vec<u8>>,
    pub bodies: BodyStats,
}

/// The artifact, exact checked package fingerprint and optional reusable facts.
pub struct PackageProduct {
    pub artifact: CompactArtifact,
    pub fingerprint: String,
    pub generation: Option<Generation>,
    /// Private compressed source comparison data for this exact output.
    pub output_inputs: Option<Vec<u8>>,
}

impl PackageProduct {
    fn finish(
        fingerprint: Option<String>,
        artifact: CompactArtifact,
        record: Option<reuse::Record>,
        bodies: Option<BodySession>,
        cancel: &CancellationToken,
    ) -> CompileResult<Self> {
        let fingerprint = fingerprint.ok_or_else(|| source_error("missing package fingerprint"))?;
        let output_inputs = record.and_then(|record| record.bind(&artifact, cancel));
        Ok(Self {
            artifact,
            fingerprint,
            generation: Generation::finish(bodies, cancel)?,
            output_inputs,
        })
    }
}

fn notify(observer: &mut Option<&dyn CompileObserver>, stage: CompileStage) {
    if let Some(sink) = observer.take() {
        sink.observe(stage);
    }
}

impl QueryInputs<'_> {
    fn start(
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
        let mut hash = Hasher::new_derive_key("kagari package body domain v1");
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
        let previous = request.previous.take().map(|p| Previous {
            jobs: self.jobs,
            ..p
        });
        let bodies = queries
            .map(|q| q.start(session, request.inputs, cancel))
            .transpose()?;
        let driver = Driver {
            bodies: bodies.as_ref(),
            ..self
        };
        let mut prior = previous.zip(bodies.as_ref());
        let mut output_inputs = None;
        let mut optimizer = self.observer;
        let mut exporter = self;
        let checked = if let Some((previous, queries)) = prior
            && !previous.inputs.is_empty()
            && !options.retain_source
            && request.batch.as_ref().is_none_or(|b| b.shared.is_empty())
        {
            let analysis = driver.analyze_package(session, request.inputs, cancel)?;
            driver.stage(CompileStage::TypeChecking, cancel)?;
            let jobs = self.jobs.unwrap_or(NonZeroUsize::MIN);
            if let Some(projection) = previous.project(
                &analysis.snapshot,
                analysis.root,
                &options.lowering,
                queries,
            ) {
                if let Some((record, verified)) =
                    exporter.check_dependency(&analysis, projection, &mut optimizer, cancel)
                {
                    return PackageProduct::finish(
                        analysis.inputs.package_fingerprint().map(str::to_owned),
                        artifact(verified, None, cancel)?,
                        Some(record),
                        bodies,
                        cancel,
                    );
                }
                // The snapshot still owns all successfully checked members.
                // Complete the original root without reattempting the image.
                cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
                prior = Some((
                    Previous {
                        inputs: &[],
                        ..previous
                    },
                    queries,
                ));
            }
            let _stage = observe::span("driver.check");
            analysis.check_with_jobs(jobs, cancel)?
        } else {
            request
                .check(driver, session, true, cancel)?
                .expect("build requested checked program")
        };
        let fingerprint = checked.package_fingerprint().map(str::to_owned);
        let artifact =
            exporter.export_package(checked, &options, prior, &mut output_inputs, optimizer)?;
        PackageProduct::finish(fingerprint, artifact, output_inputs, bodies, cancel)
    }

    fn check_dependency(
        &mut self,
        analysis: &SourceAnalysis,
        projection: reuse::Projection<'_>,
        optimizer: &mut Option<&dyn CompileObserver>,
        cancel: &CancellationToken,
    ) -> Option<(reuse::Record, VerifiedCompactProgram)> {
        let jobs = self.jobs.unwrap_or(NonZeroUsize::MIN);
        let program = {
            let _stage = observe::span("driver.check_dependency");
            analysis
                .snapshot
                .check_program_with_jobs(projection.root(), jobs, cancel)
                .ok()?
        };
        let mut compilation = analysis
            .inputs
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
        let bodies = queries
            .map(|q| q.start(session, request.inputs, cancel))
            .transpose()?;
        let driver = Driver {
            bodies: bodies.as_ref(),
            ..self
        };
        request.check(driver, session, false, cancel)?;
        Generation::finish(bodies, cancel)
    }

    fn export_package(
        self,
        checked: CheckedModule,
        options: &ArtifactOptions,
        prior: Option<(Previous<'_>, &BodySession)>,
        output_inputs: &mut Option<reuse::Record>,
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
                &queries.domain(),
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
        let prepared = prepare_mir(&checked, &compilation, &options.lowering, jobs, optimizer)?;
        {
            let _release = observe::span("driver.release_checked");
            drop(compilation);
            drop(checked);
        }
        let mir = prepared
            .verify(jobs, &options.lowering.cancel)
            .map_err(verification_error)?;
        drop(_stage);
        let verified = emit(mir, &options.lowering, driver)?;
        artifact(verified, None, &options.lowering.cancel)
    }
}

#[cfg(test)]
mod tests;
