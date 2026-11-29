//! Compatibility input preparation for structured registrations and explicit module scopes.

use crate::{
    analysis::{
        AnalysisDatabase, core_source,
        error::AnalysisError,
        source_preparation::{ParsedModule, PreparedSource},
    },
    imports::environment::{ImportEnvironment, ModuleScope, source_package_alias},
    lower::LoweredModule,
    native::{
        adoption,
        api::{self, preparation::NativeFiles},
        paths::LibraryPaths,
    },
};
use kagari_common::{
    cancellation::CancellationToken, identifier::is_package_alias, identity::ModuleIdentity,
};
use kagari_source::{identity::FileId, package::PackageEnvironment, source::SourceFile};
use kagari_types::declaration::module::DeclarationError;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

struct Producer {
    dependencies: BTreeSet<ModuleIdentity>,
    kind: ProducerKind,
}

enum ProducerKind {
    Core,
    Registered { prelude: bool },
}

impl AnalysisDatabase {
    /// Replaces explicit module import scopes. An entry replaces all defaults for its
    /// importer. Inline children inherit their enclosing scope unless explicitly selected;
    /// separately supplied documents do not inherit by logical path prefix.
    /// Existing snapshots keep their selections. Scopes grant no implementation authority.
    pub fn set_import_environment(&mut self, environment: ImportEnvironment) {
        self.import_environment = environment;
        self.environment_fingerprint.take();
    }

    pub(super) fn prepare_legacy_inputs(
        &mut self,
        files: &mut BTreeMap<FileId, PreparedSource>,
        packages: &PackageEnvironment,
        cancel: &CancellationToken,
    ) -> Result<Option<Arc<LibraryPaths>>, AnalysisError> {
        if self.native_modules.is_empty() && self.import_environment.modules.is_empty() {
            return Ok(None);
        }
        let paths = Arc::new(
            LibraryPaths::new(&self.native_modules, &self.core).with_importers(
                &self.native_modules,
                &self.import_environment,
                packages,
                &self.native_packages,
            ),
        );
        if !self.native_modules.is_empty() {
            for lowered in self.attach_registered_modules(&paths, cancel)? {
                cancel.check()?;
                if files.values().any(|file| {
                    file.lowered.source.module_identity() == lowered.source.module_identity()
                }) {
                    return Err(DeclarationError(
                        "bundled module conflicts with registered provider".into(),
                    )
                    .into());
                }
                if files
                    .insert(
                        lowered.source.id(),
                        PreparedSource {
                            parsed: ParsedModule::structured(),
                            lowered,
                        },
                    )
                    .is_some()
                {
                    return Err(DeclarationError(
                        "bundled file conflicts with registered provider".into(),
                    )
                    .into());
                }
            }
        }
        Ok(Some(paths))
    }

    fn attach_registered_modules(
        &mut self,
        paths: &Arc<LibraryPaths>,
        cancel: &CancellationToken,
    ) -> Result<Vec<Arc<LoweredModule>>, AnalysisError> {
        if self
            .native_files
            .get()
            .is_some_and(|files| !files.matches_paths(paths))
        {
            self.native_files.take();
        }
        if let Some(files) = self.native_files.get() {
            let attached = files.attach(cancel);
            cancel.check()?;
            return Ok(attached?);
        }
        let modules = adoption::adopt(&self.native_modules, &self.definitions, cancel);
        cancel.check()?;
        let prepared = NativeFiles::new(modules?, paths.clone(), &self.source_root, cancel);
        cancel.check()?;
        let prepared = prepared?;
        let attached = prepared.attach(cancel);
        cancel.check()?;
        let attached = attached?;
        self.native_files
            .set(prepared)
            .expect("single native analysis owner");
        Ok(attached)
    }

