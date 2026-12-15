//! A unit consists of two files. Metadata binds the exact implementation
//! body and its own selection. The implementation names that metadata key.
//! Neither an implementation record nor a display origin is a filesystem path.
use super::{Digest, Header, LibraryUnit, check, syntax};
use crate::{CompileResult, engine::source::inputs::source_error, error::EmbeddingError};
use bincode::{DefaultOptions, Options, serialize, serialize_into};
use blake3::Hasher;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_compiler::source::{
    COMPILER_FINGERPRINT,
    unit::{MAX_METADATA_BYTES, Projection},
};
use kagari_package::modules::ModuleLimits;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use serde::de::DeserializeOwned;
use std::sync::Arc;

const META: &[u8] = b"KMET\x01";
const IMPL: &[u8] = b"KIMP\x01";
const MAX_HEADER: usize = 1024 * 1024;
const PREFIX: usize = 5 + 32;

impl Header {
    pub(super) fn interface(&self, own: Digest) -> CompileResult<Digest> {
        // An ordinary helper body changes the exact pair key, but should
        // not propagate through a consumer's declaration dependencies.
        let mut hash = Hasher::new_derive_key("kagari selected library interface v1");
        serialize_into(
            &mut hash,
            &(
                &self.compiler,
                &self.selection,
                &self.environment,
                self.checked_overflow,
                self.platform,
                &self.contracts,
                &self.hosts,
                self.dependencies.len(),
                own,
            ),
        )
        .map_err(invalid)?;
        for (alias, edge) in &self.dependencies {
            serialize_into(&mut hash, &(alias, &edge.owner, edge.interface)).map_err(invalid)?;
        }
        Ok(*hash.finalize().as_bytes())
    }
}

impl LibraryUnit {
    /// Maximum byte length of one complete metadata file.
    pub const MAX_METADATA_BYTES: usize = MAX_METADATA_BYTES + MAX_HEADER + 128;

    /// Maximum byte length of the matching implementation file.
    pub const MAX_IMPLEMENTATION_BYTES: usize = 64 * 1024 * 1024;

    pub(super) fn encode(
        header: Header,
        source: &SourceSnapshot,
        projection: Projection,
        cancel: &CancellationToken,
    ) -> CompileResult<Self> {
        let mut implementation = IMPL.to_vec();
        implementation.extend_from_slice(&[0; 32]);
        let mut files = source.files().collect::<Vec<_>>();
        files.sort_unstable_by(|a, b| a.module_identity().cmp(b.module_identity()));
        let limits = ModuleLimits::default();
        if files.len() > limits.max_modules {
            return Err(invalid("document limit exceeded"));
        }
        let mut remaining = limits.max_total_bytes;
        for (ordinal, file) in files.into_iter().enumerate() {
            check(cancel)?;
            let identity = serialize(file.module_identity()).map_err(invalid)?;
            frame(
                &mut implementation,
                &identity,
                Self::MAX_IMPLEMENTATION_BYTES,
            )?;
            let (tree, length) = syntax::encode(file, cancel)?;
            document(
                file.module_identity().package(),
                ordinal,
                length,
                &mut remaining,
            )?;
            frame(&mut implementation, &tree, Self::MAX_IMPLEMENTATION_BYTES)?;
        }
        let mut metadata = META.to_vec();
        let encoded = serialize(&header).map_err(invalid)?;
        frame(&mut metadata, &encoded, MAX_HEADER + 9)?;
        metadata.extend_from_slice(&digest(&implementation[PREFIX..], cancel)?);
        let interface = header.interface(projection.interface)?;
        metadata.extend_from_slice(&interface);
        let declarations = metadata.len();
        metadata.extend_from_slice(&projection.metadata);
        let key = digest(&metadata, cancel)?;
        implementation[IMPL.len()..PREFIX].copy_from_slice(&key);
        let owner = header.selection.root()?.package().clone();
        Ok(Self {
            owner,
            key,
            header,
            metadata,
            implementation,
            declarations,
            interface,
        })
    }

