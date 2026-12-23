//! One complete source package build. Incremental inputs are optional local
//! compiler products. They never stand in for source acquisition or admission.

use super::{Driver, emit};
use crate::{
    CompileResult,
    engine::source::{
        ArtifactOptions, CheckedModule, SourceSession,
        analysis::program_error,
        analysis_error,
        compilation::{prepare_mir, verification_error},
        exports::artifact,
        inputs::{diagnostic_source, source_error},
        observer::CompileStage,
    },
    error::EmbeddingError,
};
use blake3::Hasher;
use kagari_base::{cancellation::CancellationToken, identity::PackageId, observe};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_compiler::source::COMPILER_FINGERPRINT;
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
        }
    }
}

/// A single build's captured inputs and optional shared suppliers.
pub struct PackageRequest<'a> {
    inputs: &'a ProgramInputs,
    batch: Option<&'a mut PackageBatch>,
}

impl<'a> From<&'a ProgramInputs> for PackageRequest<'a> {
    fn from(inputs: &'a ProgramInputs) -> Self {
        Self {
            inputs,
            batch: None,
        }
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
            driver.stage(CompileStage::TypeChecking, cancel)?;
            snapshot
                .check_diagnostics(root, driver.jobs.unwrap_or(NonZeroUsize::MIN), cancel)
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
    /// Root-local body records. Empty when no root-local record was selected.
    pub bytes: Vec<u8>,
    /// Publish each collected supplier once. Keep earlier histories for
    /// owners served entirely from the current acquisition.
    pub suppliers: BTreeMap<PackageId, Vec<u8>>,
    pub bodies: BodyStats,
}

/// The artifact, exact checked package fingerprint and optional reusable facts.
pub struct PackageProduct {
    pub artifact: CompactArtifact,
    pub fingerprint: String,
    pub generation: Option<Generation>,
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
        let mut histories = self.suppliers;
        let mut packages = BTreeMap::new();
        let mut owners = BTreeSet::new();
        for (selection, package) in inputs.packages() {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            let id = selection.family.package_id();
            if let Some(previous) = histories.remove(&id) {
                let mut domain = hash.clone();
                domain.update(b"supplier");
                domain.update(selection.fingerprint().as_bytes());
                for (alias, dependency) in package.dependencies() {
                    cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
                    domain.update(&(alias.len() as u64).to_le_bytes());
                    domain.update(alias.as_bytes());
                    domain.update(dependency.fingerprint().as_bytes());
                }
                packages.insert(id.clone(), (*domain.finalize().as_bytes(), previous));
            }
            owners.insert(id);
        }
        hash.update(inputs.root().fingerprint().as_bytes());
        BodySession::new(
            *hash.finalize().as_bytes(),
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
        let (checked, bodies) =
            self.prepare_package(session, inputs.into(), queries, true, cancel)?;
        let checked = checked.expect("build requested checked program");
        let fingerprint = checked
            .package_fingerprint()
            .ok_or_else(|| source_error("missing package fingerprint"))?
            .to_owned();
        let artifact = self.export_package(checked, &options)?;
        let generation = Generation::finish(bodies, cancel)?;
        Ok(PackageProduct {
            artifact,
            fingerprint,
            generation,
        })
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
        let (_, bodies) = self.prepare_package(session, inputs.into(), queries, false, cancel)?;
        Generation::finish(bodies, cancel)
    }

    fn prepare_package(
        self,
        session: &SourceSession,
        request: PackageRequest<'_>,
        queries: Option<QueryInputs<'_>>,
        retain: bool,
        cancel: &CancellationToken,
    ) -> CompileResult<(Option<CheckedModule>, Option<BodySession>)> {
        let bodies = queries
            .map(|query| query.start(session, request.inputs, cancel))
            .transpose()?;
        let driver = Driver {
            bodies: bodies.as_ref(),
            ..self
        };
        let checked = request.check(driver, session, retain, cancel)?;
        Ok((checked, bodies))
    }

    fn export_package(
        self,
        checked: CheckedModule,
        options: &ArtifactOptions,
    ) -> CompileResult<CompactArtifact> {
        if options.retain_source {
            return self.lower(&checked, &options.lowering)?.into_artifact(true);
        }
        let _stage = observe::span("driver.lower");
        let jobs = self.jobs.unwrap_or(NonZeroUsize::MIN);
        let (compilation, prepared) =
            prepare_mir(&checked, &options.lowering, jobs, self.observer)?;
        {
            let _release = observe::span("driver.release_checked");
            drop(compilation);
            drop(checked);
        }
        let mir = prepared
            .verify(jobs, &options.lowering.cancel)
            .map_err(verification_error)?;
        drop(_stage);
        let verified = emit(mir, &options.lowering, self)?;
        artifact(verified, None, &options.lowering.cancel)
    }
}

#[cfg(test)]
mod tests;
