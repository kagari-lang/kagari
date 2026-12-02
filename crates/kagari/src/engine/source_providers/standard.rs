//! Select the optional standard library and bind the implementations to checked source.
use super::{InstalledBundle, KagariEngineBuilder};
use crate::{
    CompileResult,
    declaration_export::ModuleDecl,
    engine::source_bindings::{NativeBindings, NativeCallableContract, NativeTarget},
    error::EmbeddingError,
};
use kagari_common::{cancellation::CancellationToken, identity::metadata::DefinitionMetadata};
use kagari_runtime::{
    error::RuntimeError,
    native::{installation::source::HostRegistrations, storage::NativeStorage},
};
use kagari_source::package::PackageEnvironment;
use kagari_std_source::LIBRARY;
use kagari_stdlib::{
    io::OutputBindings,
    namespaces,
    source::{self, Binding, Target},
};
use std::collections::BTreeSet;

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
        let bundle = InstalledBundle {
            owners: bundled,
            aliases: LIBRARY.aliases(),
            prelude: LIBRARY
                .offered_preludes()
                .next()
                .transpose()
                .map_err(source_error)?,
        };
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
            .map(|(declaration, entries)| native_bindings(declaration, entries))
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

fn native_bindings(
    declaration: &ModuleDecl,
    entries: Vec<Binding>,
) -> CompileResult<NativeBindings<'_>> {
    let mut bindings = NativeBindings::new(declaration);
    if declaration.identity() == &namespaces::type_owner("Task") {
        bindings
            .bind_storage("Task", NativeStorage::task())
            .map_err(super::binding_error)?;
        bindings
            .bind_storage("TaskScope", NativeStorage::task_scope())
            .map_err(super::binding_error)?;
    }
    for entry in entries {
        let target = match &entry.target {
            Target::Function(name) => NativeTarget::Function { name },
            Target::Method { header, method } => NativeTarget::ImplMethod { header, method },
        };
        bindings
            .bind_contract(
                target,
                move |function, catalog| {
                    let (definitions, callable_requirements) = match entry.requirements {
                        Some(requirements) => requirements(function, catalog)?.into_parts(),
                        None => (function.definitions().clone(), Vec::new()),
                    };
                    DefinitionMetadata::checked(
                        definitions,
                        NativeCallableContract {
                            host_policy: entry.host_policy,
                            callable_requirements,
                            ..Default::default()
                        },
                        &CancellationToken::default(),
                    )
                    .map_err(source_runtime_error)
                },
                entry.pending,
            )
            .map_err(super::binding_error)?;
    }
    Ok(bindings)
}

fn source_error(error: impl ToString) -> EmbeddingError {
    EmbeddingError::Source {
        message: error.to_string(),
    }
}

fn source_runtime_error(error: impl ToString) -> RuntimeError {
    RuntimeError::metadata_conflict(error.to_string())
}
