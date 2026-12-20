//! Native registrar inputs for trusted Core and Std selector maps.
//!
//! The offline sealer and the installer share this private build product.
//! Compact graph readers have no entry point for registering these records.

use super::ExecutableModule;
use crate::{
    declarations::{
        TypeDefKind,
        callable::CallableImplementation,
        verify::{type_definition_valid, validate_native_declarations},
        wire::{declarations::TypeDeclarationRecord, native::NativeDeclarationRecord},
    },
    record_io::Buffer,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, references::DefinitionReferences, wire::PortableDefinitionTable},
};
use postcard::{take_from_bytes, to_io};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt::Write as _};

const LIMIT: usize = 8 << 20;
const INVALID: &str = "invalid bundled Native registrar map";

#[derive(Serialize, Deserialize)]
struct Owner {
    identity: ModuleIdentity,
    #[serde(
        deserialize_with = "crate::decode_limits::table",
        serialize_with = "crate::decode_limits::write_table"
    )]
    functions: Vec<NativeDeclarationRecord>,
    #[serde(
        deserialize_with = "crate::decode_limits::table",
        serialize_with = "crate::decode_limits::write_table"
    )]
    storage: Vec<TypeDeclarationRecord>,
}

#[derive(Serialize, Deserialize)]
struct Registrar {
    ids: PortableDefinitionTable,
    #[serde(
        deserialize_with = "crate::decode_limits::table",
        serialize_with = "crate::decode_limits::write_table"
    )]
    owners: Vec<Owner>,
}

/// Write one trusted registrar line after the selected image identity.
/// Only the offline build supplies open Native registrations.
pub fn write(
    map: &mut String,
    modules: &[ExecutableModule],
    cancel: &CancellationToken,
) -> Result<(), &'static str> {
    let mut keys = BTreeSet::new();
    for module in modules {
        if !module.host_schemas.is_empty() || !module.host_fields.is_empty() {
            return Err(INVALID);
        }
        module
            .visit_definition_ids(
                &mut |id| {
                    keys.insert(id.clone());
                    Ok(())
                },
                cancel,
            )
            .map_err(|_| INVALID)?;
    }
    let ids = PortableDefinitionTable::encode(&keys).map_err(|_| INVALID)?;
    let mut owners = Vec::new();
    for m in modules {
        cancel.check().map_err(|_| INVALID)?;
        owners.push(Owner {
            identity: m.identity.clone(),
            functions: m
                .native_declarations
                .iter()
                .map(|decl| NativeDeclarationRecord::encode(decl, &ids, cancel))
                .collect::<Result<_, _>>()
                .map_err(|_| INVALID)?,
            storage: m
                .native_storage
                .iter()
                .map(|ty| TypeDeclarationRecord::encode(ty, &ids, cancel))
                .collect::<Result<_, _>>()
                .map_err(|_| INVALID)?,
        });
    }
    let mut bytes = Vec::new();
    to_io(
        &Registrar {
            ids: ids.table,
            owners,
        },
        Buffer::new(&mut bytes, LIMIT),
    )
    .map_err(|_| INVALID)?;
    map.push_str("registrar\t");
    for byte in bytes {
        write!(map, "{byte:02x}").unwrap();
    }
    map.push('\n');
    Ok(())
}

/// Select only records belonging to this installed cohort. No user image,
/// source attachment or field of a script module is consulted for the schema.
pub fn read<'a>(
    map: &str,
    fingerprint: u64,
    owners: impl IntoIterator<Item = &'a ModuleIdentity>,
    cancel: &CancellationToken,
) -> Result<Vec<ExecutableModule>, &'static str> {
    let mut lines = map.lines().filter(|s| !s.starts_with('#'));
    if lines
        .next()
        .and_then(|s| s.strip_prefix("image\t"))
        .and_then(|s| u64::from_str_radix(s, 16).ok())
        != Some(fingerprint)
    {
        return Err("binding map was generated for a different image");
    }
    let data = lines
        .next()
        .and_then(|s| s.strip_prefix("registrar\t"))
        .ok_or(INVALID)?;
    if !data.len().is_multiple_of(2) || data.len() > LIMIT * 2 || !data.is_ascii() {
        return Err(INVALID);
    }
    let bytes = (0..data.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&data[i..i + 2], 16).map_err(|_| INVALID))
        .collect::<Result<Vec<_>, _>>()?;
    let (input, trailing) = take_from_bytes::<Registrar>(&bytes).map_err(|_| INVALID)?;
    if !trailing.is_empty() {
        return Err(INVALID);
    }
    let ids = input.ids.decode(cancel).map_err(|_| INVALID)?;
    let mut allowed = owners.into_iter().collect::<BTreeSet<_>>();
    let mut result = Vec::new();
    for owner in input.owners {
        cancel.check().map_err(|_| INVALID)?;
        let identity = owner.identity;
        if !allowed.remove(&identity) {
            return Err("unselected or duplicate Native registrar owner");
        }
        let native_declarations = owner
            .functions
            .into_iter()
            .map(|record| record.decode(&ids, cancel))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| INVALID)?;
        validate_native_declarations(&native_declarations, &identity, cancel)
            .map_err(|_| INVALID)?;
        if native_declarations.iter().any(|n|!matches!(&n.function.implementation,CallableImplementation::Native(id) if *id==n.declaration)){return Err(INVALID);}
        let mut native_storage = Vec::new();
        let mut seen = BTreeSet::new();
        for record in owner.storage {
            let ty = record.decode(&ids, cancel).map_err(|_| INVALID)?;
            if ty.declaration.module() != &identity
                || !seen.insert(ty.declaration.clone())
                || !matches!(ty.definition.kind, TypeDefKind::NativeStorage(_))
                || !type_definition_valid(&ty.definition, &ty.declaration, cancel)
            {
                return Err(INVALID);
            }
            native_storage.push(ty);
        }
        result.push(ExecutableModule {
            identity,
            native_declarations,
            native_storage,
            host_schemas: Vec::new(),
            host_fields: Vec::new(),
        });
    }
    Ok(result)
}
