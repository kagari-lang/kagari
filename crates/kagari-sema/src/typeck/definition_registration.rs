//! Register implementation-owned method identities after resolving trait headers.

use crate::{
    declarations::Declarations, resolver::resolved::ResolvedName, typeck::ModuleSignatures,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::references::{DefinitionReferenceError, check_cancel},
};
use kagari_hir::{imports::declared::DeclarationBudget, lower::LoweredModule};

/// Reserve the same member identity for explicit and omitted implementation methods.
///
/// Registration does not establish a default body or satisfy a required method.
/// Aggregate selection still checks the actual trait contract. Reserving every
/// declared member also works for imported declaration surfaces, before their
/// checked default bodies are available. Failure prevents signature publication.
pub(crate) fn implementation_members(
    lowered: &LoweredModule,
    declarations: &mut Declarations,
    signatures: &ModuleSignatures,
    budget: &mut DeclarationBudget,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    for (owner, interface, ..) in signatures.signature_facts().implementation_entries() {
        cancel
            .check()
            .map_err(|_| DefinitionReferenceError::Cancelled)?;
        let local = declarations
            .definition_target(&interface.declaration)
            .and_then(|target| match target {
                ResolvedName::Trait(id) => lowered
                    .module
                    .headers
                    .traits
                    .iter()
                    .find(|item| item.id == id),
                _ => None,
            });
        let local_methods = local
            .into_iter()
            .flat_map(|item| &item.methods)
            .filter_map(|method| {
                declarations
                    .definition(ResolvedName::Function(method.function))
                    .cloned()
            });
        let imported_methods = declarations
            .imported_types()
            .by_declaration(&interface.declaration)
            .into_iter()
            .filter(|_| local.is_none())
            .flat_map(|item| &item.trait_methods)
            .map(|method| method.declaration.clone());
        let mut methods = Vec::new();
        for method in local_methods.chain(imported_methods) {
            check_cancel(cancel)?;
            methods.push(method);
        }
        for method in methods {
            check_cancel(cancel)?;
            declarations.register_implicit_method(owner, &method, budget)?;
        }
    }
    cancel
        .check()
        .map_err(|_| DefinitionReferenceError::Cancelled)?;
    Ok(())
}
