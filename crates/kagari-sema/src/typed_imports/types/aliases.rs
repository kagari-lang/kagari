//! Declaration-scoped alias preparation shared by every importer in a snapshot.

use crate::{
    DeclaredAnalysis,
    declarations::{DeclarationId, Declarations},
    resolver::resolved::ResolvedName,
    typeck::{GenericBounds, aliases},
    typed_imports::types::TypeCatalog,
    types::{NamedGenericParam, TyExt, TypeSubstitution},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::{
        ids::TypeRefId,
        item::{Module, alias::TypeAlias},
        path::PathNames,
    },
    imports::{ResolvedTarget, SourceItem},
};
use kagari_types::{names::NameNamespace, ty::Ty, visibility::Visibility};

/// A transparent target template with canonical declaration-owned binders.
///
/// This is source-semantic metadata, not an executable export or nominal type.
/// Consumers substitute `parameters` into `target`; the alias definition itself
/// never appears as a nominal declaration in that target. Failed definitions
/// retain an error target and a diagnostic reason for recovery/navigation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalAlias {
    /// Parameters in source declaration order, identified by owner and position.
    pub parameters: Vec<NamedGenericParam>,
    /// Fully expanded target before substituting this alias's parameters.
    pub target: Ty,
    /// Checked requirements on the alias inputs, including unused parameters.
    pub bounds: GenericBounds,
    /// Definition failure; absent for a successfully prepared template.
    pub error: Option<String>,
}

impl CanonicalAlias {
    /// Applies exactly the declared arguments, bounding expansion before allocation.
    pub(crate) fn apply(
        &self,
        arguments: &[Ty],
        budget: &mut aliases::ExpansionBudget,
        cancel: &CancellationToken,
    ) -> Ty {
        if self.parameters.len() != arguments.len()
            || self.error.is_some()
            || arguments.iter().any(Ty::is_unresolved)
        {
            return Ty::error();
        }
        let substitution: TypeSubstitution = self
            .parameters
            .iter()
            .cloned()
            .zip(arguments.iter().cloned())
            .collect();
        if budget.check(&self.target, &substitution, cancel).is_none() {
            return Ty::error();
        }
        self.target.substitute(&substitution)
    }
}