    pub(super) fn legacy_import_scopes<'a>(
        &self,
        modules: impl IntoIterator<Item = &'a LoweredModule>,
        packages: &PackageEnvironment,
        paths: &LibraryPaths,
        cancel: &CancellationToken,
    ) -> Result<ImportEnvironment, AnalysisError> {
        let mut declared = BTreeMap::new();
        let mut documents = BTreeMap::new();
        for module in modules {
            cancel.check()?;
            let source = module.source.as_ref();
            declared.insert(source.module_identity(), module);
            documents.insert((source.origin_id(), source.module_identity()), source);
        }
        let mut producers = BTreeMap::new();
        let adopted = self.definitions.snapshot();
        for metadata in &self.native_modules {
            cancel.check()?;
            let input = metadata.records();
            let Some(lowered) = declared.get(&input.identity) else {
                continue;
            };
            let dependencies = api::dependencies(metadata, lowered, &adopted, cancel);
            cancel.check()?;
            producers.insert(
                &input.identity,
                Producer {
                    dependencies: dependencies?,
                    kind: ProducerKind::Registered {
                        prelude: input.prelude,
                    },
                },
            );
        }
        for source in self.core.iter() {
            cancel.check()?;
            let owner = source.module_identity();
            let resource = core_source::resource(owner).expect("bundled core owner");
            producers.insert(
                owner,
                Producer {
                    dependencies: resource
                        .dependencies
                        .iter()
                        .map(|name| core_source::identity(name))
                        .collect(),
                    kind: ProducerKind::Core,
                },
            );
        }
        let mut environment = self.import_environment.clone();
        // Within one physical document path order puts a parent before its inline children.
        for (&(origin, identity), source) in &documents {
            cancel.check()?;
            if environment.modules.contains_key(identity) {
                continue;
            }
            let inherited = inline_parent(source)
                .filter(|parent| documents.contains_key(&(origin, parent)))
                .and_then(|parent| environment.scope(&parent));
            let scope = match inherited {
                Some(scope) => scope.clone(),
                None => default_scope(identity, packages, paths, &producers, cancel)?,
            };
            environment.modules.insert(identity.clone(), scope);
        }
        let declared_packages: BTreeSet<_> = declared.keys().map(|id| &id.package).collect();
        for (owner, scope) in &environment.modules {
            cancel.check()?;
            for (alias, target) in &scope.packages.dependency_aliases {
                if !is_package_alias(alias) {
                    return Err(DeclarationError(format!("invalid package binding {alias}")).into());
                }
                if !declared_packages.contains(target) {
                    return Err(DeclarationError(format!(
                        "missing package {} of {owner}",
                        target.0
                    ))
                    .into());
                }
            }
            for target in scope.dependencies.iter().chain(&scope.preludes) {
                cancel.check()?;
                if !declared.contains_key(target) {
                    return Err(DeclarationError(format!(
                        "missing dependency {target} of {owner}"
                    ))
                    .into());
                }
            }
        }
        Ok(environment)
    }
}

fn inline_parent(source: &SourceFile) -> Option<ModuleIdentity> {
    source.inline_range()?;
    let mut parent = source.module_identity().clone();
    parent.path.pop()?;
    Some(parent)
}

fn default_scope(
    identity: &ModuleIdentity,
    packages: &PackageEnvironment,
    paths: &LibraryPaths,
    producers: &BTreeMap<&ModuleIdentity, Producer>,
    cancel: &CancellationToken,
) -> Result<ModuleScope, AnalysisError> {
    let mut scope = ModuleScope {
        packages: packages
            .scope(&identity.package)
            .cloned()
            .unwrap_or_default(),
        ..Default::default()
    };
    let producer = producers.get(identity);
    if let Some(producer) = producer {
        scope.dependencies.clone_from(&producer.dependencies);
        if matches!(producer.kind, ProducerKind::Registered { .. })
            && let Some(selected) = paths.package_scope(identity)
        {
            scope.packages = selected.clone();
            for owner in &scope.dependencies {
                if let Some(core) = core_source::resource(owner)
                    && !selected
                        .dependency_aliases
                        .values()
                        .any(|target| target == &owner.package)
                {
                    scope
                        .packages
                        .dependency_aliases
                        .entry(core.package_alias.into())
                        .or_insert_with(|| owner.package.clone());
                }
            }
            return Ok(scope);
        }
    } else {
        for (&owner, producer) in producers {
            cancel.check()?;
            // Language constructs implicitly reference bundled core; registered names
            // alone do not create dependency edges.
            match producer.kind {
                ProducerKind::Core => {
                    scope.dependencies.insert(owner.clone());
                }
                ProducerKind::Registered { prelude: true } => {
                    scope.preludes.insert(owner.clone());
                }
                ProducerKind::Registered { prelude: false } => {}
            }
            if let Some(alias) = source_package_alias(&owner.package)
                && is_package_alias(&alias)
            {
                scope
                    .packages
                    .dependency_aliases
                    .entry(alias)
                    .or_insert_with(|| owner.package.clone());
            }
        }
    }
    // Project defaults expose the supplied libraries. A producer's default spellings
    // cover its own package and the packages its declaration closure selects.
    for (alias, package) in paths.bindings() {
        cancel.check()?;
        if producer.is_some()
            && package != &identity.package
            && !scope.dependencies.iter().any(|id| &id.package == package)
        {
            continue;
        }
        if let Some(previous) = scope
            .packages
            .dependency_aliases
            .insert(alias.clone(), package.clone())
            && &previous != package
        {
            return Err(DeclarationError(format!("conflicting package binding {alias}")).into());
        }
    }
    Ok(scope)
}
