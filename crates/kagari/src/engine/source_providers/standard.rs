//! Select the optional standard library and bind the implementations to checked source.
use super::InstalledBundle;
#[cfg(test)]
use super::{KagariEngineBuilder, bundled_bindings};
use crate::{CompileResult, error::EmbeddingError};
#[cfg(test)]
use crate::{declaration_export::ModuleDecl, engine::source_bindings::NativeBindings};
#[cfg(test)]
use kagari_base::cancellation::CancellationToken;
use kagari_base::identity::PackageId;
#[cfg(test)]
use kagari_runtime::native::installation::source::HostRegistrations;
#[cfg(test)]
use kagari_source::package::PackageEnvironment;
use kagari_std_source::LIBRARY;
#[cfg(test)]
use kagari_stdlib::{io::OutputBindings, source};
use std::collections::BTreeSet;

#[cfg(test)]
impl KagariEngineBuilder {
    /// Install the optional standard library. Supply I/O bindings only when the
    /// embedding has a sink. The prelude does not import its I/O names.
    pub fn install_standard_library(
        &mut self,
        output: Option<OutputBindings>,
        cancel: &CancellationToken,
    ) -> CompileResult<()> {
        self.install_standard_and_providers(
            output,
            &[],
            PackageEnvironment::default(),
            Vec::new(),
            HostRegistrations::default(),
            cancel,
        )
    }

    /// Seal authored providers together with the optional standard library. Only
    /// the bundled owners are added automatically to script captures; the caller
    /// selects its own providers by package edges as in `install_source_providers`.
    pub fn install_standard_and_providers(
        &mut self,
        output: Option<OutputBindings>,
        authored: &[ModuleDecl],
        packages: PackageEnvironment,
        bindings: Vec<NativeBindings<'_>>,
        host: HostRegistrations,
        cancel: &CancellationToken,
    ) -> CompileResult<()> {
        let modules = source::modules()
            .into_iter()
            .chain(output.map(source::output))
            .collect::<Vec<_>>();
        let bundled: BTreeSet<_> = modules
            .iter()
            .map(|module| module.identity.package().clone())
            .collect();
        for module in authored {
            if bundled.contains(module.identity().package()) {
                return Err(source_error(format!(
                    "provider shares a standard library owner: {}",
                    module.identity()
                )));
            }
        }
        let mut scopes = packages.scopes().clone();
        for owner in &bundled {
            let scope = scopes.entry(owner.clone()).or_default();
            if *scope != Default::default() {
                return Err(source_error(format!(
                    "provider shadows standard library package: {owner}"
                )));
            }
        }
        let packages = PackageEnvironment::from_projection(scopes).map_err(source_error)?;
        let bundle = InstalledBundle::with_standard_defaults(bundled)?;
        let mut declarations = Vec::with_capacity(modules.len() + authored.len());
        let mut entries = Vec::with_capacity(modules.len());
        for module in modules {
            declarations
                .push(ModuleDecl::from_source(module.identity, module.text).map_err(source_error)?);
            entries.push(module.bindings);
        }
        declarations.extend_from_slice(authored);
        let mut combined = declarations
            .iter()
            .zip(entries)
            .map(|(declaration, entries)| bundled_bindings(declaration, entries))
            .collect::<CompileResult<Vec<_>>>()?;
        combined.extend(bindings);
        self.install_provider_documents(
            &declarations,
            packages,
            combined,
            host,
            Some(bundle),
            cancel,
        )
    }
}

impl InstalledBundle {
    pub(super) fn with_standard_defaults(owners: BTreeSet<PackageId>) -> CompileResult<Self> {
        Ok(Self {
            owners,
            aliases: LIBRARY.aliases(),
            prelude: LIBRARY
                .offered_preludes()
                .next()
                .transpose()
                .map_err(source_error)?,
        })
    }
}

fn source_error(error: impl ToString) -> EmbeddingError {
    EmbeddingError::Source {
        message: error.to_string(),
    }
}
