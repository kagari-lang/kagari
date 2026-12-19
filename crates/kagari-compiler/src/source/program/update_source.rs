//! Validate source-owned provenance against the complete named inventory.

use crate::source::{
    admission::CheckedModule,
    provenance::update::{SourceBodyKind, SourceEvidence},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::references::{DefinitionReferenceError, check_cancel},
};
use kagari_exec::exec_types::named::{NamedContract, NamedDeclaration};
use std::collections::HashMap;

/// Require authored function/constant owners in the named declaration inventory.
/// Statics retain their separate owning contracts.
pub fn collect<'a>(
    module: &'a CheckedModule<'_>,
    inventory: &[NamedDeclaration],
    cancel: &CancellationToken,
) -> Result<&'a SourceEvidence, DefinitionReferenceError> {
    let evidence = module.provenance();
    check_cancel(cancel)?;
    let mut declarations = HashMap::new();
    for record in inventory {
        check_cancel(cancel)?;
        if declarations
            .insert(&record.declaration, &record.contract)
            .is_some()
        {
            return Err(DefinitionReferenceError::InvalidContract);
        }
    }
    for body in &evidence.bodies {
        check_cancel(cancel)?;
        if body.kind != SourceBodyKind::StaticInitializer
            && !matches!(
                (declarations.get(&body.declaration).copied(), body.kind),
                (Some(NamedContract::Constant(_)), SourceBodyKind::Constant)
                    | (
                        Some(NamedContract::Function(_)),
                        SourceBodyKind::Function
                            | SourceBodyKind::AsyncFunction
                            | SourceBodyKind::Native
                            | SourceBodyKind::Required
                    )
            )
        {
            return Err(DefinitionReferenceError::InvalidContract);
        }
    }
    Ok(evidence)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::lower::module_contract;
    use crate::tests::common::{compilation, program_ok};
    use kagari_base::cancellation::CancellationToken;

    #[test]
    fn source_adapter_checks_provenance_inventory_without_collecting_function_contents() {
        let program = program_ok(include_str!(
            "../../../tests/fixtures/updates/initializer-evidence.kgr"
        ));
        let input = compilation(&program);
        let module = input.module(input.root()).unwrap();
        let cancel = CancellationToken::default();
        assert_eq!(
            collect(module, &[], &cancel),
            Err(DefinitionReferenceError::InvalidContract)
        );
        let inventory = module_contract(module, &cancel).unwrap();
        let records = collect(module, &inventory.named_declarations, &cancel).unwrap();
        assert_eq!(records.initializers.len(), 1);
        let function = records
            .bodies
            .iter()
            .find(|body| {
                body.kind == SourceBodyKind::Function && body.declaration.name() == Some("unused")
            })
            .unwrap();
        assert!(function.tokens.is_empty());
        assert!(function.facts.is_empty());
        assert!(function.initializer.is_none());
    }
}
