//! One complete source package build. Incremental inputs are optional local
//! compiler products. They never stand in for source acquisition or admission.

use super::{Driver, emit};
use crate::{
    CompileResult,
    engine::source::{
        ArtifactOptions, CheckedModule, SourceSession, analysis_error, exports::artifact,
        inputs::source_error,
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
    persistence::{BodySession, BodyStats, DerivedStats},
    supplier::CheckedSupplier,
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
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
        cancel: &CancellationToken,
    ) -> CompileResult<CheckedModule> {
        let Some(batch) = self
            .batch
            .as_deref_mut()
            .filter(|batch| !batch.shared.is_empty())
        else {
            return driver.compile_package(session, self.inputs, cancel);
        };
        let mut suppliers = Vec::new();
        let mut pending = BTreeMap::new();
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
        let checked =
            driver
                .with_suppliers(&suppliers)
                .compile_package(session, self.inputs, cancel)?;
        if !pending.is_empty() {
            let detached = CheckedSupplier::capture(
                checked.program(),
                pending.keys(),
                &checked.inputs.source_reuse,
                cancel,
            )
            .map_err(|_| EmbeddingError::Cancelled)?;
            observe::count("project.shared_packages", detached.len());
            for (owner, supplier) in detached {
                batch
                    .shared
                    .get_mut(pending[&owner])
                    .expect("planned supplier")
                    .checked = Some(supplier);
            }
        }
        Ok(checked)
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
    pub bytes: Vec<u8>,
    /// Publish each collected supplier once. Keep earlier histories for
    /// owners served entirely from the current acquisition.
    pub suppliers: BTreeMap<PackageId, Vec<u8>>,
    pub bodies: BodyStats,
    /// Bound and retained unoptimized concrete MIR instances.
    pub mir: DerivedStats,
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
        let request = inputs.into();
        let bodies = queries
            .map(|query| query.start(session, request.inputs, cancel))
            .transpose()?;
        let driver = Driver {
            bodies: bodies.as_ref(),
            ..self
        };
        let checked = request.check(driver, session, cancel)?;
        let fingerprint = checked
            .package_fingerprint()
            .ok_or_else(|| source_error("missing package fingerprint"))?
            .to_owned();
        let artifact = driver.export_package(checked, &options)?;
        let generation = if let Some(bodies) = bodies {
            let frames = bodies
                .encode(cancel)
                .map_err(|_| EmbeddingError::Cancelled)?;
            Some(Generation {
                bytes: frames.root,
                suppliers: frames.suppliers,
                bodies: bodies.stats(),
                mir: bodies.derived().stats(),
            })
        } else {
            None
        };
        Ok(PackageProduct {
            artifact,
            fingerprint,
            generation,
        })
    }

    fn export_package(
        self,
        checked: CheckedModule,
        options: &ArtifactOptions,
    ) -> CompileResult<CompactArtifact> {
        let lowered = self.lower(&checked, &options.lowering)?;
        if options.retain_source {
            // Exact document attachment still borrows the admitted inputs.
            return lowered.into_artifact(true);
        }
        let mir = lowered.mir;
        drop(lowered.compilation);
        drop(checked);
        let verified = emit(mir, &options.lowering, self)?;
        artifact(verified, None, &options.lowering.cancel)
    }
}

#[cfg(test)]
mod tests;
