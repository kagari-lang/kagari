//! Bind Rust implementations to authored Native declarations in a checked source capture.

mod signature;
mod target;
#[cfg(test)]
mod tests;

use crate::declaration_export::ModuleDecl;
use kagari_common::{
    cancellation::{CancellationToken, Cancelled},
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::{DefinitionId as DeclarationName, DefinitionIdError},
        map::DefinitionContext,
        mapping::{DefinitionMapper, DefinitionMappingError},
        metadata::DefinitionMetadata,
        scoped::{DefinitionReferences, RemapDefinitions},
        table::DefinitionId,
    },
};
use kagari_hir::{
    analysis::{
        AnalysisDatabase,
        error::AnalysisError,
        signatures::{FileSignatures, SignatureSnapshot},
    },
    compile_input::program::AdmissionError,
};
use kagari_runtime::{
    error::RuntimeError,
    native::{
        adapter::NativeAdapter, assembly::authoring::PendingBinding, binding::NativeResult,
        catalog::DeclarationCatalog, storage::NativeStorage,
    },
};
use kagari_source::{
    diagnostic::{Diagnostic, Severity},
    identity::{FileId, Revision},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use kagari_types::{
    callable::CallableImplementation,
    declaration::{
        FnDecl, NativeDeclaration, host::HostCallPolicy, path::NativePathOperation,
        requirement::NativeCallableRequirement,
    },
    reference::ReferenceAccess,
    ty::Ty,
};
use std::{collections::HashSet, fmt, mem};
use target::OwnedTarget;
use thiserror::Error;

/// An authored, local implementation, independent of its signature and Rust adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NativeTarget<'a> {
    /// A top-level `native fn`, not an imported or re-exported name.
    Function { name: &'a str },
    /// A `native fn` in a trait, not a required method or a Script default.
    TraitDefault {
        trait_name: &'a str,
        method: &'a str,
    },
    /// An explicit Native override or inherent method. `header` is the complete
    /// written impl header, from `impl` through any `where` clause, excluding
    /// attributes and the opening brace. Trivia is ignored, not token boundaries.
    ImplMethod { header: &'a str, method: &'a str },
}

/// A one-shot set of Rust implementations for the exact borrowed declaration.
///
/// Registering an adapter neither checks the source nor runs the adapter. The
/// SDK consumes this set when it prepares the provider installation.
pub struct NativeBindings<'a> {
    declaration: &'a ModuleDecl,
    entries: Vec<PendingTarget>,
    storage: Vec<(DeclarationName, NativeStorage)>,
}

impl fmt::Debug for NativeBindings<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NativeBindings")
            .field("module", self.declaration.identity())
            .field(
                "targets",
                &self
                    .entries
                    .iter()
                    .map(|entry| &entry.target)
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

type Configure = Box<
    dyn FnOnce(
        &DefinitionMetadata<FnDecl>,
        &DeclarationCatalog,
    ) -> NativeResult<DefinitionMetadata<NativeCallableContract>>,
>;

struct PendingTarget {
    target: OwnedTarget,
    configure: Option<Configure>,
    preparation: PendingBinding,
}

impl<'a> NativeBindings<'a> {
    pub fn new(declaration: &'a ModuleDecl) -> Self {
        Self {
            declaration,
            entries: Vec::new(),
            storage: Vec::new(),
        }
    }

    /// Borrows the source document that acquisition must select for these bindings.
    pub fn declaration(&self) -> &'a ModuleDecl {
        self.declaration
    }

    /// Register a real storage descriptor for a locally declared managed `native type`.
    /// The descriptor supplies no names, signatures, or permission to run code.
    pub fn bind_storage(&mut self, name: &str, storage: NativeStorage) -> Result<(), BindingError> {
        let target = DeclarationName::root(self.declaration.identity().clone())?.child(
            DefinitionKind::NativeType,
            name,
            0,
        )?;
        if self.storage.iter().any(|(existing, _)| existing == &target) {
            return Err(BindingError::DuplicateTarget {
                module: target.module().clone(),
                target: name.into(),
            });
        }
        self.storage.push((target, storage));
        Ok(())
    }

    pub(super) fn take_storage(&mut self) -> Vec<(DeclarationName, NativeStorage)> {
        mem::take(&mut self.storage)
    }

    /// Record an adapter without supplying a second Kagari signature.
    ///
    /// Returns an error for a duplicate selector or an invalid impl header.
    pub fn bind<M, R>(
        &mut self,
        target: NativeTarget<'_>,
        adapter: impl NativeAdapter<M, R> + 'static,
    ) -> Result<(), BindingError> {
        self.push(target, None, PendingBinding::implementation(adapter))
    }

    /// Defer configuration and preparation until the target has a checked signature.
    ///
    /// The configurator supplies only additional Host facts. Runtime validates
    /// those facts against the provider closure before running the pending factory.
    /// Returns an error for a duplicate selector or an invalid impl header.
    pub fn bind_contract(
        &mut self,
        target: NativeTarget<'_>,
        configure: impl FnOnce(
            &DefinitionMetadata<FnDecl>,
            &DeclarationCatalog,
        ) -> NativeResult<DefinitionMetadata<NativeCallableContract>>
        + 'static,
        preparation: PendingBinding,
    ) -> Result<(), BindingError> {
        self.push(target, Some(Box::new(configure)), preparation)
    }

    fn push(
        &mut self,
        target: NativeTarget<'_>,
        configure: Option<Configure>,
        preparation: PendingBinding,
    ) -> Result<(), BindingError> {
        let target = OwnedTarget::new(target)?;
        if self.entries.iter().any(|entry| entry.target == target) {
            return Err(BindingError::DuplicateTarget {
                module: self.declaration.identity().clone(),
                target: target.to_string(),
            });
        }
        self.entries.push(PendingTarget {
            target,
            configure,
            preparation,
        });
        Ok(())
    }
}

