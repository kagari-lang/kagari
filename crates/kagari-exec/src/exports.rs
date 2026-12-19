//! Public paths in checked MIR and the separate root entry capability.

pub mod path;
mod references;
pub mod type_validation;

#[cfg(test)]
mod tests;

use crate::{
    declarations::{NativeDeclaration, callable::CallableImplementation},
    decode_limits::MAX_NESTED_RECORDS,
};
use crate::{
    exec_types::{
        PublicItem,
        named::{NamedContract, NamedDeclaration},
    },
    exports::path::{PublicPathKind, PublicPathTarget},
    slots::FunctionTypeFacts,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};
use kagari_types::{
    ty::{Ty, validation::concrete_type_valid},
    visibility::Visibility,
};
use std::collections::{BTreeMap, HashSet};

pub const MAX_EXPORT_RECORDS: usize = 65_536;

/// Public module aliases, type exports, constants, statics and script functions.
/// Generic function leaves grant declaration lookup, not executable instance authority.
/// Types and modules share a namespace; functions occupy an independent namespace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportNamespace {
    pub modules: BTreeMap<String, ModuleIdentity>,
    pub functions: BTreeMap<String, DefinitionId>,
    /// Constants and statics share the value namespace with functions.
    pub data: BTreeMap<String, DefinitionId>,
    pub types: BTreeMap<String, TypeExport>,
}

/// A public type name without source spelling or executable layout authority.
///
/// For `pub type IntCell = hidden::Cell<i32>`, `Closed` retains the normalized
/// `Cell<i32>` application, not an alias identity. `pub type Erased<T> = User`
/// remains `OpenAlias { arity: 1 }` even though its target does not use `T`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeExport {
    /// Canonical struct, enum, trait, host or native declaration, including renames.
    /// The defining public contract owns its kind, parameters and bounds.
    Declaration(DefinitionId),
    /// Fully normalized target of an alias with no declared alias parameters.
    Closed(Ty),
    /// Rejection-only marker; grants no binder, type application or layout authority.
    /// Arity must be positive and at most `MAX_NESTED_RECORDS`.
    OpenAlias { arity: u32 },
}

/// Checked source export facts used by MIR and closed during Compact emission.
///
/// For `pub use internal::calculate as damage`, the root's `damage` leaf contains
/// `calculate`'s canonical declaration ID. Module aliases retain graph edges, including
/// cycles. `entry` is a separate zero-argument root script, possibly private.
/// These facts grant no authority until the enclosing executable verifier checks them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProgramExports {
    pub namespaces: BTreeMap<ModuleIdentity, ExportNamespace>,
    pub entry: Option<DefinitionId>,
}

impl ProgramExports {
    /// Resolve a relative public path in a verified graph without expanding aliases.
    /// Invalid, private, missing and wrong-kind paths return `None`.
    pub fn function(&self, root: &ModuleIdentity, path: &str) -> Option<DefinitionId> {
        match self
            .resolve_public_path(root, path, PublicPathKind::Function)
            .ok()?
        {
            PublicPathTarget::Function(declaration) => Some(declaration.clone()),
            _ => None,
        }
    }

    /// Check graph bounds, reachability and structural leaf validity.
    /// The value callback must check public data, script bodies or checked generic
    /// declarations, and the separate zero-argument executable entry.
    /// The type callback must prove retained public declaration,
    /// application/bound and executable layout authority, not merely ID membership.
    /// It receives every structurally valid type leaf, including rejection-only aliases.
    /// Invalid leaves or rejected authority return `InvalidContract`; identity,
    /// cancellation and bounded-shape failures retain their corresponding errors.
    /// An empty graph explicitly exposes no public paths; it can still carry an entry.
    pub fn validate(
        &self,
        root: &ModuleIdentity,
        cancel: &CancellationToken,
        mut value: impl FnMut(&DefinitionId, bool) -> bool,
        mut type_export: impl FnMut(&TypeExport) -> bool,
    ) -> Result<(), DefinitionReferenceError> {
        self.check_shape(cancel)?;
        let invalid = DefinitionReferenceError::InvalidContract;
        let mut seen = HashSet::new();
        let mut pending = Vec::new();
        if !self.namespaces.is_empty() {
            pending.push(root);
        }
        while let Some(identity) = pending.pop() {
            check_cancel(cancel)?;
            if !seen.insert(identity) {
                continue;
            }
            let namespace = self.namespaces.get(identity).ok_or(invalid)?;
            pending.extend(namespace.modules.values());
            for id in namespace.functions.values() {
                check_cancel(cancel)?;
                free_function(id)?;
                if !value(id, false) {
                    return Err(invalid);
                }
            }
            for id in namespace.data.values() {
                check_cancel(cancel)?;
                if id.depth() != 1
                    || id.occurrence() != Some(0)
                    || !matches!(
                        id.kind(),
                        Some(DefinitionKind::Const | DefinitionKind::Static)
                    )
                    || !value(id, false)
                {
                    return Err(invalid);
                }
            }
            for export in namespace.types.values() {
                check_cancel(cancel)?;
                match export {
                    TypeExport::Declaration(id) => {
                        let path = id;
                        if path.depth() != 1
                            || path.occurrence() != Some(0)
                            || !matches!(
                                path.kind(),
                                Some(
                                    DefinitionKind::Struct
                                        | DefinitionKind::Enum
                                        | DefinitionKind::Trait
                                        | DefinitionKind::NativeType
                                        | DefinitionKind::HostType
                                )
                            )
                        {
                            return Err(invalid);
                        }
                    }
                    TypeExport::Closed(ty) => {
                        let valid = ty.is_concrete() && concrete_type_valid(ty, cancel);
                        check_cancel(cancel)?;
                        if !valid {
                            return Err(invalid);
                        }
                    }
                    TypeExport::OpenAlias { .. } => {}
                }
                if !type_export(export) {
                    return Err(invalid);
                }
            }
        }
        if seen.len() != self.namespaces.len() {
            return Err(invalid);
        }
        if let Some(entry) = &self.entry {
            let path = free_function(entry)?;
            if path.module() != root || !value(entry, true) {
                return Err(invalid);
            }
        }
        check_cancel(cancel)
    }

