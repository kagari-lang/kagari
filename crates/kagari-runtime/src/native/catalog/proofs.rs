//! Linked proofs borrow exact native declarations directly from their catalog.
use crate::{error::RuntimeError, native::catalog::DeclarationCatalog};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    declarations::NativeDeclaration,
    exec_types::proofs::{ProofCatalog, implementation::Implementation},
};
use kagari_types::ty::TyKind;
use std::slice;

impl DeclarationCatalog {
    pub(crate) fn validate_callable_contracts(&self) -> Result<(), RuntimeError> {
        self.validate_callable_contracts_with([], &CancellationToken::default())
    }

    /// Additional preparation templates are checked but are not executable declarations.
    pub(crate) fn validate_callable_contracts_with<'a>(
        &'a self,
        templates: impl IntoIterator<Item = &'a NativeDeclaration>,
        cancel: &CancellationToken,
    ) -> Result<(), RuntimeError> {
        let declarations = self
            .declarations
            .values()
            .chain(templates)
            .collect::<Vec<_>>();
        let catalog = ProofCatalog::new(
            self.implementations
                .iter()
                .filter(|(_, implementation)| implementation.trait_type.is_some())
                .map(|(declaration, implementation)| Implementation::Native {
                    declaration,
                    implementation,
                })
                .chain(self.source_impls.values().map(Implementation::Interface))
                .collect(),
            [],
            self.traits
                .iter()
                .map(|(id, contract)| (id.clone(), contract)),
            declarations.iter().copied(),
            cancel,
        )
        .map_err(|_| {
            RuntimeError::metadata_conflict(
                "native template defaults or selected calls differ from their declared contracts",
            )
        })?;
        for declaration in declarations {
            if let Some(receiver) = &declaration.concrete_result {
                let TyKind::Trait(interface) = declaration.function.signature.return_type.kind()
                else {
                    return Err(RuntimeError::metadata_conflict(
                        "native concrete result requires an interface return",
                    ));
                };
                if !catalog
                    .constraints_hold(
                        receiver,
                        slice::from_ref(interface),
                        &declaration.function.signature.bounds,
                        cancel,
                    )
                    .map_err(|_| RuntimeError::metadata_conflict("invalid native result proof"))?
                {
                    return Err(RuntimeError::metadata_conflict(
                        "native concrete result does not implement its return interface",
                    ));
                }
            }
        }
        Ok(())
    }
}
