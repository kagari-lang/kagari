//! Linked proofs borrow scoped native declarations directly from their catalog.
use crate::{error::RuntimeError, native::catalog::DeclarationCatalog};
use kagari_common::cancellation::CancellationToken;
use kagari_contract::types::proofs::{ProofCatalog, implementation::Implementation};
use kagari_types::{declaration::NativeDeclaration, ty::Ty};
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
        let implementations = self
            .implementations
            .entries()
            .filter(|(_, implementation)| implementation.trait_type.is_some())
            .collect::<Vec<_>>();
        let catalog = ProofCatalog::new(
            implementations
                .iter()
                .map(|(declaration, implementation)| Implementation::Native {
                    declaration,
                    implementation,
                })
                .chain(self.source_impls.values().map(Implementation::Interface))
                .collect(),
            [],
            self.traits.entries(),
            declarations.iter().copied(),
            &self.definitions(),
            cancel,
        )
        .map_err(|_| {
            RuntimeError::metadata_conflict(
                "native template defaults or selected calls differ from their declared contracts",
            )
        })?;
        for declaration in declarations {
            if let Some(receiver) = &declaration.concrete_result {
                let Ty::Trait(interface) = &declaration.function.return_type else {
                    return Err(RuntimeError::metadata_conflict(
                        "native concrete result requires an interface return",
                    ));
                };
                if !catalog
                    .constraints_hold(
                        receiver,
                        slice::from_ref(interface),
                        &declaration.function.bounds,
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