    /// Acquire a matching pair from memory. Rejects invalid framing, compiler
    /// identity, noncanonical selections, size limits or cancellation. Tree
    /// validation and checked projection run when compiling with the unit.
    pub fn from_bytes(
        metadata: &[u8],
        implementation: &[u8],
        cancel: &CancellationToken,
    ) -> CompileResult<Self> {
        check(cancel)?;
        if metadata.len() > Self::MAX_METADATA_BYTES
            || implementation.len() > Self::MAX_IMPLEMENTATION_BYTES
        {
            return Err(invalid("file size limit exceeded"));
        }
        let mut input = metadata
            .strip_prefix(META)
            .ok_or_else(|| invalid("expected compiler metadata"))?;
        let raw = read_frame(&mut input, MAX_HEADER)?;
        let header: Header = record(raw)?;
        if header.compiler != COMPILER_FINGERPRINT || serialize(&header).map_err(invalid)? != raw {
            return Err(invalid("incompatible compiler or noncanonical inventory"));
        }
        let owner = header.selection.root()?.package().clone();
        let (body_hash, rest) = input
            .split_first_chunk::<32>()
            .ok_or_else(|| invalid("missing implementation digest"))?;
        let (interface, bytes) = rest
            .split_first_chunk::<32>()
            .ok_or_else(|| invalid("missing interface digest"))?;
        if bytes.is_empty() || bytes.len() > MAX_METADATA_BYTES {
            return Err(invalid("invalid declaration length"));
        }
        let key = digest(metadata, cancel)?;
        let (expected, body) = implementation
            .strip_prefix(IMPL)
            .and_then(|s| s.split_first_chunk::<32>())
            .ok_or_else(|| invalid("expected compiler implementation records"))?;
        if expected != &key || &digest(body, cancel)? != body_hash {
            return Err(invalid(format!(
                "mismatched pair for {}",
                header.selection.name
            )));
        }
        Ok(Self {
            owner,
            key,
            header,
            metadata: metadata.to_vec(),
            implementation: implementation.to_vec(),
            declarations: metadata.len() - bytes.len(),
            interface: *interface,
        })
    }

    pub(super) fn documents(
        &self,
        documents: &mut Vec<Arc<SourceFile>>,
        remaining: &mut usize,
        max_files: usize,
        cancel: &CancellationToken,
    ) -> CompileResult<()> {
        let mut input = &self.implementation[PREFIX..];
        let mut previous = None;
        let mut ordinal = 0;
        let root = ModuleIdentity::root(self.package().clone());
        while !input.is_empty() {
            check(cancel)?;
            if documents.len() >= max_files {
                return Err(invalid("document limit exceeded"));
            }
            let raw = read_frame(&mut input, MAX_HEADER)?;
            let owner: ModuleIdentity = record(raw)?;
            if owner.package() != self.package()
                || serialize(&owner).map_err(invalid)? != raw
                || (ordinal == 0 && owner != root)
                || previous.as_ref().is_some_and(|prev| prev >= &owner)
            {
                return Err(invalid("invalid, duplicate or unordered module owner"));
            }
            let tree = read_frame(&mut input, Self::MAX_IMPLEMENTATION_BYTES)?;
            let text = syntax::decode(tree, cancel)?;
            let uri = document(self.package(), ordinal, text.len(), remaining)?;
            let file = SourceFile::new_in_module(uri, text, owner.clone()).map_err(invalid)?;
            documents.push(Arc::new(file));
            previous = Some(owner);
            ordinal += 1;
        }
        if ordinal == 0 {
            return Err(invalid("missing implementation documents"));
        }
        Ok(())
    }
}

