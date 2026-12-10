//! Canonical fingerprints for shared schemas, individual fields, and value types.
use crate::{
    declarations::{TypeDeclaration, TypeDef, wire::declarations::TypeDeclarationRecord},
    type_wire::{WireType, identity::wire_error},
};
use bincode::{DefaultOptions, Options};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
        wire::PortableDefinitionTable,
    },
};
use kagari_types::ty::Ty;
use serde::Serialize;
use std::{
    collections::BTreeSet,
    io::{self, Write},
};

/// Fingerprint a schema with its declaring identity and canonical reference table.
/// Runtime slots, Rust layout and pointer identities never participate. Returns
/// identity, bounded shape, cancellation or encoding errors.
pub fn schema(
    owner: &DefinitionId,
    definition: &TypeDef,
    cancel: &CancellationToken,
) -> Result<u64, DefinitionReferenceError> {
    let declaration = TypeDeclaration {
        declaration: owner.clone(),
        definition: definition.clone(),
    };
    let mut references = BTreeSet::new();
    declaration.visit_definition_ids(
        &mut |id| {
            references.insert(id.clone());
            Ok(())
        },
        cancel,
    )?;
    let encoding = PortableDefinitionTable::encode(&references).map_err(wire_error)?;
    let record = TypeDeclarationRecord::encode(&declaration, &encoding, cancel)?;
    canonical(&(record, encoding.table))
}

/// Fingerprint one checked field after its owner has applied generic arguments.
/// The owner and remaining schema facts retain the field's nominal provenance.
/// Returns the schema errors above or an invalid field slot.
pub fn field(
    owner: &DefinitionId,
    definition: &TypeDef,
    slot: usize,
    ty: &Ty,
    cancel: &CancellationToken,
) -> Result<u64, DefinitionReferenceError> {
    let mut selected = definition
        .fields
        .get(slot)
        .cloned()
        .ok_or(DefinitionReferenceError::InvalidContract)?;
    selected.ty = ty.clone();
    let mut declaration = definition.clone();
    declaration.fields = vec![selected];
    schema(owner, &declaration, cancel)
}

/// Fingerprint a semantic value type without substituting a storage-specific DSL.
/// All references use the same canonical encoding as declaration schemas.
pub fn value(ty: &Ty, cancel: &CancellationToken) -> Result<u64, DefinitionReferenceError> {
    let mut references = BTreeSet::new();
    ty.visit_definition_ids(
        &mut |id| {
            references.insert(id.clone());
            Ok(())
        },
        cancel,
    )?;
    let encoding = PortableDefinitionTable::encode(&references).map_err(wire_error)?;
    let record = WireType::encode(ty, &encoding, cancel)?;
    canonical(&(record, encoding.table))
}

fn canonical(value: &impl Serialize) -> Result<u64, DefinitionReferenceError> {
    let mut sink = Fingerprint(0xcbf29ce484222325);
    sink.write_all(b"kagari-canonical-v2")
        .map_err(|_| DefinitionReferenceError::InvalidContract)?;
    DefaultOptions::new()
        .with_fixint_encoding()
        .with_little_endian()
        .serialize_into(&mut sink, value)
        .map_err(|_| DefinitionReferenceError::InvalidContract)?;
    Ok(sink.0)
}

struct Fingerprint(u64);

impl Write for Fingerprint {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        for byte in bytes {
            self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x100000001b3);
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
