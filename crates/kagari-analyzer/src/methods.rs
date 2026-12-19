use crate::file::FileQueries;
use kagari_hir::hir::item::Item;
use kagari_sema::{
    aggregates::implementations::ImplementationSearchLimits,
    declarations::DeclarationId,
    typeck::{GenericBounds, members},
    types::TypeSubstitution,
};
use kagari_types::ty::Ty;

use kagari_base::cancellation::CancellationToken;
use std::collections::HashSet;

#[cfg(test)]
mod tests;

/// A visible method candidate presented without executing or invoking it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionCandidate {
    /// Declaration selected from this file's checked aggregate catalog.
    pub declaration: DeclarationId,
    /// Source-facing method name to offer at the member access.
    pub name: String,
}

impl FileQueries<'_> {
    /// Source-declared methods available on a complete or incomplete receiver.
    /// Results retain declaration identities for snapshot documentation/navigation.
    pub fn method_completions(&self, offset: usize) -> Vec<CompletionCandidate> {
        let Some(receiver) = self.member_receiver_type(offset) else {
            return Vec::new();
        };
        if receiver.is_unresolved() {
            return Vec::new();
        }
        let facts = self.facts;
        let empty = GenericBounds::default();
        let assumptions = facts
            .typed
            .signatures()
            .functions()
            .iter()
            .filter_map(|function| {
                let span = facts
                    .lowered
                    .module
                    .item_site(Item::Function(function.id))
                    .full;
                (span.start <= offset && offset <= span.end)
                    .then_some((span.end - span.start, &function.bounds))
            })
            .min_by_key(|(length, _)| *length)
            .map(|(_, bounds)| bounds)
            .unwrap_or(&empty);
        let cancel = CancellationToken::default();
        let Ok(catalog) = facts.aggregates.scope(&cancel) else {
            return Vec::new();
        };
        let Ok(expanded) = catalog.expanded_bounds(assumptions, &cancel) else {
            return Vec::new();
        };
        let assumptions = &expanded;
        let query = members::MemberQuery {
            aggregates: &catalog,
            receiver: &receiver,
            assumptions,
            cancel: &cancel,
        };
        let mut candidates = Vec::new();
        let mut inherent_names = HashSet::new();
        for method in catalog.inherent_methods() {
            let function = &method.function;
            let mut substitution = match query
                .inherent_method_substitution(method, facts.lowered.source.module_identity())
            {
                Ok(Some(substitution)) => substitution,
                Ok(None) => continue,
                Err(_) => return Vec::new(),
            };
            inherent_names.insert(function.name.clone());
            for parameter in &function.generic_params {
                substitution
                    .entry(parameter.identity())
                    .or_insert(Ty::unknown());
            }
            match query.bounds_allow(&function.bounds, &substitution, None, true) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(_) => return Vec::new(),
            }
            candidates.push(CompletionCandidate {
                declaration: method.site.id.clone(),
                name: function.name.clone(),
            });
        }
        let Ok(scope) = query.method_trait_scope(&facts.names.imports) else {
            return Vec::new();
        };
        let Ok(interfaces) = members::interfaces(&catalog, &receiver, assumptions, &cancel) else {
            return Vec::new();
        };
        for interface in interfaces {
            if !scope.allows(&interface.declaration) {
                continue;
            }
            let Some(contract) = catalog.trait_(&interface.declaration) else {
                continue;
            };
            let implementation = catalog
                .concrete_interface_implementation(
                    &interface,
                    &receiver,
                    assumptions,
                    ImplementationSearchLimits {
                        max_checks: 4096,
                        max_depth: 64,
                    },
                    &cancel,
                )
                .ok()
                .flatten()
                .and_then(|(id, _)| catalog.implementation_signature(&id));
            for method in &contract.methods {
                if inherent_names.contains(&method.name)
                    || !method.params.first().is_some_and(|p| p.name == "self")
                {
                    continue;
                }
                let mut substitution: TypeSubstitution = contract
                    .generic_params
                    .iter()
                    .cloned()
                    .zip(interface.arguments.iter().cloned())
                    .collect();
                substitution.insert_receiver(contract.id.clone(), receiver.clone());
                for parameter in &method.generic_params {
                    substitution
                        .entry(parameter.identity())
                        .or_insert(Ty::unknown());
                }
                match query.bounds_allow(&method.bounds, &substitution, Some(&interface), true) {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(_) => return Vec::new(),
                }
                let declaration = implementation
                    .and_then(|implementation| implementation.methods.get(&method.id))
                    .unwrap_or(&method.id)
                    .clone();
                candidates.push(CompletionCandidate {
                    declaration: DeclarationId::Definition(declaration),
                    name: method.name.clone(),
                });
            }
        }
        let mut identities = HashSet::new();
        candidates.retain(|candidate| identities.insert(candidate.declaration.clone()));
        candidates.sort_by(|a, b| a.name.cmp(&b.name));
        candidates
    }
}
