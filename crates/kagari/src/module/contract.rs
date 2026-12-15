//! SDK registrations and explicit source bindings share the same portable facts.

mod decode;
mod validation;

use super::{HostContract, ProviderSpec, fingerprint, source};
use crate::{Error, Result};
use kagari_base::{cancellation::CancellationToken, identity::PackageId};
use kagari_compiler::source::COMPILER_FINGERPRINT;
use kagari_exec::declarations::{collection::CollectionDemand, executable::ExecutableModule};
use kagari_source::source_database::SourceSnapshot;
use std::{
    fmt::Display,
    io::{self, Error as IoError, Write},
};

const MAGIC: &[u8] = b"KHST\x01";
type Projection = (SourceSnapshot, Vec<ExecutableModule>, Vec<CollectionDemand>);

impl HostContract {
    /// Maximum size of one complete contract, including its framing.
    pub const MAX_BYTES: usize = 8 * 1024 * 1024;

    pub(super) fn registered(
        specs: Vec<ProviderSpec>,
        demands: &[CollectionDemand],
        cancel: &CancellationToken,
    ) -> Result<Self> {
        // Script-owned DTO authorizations remain local to the installed engine.
        let registered = demands
            .iter()
            .filter(|demand| {
                specs
                    .binary_search_by(|spec| spec.executable.identity.cmp(demand.owner.module()))
                    .is_ok()
            })
            .cloned()
            .collect::<Vec<_>>();
        let fingerprint = fingerprint::registered(&specs, &registered, cancel)?;
        Ok(Self {
            specs: specs.into(),
            demands: registered.into(),
            fingerprint,
        })
    }

    /// Digest of the canonical declarations, independent of callbacks and aliases.
    /// A digest match alone grants no execution authority.
    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    /// Distinct top-level package identities, in canonical order.
    pub fn packages(&self) -> impl Iterator<Item = &PackageId> {
        self.specs
            .chunk_by(|left, right| {
                left.executable.identity.package() == right.executable.identity.package()
            })
            .map(|group| group[0].executable.identity.package())
    }

    /// Export the complete registration for another source session. Returns an
    /// error on cancellation or if the declarations exceed the portable limits.
    pub fn to_bytes(&self, cancel: &CancellationToken) -> Result<Vec<u8>> {
        cancel.check()?;
        let mut output = Output(Vec::new());
        output.write_all(MAGIC)?;
        output.write_all(COMPILER_FINGERPRINT.as_bytes())?;
        output.write_all(&self.fingerprint)?;
        fingerprint::write_registered(&mut output, &self.specs, &self.demands, cancel)?;
        // Check the actual dictionaries and their combined expansion cost
        // with the reader's limits before handing off a portable product.
        Self::from_bytes(&output.0, cancel)?;
        Ok(output.0)
    }

    /// Decode a complete, bounded contract from the same compiler. Rejects
    /// malformed, inconsistent or noncanonical declarations and cancellation.
    /// The receiving session still checks provider availability and admission.
    pub fn from_bytes(bytes: &[u8], cancel: &CancellationToken) -> Result<Self> {
        decode::read(bytes, cancel)
    }

    pub(crate) fn project(&self, cancel: &CancellationToken) -> Result<Projection> {
        cancel.check()?;
        let demands = self
            .demands
            .iter()
            .map(|demand| ((demand.owner.clone(), demand.field.clone()), demand.clone()))
            .collect();
        let snapshot = source::render(&self.specs, &demands, cancel)?;
        let mut evidence = Vec::with_capacity(self.specs.len());
        for spec in self.specs.iter() {
            cancel.check()?;
            evidence.push(spec.executable.clone());
        }
        Ok((snapshot, evidence, self.demands.to_vec()))
    }
}

fn invalid(message: impl Display) -> Error {
    Error::Configuration(format!("invalid Host contract: {message}"))
}

struct Output(Vec<u8>);

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > HostContract::MAX_BYTES - self.0.len() {
            return Err(IoError::other("Host contract byte limit exceeded"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;
    #[cfg(feature = "derive")]
    use crate::SharedType;
    use blake3::Hasher;
    #[cfg(feature = "derive")]
    use std::sync::Arc;

    const HEADER: usize = MAGIC.len() + COMPILER_FINGERPRINT.len();

    fn seal(bytes: &mut [u8]) {
        let mut hash = Hasher::new_derive_key(fingerprint::CONTRACT_DOMAIN);
        hash.update(&bytes[HEADER + 32..]);
        bytes[HEADER..HEADER + 32].copy_from_slice(hash.finalize().as_bytes());
    }

    #[test]
    fn framing_and_record_limits_are_independent_of_the_digest() -> Result<()> {
        let cancel = CancellationToken::default();
        let engine = Engine::builder()
            .module("game", |m| m.func("score", || 42i32))?
            .build()?;
        let contract = engine.host_contract().unwrap();
        let mut bytes = contract.to_bytes(&cancel)?;
        let reject = |bytes: &[u8], reason: &str| {
            let error = HostContract::from_bytes(bytes, &cancel).unwrap_err();
            assert!(
                matches!(&error, Error::Configuration(message) if message.contains(reason)),
                "{error}"
            );
        };
        bytes.push(0);
        reject(&bytes, "fingerprint mismatch");
        seal(&mut bytes);
        reject(&bytes, "trailing bytes");
        bytes[HEADER + 32..HEADER + 40].copy_from_slice(&u64::MAX.to_le_bytes());
        seal(&mut bytes);
        reject(&bytes, "record count limit");
        cancel.cancel();
        assert!(matches!(
            HostContract::from_bytes(&bytes, &cancel),
            Err(Error::Cancelled)
        ));
        assert!(matches!(contract.to_bytes(&cancel), Err(Error::Cancelled)));
        Ok(())
    }

    #[cfg(feature = "derive")]
    #[test]
    fn snapshot_projections_are_checked_before_rendering() -> Result<()> {
        #[derive(SharedType)]
        struct Rules {
            values: Vec<i32>,
        }

        let cancel = CancellationToken::default();
        let engine = Engine::builder()
            .module("game", |m| m.shared_type::<Rules>())?
            .build()?;
        let mut bytes = engine.host_contract().unwrap().to_bytes(&cancel)?;
        let mut contract = HostContract::from_bytes(&bytes, &cancel)?;
        assert!(!contract.specs[0].index_impls.is_empty());
        let specs = Arc::get_mut(&mut contract.specs).unwrap();
        specs[0]
            .snapshots
            .get_mut("Rules")
            .unwrap()
            .insert("values".into(), usize::MAX);
        bytes.truncate(HEADER + 32);
        fingerprint::write_registered(&mut bytes, specs, &contract.demands, &cancel)?;
        seal(&mut bytes);
        assert!(
            matches!(HostContract::from_bytes(&bytes, &cancel), Err(Error::Configuration(message))
            if message.contains("missing snapshot getter"))
        );
        Ok(())
    }
}
