//! A unit consists of two files. Metadata binds the exact implementation
//! body and its own selection. The implementation names that metadata key.
//! Neither an implementation record nor a display origin is a filesystem path.
use super::{Digest, Header, LibraryUnit, check, syntax};
use crate::{CompileResult, engine::source::inputs::source_error, error::EmbeddingError};
use blake3::Hasher;
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity, observe};
use kagari_compiler::source::{COMPILER_FINGERPRINT, unit::Projection};
use kagari_exec::{canonical, record_io::Comparison};
use kagari_sema::db::{SemanticDb, SourceReuse};
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use postcard::{take_from_bytes, to_allocvec, to_io};
use serde::{Serialize, de::DeserializeOwned};
use std::{borrow::Cow, sync::Arc};

const META: &[u8] = b"KMET\x01";
const IMPL: &[u8] = b"KIMP\x01";
const PREFIX: usize = 5 + 32;
const SYMBOLS: usize = PREFIX + 8;

impl Header {
    pub(super) fn interface(&self, own: Digest) -> CompileResult<Digest> {
        // An ordinary helper body changes the exact pair key, but should
        // not propagate through a consumer's declaration dependencies.
        let mut hash = Hasher::new_derive_key("kagari selected library interface v1");
        canonical::write(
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
            canonical::write(&mut hash, &(alias, &edge.owner, edge.interface)).map_err(invalid)?;
        }
        Ok(*hash.finalize().as_bytes())
    }
}