/// Host facts supplied independently of the checked Kagari signature.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct NativeCallableContract {
    pub host_policy: Option<HostCallPolicy>,
    /// Short Rust payload access required by a checked Native method.
    pub receiver_access: Option<ReferenceAccess>,
    /// A verified operation over an independently registered Host path.
    pub path_operation: Option<NativePathOperation>,
    /// Ordered operation slots. Repeating a requirement retains both slots.
    pub callable_requirements: Vec<NativeCallableRequirement>,
    pub concrete_result: Option<Ty>,
}

impl DefinitionReferences for NativeCallableContract {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionMappingError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionMappingError> {
        self.callable_requirements
            .visit_definition_ids(visit, cancel)?;
        if let Some(operation) = &self.path_operation {
            operation.visit_definition_ids(visit, cancel)?;
        }
        if let Some(result) = &self.concrete_result {
            result.visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

impl RemapDefinitions for NativeCallableContract {
    fn remap_definitions(
        &self,
        mapper: &mut DefinitionMapper<'_>,
    ) -> Result<Self, DefinitionMappingError> {
        Ok(Self {
            host_policy: self.host_policy.clone(),
            receiver_access: self.receiver_access,
            path_operation: self
                .path_operation
                .as_ref()
                .map(|operation| operation.remap_definitions(mapper))
                .transpose()?,
            callable_requirements: self.callable_requirements.remap_definitions(mapper)?,
            concrete_result: self
                .concrete_result
                .as_ref()
                .map(|result| result.remap_definitions(mapper))
                .transpose()?,
        })
    }
}

/// A pending binding could not be associated with a checked provider declaration.
#[derive(Debug, Error)]
pub enum BindingError {
    #[error("expected an impl header beginning with `impl`: `{0}`")]
    InvalidImplHeader(String),
    #[error("provider source `{0}` is missing or differs from the captured declaration")]
    CaptureMismatch(ModuleIdentity),
    #[error("invalid provider signature in `{module}`: {diagnostic}")]
    InvalidProvider {
        module: ModuleIdentity,
        diagnostic: Box<Diagnostic>,
    },
    #[error("no local declaration matches {target} in `{module}`")]
    MissingTarget {
        module: ModuleIdentity,
        target: String,
    },
    #[error("more than one local declaration matches {target} in `{module}`")]
    AmbiguousTarget {
        module: ModuleIdentity,
        target: String,
    },
    #[error("{target} in `{module}` is not an authored Native implementation")]
    NotNative {
        module: ModuleIdentity,
        target: String,
    },
    #[error("duplicate binding for {target} in `{module}`")]
    DuplicateTarget {
        module: ModuleIdentity,
        target: String,
    },
    #[error("missing or incomplete checked signature for {target} in `{module}`")]
    InvalidSignature {
        module: ModuleIdentity,
        target: String,
    },
    #[error("invalid checked signature for {target} in `{module}`: {error:?}")]
    CheckedSignature {
        module: ModuleIdentity,
        target: String,
        error: Box<AdmissionError>,
    },
    #[error("source binding preparation cancelled")]
    Cancelled,
    #[error(transparent)]
    Analysis(#[from] AnalysisError),
    #[error(transparent)]
    Identity(#[from] DefinitionMappingError),
    #[error(transparent)]
    DeclarationName(#[from] DefinitionIdError),
    #[error(transparent)]
    Contract(#[from] Box<RuntimeError>),
}

impl From<Cancelled> for BindingError {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

/// Check bindings against the exact provider capture, not future callers' sources.
/// Checking and target selection share one request: different package projections
/// can retain the same physical file revisions while resolving names differently.
pub(super) fn check_bindings(
    analysis: &mut AnalysisDatabase,
    source: SourceSnapshot,
    bindings: Vec<NativeBindings<'_>>,
    cancel: &CancellationToken,
) -> Result<(SignatureSnapshot, Vec<CheckedNativeBinding>), BindingError> {
    let captured = bindings
        .iter()
        .map(|bindings| {
            cancel.check()?;
            CapturedModuleDecl::new(bindings.declaration, &source)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let providers = analysis.signatures(source, cancel)?;
    for file in providers.declaration_snapshot().files() {
        cancel.check()?;
        let checked = providers.file(file.source().id()).ok_or_else(|| {
            BindingError::CaptureMismatch(file.source().module_identity().clone())
        })?;
        if let Some(diagnostic) = checked
            .diagnostics()
            .iter()
            .find(|d| d.severity == Severity::Error)
        {
            return Err(BindingError::InvalidProvider {
                module: file.source().module_identity().clone(),
                diagnostic: Box::new(diagnostic.clone()),
            });
        }
    }

    let mut checked = Vec::new();
    let mut seen = HashSet::new();
    for (captured, bindings) in captured.into_iter().zip(bindings) {
        cancel.check()?;
        let file = captured.checked_file(&providers)?;
        for entry in bindings.entries {
            cancel.check()?;
            let selected = entry.target.select(file, cancel)?;
            let declaration = signature::project(file, &entry.target, &selected, cancel)?;
            let CallableImplementation::Native(id) = declaration.records().implementation else {
                unreachable!("checked native binding")
            };
            if !seen.insert(id) {
                return Err(BindingError::DuplicateTarget {
                    module: captured.declaration.identity().clone(),
                    target: entry.target.to_string(),
                });
            }
            checked.push(CheckedNativeBinding {
                declaration,
                configure: entry.configure,
                preparation: entry.preparation,
            });
        }
    }
    cancel.check()?;
    Ok((providers, checked))
}

struct CapturedModuleDecl<'a> {
    declaration: &'a ModuleDecl,
    file: FileId,
    revision: Revision,
    source_revision: Revision,
}

impl<'a> CapturedModuleDecl<'a> {
    fn new(declaration: &'a ModuleDecl, source: &SourceSnapshot) -> Result<Self, BindingError> {
        let file = source
            .module(declaration.identity())
            .filter(|file| matches_declaration(file, declaration))
            .ok_or_else(|| BindingError::CaptureMismatch(declaration.identity().clone()))?;
        Ok(Self {
            declaration,
            file: file.id(),
            revision: source.revision(),
            source_revision: file.revision(),
        })
    }

    fn checked_file<'p>(
        &self,
        providers: &'p SignatureSnapshot,
    ) -> Result<&'p FileSignatures, BindingError> {
        providers
            .file(self.file)
            .filter(|file| {
                providers.revision() == self.revision
                    && file.source().revision() == self.source_revision
                    && matches_declaration(file.source(), self.declaration)
            })
            .map(AsRef::as_ref)
            .ok_or_else(|| BindingError::CaptureMismatch(self.declaration.identity().clone()))
    }
}

fn matches_declaration(file: &SourceFile, declaration: &ModuleDecl) -> bool {
    file.module_identity() == declaration.identity()
        && file.inline_range().is_none()
        && file.text() == declaration.text()
}

/// A checked source target. No Host metadata has been configured and no factory has run.
pub(super) struct CheckedNativeBinding {
    declaration: DefinitionMetadata<FnDecl>,
    configure: Option<Configure>,
    preparation: PendingBinding,
}

impl CheckedNativeBinding {
    /// Adopt into the Runtime batch's definition context before configuring Host facts.
    /// `catalog` is the selected provider catalog from that context. The result is
    /// input to Runtime sealing, not authority to run a factory or install a callback.
    pub(super) fn configure(
        self,
        context: &DefinitionContext,
        catalog: &DeclarationCatalog,
        cancel: &CancellationToken,
    ) -> Result<ConfiguredNativeBinding, BindingError> {
        cancel.check()?;
        let declaration = self.declaration.import_into(context, cancel)?;
        let contract = match self.configure {
            Some(configure) => configure(&declaration, catalog)
                .map_err(Box::new)?
                .import_into(context, cancel)?
                .into_records(),
            None => NativeCallableContract::default(),
        };
        let mut function = declaration.into_records();
        function.host_policy = contract.host_policy;
        function.method_policy.receiver_access = contract.receiver_access;
        let CallableImplementation::Native(declaration) = function.implementation else {
            unreachable!("checked native binding")
        };
        let declaration = DefinitionMetadata::checked(
            context.snapshot(),
            NativeDeclaration {
                declaration,
                function,
                path_operation: contract.path_operation,
                concrete_result: contract.concrete_result,
                callable_requirements: contract.callable_requirements,
            },
            cancel,
        )?;
        Ok(ConfiguredNativeBinding {
            declaration,
            preparation: self.preparation,
        })
    }
}

/// The authored target and Host facts, still awaiting Runtime's sealed preparation.
/// Inherited defaults are not additional bindings. Runtime can lower a private
/// default template while passing the original authored signature to its adapter.
pub(super) struct ConfiguredNativeBinding {
    pub(super) declaration: DefinitionMetadata<NativeDeclaration>,
    pub(super) preparation: PendingBinding,
}
