//! The full delivery belongs to one physical capture. Query history spans
//! edits to the same package under a compatible toolchain and installation.

use crate::{
    Result,
    engine::{
        packages::PackageBuildInput,
        source::{ArtifactOptions, SourceSession},
    },
};
use blake3::Hasher;
use kagari_bytecode::artifact::AdmissionMode;
use kagari_types::arithmetic::OverflowPolicy;

#[derive(Clone, Copy, Debug)]
pub(super) struct Identity {
    pub(super) toolchain: [u8; 32],
    pub(super) scope: [u8; 32],
    pub(super) exact: [u8; 32],
}

impl Identity {
    pub(super) fn capture(
        session: &SourceSession,
        input: &PackageBuildInput,
        options: &ArtifactOptions,
        admission: AdmissionMode,
    ) -> Result<Self> {
        let inputs = input.sources();
        let policy = options.cache_policy(admission);
        let mut scope = Hasher::new_derive_key("kagari SDK source package scope");
        scope.update(session.source_providers.fingerprint());
        scope.update(&policy);
        scope.update(inputs.root().family.package_id().as_str().as_bytes());

        // The captured fingerprint includes source bytes, aliases, provider
        // declarations and query settings. Output origins are physical.
        let mut exact = Hasher::new_derive_key("kagari SDK installed package");
        let toolchain = Self::toolchain(options.lowering.overflow);
        exact.update(&toolchain);
        exact.update(&policy);
        exact.update(input.fingerprint().as_bytes());
        inputs.hash_origins(&mut exact, &options.lowering.cancel)?;
        Ok(Self {
            toolchain,
            scope: *scope.finalize().as_bytes(),
            exact: *exact.finalize().as_bytes(),
        })
    }

    fn toolchain(overflow: OverflowPolicy) -> [u8; 32] {
        let mut hash = Hasher::new_derive_key("kagari SDK package queries");
        hash.update(env!("KAGARI_SOURCE_BUILD_CONTRACT").as_bytes());
        hash.update(&[u8::from(overflow.is_checked())]);
        *hash.finalize().as_bytes()
    }
}
