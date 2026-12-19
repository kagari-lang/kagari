//! Checked public namespace edges, canonical types and authored function declarations.

use crate::{
    program::{CheckedProgram, ProgramCheckError, UpdatePlan},
    resolver::resolved::ResolvedName,
    semantic::signatures::FunctionImplementation,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        MAX_IDENTITY_PATH_SEGMENTS, ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_hir::{
    collections::HashSet,
    hir::item::function::FunctionKind,
    imports::{
        BindingOrigin, NamespaceId, ResolvedTarget, SourceDeclRef, SourceItem,
        catalog::LookupResult, scope::NameTable,
    },
};
use kagari_types::{names::NameNamespace, ty::Ty, visibility::Visibility};
use std::{collections::BTreeMap, sync::Arc};

/// One public namespace, retaining independent type/module and value spellings.
/// A module alias points to its canonical namespace rather than copying members.
#[derive(Debug, Clone, Default)]
pub struct ExportNamespace {
    pub modules: BTreeMap<String, ModuleIdentity>,
    pub functions: BTreeMap<String, DefinitionId>,
    /// Public constants and statics, including aliases of inaccessible modules.
    pub data: BTreeMap<String, DefinitionId>,
    pub types: BTreeMap<String, TypeExport>,
}

/// Checked meaning of a public type binding, independent of its re-export spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeExport {
    /// Canonical source struct, enum, trait or opaque declaration identity.
    Declaration(DefinitionId),
    /// A zero-parameter alias normalized in its declaring module, not the importer.
    Closed(Ty),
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
    namespaces: BTreeMap<ModuleIdentity, Arc<ExportNamespace>>,
    entry: Option<DefinitionId>,
}

impl ProgramExports {
    /// Borrow public names and stable declaration identities in canonical module order.
    pub fn namespaces(&self) -> &BTreeMap<ModuleIdentity, Arc<ExportNamespace>> {
        &self.namespaces
    }

    /// The root's zero-argument, non-generic script `main`, independently of visibility.
    /// This is a separate CLI capability and is absent from public lookup when private.
    pub fn entry(&self) -> Option<&DefinitionId> {
        self.entry.as_ref()
    }

    /// Resolves a relative public function path, including module/re-export aliases.
    /// Empty components, absent/private names and paths over the identity bound fail.
    pub fn function(&self, root: &ModuleIdentity, path: &str) -> Option<&DefinitionId> {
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
        plan: Option<&UpdatePlan<'_>>,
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
        while let Some(namespace) = pending.pop() {
            cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
            if !seen.insert(namespace) {
                continue;
            }
            if matches!(namespace, NamespaceId::Associated(_)) {
                continue;
            }
            let (identity, names) = catalog
                .namespace_scope(&namespace)
                .ok_or_else(|| ProgramCheckError::Exports("missing public namespace".into()))?;
            if let NamespaceId::Module(source) = namespace
                && let Some(previous) =
                    plan.and_then(|plan| plan.shared_namespace(identity, source.file, program))
            {
                for target in previous.modules.values() {
                    cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
                    pending.push(
                        catalog
                            .source_unit(target)
                            .map(NamespaceId::Module)
                            .or_else(|| catalog.installed_prefix(target))
                            .ok_or_else(|| {
                                ProgramCheckError::Exports(format!(
                                    "missing public namespace {target}"
                                ))
                            })?,
                    );
                }
                result
                    .namespaces
                    .insert(identity.clone(), Arc::clone(previous));
                continue;
            }
            let mut exported = ExportNamespace::default();
            for spelling in names.spellings() {
                for category in NameNamespace::ALL {
                    cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
                    let Some(target) = public_target(names, identity, spelling, category)? else {
                        continue;
                    };
                    match target {
                        ResolvedTarget::Source(source) if script_function(program, &source) => {
                            let id = catalog.source_definition(&source).ok_or_else(|| {
                                ProgramCheckError::Exports(format!(
                                    "missing public function for {identity}::{spelling}"
                                ))
                            })?;
                            exported.functions.insert(spelling.into(), id.clone());
                        }
                        ResolvedTarget::Source(source)
                            if matches!(
                                source.item,
                                SourceItem::Const(_) | SourceItem::Static(_)
                            ) =>
                        {
                            let id = catalog.source_definition(&source).ok_or_else(|| {
                                ProgramCheckError::Exports(format!(
                                    "missing public value for {identity}::{spelling}"
                                ))
                            })?;
                            exported.data.insert(spelling.into(), id.clone());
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
                            exported.modules.insert(spelling.into(), target.clone());
                            pending.push(child);
                        }
                        _ => continue,
                    }
                }
            }
            result
                .namespaces
                .insert(identity.clone(), Arc::new(exported));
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
                .then(|| {
                    catalog.source_definition(&source).cloned().ok_or_else(|| {
                        ProgramCheckError::Exports("missing script entry identity".into())
                    })
                })
            })
            .transpose()?;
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
        .definition(ResolvedName::from_source_item(source.item).ok_or_else(invalid)?)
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
        let catalog = module
            .aggregates
            .scope(cancel)
            .map_err(|_| ProgramCheckError::Cancelled)?;
        let target = catalog.canonical_value_type(&catalog.normalize_type(&alias.target));
        if !target.is_concrete() {
            return Err(invalid());
        }
        target
            .visit_definition_ids(
                &mut |id| {
                    if catalog.includes_module(id.module()) && program.declares(id) {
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