fn document(
    owner: &PackageId,
    ordinal: usize,
    length: usize,
    remaining: &mut usize,
) -> CompileResult<String> {
    let uri = format!("unit://{}/{ordinal}.kgr", owner.as_str());
    *remaining = remaining
        .checked_sub(length + uri.len())
        .ok_or_else(|| invalid("expanded document limit exceeded"))?;
    Ok(uri)
}

fn invalid(error: impl ToString) -> EmbeddingError {
    source_error(format!("invalid library unit: {}", error.to_string()))
}

fn digest(bytes: &[u8], cancel: &CancellationToken) -> CompileResult<Digest> {
    let mut hash = Hasher::new_derive_key("kagari library unit v1");
    for chunk in bytes.chunks(64 * 1024) {
        check(cancel)?;
        hash.update(chunk);
    }
    Ok(*hash.finalize().as_bytes())
}

fn record<T: DeserializeOwned>(bytes: &[u8]) -> CompileResult<T> {
    DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(bytes.len() as u64)
        .reject_trailing_bytes()
        .deserialize(bytes)
        .map_err(invalid)
}

fn frame(output: &mut Vec<u8>, value: &[u8], limit: usize) -> CompileResult<()> {
    if output.len() + 4 + value.len() > limit {
        return Err(invalid("record size limit exceeded"));
    }
    output.extend_from_slice(&(value.len() as u32).to_le_bytes());
    output.extend_from_slice(value);
    Ok(())
}

fn read_frame<'a>(bytes: &mut &'a [u8], limit: usize) -> CompileResult<&'a [u8]> {
    let (length, body) = bytes
        .split_first_chunk::<4>()
        .ok_or_else(|| invalid("missing record length"))?;
    let size = u32::from_le_bytes(*length) as usize;
    if size > limit {
        return Err(invalid("record size limit exceeded"));
    }
    let (value, tail) = body
        .split_at_checked(size)
        .ok_or_else(|| invalid("truncated record"))?;
    *bytes = tail;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::source::{
        ArtifactOptions, SourceSession, driver::Driver, standalone::SourceMode,
        units::LibraryInputs,
    };
    use kagari_types::arithmetic::OverflowPolicy;
    use std::path::Path;

    #[test]
    fn checked_multifile_pair_pins_policy_and_rechecks_resealed_declarations() -> CompileResult<()>
    {
        let cancel = CancellationToken::default();
        let session = SourceSession::core(Some(env!("CARGO_MANIFEST_DIR")), &cancel)?;
        let capture = |name| {
            Driver::default().capture_standalone(
                &session,
                Path::new("tests/fixtures/sdk/v1/src/lib.kgr"),
                SourceMode::ModuleTree,
                Some(name),
                &cancel,
            )
        };
        let policy = OverflowPolicy::from_checks(true);
        let unit = capture("rules")?.compile_library(policy, &cancel)?;
        let (mut metadata, mut implementation) = unit.into_parts();
        let consume = |metadata: &[u8], implementation: &[u8]| {
            let unit = LibraryUnit::from_bytes(metadata, implementation, &cancel)?;
            let mut inputs = LibraryInputs::default();
            inputs.insert(Some("rules"), unit)?;
            capture("game")?
                .with_libraries(inputs, policy, &cancel)?
                .compile(&cancel)
        };
        let verified = consume(&metadata, &implementation)?;
        let incompatible = ArtifactOptions::default().with_overflow_checks(false);
        assert!(
            matches!(verified.checked.lower(&incompatible.lowering), Err(EmbeddingError::Source {message}) if message.contains("overflow policy"))
        );

        // Mutate the checked projection and repair the public pair digest.
        // Matching file identities cannot certify the semantic inventory.
        *metadata.last_mut().unwrap() ^= 1;
        implementation[IMPL.len()..PREFIX].copy_from_slice(&digest(&metadata, &cancel)?);
        assert!(
            matches!(consume(&metadata,&implementation),Err(EmbeddingError::Source {message}) if message.contains("checked declarations differ"))
        );
        Ok(())
    }
}
