//! SDK registrations and explicit source bindings share the same portable facts.

mod decode;
mod validation;

use super::{
    HostContract, ProviderSpec,
    fingerprint::{self, Records},
    source,
};
use crate::{Error, Result};
use blake3::Hasher;
use kagari_base::{cancellation::CancellationToken, identity::PackageId};
use kagari_compiler::source::COMPILER_FINGERPRINT;
use kagari_exec::{
    declarations::{collection::CollectionDemand, executable::ExecutableModule},
    record_io::Buffer,
};
use kagari_source::source_database::SourceSnapshot;
use postcard::to_io;
use serde::Serialize;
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
        // Script-owned record authorizations remain local to the installed engine.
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
        let mut bytes = Vec::new();
        let mut output = Buffer::new(&mut bytes, Self::MAX_BYTES);
        output.write_all(MAGIC)?;
        output.write_all(COMPILER_FINGERPRINT.as_bytes())?;
        let offset = MAGIC.len() + COMPILER_FINGERPRINT.len();
        output.write_all(&[0; 32])?;
        fingerprint::write_registered(&mut output, &self.specs, &self.demands, cancel)?;
        let payload = &bytes[offset + 32..];
        // The writer owns order and framing. Check the transfer limits on
        // the actual dictionaries without projecting the declarations twice.
        decode::declarations(payload, cancel)?;
        let checksum = digest(payload, cancel)?;
        bytes[offset..offset + 32].copy_from_slice(&checksum);
        Ok(bytes)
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

fn digest(payload: &[u8], cancel: &CancellationToken) -> Result<[u8; 32]> {
    let mut hash = Hasher::new();
    for chunk in payload.chunks(64 * 1024) {
        cancel.check()?;
        hash.update(chunk);
    }
    Ok(*hash.finalize().as_bytes())
}

impl Records for Buffer<'_> {
    fn record(&mut self, value: &impl Serialize) -> io::Result<()> {
        to_io(value, self).map(|_| ()).map_err(IoError::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;
    #[cfg(feature = "derive")]
    use crate::SharedType;
    #[cfg(feature = "derive")]
    use std::sync::Arc;

    const HEADER: usize = MAGIC.len() + COMPILER_FINGERPRINT.len();

    fn seal(bytes: &mut [u8]) {
        let mut hash = Hasher::new();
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
        bytes.pop();
        let pos = HEADER + 32;
        assert_eq!(bytes[pos], 1);
        bytes.splice(pos..=pos, [0x81, 0]);
        seal(&mut bytes);
        reject(&bytes, "noncanonical declaration encoding");
        bytes.splice(pos..pos + 2, [0xff, 0xff, 0xff, 0xff, 0x0f]);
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
        let mut output = Buffer::new(&mut bytes, HostContract::MAX_BYTES);
        fingerprint::write_registered(&mut output, specs, &contract.demands, &cancel)?;
        seal(&mut bytes);
        assert!(
            matches!(HostContract::from_bytes(&bytes, &cancel), Err(Error::Configuration(message))
            if message.contains("missing snapshot getter"))
        );
        Ok(())
    }
}
