//! One complete source package build. Incremental inputs are optional local
//! compiler products. They never stand in for source acquisition or admission.

use super::Driver;
use crate::{
    CompileResult,
    engine::source::{ArtifactOptions, SourceSession, analysis_error, inputs::source_error},
    error::EmbeddingError,
};
use blake3::Hasher;
use kagari_base::{cancellation::CancellationToken, observe};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_compiler::source::COMPILER_FINGERPRINT;
use kagari_package::snapshot::ProgramInputs;
use kagari_sema::db::persistence::{BodySession, BodyStats, DerivedStats};

/// Managed local inputs from a trusted store. Never supply downloaded records,
/// caller-supplied library units or files from an untrusted target directory.
pub struct QueryInputs<'a> {
    /// Full identity of the running compiler build, target and codegen options.
    pub toolchain: [u8; 32],
    /// Up to two earlier generations of the same selected root, newest first.
    pub previous: &'a [Vec<u8>],
}

/// A new local query generation. Publish only with its successful delivery.
pub struct Generation {
    pub bytes: Vec<u8>,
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
        &self,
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
        hash.update(inputs.root().fingerprint().as_bytes());
        hash.update(session.source_providers.fingerprint());
        hash.update(environment.as_bytes());
        hash.update(COMPILER_FINGERPRINT.as_bytes());
        let owners = inputs
            .packages()
            .keys()
            .map(|selection| selection.family.package_id())
            .collect();
        BodySession::new(
            *hash.finalize().as_bytes(),
            owners,
            self.previous.iter().map(Vec::as_slice),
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
    pub fn build_package(
        self,
        session: &SourceSession,
        inputs: &ProgramInputs,
        options: ArtifactOptions,
        queries: Option<QueryInputs<'_>>,
    ) -> CompileResult<PackageProduct> {
        let _stage = observe::span("driver.build");
        let cancel = &options.lowering.cancel;
        let bodies = queries
            .map(|request| request.start(session, inputs, cancel))
            .transpose()?;
        let driver = Driver {
            bodies: bodies.as_ref(),
            ..self
        };
        let checked = driver.compile_package(session, inputs, cancel)?;
        let fingerprint = checked
            .package_fingerprint()
            .ok_or_else(|| source_error("missing package fingerprint"))?
            .to_owned();
        let artifact = driver
            .lower(&checked, &options.lowering)?
            .into_artifact(options.retain_source)?;
        let generation = if let Some(bodies) = bodies {
            Some(Generation {
                bytes: bodies
                    .encode(cancel)
                    .map_err(|_| EmbeddingError::Cancelled)?,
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
}

#[cfg(test)]
mod tests;
