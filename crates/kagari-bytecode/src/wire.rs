//! Bounded `.kbc` v2 file codec for unverified compact products.
//!
//! The header is `KBC2` followed by the little-endian `u16` ISA version. The
//! body starts with the tagged root and `u32` module/function counts, then the shared
//! portable definition table, exports, executable source manifest, and update
//! evidence, followed by module and function records in index order. Compact
//! vectors carry `u32` lengths; shared records use fixed-integer little-endian codecs.
//!
//! A module stores identity, dependencies, contract, external types, struct
//! and enum layouts, constants, statics, vtables (application and targets),
//! native imports, and Host field IDs. A function starts with its raw words,
//! then identity, signature, outgoing bank sizes, async flag, ref and scalar
//! slot types, switches (default and cases), interface calls, origins, and watch
//! locals. Slot vector lengths give local bank totals. Value and Cell slot
//! tags have the same encoding in synchronous and async bodies. Parameter
//! counts and both park masks are derived, not stored. Origin keys are word PCs,
//! including the offset extension for a `ForLoop`'s back-edge origin.
//! See [`super::program`] for the records.
//!
//! Decoding checks shape and bounds, not word grammar, instruction starts,
//! origin coverage, call-window state or executable semantics.

pub(crate) mod archive;
mod bounds;
mod compact_evidence;
mod function;
mod io;
mod module;

#[cfg(test)]
mod tests;

use self::{
    bounds::Bounds,
    io::{Input, Output},
};
use crate::program::{CompactFunction, CompactModule, CompactProgram, ModuleRef};
use bincode::{Error as BinError, ErrorKind as BinErrorKind};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
        wire::{
            DefinitionDecoding, DefinitionEncoding, MAX_PORTABLE_IDENTITY_RECORDS,
            PortableDefinitionError, PortableDefinitionTable,
        },
    },
};
use kagari_exec::{
    decode_limits::MAX_MODULES,
    exec_types::ModuleContract,
    exports::{ProgramExports, wire::ProgramExportsRecord},
    source::{manifest::SourceManifest, wire::SourceManifestRecord},
    updates::{
        UpdateEvidence,
        limits::{Budget, Limits, UpdateError},
        wire::UpdateEvidenceRecord,
    },
};
use kagari_types::arithmetic::OverflowPolicy;
use std::{
    collections::HashSet,
    io::{Error as IoError, ErrorKind},
};
use thiserror::Error;

pub const MAGIC: [u8; 4] = *b"KBC2";
pub const ISA_VERSION: u16 = 2;
pub const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;

// The checked encoding keeps a clear top bit. Only the wire root carries
// the tag. Bounds::new checks the actual index on both encode and decode.
const WRAPPING: u32 = 1 << 31;
const _: () = assert!(MAX_MODULES <= WRAPPING as usize);

