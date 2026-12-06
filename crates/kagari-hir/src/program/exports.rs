//! Checked public namespace edges, canonical types and authored function declarations.

use crate::{
    collections::HashSet,
    hir::item::function::FunctionKind,
    imports::{
        BindingOrigin, NamespaceId, ResolvedTarget, SourceDeclRef, SourceItem,
        catalog::LookupResult,
    },
    program::{CheckedProgram, ProgramCheckError},
    resolver::table::NameTable,
    semantic::signatures::FunctionImplementation,
    types::TypeId,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        MAX_IDENTITY_PATH_SEGMENTS, ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_types::{names::NameNamespace, visibility::Visibility};
use std::collections::BTreeMap;

const MAX_EXPORT_RECORDS: usize = 65_536;

/// One public namespace, retaining independent type/module and function spellings.
/// A module alias points to its canonical namespace rather than copying members.
#[derive(Debug, Clone, Default)]
pub struct ExportNamespace {
    pub modules: BTreeMap<String, ModuleIdentity>,
    pub functions: BTreeMap<String, SourceDeclRef>,
    pub types: BTreeMap<String, TypeExport>,
}

/// Checked meaning of a public type binding, independent of its re-export spelling.
#[derive(Debug, Clone)]
pub enum TypeExport {
    /// Canonical source struct, enum, trait or opaque declaration identity.
    Declaration(DefinitionId),
    /// A zero-parameter alias normalized in its declaring module, not the importer.
    Closed(TypeId),
    /// A rejection-only name; erased parameters still make an alias open.
    OpenAlias { arity: u32 },
}

/// A finite namespace graph rooted at the selected Program module.
///
/// `pub use crate::internal::calculate as damage` records `damage` as a leaf
/// pointing to `internal`'s original function. Public module aliases preserve
/// cycles as edges; path lookup is bounded and never expands all possible paths.
/// Function leaves are script free-function declarations, including unused generics.
/// They do not imply an executable instance; member binding is separate. Type leaves
/// preserve declarations, normalized closed aliases and rejection-only open aliases.
#[derive(Debug, Clone, Default)]
pub struct ProgramExports {
    namespaces: BTreeMap<ModuleIdentity, ExportNamespace>,
    entry: Option<SourceDeclRef>,
}

impl ProgramExports {
    /// Borrows public names in canonical module order; source units remain owned by the checked Program.
    pub fn namespaces(&self) -> &BTreeMap<ModuleIdentity, ExportNamespace> {
        &self.namespaces
    }

    /// The root's zero-argument, non-generic script `main`, independently of visibility.
    /// This is a separate CLI capability and is absent from public lookup when private.
    pub fn entry(&self) -> Option<&SourceDeclRef> {
        self.entry.as_ref()
    }

    /// Resolves a relative public function path, including module/re-export aliases.
    /// Empty components, absent/private names and paths over the identity bound fail.
    pub fn function(&self, root: &ModuleIdentity, path: &str) -> Option<&SourceDeclRef> {
        let mut parts = path.split("::").peekable();
        let mut current = root;
        for _ in 0..MAX_IDENTITY_PATH_SEGMENTS {
            let name = parts.next()?;
            if name.is_empty() {
                return None;
            }
            let namespace = self.namespaces.get(current)?;
            if parts.peek().is_none() {
                return namespace.functions.get(name);
            }
            current = namespace.modules.get(name)?;
        }
        None
    }

    pub(super) fn collect(
        program: &CheckedProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, ProgramCheckError> {
        let root = program.root();
        let catalog = &root.names.catalog;
        let unit = catalog
            .unit_for_lowering(&root.lowered)
            .ok_or_else(|| ProgramCheckError::Exports("missing checked root source unit".into()))?;
        let mut pending = vec![NamespaceId::Module(unit)];
        let mut seen = HashSet::default();
        let mut result = Self::default();
        let mut records = 0usize;
        while let Some(namespace) = pending.pop() {
            cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
            if !seen.insert(namespace) {
                continue;
            }
            if matches!(namespace, NamespaceId::Associated(_)) {
                continue;
            }
            let table = catalog
                .namespaces
                .get(&namespace)
                .ok_or_else(|| ProgramCheckError::Exports("missing public namespace".into()))?;
            let identity = &table.owner;
            let mut exported = ExportNamespace::default();
            for name in table.names.entries.keys() {
                let spelling = name.as_str();
                for category in NameNamespace::ALL {
                    cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
                    let Some(target) = public_target(&table.names, identity, spelling, category)?
                    else {
                        continue;
                    };
                    match target {
                        ResolvedTarget::Source(source) if script_function(program, &source) => {
                            exported.functions.insert(name.as_str().into(), source);
                        }
                        ResolvedTarget::Source(source) if category == NameNamespace::Type => {
                            exported.types.insert(
                                spelling.into(),
                                checked_type_export(program, &source, cancel)?,
                            );
                        }
                        ResolvedTarget::Namespace(child)
                            if !matches!(child, NamespaceId::Associated(_)) =>
                        {
                            let target = catalog.module_for_namespace(&child).ok_or_else(|| {
                                ProgramCheckError::Exports(format!(
                                    "missing public namespace for {identity}::{spelling}"
                                ))
                            })?;
                            exported
                                .modules
                                .insert(name.as_str().into(), target.clone());
                            pending.push(child);
                        }
                        _ => continue,
                    }
                    records += 1;
                    if records > MAX_EXPORT_RECORDS {
                        return Err(ProgramCheckError::Exports(
                            "public export record limit exceeded".into(),
                        ));
                    }
                }
            }
            result.namespaces.insert(identity.clone(), exported);
        }
        result.entry = root
            .lowered
            .module
            .headers
            .functions
            .iter()
            .find_map(|function| {
                let source = SourceDeclRef {
                    unit,
                    item: SourceItem::Function(function.id),
                };
                (function.name == "main"
                    && function.params.is_empty()
                    && script_function(program, &source)
                    && program
                        .source_function(&source)
                        .is_some_and(|(_, signature)| signature.generic_params.is_empty()))
                .then_some(source)
            });
        cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
        Ok(result)
    }
}

fn public_target(
    names: &NameTable,
    owner: &ModuleIdentity,
    name: &str,
    category: NameNamespace,
) -> Result<Option<ResolvedTarget>, ProgramCheckError> {
    let Some((candidates, strong)) = names.candidates(name, category) else {
        return Ok(None);
    };
    let public = candidates
        .iter()
        .filter(|candidate| {
            candidate.visibility == Visibility::Public
                && !matches!(
                    candidate.origin,
                    BindingOrigin::Package(_) | BindingOrigin::Prelude(_)
                )
        })
        .cloned()
        .collect::<Vec<_>>();
    if public.is_empty() {
        return Ok(None);
    }
    if strong && candidates.len() > 1 {
        return Err(ProgramCheckError::Exports(format!(
            "ambiguous public export {owner}::{name}"
        )));
    }
    match NameTable::select(&public, strong) {
        LookupResult::Found(hit) => Ok(Some(hit.target)),
        _ => Err(ProgramCheckError::Exports(format!(
            "unresolved or ambiguous public export {owner}::{name}"
        ))),
    }
}

fn checked_type_export(
    program: &CheckedProgram,
    source: &SourceDeclRef,
    cancel: &CancellationToken,
) -> Result<TypeExport, ProgramCheckError> {
    let invalid = || ProgramCheckError::Exports("missing checked public type declaration".into());
    let module = program.source_module(source.unit).ok_or_else(invalid)?;
    let id = module
        .declarations
        .definition(source.item.local().ok_or_else(invalid)?)
        .cloned()
        .ok_or_else(invalid)?;
    if matches!(source.item, SourceItem::TypeAlias(_)) {
        let alias = module
            .declarations
            .imported_types()
            .alias(&id)
            .ok_or_else(invalid)?;
        if alias.error.is_some() {
            return Err(invalid());
        }
        if !alias.parameters.is_empty() {
            return Ok(TypeExport::OpenAlias {
                arity: u32::try_from(alias.parameters.len()).map_err(|_| invalid())?,
            });
        }
        let target = module.aggregates.normalize_type(&alias.target);
        let target = module.aggregates.canonical_value_type(&target);
        if !target.is_concrete() {
            return Err(invalid());
        }
        target
            .visit_definition_ids(
                &mut |id| {
                    if module.aggregates.includes_module(id.module()) && program.declares(id) {
                        Ok(())
                    } else {
                        Err(DefinitionReferenceError::InvalidContract)
                    }
                },
                cancel,
            )
            .map_err(|error| match error {
                DefinitionReferenceError::Cancelled => ProgramCheckError::Cancelled,
                _ => ProgramCheckError::Exports(
                    "closed alias references an invalid declaration".into(),
                ),
            })?;
        Ok(TypeExport::Closed(target))
    } else {
        Ok(TypeExport::Declaration(id))
    }
}

fn script_function(program: &CheckedProgram, source: &SourceDeclRef) -> bool {
    program
        .source_function(source)
        .is_some_and(|(module, signature)| {
            module.lowered.module.headers.functions[signature.id.index()].kind == FunctionKind::User
                && matches!(signature.implementation, FunctionImplementation::Script)
        })
}
