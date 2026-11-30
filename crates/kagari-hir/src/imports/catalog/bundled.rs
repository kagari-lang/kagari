//! Implicit bundled aliases and module edges, shared by authored importers.

use crate::{
    analysis::core_source,
    imports::{SourceUnit, catalog::NamespaceCatalog, solver::ImportSolveError},
    lower::LoweredModule,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{PackageId, table::module::ModuleHandle},
};
use kagari_source::source::SourceFile;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const STD_PACKAGE: &str = "std";

#[derive(Debug, Default)]
pub(super) struct BundledImports {
    pub(super) aliases: BTreeMap<&'static str, PackageId>,
    all: BTreeSet<ModuleHandle>,
    special: BTreeMap<ModuleHandle, BTreeSet<ModuleHandle>>,
    std_prelude: Option<SourceUnit>,
}

impl BundledImports {
    pub(super) fn allows(
        &self,
        catalog: &NamespaceCatalog,
        importer: ModuleHandle,
        package: &PackageId,
    ) -> bool {
        if package.0 == STD_PACKAGE {
            return receives_std_prelude(catalog, importer);
        }
        self.special.get(&importer).is_none_or(|dependencies| {
            &catalog.identity(importer).package == package
                || dependencies
                    .iter()
                    .any(|dependency| &catalog.identity(*dependency).package == package)
        })
    }
}

impl NamespaceCatalog {
    pub(in crate::imports) fn seed_bundled_imports(
        &mut self,
        sources: &[&LoweredModule],
        bundled: &[Arc<SourceFile>],
        members: &BTreeMap<PackageId, Vec<ModuleHandle>>,
        cancel: &CancellationToken,
    ) -> Result<(), ImportSolveError> {
        let mut imports = BundledImports::default();
        if self.packages.standard_library_enabled() {
            let package = PackageId(STD_PACKAGE.into());
            let prelude = self.selected_std_prelude(&package, sources, cancel)?;
            // The solver adds the prelude edge only for eligible importers.
            imports.std_prelude = Some(prelude);
            imports.aliases.insert(STD_PACKAGE, package);
        } else if bundled.is_empty() {
            return Ok(());
        }
        let mut names = BTreeMap::new();
        let mut origins = BTreeMap::new();
        for source in bundled {
            cancel.check()?;
            let owner = source.module_identity();
            let resource = core_source::resource(owner).expect("bundled resource owner");
            let handle = self
                .definitions
                .lookup_module(owner)
                .expect("indexed bundled module");
            names.insert(resource.name, handle);
            origins.insert(source.origin_id(), (handle, resource));
            imports.all.insert(handle);
            imports
                .aliases
                .entry(resource.package_alias)
                .or_insert_with(|| owner.package.clone());
        }
        for (handle, resource) in origins.values() {
            cancel.check()?;
            let dependencies = resource
                .dependencies
                .iter()
                .map(|name| {
                    names.get(name).copied().ok_or_else(|| {
                        ImportSolveError::Packages(format!(
                            "missing bundled dependency {name} of {}",
                            resource.name
                        ))
                    })
                })
                .collect::<Result<_, _>>()?;
            imports.special.insert(*handle, dependencies);
        }
        // Inline children of a bundled source inherit its restricted bundle inputs.
        for source in sources {
            cancel.check()?;
            if let Some((owner, _)) = origins.get(&source.source.origin_id()) {
                let handle = self
                    .definitions
                    .lookup_module(source.source.module_identity())
                    .expect("indexed source module");
                if handle != *owner {
                    imports
                        .special
                        .insert(handle, imports.special[owner].clone());
                }
            }
        }
        for (importer, modules) in members {
            cancel.check()?;
            let Some(scope) = self.packages.scope(importer) else {
                continue;
            };
            for (&alias, bundled) in &imports.aliases {
                if let Some(target) = scope.dependency_aliases.get(alias)
                    && target != bundled
                    && modules
                        .iter()
                        .any(|&module| imports.allows(self, module, bundled))
                {
                    return Err(ImportSolveError::Packages(format!(
                        "conflicting package binding {alias} of {}: selected {}, bundled {}",
                        importer.0, target.0, bundled.0,
                    )));
                }
            }
        }
        self.bundled = Arc::new(imports);
        Ok(())
    }

    pub(in crate::imports) fn bundled_dependencies(
        &self,
        importer: &ModuleHandle,
    ) -> &BTreeSet<ModuleHandle> {
        self.bundled
            .special
            .get(importer)
            .unwrap_or(&self.bundled.all)
    }

    pub(in crate::imports) fn source_prelude(&self, importer: ModuleHandle) -> Option<SourceUnit> {
        self.bundled
            .std_prelude
            .filter(|_| receives_std_prelude(self, importer))
    }

    fn selected_std_prelude(
        &self,
        package: &PackageId,
        sources: &[&LoweredModule],
        cancel: &CancellationToken,
    ) -> Result<SourceUnit, ImportSolveError> {
        for module in sources {
            cancel.check()?;
            let identity = module.source.module_identity();
            if &identity.package != package || identity.path != ["prelude"] {
                continue;
            }
            let unit = SourceUnit::of(module, &self.definitions);
            if self.modules[&unit.module].len() == 1 {
                return Ok(unit);
            }
            break;
        }
        Err(ImportSolveError::Packages(
            "selected standard library requires one authored std::prelude module".into(),
        ))
    }
}

fn receives_std_prelude(catalog: &NamespaceCatalog, importer: ModuleHandle) -> bool {
    // The prelude's own package and the foundation it re-exports never import it back.
    !matches!(
        catalog.identity(importer).package.0.as_str(),
        "kagari-core" | "kagari-alloc" | STD_PACKAGE
    )
}
