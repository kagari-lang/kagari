//! Semantic module checks shared by declaration sealing and native preparation.
//! These operations inspect complete contracts only; they never prepare adapters.
use crate::{
    error::RuntimeError,
    native::{binding::NativeResult, catalog::DeclarationCatalog},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_contract::declarations::{
    NativeDeclaration, applications::ApplicationValidator, module::ModuleDecl,
};

impl DeclarationCatalog {
    /// Validate local shape and ownership in this catalog's scope. The module may
    /// supply local constructor records not yet inserted into the catalog.
    pub(crate) fn validate_module_shape(&self, module: &ModuleDecl) -> NativeResult<()> {
        let owners = self.receiver_owners(Some(module))?;
        module.validate(&|ty| owners.owner(ty)).map_err(conflict)
    }

    /// Validate declarations against the complete available catalog and return
    /// their native projection. Binding coverage, storage adapters and linked
    /// implementation/default proofs remain separate checks at their owners.
    pub(crate) fn validate_module_declarations(
        &self,
        module: &ModuleDecl,
    ) -> NativeResult<Vec<NativeDeclaration>> {
        self.validate_module_shape(module)?;
        for target in module.exports.values() {
            self.checked_export_owner(target)?;
        }
        let cancel = CancellationToken::default();
        let applications = ApplicationValidator::new(
            &cancel,
            |id| self.traits.get(id),
            |id| {
                self.types
                    .get(id)
                    .map(|ty| (ty.kind, ty.generic_params.len()))
            },
        );
        applications
            .for_registration(&|_, _, _| false)
            .module(module)
            .map_err(|error| {
                conflict(format!("{}: type applications: {error:?}", module.identity))
            })?;
        module.native_declarations().map_err(conflict)
    }

    /// Resolve an exported type/trait or enum variant to its declared owner.
    /// Constructing a name alone is not evidence that the export exists.
    pub(crate) fn checked_export_owner(&self, target: &DefinitionId) -> NativeResult<DefinitionId> {
        let owner = if target.kind() == Some(DefinitionKind::Variant) {
            target
                .parent()
                .ok_or_else(|| conflict("export variant has no owner"))?
        } else {
            target
        };
        let exists = match owner.kind() {
            Some(DefinitionKind::Trait) if owner == target => self.traits.contains_key(target),
            Some(kind) => self.types.get(owner).is_some_and(|ty| {
                ty.kind.definition_kind() == kind
                    && (owner == target
                        || kind == DefinitionKind::Enum
                            && target.occurrence() == Some(0)
                            && ty
                                .variants
                                .iter()
                                .any(|variant| target.name() == Some(&variant.name)))
            }),
            _ => false,
        };
        if !exists {
            return Err(conflict(
                "re-export target is not declared by an available provider",
            ));
        }
        Ok(owner.clone())
    }
}

fn conflict(error: impl ToString) -> RuntimeError {
    RuntimeError::metadata_conflict(error.to_string())
}
