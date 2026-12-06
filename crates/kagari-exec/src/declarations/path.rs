//! Portable manual paths consume the original shared schema and semantic types.
use crate::declarations::{
    TypeDeclaration, TypeDef, TypeDefKind, fingerprint,
    host::{HostTypeOwnership, PathAccess},
    verify::type_definition_valid,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_types::{
    ty::{Ty, TyKind, validation::concrete_type_valid},
    visibility::Visibility,
};
use std::collections::BTreeMap;

/// The checked path capability used by an ordinary, monomorphic Native callable.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NativePathOperation {
    pub path: HostPathDeclaration,
    pub kind: NativePathOperationKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum NativePathOperationKind {
    Read,
    Set,
    Add,
}

/// An explicit manual path over shared external schemas, without Rust addresses.
///
/// For `player.stats.hp`, `root` names Player and `segments` contains the Stats
/// and hp field IDs. `schema_epoch` pins the application's object schema;
/// a write may traverse a readable object-valued `val` field without replacing it.
/// Dynamic indexes refer to once-evaluated caller arguments by their declared slots.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HostPathDeclaration {
    pub root: DefinitionId,
    pub segments: Vec<HostPathSegmentDeclaration>,
    pub access: PathAccess,
    pub schema_epoch: u64,
}

impl HostPathDeclaration {
    /// Resolve a complete path against its shared declaration closure.
    /// Returns invalid identity, access, disconnected type, incomplete external
    /// closure or bounded shape errors before any runtime adapter can run.
    pub fn contract(
        &self,
        types: &[TypeDeclaration],
    ) -> Result<HostPathContract, DefinitionReferenceError> {
        resolve(self, types)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HostPathSegmentDeclaration {
    Field(DefinitionId),
    Index(HostIndexSegmentDeclaration),
    Virtual(HostVirtualSegmentDeclaration),
}

/// Portable contract for one dynamic index step; runtime type slots are resolved
/// only when a host binds the declaration.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HostIndexSegmentDeclaration {
    pub slot: u32,
    pub collection: Ty,
    pub index: Ty,
    pub result: Ty,
    pub access: PathAccess,
}

impl HostIndexSegmentDeclaration {
    pub fn validate(&self) -> Result<(), DefinitionReferenceError> {
        if self.slot >= 4096
            || self.access == PathAccess::None
            || (matches!(self.access, PathAccess::ReadWrite)
                && read_only_collection(&self.collection))
        {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        value_valid(&self.collection)?;
        value_valid(&self.index)?;
        value_valid(&self.result)
    }
}

/// Portable contract for a host-defined virtual step.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HostVirtualSegmentDeclaration {
    pub name: String,
    pub result: Ty,
    pub access: PathAccess,
}

impl HostVirtualSegmentDeclaration {
    pub fn validate(&self) -> Result<(), DefinitionReferenceError> {
        if self.name.is_empty() || self.name.len() > 4096 || self.access == PathAccess::None {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        value_valid(&self.result)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostPathInput {
    Field {
        owner: Ty,
        /// Declaration mutability, already encoded in the member fingerprint.
        mutable: bool,
    },
    Index {
        slot: u64,
        collection: Ty,
        index: Ty,
    },
    Virtual {
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPathSegmentContract {
    pub input: HostPathInput,
    pub result: Ty,
    pub access: PathAccess,
    pub member_fingerprint: u64,
}

impl HostPathSegmentContract {
    fn allows_access(&self, requested: PathAccess, is_leaf: bool) -> bool {
        if matches!(self.input, HostPathInput::Field { mutable: false, .. }) {
            return self.access == PathAccess::ReadOnly
                && (requested == PathAccess::ReadOnly
                    || (requested == PathAccess::ReadWrite
                        && !is_leaf
                        && matches!((self.result).kind(), TyKind::Host(_))));
        }
        allows(self.access, requested)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPathContract {
    pub root_fingerprint: u64,
    pub result: Ty,
    pub schema_epoch: u64,
    pub access: PathAccess,

    pub segments: Vec<HostPathSegmentContract>,
}

impl HostPathContract {
    /// Fingerprint the resolved value-only contract using canonical identities.
    /// This is a compatibility key; it grants no execution or Rust access by itself.
    pub fn fingerprint(&self) -> Result<u64, DefinitionReferenceError> {
        if self.segments.is_empty()
            || self.access == PathAccess::None
            || self
                .segments
                .last()
                .is_none_or(|segment| segment.result != self.result)
        {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        let mut encoded = Fingerprint::new();
        encoded.number(self.root_fingerprint);
        encoded.number(fingerprint::value(&self.result, &Default::default())?);
        encoded.number(self.schema_epoch);
        encoded.access(self.access);

        encoded.number(self.segments.len() as u64);
        for (position, segment) in self.segments.iter().enumerate() {
            if !segment.allows_access(self.access, position + 1 == self.segments.len()) {
                return Err(DefinitionReferenceError::InvalidContract);
            }
            match &segment.input {
                HostPathInput::Field { owner, .. } => {
                    encoded.bytes(&[0]);
                    encoded.number(fingerprint::value(owner, &Default::default())?);
                }
                HostPathInput::Index {
                    slot,
                    collection,
                    index,
                } => {
                    if matches!(segment.access, PathAccess::ReadWrite)
                        && read_only_collection(collection)
                    {
                        return Err(DefinitionReferenceError::InvalidContract);
                    }
                    encoded.bytes(&[1]);
                    encoded.number(*slot);
                    encoded.number(fingerprint::value(collection, &Default::default())?);
                    encoded.number(fingerprint::value(index, &Default::default())?);
                }
                HostPathInput::Virtual { name } => {
                    encoded.bytes(&[2]);
                    encoded.number(name.len() as u64);
                    encoded.bytes(name.as_bytes());
                }
            }
            encoded.number(fingerprint::value(&segment.result, &Default::default())?);
            encoded.access(segment.access);
            encoded.number(segment.member_fingerprint);
        }
        Ok(encoded.0)
    }
}

fn resolve(
    declaration: &HostPathDeclaration,
    types: &[TypeDeclaration],
) -> Result<HostPathContract, DefinitionReferenceError> {
    let cancel = CancellationToken::default();
    if declaration.segments.len() > 256 {
        return Err(DefinitionReferenceError::LimitExceeded);
    }
    let mut owners = BTreeMap::new();
    for record in types {
        if owners
            .insert(&record.declaration, &record.definition)
            .is_some()
            || !type_definition_valid(&record.definition, &record.declaration, &cancel)
        {
            return Err(DefinitionReferenceError::InvalidContract);
        }
    }
    for record in types {
        for field in &record.definition.fields {
            external_targets(&field.ty, &owners)?;
        }
    }
    let root = owners
        .get(&declaration.root)
        .ok_or(DefinitionReferenceError::InvalidContract)?;
    let TypeDefKind::Host(policy) = root.kind else {
        return Err(DefinitionReferenceError::InvalidContract);
    };
    if policy.ownership != HostTypeOwnership::HostRoot
        || !allows(policy.path_access, declaration.access)
        || declaration.access == PathAccess::None
        || declaration.segments.is_empty()
    {
        return Err(DefinitionReferenceError::InvalidContract);
    }
    let mut current = Ty::host(declaration.root.clone());
    let mut segments = Vec::with_capacity(declaration.segments.len());
    let mut parameters = BTreeMap::new();
    for (position, step) in declaration.segments.iter().enumerate() {
        let segment = match step {
            HostPathSegmentDeclaration::Field(id) => {
                let TyKind::Host(owner) = current.kind() else {
                    return Err(DefinitionReferenceError::InvalidContract);
                };
                let definition = owners
                    .get(owner)
                    .ok_or(DefinitionReferenceError::InvalidContract)?;
                let (slot, field) = definition
                    .fields
                    .iter()
                    .enumerate()
                    .find(|(_, field)| {
                        id.parent() == Some(owner)
                            && id.kind() == Some(DefinitionKind::Field)
                            && id.occurrence() == Some(0)
                            && id.name() == Some(field.name.as_str())
                    })
                    .ok_or(DefinitionReferenceError::InvalidContract)?;
                let policy = field
                    .host_policy
                    .ok_or(DefinitionReferenceError::InvalidContract)?;
                if field.visibility != Visibility::Public || !policy.readable {
                    return Err(DefinitionReferenceError::InvalidContract);
                }
                HostPathSegmentContract {
                    input: HostPathInput::Field {
                        owner: current.clone(),
                        mutable: field.mutable,
                    },
                    result: field.ty.clone(),
                    access: policy.path_access,
                    member_fingerprint: fingerprint::field(
                        owner, definition, slot, &field.ty, &cancel,
                    )?,
                }
            }
            HostPathSegmentDeclaration::Index(index) => {
                index.validate()?;
                external_targets(&index.index, &owners)?;
                if parameters
                    .insert(index.slot, index.index.clone())
                    .is_some_and(|previous| previous != index.index)
                    || current != index.collection
                {
                    return Err(DefinitionReferenceError::InvalidContract);
                }
                HostPathSegmentContract {
                    input: HostPathInput::Index {
                        slot: u64::from(index.slot),
                        collection: index.collection.clone(),
                        index: index.index.clone(),
                    },
                    result: index.result.clone(),
                    access: index.access,
                    member_fingerprint: 0,
                }
            }
            HostPathSegmentDeclaration::Virtual(step) => {
                step.validate()?;
                HostPathSegmentContract {
                    input: HostPathInput::Virtual {
                        name: step.name.clone(),
                    },
                    result: step.result.clone(),
                    access: step.access,
                    member_fingerprint: 0,
                }
            }
        };
        if !segment.allows_access(
            declaration.access,
            position + 1 == declaration.segments.len(),
        ) {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        value_valid(&segment.result)?;
        external_targets(&segment.result, &owners)?;
        current = segment.result.clone();
        segments.push(segment);
    }
    if parameters
        .keys()
        .copied()
        .enumerate()
        .any(|(slot, actual)| actual as usize != slot)
    {
        return Err(DefinitionReferenceError::InvalidContract);
    }
    Ok(HostPathContract {
        root_fingerprint: fingerprint::schema(&declaration.root, root, &cancel)?,
        result: current,
        schema_epoch: declaration.schema_epoch,
        access: declaration.access,
        segments,
    })
}

fn value_valid(ty: &Ty) -> Result<(), DefinitionReferenceError> {
    if !ty.within_wire_limits()
        || !concrete_type_valid(ty, &Default::default())
        || !ty.is_concrete()
    {
        return Err(DefinitionReferenceError::InvalidContract);
    }
    Ok(())
}

fn external_targets(
    ty: &Ty,
    owners: &BTreeMap<&DefinitionId, &TypeDef>,
) -> Result<(), DefinitionReferenceError> {
    value_valid(ty)?;
    // After concrete type validation, a HostType reference can only come from Ty::Host.
    ty.visit_definition_ids(
        &mut |id| {
            if id.kind() == Some(DefinitionKind::HostType)
                && owners
                    .get(id)
                    .is_none_or(|definition| !matches!(definition.kind, TypeDefKind::Host(_)))
            {
                return Err(DefinitionReferenceError::InvalidContract);
            }
            Ok(())
        },
        &Default::default(),
    )
}

fn allows(available: PathAccess, requested: PathAccess) -> bool {
    matches!(
        (available, requested),
        (
            PathAccess::ReadWrite,
            PathAccess::ReadOnly | PathAccess::ReadWrite
        ) | (PathAccess::ReadOnly, PathAccess::ReadOnly)
    )
}

// FNV-1a 64; all counts and integers are u64 little-endian, tags are bytes.
struct Fingerprint(u64);

impl Fingerprint {
    fn new() -> Self {
        let mut result = Self(0xcbf29ce484222325);
        result.bytes(b"kagari-host-path-v1\0");
        result
    }

    fn bytes(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x100000001b3);
        }
    }

    fn number(&mut self, value: u64) {
        self.bytes(&value.to_le_bytes());
    }

    fn access(&mut self, access: PathAccess) {
        self.bytes(&[match access {
            PathAccess::None => 0,
            PathAccess::ReadOnly => 1,
            PathAccess::ReadWrite => 2,
        }]);
    }
}

fn read_only_collection(ty: &Ty) -> bool {
    matches!((ty).kind(), TyKind::Trait(_))
}

mod operation;
mod references;
