//! Project one selected source closure into the editor's declaration publication.
use crate::{
    Engine, Error, Result,
    declaration_export::{self, ModuleDecl},
    engine::packages::PackageBuildInput,
    error::EmbeddingError,
};
use kagari_base::cancellation::CancellationToken;
use kagari_package::{manifest::DependencySource, project::ProjectInputs};
use kagari_source::declaration_tree::profile::PackageProjection;
#[cfg(feature = "std-modules")]
use kagari_stdlib::selection::StdModule;
use std::{collections::BTreeSet, path::Path};

impl Engine {
    /// Publish custom Host declarations and a sibling `std-profile.toml` for the editor.
    /// The profile records installed groups. Built-in source is supplied by the analyzer.
    /// Use a dedicated directory. A custom name prefixes the profile filename.
    /// Returns an error for invalid documents, a conflicting profile or an I/O failure.
    pub fn export_declarations(&self, dir: impl AsRef<Path>) -> Result<()> {
        let cancel = CancellationToken::default();
        let declarations = self.native_declarations(&cancel)?;
        // Evidence includes qualified type owners. Publish the same per-provider
        // bindings used by preparation, not the consumer's convenience aliases.
        let mut projection = PackageProjection {
            native_only: true,
            ..Default::default()
        };
        let packages = self.0.providers.package_environment();
        for owner in declarations
            .iter()
            .map(|d| d.identity().package())
            .collect::<BTreeSet<_>>()
        {
            if let Some(scope) = packages.scope(owner)
                && !scope.dependency_aliases.is_empty()
            {
                projection.imports.insert(
                    owner.clone(),
                    scope
                        .dependency_aliases
                        .iter()
                        .map(|(name, id)| (name.clone(), id.clone()))
                        .collect(),
                );
            }
        }
        self.publish_declarations(
            &declarations,
            dir.as_ref(),
            (!projection.imports.is_empty()).then_some(&projection),
            &cancel,
        )
    }

    /// Publish Native declarations, selected host sources and package bindings together.
    /// `member` is the workspace-relative key in `ProjectInputs::programs`.
    /// Use a dedicated declaration directory with exclusive write access.
    pub fn export_package_declarations(
        &self,
        project: &ProjectInputs,
        member: &str,
        output: &Path,
        cancel: &CancellationToken,
    ) -> Result<()> {
        cancel.check()?;
        let inputs = project
            .programs()
            .get(member)
            .ok_or_else(|| Error::Configuration(format!("unknown selected member {member:?}")))?;
        PackageBuildInput::require_normal(inputs)?;
        let session = self.source_session(Some("/"))?;
        let source = inputs
            .source_snapshot(&mut session.sources.borrow_mut(), cancel)
            .map_err(EmbeddingError::from)?;
        let prepared = session.prepare_for_root(
            source,
            &inputs.default_import_recipients(),
            Some(&inputs.root().family.package_id()),
            cancel,
        )?;
        let mut declarations = self.native_declarations(cancel)?;
        let mut projection = PackageProjection::default();
        for (selection, package) in inputs.packages() {
            cancel.check()?;
            let manifest = project.graph().packages()[selection].manifest();
            for (alias, dependency) in &manifest.dependencies {
                cancel.check()?;
                if let DependencySource::Host(key) = &dependency.source {
                    let target = package.dependencies()[alias].family.package_id();
                    if projection
                        .hosts
                        .insert(key.clone(), target.clone())
                        .is_some_and(|old| old != target)
                    {
                        return Err(Error::Configuration(format!("conflicting host key {key}")));
                    }
                }
            }
        }
        let hosts = projection.hosts.values().cloned().collect::<BTreeSet<_>>();
        for file in prepared.files() {
            cancel.check()?;
            let owner = file.module_identity();
            if hosts.contains(owner.package()) {
                declarations.push(
                    ModuleDecl::from_source(owner.clone(), file.text())
                        .map_err(|error| Error::Configuration(error.to_string()))?,
                );
            }
        }
        // Local manifest edges come from the editor's live workspace. Only
        // project installed provider imports and host-owned dependencies.
        let providers = &self.0.providers;
        for (owner, scope) in prepared.packages().scopes() {
            cancel.check()?;
            for (name, target) in &scope.dependency_aliases {
                cancel.check()?;
                if providers.owns_package(target) || hosts.contains(owner) {
                    projection
                        .imports
                        .entry(owner.clone())
                        .or_default()
                        .insert(name.clone(), target.clone());
                }
            }
        }
        self.publish_declarations(&declarations, output, Some(&projection), cancel)
    }

    fn native_declarations(&self, cancel: &CancellationToken) -> Result<Vec<ModuleDecl>> {
        let evidence = self.0.providers.host_declarations(cancel)?;
        self.0
            .providers
            .declarations()
            .map(|file| {
                cancel.check()?;
                let owner = file.module_identity();
                let mut text = evidence
                    .get(owner)
                    .map(|record| record.header())
                    .unwrap_or_default();
                text.push_str(file.text());
                ModuleDecl::from_source(owner.clone(), text)
                    .map_err(|error| Error::Configuration(error.to_string()))
            })
            .collect()
    }

    fn publish_declarations(
        &self,
        declarations: &[ModuleDecl],
        output: &Path,
        projection: Option<&PackageProjection>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        #[cfg(feature = "std-modules")]
        let groups: Vec<_> = self
            .0
            .providers
            .library_defaults()
            .selection
            .iter()
            .map(StdModule::name)
            .collect();
        #[cfg(not(feature = "std-modules"))]
        let groups = [];
        declaration_export::publish(declarations, output, Some(&groups), projection, cancel)
            .map_err(|error| {
                if cancel.check().is_err() {
                    Error::Cancelled
                } else {
                    Error::Declaration(Box::new(error))
                }
            })
    }
}