    pub(super) fn check_shape(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        let mut count = self.namespaces.len() + usize::from(self.entry.is_some());
        if count > MAX_EXPORT_RECORDS {
            return Err(DefinitionReferenceError::LimitExceeded);
        }
        for (identity, namespace) in &self.namespaces {
            check_cancel(cancel)?;
            count = count
                .checked_add(namespace.modules.len())
                .and_then(|count| count.checked_add(namespace.functions.len()))
                .and_then(|count| count.checked_add(namespace.data.len()))
                .and_then(|count| count.checked_add(namespace.types.len()))
                .filter(|count| *count <= MAX_EXPORT_RECORDS)
                .ok_or(DefinitionReferenceError::LimitExceeded)?;
            if !identity.within_path_limit()
                || identity.package().as_str().is_empty()
                || identity.segments().any(|name| !valid_name(name))
                || namespace
                    .modules
                    .keys()
                    .chain(namespace.functions.keys())
                    .chain(namespace.data.keys())
                    .chain(namespace.types.keys())
                    .any(|name| !valid_name(name))
                || namespace
                    .data
                    .keys()
                    .any(|name| namespace.functions.contains_key(name))
                || namespace
                    .types
                    .keys()
                    .any(|name| namespace.modules.contains_key(name))
            {
                return Err(DefinitionReferenceError::InvalidContract);
            }
            for export in namespace.types.values() {
                check_cancel(cancel)?;
                match export {
                    TypeExport::Closed(ty) => {
                        ty.visit_definition_ids(&mut |_| Ok(()), cancel)?;
                    }
                    TypeExport::OpenAlias { arity }
                        if *arity == 0 || *arity as usize > MAX_NESTED_RECORDS =>
                    {
                        return Err(DefinitionReferenceError::InvalidContract);
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.contains("::")
}

/// Validate a generic function export against its owning public and named contracts.
/// This grants declaration lookup without requiring or fabricating a specialization.
/// Callers must first validate the module's public/named inventory and still require
/// executable evidence for calls and the separate root entry capability.
pub fn public_generic_function_matches(
    record: &NamedDeclaration,
    owner: &ModuleIdentity,
    items: &[PublicItem],
) -> bool {
    let Ok(path) = free_function(&record.declaration) else {
        return false;
    };
    let NamedContract::Function(function) = &record.contract else {
        return false;
    };
    path.module() == owner
        && record.visibility == Visibility::Public
        && path.name() == Some(function.signature.name.as_str())
        && !function.signature.generic_params.is_empty()
        && function.implementation == CallableImplementation::Script
        && items
            .iter()
            .any(|item| matches!(item, PublicItem::Function(public) if public == function))
}

/// Match a public, non-generic script declaration against its semantic signature.
/// Executable owners additionally check body existence and physical layout.
pub fn public_function_matches(
    id: &DefinitionId,
    owner: &ModuleIdentity,
    items: &[PublicItem],
    semantic: &impl FunctionTypeFacts,
) -> bool {
    let Ok(path) = free_function(id) else {
        return false;
    };
    let Some(function) = items.iter().find_map(|item| match item {
        PublicItem::Function(function) if path.name() == Some(function.signature.name.as_str()) => {
            Some(function)
        }
        _ => None,
    }) else {
        return false;
    };
    path.module() == owner
        && function.signature.generic_params.is_empty()
        && function.implementation == CallableImplementation::Script
        && function.signature.params.len() == semantic.params().len()
        && function
            .signature
            .params
            .iter()
            .enumerate()
            .all(|(index, parameter)| semantic.params().get(&index) == Some(&parameter.ty))
        && semantic.result() == Some(&function.signature.return_type)
}

fn free_function(id: &DefinitionId) -> Result<&DefinitionId, DefinitionReferenceError> {
    let path = id;
    if path.depth() != 1
        || path.kind() != Some(DefinitionKind::Function)
        || path.occurrence() != Some(0)
    {
        return Err(DefinitionReferenceError::InvalidContract);
    }
    Ok(path)
}

/// Check the semantic contract of the separate root entry's script body.
/// The graph validator checks its canonical root script identity; the executable
/// owner checks its physical parameter count. Native declarations never grant this entry.
pub fn entry_function_matches(
    id: &DefinitionId,
    items: &[PublicItem],
    native: &[NativeDeclaration],
    semantic: &impl FunctionTypeFacts,
) -> bool {
    let Ok(path) = free_function(id) else {
        return false;
    };
    semantic.params().is_empty()
        && semantic.result().is_some()
        && !native.iter().any(|record| &record.declaration == id)
        && (!items.iter().any(
            |item| matches!(item, PublicItem::Function(record) if path.name() == Some(record.signature.name.as_str())),
        ) || public_function_matches(id, path.module(), items, semantic))
}