impl LibraryUnit {
    pub(super) fn encode(
        header: Header,
        source: &SourceSnapshot,
        reuse: &SourceReuse,
        projection: Projection,
        cancel: &CancellationToken,
    ) -> CompileResult<Self> {
        let _stage = observe::span("pairs.encode");
        let mut implementation = IMPL.to_vec();
        implementation.extend_from_slice(&[0; 32]);
        implementation.try_reserve(8).map_err(invalid)?;
        implementation.extend_from_slice(&(projection.implementation.len() as u64).to_le_bytes());
        implementation
            .try_reserve(projection.implementation.len())
            .map_err(invalid)?;
        implementation.extend_from_slice(&projection.implementation);
        let syntax = implementation.len();
        let mut files = source.files().collect::<Vec<_>>();
        files.sort_unstable_by(|a, b| a.module_identity().cmp(b.module_identity()));
        for file in files {
            check(cancel)?;
            let identity = to_allocvec(file.module_identity()).map_err(invalid)?;
            frame(&mut implementation, &identity)?;
            let length_field = implementation.len();
            implementation.try_reserve(4).map_err(invalid)?;
            implementation.extend_from_slice(&[0; 4]);
            let parsed = reuse
                .physical_parse(file.id())
                .ok_or_else(|| invalid("missing producer parse"))?;
            syntax::encode(parsed, &mut implementation, cancel)?;
            observe::count("pairs.encoded_files", 1);
            let length = (implementation.len() - length_field - 4) as u32;
            implementation[length_field..length_field + 4].copy_from_slice(&length.to_le_bytes());
        }
        let mut metadata = META.to_vec();
        let encoded = to_allocvec(&header).map_err(invalid)?;
        frame(&mut metadata, &encoded)?;
        metadata.extend_from_slice(&digest(&implementation[PREFIX..], cancel)?);
        let interface = header.interface(projection.interface)?;
        metadata.extend_from_slice(&interface);
        let declarations = metadata.len();
        metadata
            .try_reserve(projection.metadata.len())
            .map_err(invalid)?;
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
            syntax,
            checked: None,
            interface,
        })
    }

    /// Acquire a matching pair from memory. Rejects invalid framing, compiler
    /// identity, noncanonical selections or cancellation. Tree
    /// validation and checked projection run when compiling with the unit.
    pub fn from_bytes<'a>(
        metadata: impl Into<Cow<'a, [u8]>>,
        implementation: impl Into<Cow<'a, [u8]>>,
        cancel: &CancellationToken,
    ) -> CompileResult<Self> {
        let _stage = observe::span("pairs.decode");
        check(cancel)?;
        let metadata = metadata.into();
        let implementation = implementation.into();
        let mut input = metadata
            .strip_prefix(META)
            .ok_or_else(|| invalid("expected compiler metadata"))?;
        let raw = read_frame(&mut input)?;
        let header: Header = record(raw)?;
        if header.compiler != COMPILER_FINGERPRINT {
            return Err(invalid("incompatible compiler"));
        }
        let owner = header.selection.root()?.package().clone();
        let (body_hash, rest) = input
            .split_first_chunk::<32>()
            .ok_or_else(|| invalid("missing implementation digest"))?;
        let (interface, bytes) = rest
            .split_first_chunk::<32>()
            .ok_or_else(|| invalid("missing interface digest"))?;
        if bytes.is_empty() {
            return Err(invalid("invalid declaration length"));
        }
        let key = digest(&metadata, cancel)?;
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
        let (size, payload) = body
            .split_first_chunk::<8>()
            .ok_or_else(|| invalid("missing implementation length"))?;
        let length = usize::try_from(u64::from_le_bytes(*size)).map_err(invalid)?;
        if length == 0 || length >= payload.len() {
            return Err(invalid("invalid implementation length"));
        }
        let syntax = SYMBOLS + length;
        let declarations = metadata.len() - bytes.len();
        let interface = *interface;
        Ok(Self {
            owner,
            key,
            header,
            metadata: keep_bytes(metadata, cancel)?,
            implementation: keep_bytes(implementation, cancel)?,
            declarations,
            syntax,
            checked: None,
            interface,
        })
    }

    pub(super) fn symbols(&self) -> &[u8] {
        &self.implementation[SYMBOLS..self.syntax]
    }

    pub(super) fn documents(
        &self,
        documents: &mut Vec<Arc<SourceFile>>,
        db: &mut SemanticDb,
        cancel: &CancellationToken,
    ) -> CompileResult<()> {
        let _stage = observe::span("pairs.reconstruct");
        let mut input = &self.implementation[self.syntax..];
        let mut previous = None;
        let mut ordinal = 0;
        let root = ModuleIdentity::root(self.package().clone());
        while !input.is_empty() {
            check(cancel)?;
            let raw = read_frame(&mut input)?;
            let owner: ModuleIdentity = record(raw)?;
            if owner.package() != self.package()
                || (ordinal == 0 && owner != root)
                || previous.as_ref().is_some_and(|prev| prev >= &owner)
            {
                return Err(invalid("invalid, duplicate or unordered module owner"));
            }
            let tree = read_frame(&mut input)?;
            let uri = format!("unit://{}/{ordinal}.kgr", self.package());
            let file = syntax::decode(tree, uri, owner.clone(), db, cancel)?;
            documents.try_reserve(1).map_err(invalid)?;
            observe::count("pairs.files", 1);
            documents.push(file);
            previous = Some(owner);
            ordinal += 1;
        }
        if ordinal == 0 {
            return Err(invalid("missing implementation documents"));
        }
        Ok(())
    }
}

