//! Compatibility with per-module inputs from structured declaration callers.

use crate::imports::{catalog::NamespaceCatalog, solver::ImportSolveError};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId, map::DefinitionContext, table::module::ModuleHandle},
};
use kagari_source::package::PackageScope;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Non-authored import inputs for one module. These grant no member access.
///
/// Package bindings use the same alias-to-package vocabulary as source packages.
/// Dependencies include explicit edges even when no authored use mentions them.
/// A selected prelude contributes only accessible implicit bindings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModuleScope {
    /// Package aliases and producer selection used in this module scope.
    pub packages: PackageScope,
    /// Explicit declaration dependencies, independent of authored use leaves.
    pub dependencies: BTreeSet<ModuleIdentity>,
    /// Implicit prelude selection; multiple selections are diagnosed as a conflict.
    pub preludes: BTreeSet<ModuleIdentity>,
}

/// Spell a standalone source's encoded family for an explicit module dependency.
pub(crate) fn source_package_alias(package: &PackageId) -> Option<String> {
    package
        .0
        .strip_prefix("source-file:")
        .map(|family| format!("__kagari_source_{family}"))
}

/// Explicit bindings shadow even a dependency's canonical package spelling.
/// Both graph lookup and the inverse operation (choosing a spelling) use this rule.
pub(crate) fn package_targets(
    scope: Option<&ModuleScope>,
    importer: &ModuleIdentity,
    name: &str,
) -> BTreeSet<PackageId> {
    if let Some(target) = scope.and_then(|scope| scope.packages.dependency_aliases.get(name)) {
        return [target.clone()].into();
    }
    if name == importer.package.0 {
        return [importer.package.clone()].into();
    }
    scope
        .into_iter()
        .flat_map(|scope| &scope.dependencies)
        .filter(|id| {
            id.package.0 == name || source_package_alias(&id.package).as_deref() == Some(name)
        })
        .map(|id| id.package.clone())
        .collect()
}

/// Immutable module import selections supplied before graph construction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportEnvironment {
    /// Import selections keyed by their actual importing module identity.
    pub modules: BTreeMap<ModuleIdentity, ModuleScope>,
}

impl ImportEnvironment {
    pub(super) fn install(
        &self,
        modules: &[ModuleHandle],
        definitions: &DefinitionContext,
        catalog: &mut NamespaceCatalog,
        cancel: &CancellationToken,
    ) -> Result<(), ImportSolveError> {
        for &module in modules {
            cancel.check()?;
            let Some(scope) = self.scope(catalog.identity(module)) else {
                continue;
            };
            let mut dependencies = BTreeSet::new();
            for target in &scope.dependencies {
                cancel.check()?;
                dependencies.insert(definitions.intern_module(target)?);
            }
            if !dependencies.is_empty() {
                catalog.module_dependencies.insert(module, dependencies);
            }
        }
        catalog.definitions = definitions.snapshot();
        // Publication still exposes these exact scopes for offline reconstruction.
        catalog.environment = Arc::new(self.clone());
        Ok(())
    }

    pub(crate) fn scope(&self, module: &ModuleIdentity) -> Option<&ModuleScope> {
        self.modules.get(module)
    }
}