impl TypeCatalog<'_> {
    pub(super) fn prepare_aliases(&self, cancel: &CancellationToken) -> Result<(), Cancelled> {
        let mut owners = HashMap::default();
        for module in self.modules.values() {
            for alias in &module.lowered.module.headers.type_aliases {
                cancel.check()?;
                if let Some(id) = module
                    .record
                    .declarations
                    .definition(ResolvedName::TypeAlias(alias.id))
                {
                    owners.insert(id.clone(), (*module, alias));
                }
            }
        }
        // Classify dependency depth independently of DFS/cache order. Each round
        // admits exactly one declaration level; unresolved vertices after 64
        // rounds are cyclic or depend on a path longer than the declared limit.
        let mut dependencies = HashMap::default();
        for (id, &(module, alias)) in &owners {
            let mut edges = HashSet::default();
            for reference in alias_references(&module.lowered.module, alias, cancel)? {
                let Some(path) = module.lowered.module.type_ref(reference).kind.path() else {
                    continue;
                };
                if is_alias_parameter(module, alias, path) {
                    continue;
                }
                if let Some(dependency) = self.alias_dependency(module, path, cancel) {
                    edges.insert(dependency);
                }
            }
            dependencies.insert(id.clone(), edges);
        }
        let mut admitted = HashSet::default();
        for _ in 0..64 {
            cancel.check()?;
            let ready = dependencies
                .iter()
                .filter(|(id, edges)| {
                    !admitted.contains(*id) && edges.iter().all(|id| admitted.contains(id))
                })
                .map(|(id, _)| id)
                .collect::<Vec<_>>();
            if ready.is_empty() {
                break;
            }
            admitted.extend(ready);
        }
        for (id, &(module, alias)) in &owners {
            if !admitted.contains(&id) {
                self.aliases.borrow_mut().insert(id.clone(), CanonicalAlias {
                    parameters: module.record.declarations.parameters_of(id),
                    target: Ty::error(),
                    bounds: Default::default(),
                    error: Some(format!("cyclic type alias dependency or expansion exceeds 64 declaration levels through `{}`", alias.name)),
                });
            }
        }
        let mut pending = owners.keys().cloned().collect::<Vec<_>>();
        pending.sort();
        for id in pending {
            self.prepare_alias(id, &owners, &mut HashSet::default(), cancel)?;
        }
        Ok(())
    }

    fn prepare_alias(
        &self,
        id: DefinitionId,
        owners: &HashMap<DefinitionId, (&DeclaredAnalysis, &TypeAlias)>,
        active: &mut HashSet<DefinitionId>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        cancel.check()?;
        if self.aliases.borrow().contains_key(&id) {
            return Ok(());
        }
        let Some(&(module, alias)) = owners.get(&id) else {
            return Ok(());
        };
        let mut result = CanonicalAlias {
            parameters: module.record.declarations.parameters_of(&id),
            target: Ty::error(),
            bounds: Default::default(),
            error: None,
        };
        if active.contains(&id) {
            result.error = Some(format!(
                "cyclic type alias expansion through `{}`",
                alias.name
            ));
        } else if active.len() >= 64 {
            result.error = Some("type alias expansion exceeds 64 declaration levels".into());
        } else {
            active.insert(id.clone());
            for reference in alias_references(&module.lowered.module, alias, cancel)? {
                cancel.check()?;
                let Some(path) = module.lowered.module.type_ref(reference).kind.path() else {
                    continue;
                };
                if is_alias_parameter(module, alias, path) {
                    continue;
                }
                let dependency = self.alias_dependency(module, path, cancel);
                if let Some(dependency) = dependency {
                    self.prepare_alias(dependency.clone(), owners, active, cancel)?;
                    if let Some(error) = self
                        .aliases
                        .borrow()
                        .get(&dependency)
                        .and_then(|alias| alias.error.as_ref())
                    {
                        result.error = Some(error.clone());
                    }
                }
                if !self.alias_visibility_allowed(module, alias.visibility, path, cancel) {
                    result.error = Some(format!(
                        "target `{path}` is less visible than alias `{}`",
                        alias.name
                    ));
                }
            }
            if result.error.is_none() {
                let mut declarations = module.record.declarations.clone();
                declarations.imported_types = self.bindings(module.record.names.facts(), cancel)?;
                result = aliases::prepare(&module.lowered, alias, &declarations, cancel);
            }
            active.remove(&id);
        }
        self.aliases.borrow_mut().insert(id, result);
        Ok(())
    }

    fn alias_dependency(
        &self,
        module: &DeclaredAnalysis,
        path: PathNames<'_>,
        cancel: &CancellationToken,
    ) -> Option<DefinitionId> {
        let names = module.record.names.facts();
        let hit = names
            .catalog
            .resolve_path(&names.items, path, NameNamespace::Type, cancel)?;
        let ResolvedTarget::Source(source) = hit.target else {
            return None;
        };
        if !matches!(source.item, SourceItem::TypeAlias(_)) {
            return None;
        }
        let owner = self.modules.get(&source.unit.file)?;
        if !source
            .unit
            .matches(&owner.lowered, &owner.record.names.facts.catalog)
        {
            return None;
        }
        names.catalog.source_definition(&source).cloned()
    }

    fn alias_visibility_allowed(
        &self,
        module: &DeclaredAnalysis,
        visibility: Visibility,
        path: PathNames<'_>,
        cancel: &CancellationToken,
    ) -> bool {
        let names = module.record.names.facts();
        let Some(ResolvedTarget::Source(source)) = names
            .catalog
            .resolve_path(&names.items, path, NameNamespace::Type, cancel)
            .map(|hit| hit.target)
        else {
            return true;
        };
        let Some(owner) = self.modules.get(&source.unit.file) else {
            return false;
        };
        if !source
            .unit
            .matches(&owner.lowered, &owner.record.names.facts.catalog)
        {
            return false;
        }
        let lowered = &owner.lowered.module;
        let target_visibility = match source.item {
            SourceItem::TypeAlias(id) => lowered.headers.type_aliases[id.index()].visibility,
            SourceItem::Struct(id) => lowered.headers.structs[id.index()].visibility,
            SourceItem::Enum(id) => lowered.headers.enums[id.index()].visibility,
            SourceItem::Trait(id) => lowered.headers.traits[id.index()].visibility,
            SourceItem::NativeType(id) => lowered.headers.native_types[id.index()].visibility,
            _ => return true,
        };
        target_visibility.allows_reexport(
            owner.lowered.source.module_identity(),
            visibility,
            module.lowered.source.module_identity(),
        )
    }
}

fn is_alias_parameter(module: &DeclaredAnalysis, alias: &TypeAlias, path: PathNames<'_>) -> bool {
    path.single_name().is_some_and(|name| {
        alias
            .generic_params
            .iter()
            .any(|id| module.lowered.module.headers.generic_parameter(*id).name == name)
    })
}

/// Iterates target and bound syntax without recursively expanding declarations.
pub(crate) fn alias_references(
    module: &Module,
    alias: &TypeAlias,
    cancel: &CancellationToken,
) -> Result<Vec<TypeRefId>, Cancelled> {
    let mut pending = alias.target.into_iter().collect::<Vec<_>>();
    pending.extend(
        alias
            .generic_params
            .iter()
            .flat_map(|id| &module.headers.generic_parameter(*id).bounds)
            .map(|bound| bound.ty),
    );
    for bound in &alias.bounds {
        pending.push(bound.target_ref);
        pending.extend(bound.traits.iter().map(|bound| bound.ty));
    }
    let mut result = Vec::new();
    while let Some(id) = pending.pop() {
        cancel.check()?;
        result.push(id);
        module.type_ref(id).kind.push_children(&mut pending);
    }
    Ok(result)
}

/// Finds alias metadata without resolving its target in the caller's scope.
pub(crate) fn resolved_alias<'a>(
    declarations: &'a Declarations,
    name: &ResolvedName,
) -> Option<(DefinitionId, &'a CanonicalAlias)> {
    let id = declarations.definition(name.clone()).or_else(|| {
        let DeclarationId::Definition(id) =
            &declarations.imported_types().resolved(name)?.declaration.id
        else {
            return None;
        };
        Some(id)
    })?;
    declarations
        .imported_types()
        .alias(id)
        .map(|alias| (id.clone(), alias))
}
