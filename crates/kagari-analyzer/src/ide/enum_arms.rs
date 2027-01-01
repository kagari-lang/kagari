//! Checked enum patterns and call targets, independent of list syntax and edit layout.

use super::{constructors, imports, placeholder::CoreTodo};
use crate::{file::FileQueries, scope::ScopeIndex};
use kagari_base::{
    cancellation::CancellationToken, identifier::is_identifier, identity::definition::DefinitionId,
};

use kagari_sema::{
    aggregates::CatalogView, analysis::error::AnalysisError, db::ProjectView,
    declarations::DeclarationId,
};
use kagari_source::identity::FileSpan;
use kagari_types::{
    names::NameNamespace,
    scalar::BuiltinType,
    surface::builtin_type,
    ty::{Ty, TyKind},
};
use std::collections::HashSet;

pub(super) enum Selection<'a> {
    /// Checker-provided coverage, including partial or guarded constructors.
    Uncovered(&'a [String]),
    /// A new match has no written arms. Budget only interactive discovery.
    Interactive { max_arms: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ArmPlan {
    pub enumeration: FileSpan,
    /// Absent only for the oversized interactive skeleton, which names no targets.
    pub expansion: Option<Expansion>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Expansion {
    pub path: (DefinitionId, FileSpan),
    pub todo: (DefinitionId, FileSpan),
    pub parts: Vec<String>,
}

pub(super) fn plan_enum_arms(
    view: &ProjectView,
    file: &FileQueries<'_>,
    catalog: &CatalogView<'_>,
    ty: &Ty,
    at: usize,
    selection: Selection<'_>,
    cancel: &CancellationToken,
) -> Result<Option<ArmPlan>, AnalysisError> {
    cancel.check()?;
    let TyKind::Enum(owner) = ty.kind() else {
        return Ok(None);
    };
    let Some(enumeration) = catalog.enumeration(&owner.declaration) else {
        return Ok(None);
    };
    if ty.is_unresolved()
        || owner.arguments.len() != enumeration.generic_params.len()
        || enumeration.variants.is_empty()
    {
        return Ok(None);
    }
    let mut plan = ArmPlan {
        enumeration: enumeration.declaration.origin,
        expansion: None,
    };
    let mut missing = match selection {
        Selection::Uncovered([]) => return Ok(None),
        Selection::Uncovered(names) => Some(names.iter().peekable()),
        Selection::Interactive { max_arms } => {
            if !ty.is_concrete() {
                return Ok(None);
            }
            if enumeration.variants.len() > max_arms {
                return Ok(Some(plan));
            }
            None
        }
    };
    let facts = file.facts();
    let (_, mut occupied) = ScopeIndex::at(facts.lowered, facts.names, at, at, cancel);
    let Some(todo) = CoreTodo::checked(view, file, &mut occupied, cancel)? else {
        return Ok(None);
    };
    let Some((path, head)) = enum_path(view, file, &owner.declaration, ty, &occupied, cancel)?
    else {
        return Ok(None);
    };
    let Some(path_origin) = view
        .declaration(&DeclarationId::Definition(head.clone()))
        .map(|d| d.origin)
    else {
        return Ok(None);
    };

    let call = todo.call;
    let mut parts = Vec::new();
    for variant in &enumeration.variants {
        cancel.check()?;
        if let Some(names) = &mut missing
            && names.next_if(|name| *name == &variant.name).is_none()
        {
            continue;
        }
        if !is_identifier(&variant.name) {
            return Ok(None);
        }
        parts.push(format!(
            "{path}::{}{} => {call}",
            variant.name,
            constructors::pattern_suffix(variant)
        ));
    }
    if missing.is_some_and(|mut names| names.next().is_some()) {
        return Ok(None);
    }
    plan.expansion = Some(Expansion {
        path: (head, path_origin),
        todo: todo.target,
        parts,
    });
    Ok(Some(plan))
}

fn enum_path(
    view: &ProjectView,
    file: &FileQueries<'_>,
    owner: &DefinitionId,
    expected: &Ty,
    occupied: &HashSet<&str>,
    cancel: &CancellationToken,
) -> Result<Option<(String, DefinitionId)>, AnalysisError> {
    let names = file.module.names();
    // A re-export can rename a type before the local import, including
    // through a glob. Confirm the actual binding in the consuming module.
    let visible = names.catalog.scope_spellings(&names.items);
    for name in owner.name().into_iter().chain(visible) {
        cancel.check()?;
        if name != "_"
            && is_identifier(name)
            && !occupied.contains(name)
            && !matches!(builtin_type(name), Some(ty) if ty != BuiltinType::String)
            && let Some(id) = imports::resolve(file.module, name, NameNamespace::Type, cancel)?
            && constructors::denotes_enum(file, &id, owner, expected)
        {
            return Ok(Some((name.to_owned(), id)));
        }
    }
    // A new foreign path can change package participation and trait
    // selection. Use a qualified path only inside an existing dependency.
    let package = owner.module().package();
    if package != file.module.identity().package()
        && names
            .imports
            .dependencies
            .binary_search_by(|module| module.package().cmp(package))
            .is_err()
    {
        return Ok(None);
    }
    Ok(constructors::qualified_enum(view, file, owner, cancel)?
        .filter(|path| {
            path.split_once("::")
                .is_some_and(|(root, _)| !occupied.contains(root))
        })
        .map(|path| (path, owner.clone())))
}