#[derive(Debug, Error)]
pub enum CompactCodecError {
    #[error("not a compact KBC file")]
    BadMagic,
    #[error("unsupported compact ISA version {0}")]
    UnsupportedIsa(u16),
    #[error("compact KBC file has trailing bytes")]
    TrailingBytes,
    #[error("compact codec cancelled")]
    Cancelled,
    #[error("compact KBC limit exceeded: {0}")]
    Limit(&'static str),
    #[error("invalid compact KBC record: {0}")]
    Invalid(&'static str),
    #[error("artifact dependency: {0}")]
    Dependency(String),
    #[error("noncanonical portable definition table")]
    NoncanonicalDefinitions,
    #[error(transparent)]
    Definitions(#[from] PortableDefinitionError),
    #[error(transparent)]
    Record(DefinitionReferenceError),
    #[error(transparent)]
    Bin(BinError),
}

use self::CompactCodecError as Error;

impl From<DefinitionReferenceError> for Error {
    fn from(error: DefinitionReferenceError) -> Self {
        match error {
            DefinitionReferenceError::Cancelled => Self::Cancelled,
            DefinitionReferenceError::LimitExceeded => Self::Limit("owner records"),
            other => Self::Record(other),
        }
    }
}

impl From<BinError> for Error {
    fn from(error: BinError) -> Self {
        if matches!(&*error, BinErrorKind::Io(cause) if cause.kind() == ErrorKind::FileTooLarge) {
            return Self::Limit("file bytes");
        }
        Self::Bin(error)
    }
}

impl From<IoError> for Error {
    fn from(error: IoError) -> Self {
        BinError::from(error).into()
    }
}

/// Encode a source-free compact file, rejecting unsupported record shapes,
/// out-of-bounds metadata, exhausted limits and cancellation.
pub fn encode(program: &CompactProgram, cancel: &CancellationToken) -> Result<Vec<u8>, Error> {
    Bounds::preflight(program, cancel)?;
    encode_records(program, &encoding(program, cancel)?, cancel)
}

fn encode_records(
    program: &CompactProgram,
    encoding: &DefinitionEncoding,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, Error> {
    let mut out = Output::new(cancel);
    write_records(program, encoding, &mut out)?;
    Ok(out.bytes)
}

pub(crate) fn fingerprint(
    program: &CompactProgram,
    cancel: &CancellationToken,
) -> Result<(u64, usize), Error> {
    Bounds::preflight(program, cancel)?;
    let mut out = Output::fingerprint(cancel);
    write_records(program, &encoding(program, cancel)?, &mut out)?;
    Ok(out.digest())
}

fn write_records(
    program: &CompactProgram,
    encoding: &DefinitionEncoding,
    out: &mut Output<'_>,
) -> Result<(), Error> {
    encode_header(program, encoding, out)?;
    for value in &program.modules {
        module::encode(value, encoding, out)?;
    }
    for value in &program.functions {
        function::encode(value, encoding, out)?;
    }
    check_cancel(out.cancel)
}

fn encode_header(
    program: &CompactProgram,
    encoding: &DefinitionEncoding,
    out: &mut Output<'_>,
) -> Result<(), Error> {
    let cancel = out.cancel;
    out.bytes(&MAGIC)?;
    out.bytes(&ISA_VERSION.to_le_bytes())?;
    let flags = match program.overflow {
        OverflowPolicy::Checked => 0,
        OverflowPolicy::Wrapping => WRAPPING,
    };
    out.record(&(
        (program.root.index() as u32) | flags,
        program.modules.len() as u32,
        program.functions.len() as u32,
    ))?;
    out.definitions(&encoding.table)?;
    out.record(&ProgramExportsRecord::encode(
        &program.exports,
        encoding,
        cancel,
    )?)?;
    out.record(
        &program
            .source_manifest
            .as_ref()
            .map(|manifest| SourceManifestRecord::encode(manifest, encoding, cancel))
            .transpose()?,
    )?;
    if out.is_packed() {
        compact_evidence::encode(program, encoding, out)?;
    } else {
        let result = UpdateEvidenceRecord::write_canonical(
            &program.update_evidence,
            encoding,
            &mut evidence_budget(cancel)?,
            out,
        );
        check_cancel(cancel)?;
        result.map_err(evidence_error)?;
    }
    Ok(())
}

/// Decode an unverified product. Rejects wrong ISA, trailing bytes, noncanonical
/// definition tables, malformed or oversized records and cancellation.
pub fn decode(bytes: &[u8], cancel: &CancellationToken) -> Result<CompactProgram, Error> {
    check_cancel(cancel)?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(Error::Limit("file bytes"));
    }
    let Some(bytes) = bytes.strip_prefix(&MAGIC) else {
        return Err(Error::BadMagic);
    };
    let mut input = Input::new(bytes, cancel);
    let Header {
        overflow,
        root,
        mut bounds,
        table,
        definitions,
        exports,
        source_manifest,
        update_evidence,
        evidence_digest: _,
    } = decode_header(&mut input)?;
    let modules = bounds.modules;
    let functions = bounds.functions;
    let modules = (0..modules)
        .map(|_| module::decode(&definitions, &mut input, &mut bounds))
        .collect::<Result<_, _>>()?;
    let functions = (0..functions)
        .map(|_| {
            function::decode(
                &definitions,
                &mut input,
                &mut bounds,
                source_manifest.as_ref(),
            )
        })
        .collect::<Result<_, _>>()?;
    if !input.bytes.is_empty() {
        return Err(Error::TrailingBytes);
    }
    let program = CompactProgram {
        overflow,
        root,
        modules,
        functions,
        exports,
        source_manifest,
        update_evidence,
    };
    bounds.identities(&program, cancel)?;
    if encoding(&program, cancel)?.table != table {
        return Err(Error::NoncanonicalDefinitions);
    }
    check_cancel(cancel)?;
    Ok(program)
}

struct Header {
    overflow: OverflowPolicy,
    root: ModuleRef,
    bounds: Bounds,
    table: PortableDefinitionTable,
    definitions: DefinitionDecoding,
    exports: ProgramExports,
    source_manifest: Option<SourceManifest>,
    update_evidence: UpdateEvidence,
    evidence_digest: Option<[u8; 32]>,
}

fn decode_header(input: &mut Input<'_, '_>) -> Result<Header, Error> {
    let cancel = input.cancel;
    let version = u16::from_le_bytes(input.bytes(2)?.try_into().unwrap());
    if version != ISA_VERSION {
        return Err(Error::UnsupportedIsa(version));
    }
    let (tagged, modules, functions): (u32, u32, u32) = input.record()?;
    let overflow = OverflowPolicy::from_checks(tagged & WRAPPING == 0);
    let root = ModuleRef::new((tagged & !WRAPPING) as usize);
    let bounds = Bounds::new(root, modules as usize, functions as usize)?;
    let table = input.definitions()?;
    let definitions = table.decode()?;
    check_cancel(cancel)?;
    let exports = input
        .record::<ProgramExportsRecord>()?
        .decode(&definitions, cancel)?;
    let source_manifest = input
        .record::<Option<SourceManifestRecord>>()?
        .map(|manifest| manifest.decode(&definitions, cancel))
        .transpose()?;
    let (update_evidence, evidence_digest) = if input.is_packed() {
        let (value, digest) =
            compact_evidence::decode(input, &definitions, source_manifest.as_ref())?;
        (value, Some(digest))
    } else {
        (
            input
                .record::<UpdateEvidenceRecord>()?
                .decode(&definitions, &mut evidence_budget(cancel)?)
                .map_err(evidence_error)?,
            None,
        )
    };
    bounds.evidence(&update_evidence, cancel)?;
    Ok(Header {
        evidence_digest,
        overflow,
        root,
        bounds,
        table,
        definitions,
        exports,
        source_manifest,
        update_evidence,
    })
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), Error> {
    cancel.check().map_err(|_| Error::Cancelled)
}

fn evidence_budget(cancel: &CancellationToken) -> Result<Budget<'_>, Error> {
    Budget::new(Limits::default(), cancel).map_err(evidence_error)
}

fn evidence_error(error: UpdateError) -> Error {
    match error {
        UpdateError::Cancelled => Error::Cancelled,
        UpdateError::LimitExceeded => Error::Limit("update evidence"),
        UpdateError::Identity(error) => error.into(),
        _ => Error::Invalid("update evidence"),
    }
}

fn encoding(
    program: &CompactProgram,
    cancel: &CancellationToken,
) -> Result<DefinitionEncoding, Error> {
    definitions_for(Some(program), &program.modules, &program.functions, cancel)
}

fn definitions_for(
    graph: Option<&CompactProgram>,
    modules: &[CompactModule],
    functions: &[CompactFunction],
    cancel: &CancellationToken,
) -> Result<DefinitionEncoding, Error> {
    collect_definitions(graph, modules, functions, None, cancel)
}

// In the archive, the contract and the per-build realization each have a
// dictionary. Dense KBC2 includes both in its program-wide dictionary.
fn contract_definitions(
    contract: &ModuleContract,
    cancel: &CancellationToken,
) -> Result<DefinitionEncoding, Error> {
    collect_definitions(None, &[], &[], Some(contract), cancel)
}

fn collect_definitions(
    graph: Option<&CompactProgram>,
    modules: &[CompactModule],
    functions: &[CompactFunction],
    contract: Option<&ModuleContract>,
    cancel: &CancellationToken,
) -> Result<DefinitionEncoding, Error> {
    check_cancel(cancel)?;
    let mut references = HashSet::new();
    let mut visit = |id: &DefinitionId| {
        let mut current = Some(id);
        while let Some(id) = current {
            if !references.insert(id.clone()) {
                break;
            }
            if references.len() > MAX_PORTABLE_IDENTITY_RECORDS {
                return Err(DefinitionReferenceError::LimitExceeded);
            }
            current = id.parent();
        }
        Ok(())
    };
    if let Some(contract) = contract {
        contract.visit_definition_ids(&mut visit, cancel)?;
    }
    if let Some(program) = graph {
        program.exports.visit_definition_ids(&mut visit, cancel)?;
        if let Some(manifest) = &program.source_manifest {
            manifest.visit_definition_ids(&mut visit, cancel)?;
        }
        if modules.is_empty() && functions.is_empty() {
            compact_evidence::visit_retained(&program.update_evidence, &mut visit, cancel)?;
        } else {
            program
                .update_evidence
                .visit_definition_ids(&mut visit, cancel)?;
        }
    }
    for module in modules {
        if graph.is_some() {
            module.contract.visit_definition_ids(&mut visit, cancel)?;
        }
        module
            .external_types
            .visit_definition_ids(&mut visit, cancel)?;
        module.structures.visit_definition_ids(&mut visit, cancel)?;
        module
            .enumerations
            .visit_definition_ids(&mut visit, cancel)?;
        module.statics.visit_definition_ids(&mut visit, cancel)?;
        for table in &module.vtables {
            table.application.visit_definition_ids(&mut visit, cancel)?;
        }
        module
            .native_imports
            .visit_definition_ids(&mut visit, cancel)?;
        module
            .host_fields
            .visit_definition_ids(&mut visit, cancel)?;
    }
    for function in functions {
        function.identity.visit_definition_ids(&mut visit, cancel)?;
        function
            .signature
            .visit_definition_ids(&mut visit, cancel)?;
        function
            .interface_calls
            .visit_definition_ids(&mut visit, cancel)?;
        for slot in function.refs.iter().chain(&function.scalars) {
            slot.semantic_type()
                .visit_definition_ids(&mut visit, cancel)?;
        }
    }
    check_cancel(cancel)?;
    let result = PortableDefinitionTable::encode(&references)?;
    check_cancel(cancel)?;
    Ok(result)
}