fn keep_bytes(bytes: Cow<'_, [u8]>, cancel: &CancellationToken) -> CompileResult<Vec<u8>> {
    let bytes = match bytes {
        Cow::Owned(bytes) => return Ok(bytes),
        Cow::Borrowed(bytes) => bytes,
    };
    let mut copy = Vec::new();
    copy.try_reserve_exact(bytes.len()).map_err(invalid)?;
    for chunk in bytes.chunks(64 * 1024) {
        check(cancel)?;
        copy.extend_from_slice(chunk);
    }
    Ok(copy)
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

fn record<T: DeserializeOwned + Serialize>(bytes: &[u8]) -> CompileResult<T> {
    // The slice reader checks each field against remaining bytes before copying.
    let (record, trailing) = take_from_bytes(bytes).map_err(invalid)?;
    if !trailing.is_empty() {
        return Err(invalid("trailing record bytes"));
    }
    let mut compare = Comparison::new(bytes);
    // This also rejects repeated or reordered keys that deserialize into one map.
    to_io(&record, &mut compare).map_err(invalid)?;
    if !compare.matches() {
        return Err(invalid("noncanonical record"));
    }
    Ok(record)
}

fn frame(output: &mut Vec<u8>, value: &[u8]) -> CompileResult<()> {
    let length = u32::try_from(value.len()).map_err(invalid)?.to_le_bytes();
    let additional = value
        .len()
        .checked_add(length.len())
        .ok_or_else(|| invalid("frame size overflow"))?;
    output.try_reserve(additional).map_err(invalid)?;
    output.extend_from_slice(&length);
    output.extend_from_slice(value);
    Ok(())
}

fn read_frame<'a>(bytes: &mut &'a [u8]) -> CompileResult<&'a [u8]> {
    let (length, body) = bytes
        .split_first_chunk::<4>()
        .ok_or_else(|| invalid("missing record length"))?;
    let size = u32::from_le_bytes(*length) as usize;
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
        ArtifactOptions, SourceSession,
        driver::Driver,
        standalone::{LibraryOutput, SourceMode},
        units::LibraryInputs,
    };
    use kagari_syntax::parser::{ParseOptions, parse};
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
                Path::new("tests/fixtures/sdk/units/lib.kgr"),
                SourceMode::ModuleTree,
                Some(name),
                &cancel,
            )
        };
        let policy = OverflowPolicy::from_checks(true);
        let unit = capture("rules")?.compile_library(LibraryOutput::InProcess, policy, &cancel)?;
        let owner = unit.package().clone();
        // Only the derived PartialEq reads this private field. Change its
        // dependency in the ordinary section, leaving the grammar intact.
        let field = unit
            .symbols()
            .windows(b"points".len())
            .position(|symbol| symbol == b"points")
            .expect("derived field dependency");
        let (mut metadata, mut implementation) = unit.into_parts();
        let mut forged = metadata.clone();
        forged[META.len()..META.len() + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            LibraryUnit::from_bytes(forged, implementation.as_slice(), &cancel),
            Err(EmbeddingError::Source { message })
                if message == "invalid library unit: truncated record"
        ));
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

        let mut input = &metadata[META.len()..];
        read_frame(&mut input)?;
        let start = metadata.len() - input.len();
        let reseal = |body: &mut [u8]| -> CompileResult<_> {
            let mut revised = metadata.clone();
            revised[start..start + 32].copy_from_slice(&digest(&body[PREFIX..], &cancel)?);
            body[IMPL.len()..PREFIX].copy_from_slice(&digest(&revised, &cancel)?);
            consume(&revised, body)
        };
        let mut altered = implementation.clone();
        altered[SYMBOLS + field..][..b"points".len()].copy_from_slice(b"scores");
        assert!(
            matches!(reseal(&mut altered),Err(EmbeddingError::Source {message}) if message.contains("checked declarations differ"))
        );

        // An extra well-formed file can leave the root projection untouched.
        // Reseal both members so only physical reachability rejects it.
        let mut orphan = implementation.clone();
        let child = ModuleIdentity::root(owner).child("unused").unwrap();
        frame(&mut orphan, &to_allocvec(&child).unwrap())?;
        let mut tree = Vec::new();
        let empty = parse(
            &SourceFile::new("empty.kgr", ""),
            ParseOptions::default(),
            &cancel,
        )
        .unwrap();
        syntax::encode(&empty, &mut tree, &cancel)?;
        frame(&mut orphan, &tree)?;
        let failure = reseal(&mut orphan).unwrap_err();
        assert!(
            matches!(
                &failure,
                EmbeddingError::Source { message } if message == &format!("unreachable implementation module {child}")
            ),
            "{failure:?}"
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
