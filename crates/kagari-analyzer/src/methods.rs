use crate::{
    file::FileQueries,
    ide::{
        completion::{
            CallParameters, CompletionCandidate, CompletionKind, CompletionRelevance, Insertion,
            MethodApplication, callable_detail, candidate,
        },
        imports::traits::MethodImports,
    },
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_hir::hir::item::Item;
use kagari_sema::{
    aggregates::{
        CatalogView,
        implementations::{
            ImplementationSearchError, ImplementationSearchLimits, ImplementationSignature,
        },
    },
    callable::CallableSignature,
    declarations::{DeclarationId, Declarations},
    typeck::{GenericBounds, members},
    types::{NamedGenericParam, TyExt, TypeSubstitution},
};
use kagari_types::ty::{
    NominalTy, Ty, TyKind,
    substitution::{TypeTransformError, resolve_associated_outputs},
};

use std::collections::{HashMap, HashSet};

#[cfg(test)]
mod tests;

impl FileQueries<'_> {
    /// In-scope source methods available on a complete or incomplete receiver.
    /// Results retain declaration identities for snapshot documentation/navigation.
    pub fn method_completions(
        &self,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<CompletionCandidate>, Cancelled> {
        cancel.check()?;
        let Some(receiver) = self.member_receiver_type(offset) else {
            return Ok(Vec::new());
        };
        let catalog = self.facts().aggregates.scope(cancel)?;
        self.methods_for(&catalog, &receiver, offset, None, cancel)
    }

    pub(crate) fn methods_for(
        &self,
        catalog: &CatalogView<'_>,
        receiver: &Ty,
        offset: usize,
        import: Option<&mut MethodImports<'_>>,
        cancel: &CancellationToken,
    ) -> Result<Vec<CompletionCandidate>, Cancelled> {
        match self.collect_methods(catalog, receiver, offset, import, cancel) {
            Ok(candidates) => {
                cancel.check()?;
                Ok(candidates)
            }
            Err(ImplementationSearchError::Cancelled) => Err(Cancelled),
            Err(ImplementationSearchError::LimitExceeded) => Ok(Vec::new()),
        }
    }

    pub(crate) fn trait_may_apply(
        &self,
        catalog: &CatalogView<'_>,
        receiver: &Ty,
        target: &DefinitionId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        if receiver.is_unresolved() {
            return Ok(true);
        }
        let mut pending = Vec::new();
        match self
            .method_bounds(catalog, offset, cancel)
            .and_then(|bounds| {
                members::interfaces(
                    catalog,
                    receiver,
                    Some(target),
                    &bounds,
                    Some(&mut pending),
                    cancel,
                )
            }) {
            Ok(hits) => Ok(!hits.is_empty() || !pending.is_empty()),
            Err(ImplementationSearchError::LimitExceeded) => Ok(true),
            Err(ImplementationSearchError::Cancelled) => Err(Cancelled),
        }
    }

    pub(crate) fn method_bounds(
        &self,
        catalog: &CatalogView<'_>,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<GenericBounds, ImplementationSearchError> {
        let facts = self.facts();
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
        catalog.expanded_bounds(assumptions, cancel)
    }

    // Debug may be satisfied by automatic formatting even when a conditional
    // implementation does not apply. Only the trait is recorded on the call.
    pub(crate) fn selects_debug(
        &self,
        header: &ImplementationSignature,
        receiver: &Ty,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        let catalog = self.facts().aggregates.scope(cancel)?;
        let bounds = match self.method_bounds(&catalog, offset, cancel) {
            Ok(bounds) => bounds,
            Err(ImplementationSearchError::Cancelled) => return Err(Cancelled),
            Err(ImplementationSearchError::LimitExceeded) => return Ok(false),
        };
        Ok(
            explicit_implementation(&catalog, &header.trait_type, receiver, &bounds, cancel)?
                .is_some_and(|selected| selected.id == header.id),
        )
    }

    fn collect_methods(
        &self,
        catalog: &CatalogView<'_>,
        receiver: &Ty,
        offset: usize,
        import: Option<&mut MethodImports<'_>>,
        cancel: &CancellationToken,
    ) -> Result<Vec<CompletionCandidate>, ImplementationSearchError> {
        if receiver.is_unresolved() {
            return Ok(Vec::new());
        }
        let facts = self.facts();
        let expanded = self.method_bounds(catalog, offset, cancel)?;
        let assumptions = &expanded;
        let query = members::MemberQuery {
            aggregates: catalog,
            receiver,
            assumptions,
            cancel,
        };
        let mut candidates = Vec::new();
        let mut inherent_names = HashSet::new();
        let mut ambiguous = HashSet::new();
        for method in catalog.inherent_methods_for(receiver, cancel) {
            let method = method.map_err(|_| ImplementationSearchError::Cancelled)?;
            let function = &method.function;
            let Some(mut substitution) = query
                .inherent_method_substitution(method, facts.lowered.source.module_identity())?
            else {
                continue;
            };
            if !inherent_names.insert(function.name.as_str()) {
                ambiguous.insert(function.name.as_str());
            }
            for parameter in &function.generic_params {
                substitution
                    .entry(parameter.identity())
                    .or_insert(Ty::unknown());
            }
            if !query.bounds_allow(&function.bounds, &substitution, None, true)? {
                continue;
            }
            substitution.retain(|_, ty| !ty.is_unresolved());
            let mut item = candidate(&method.site, CompletionKind::Method);
            item.relevance = CompletionRelevance::Local;
            candidates.push(
                method_detail(
                    item,
                    (function.parameters().skip(1), function.return_type()),
                    (&function.generic_params, &function.bounds),
                    facts.declarations,
                    &substitution,
                    None,
                    cancel,
                )
                .map_err(|_| ImplementationSearchError::Cancelled)?,
            );
        }
        candidates.retain(|item| !ambiguous.contains(item.label.as_str()));
        self.collect_trait_methods(&query, &inherent_names, import, &mut candidates)?;
        let mut identities = HashSet::new();
        candidates.retain(|candidate| {
            identities.insert((
                candidate.declaration.clone(),
                candidate
                    .trait_import
                    .as_ref()
                    .map(|(route, _)| route.path.clone()),
            ))
        });
        candidates.sort_by(|a, b| a.label.cmp(&b.label));
        Ok(candidates)
    }

    fn collect_trait_methods(
        &self,
        query: &members::MemberQuery<'_>,
        inherent_names: &HashSet<&str>,
        mut import: Option<&mut MethodImports<'_>>,
        candidates: &mut Vec<CompletionCandidate>,
    ) -> Result<(), ImplementationSearchError> {
        let facts = self.facts();
        let scope = query.method_trait_scope(&facts.names.imports)?;
        let &members::MemberQuery {
            aggregates: catalog,
            receiver,
            assumptions,
            cancel,
        } = query;
        let mut surfaces = Vec::new();
        let mut scoped_names = HashSet::new();
        let mut ambiguous = HashSet::new();
        let mut missing_counts = HashMap::new();
        let mut needs_call = Vec::new();
        let interfaces = members::interfaces(
            catalog,
            receiver,
            None,
            assumptions,
            Some(&mut needs_call),
            cancel,
        )?;
        let needs_call: HashSet<_> = needs_call.into_iter().collect();
        for id in &needs_call {
            if scope.allows(id)
                && let Some(contract) = catalog.trait_(id)
            {
                for method in &contract.methods {
                    cancel
                        .check()
                        .map_err(|_| ImplementationSearchError::Cancelled)?;
                    if method
                        .params
                        .first()
                        .is_some_and(|param| param.name == "self")
                    {
                        scoped_names.insert(method.name.as_str());
                        ambiguous.insert(method.name.as_str());
                    }
                }
            }
        }
        for interface in interfaces {
            let Some(contract) = catalog.trait_(&interface.declaration) else {
                continue;
            };
            let in_scope = scope.allows(&contract.id);
            if !in_scope && (import.is_none() || needs_call.contains(&contract.id)) {
                continue;
            }
            let mut methods = Vec::new();
            // Lookup counts distinct (method, applied interface) pairs before
            // checking bounds. Sema has already merged repeated interface paths.
            // Each missing trait would be imported independently.
            for method in &contract.methods {
                cancel
                    .check()
                    .map_err(|_| ImplementationSearchError::Cancelled)?;
                let name = method.name.as_str();
                if inherent_names.contains(name)
                    || !method.params.first().is_some_and(|p| p.name == "self")
                {
                    continue;
                }
                let rank = if in_scope {
                    if !scoped_names.insert(name) {
                        ambiguous.insert(name);
                    }
                    None
                } else {
                    let Some(rank) = import.as_deref_mut().and_then(|search| search.rank(name))
                    else {
                        continue;
                    };
                    *missing_counts.entry((&contract.id, name)).or_insert(0usize) += 1;
                    Some(rank)
                };
                methods.push((method, rank));
            }
            if !methods.is_empty() {
                surfaces.push((interface, contract, in_scope, methods));
            }
        }
        if let Some(search) = import.as_deref_mut() {
            search.claimed.extend(
                inherent_names
                    .iter()
                    .chain(&scoped_names)
                    .map(|name| (*name).to_owned()),
            );
        }
        for (interface, contract, in_scope, mut methods) in surfaces {
            let routes = if in_scope {
                methods.retain(|(method, _)| !ambiguous.contains(method.name.as_str()));
                Vec::new()
            } else {
                methods.retain(|(method, _)| {
                    let name = method.name.as_str();
                    !scoped_names.contains(name) && missing_counts[&(&contract.id, name)] == 1
                });
                if methods.is_empty() {
                    continue;
                }
                let Some(search) = import.as_deref_mut() else {
                    continue;
                };
                let routes = search
                    .find(catalog, &contract.id, cancel)
                    .map_err(|_| ImplementationSearchError::Cancelled)?;
                if routes.is_empty() {
                    continue;
                }
                routes
            };
            let implementation =
                explicit_implementation(catalog, &interface, receiver, assumptions, cancel)
                    .map_err(|_| ImplementationSearchError::Cancelled)?;
            for (method, rank) in methods {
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
                if !query.bounds_allow(&method.bounds, &substitution, Some(&interface), true)? {
                    continue;
                }
                substitution.retain(|_, ty| !ty.is_unresolved());
                let mut item = candidate(&method.declaration, CompletionKind::Method);

                if let Some(target) =
                    implementation.and_then(|implementation| implementation.methods.get(&method.id))
                {
                    item.declaration = Some(DeclarationId::Definition(target.clone()));
                    item.origin = None;
                }
                let parameters = method
                    .params
                    .iter()
                    .skip(1)
                    .map(|parameter| (parameter.name.as_str(), &parameter.ty));
                let item = method_detail(
                    item,
                    (parameters, &method.return_type),
                    (&method.generic_params, &method.bounds),
                    facts.declarations,
                    &substitution,
                    Some((&interface, receiver)),
                    cancel,
                )
                .map_err(|_| ImplementationSearchError::Cancelled)?;
                if let Some(rank) = rank {
                    for route in &routes {
                        let mut item = item.clone();
                        item.trait_import = Some((route.clone(), rank));
                        candidates.push(item);
                    }
                } else {
                    candidates.push(item)
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn explicit_implementation<'a>(
    catalog: &CatalogView<'a>,
    interface: &NominalTy,
    receiver: &Ty,
    assumptions: &GenericBounds,
    cancel: &CancellationToken,
) -> Result<Option<&'a ImplementationSignature>, Cancelled> {
    match catalog.concrete_interface_implementation(
        interface,
        receiver,
        assumptions,
        ImplementationSearchLimits {
            max_checks: 4096,
            max_depth: 64,
        },
        cancel,
    ) {
        Ok(Some((id, _))) => Ok(catalog.implementation_signature(&id)),
        Ok(None) | Err(ImplementationSearchError::LimitExceeded) => Ok(None),
        Err(ImplementationSearchError::Cancelled) => Err(Cancelled),
    }
}

pub(crate) fn method_detail<'a>(
    mut item: CompletionCandidate,
    signature: (impl Iterator<Item = (&'a str, &'a Ty)>, &Ty),
    (generics, bounds): (&[NamedGenericParam], &GenericBounds),
    declarations: &Declarations,
    substitution: &TypeSubstitution,
    interface: Option<(&NominalTy, &Ty)>,
    cancel: &CancellationToken,
) -> Result<CompletionCandidate, Cancelled> {
    let render_type = |ty: &Ty| {
        cancel.check()?;
        let applied = ty.substitute(substitution);
        if let Some((interface, receiver)) = interface
            && !interface.associated_types.is_empty()
            && applied.contains_projection()
        {
            match resolve_associated_outputs(&applied, interface, receiver, cancel) {
                Ok(resolved) => return Ok(resolved),
                Err(TypeTransformError::Cancelled) => return Err(Cancelled),
                Err(TypeTransformError::LimitExceeded | TypeTransformError::InvalidContract) => {}
            }
        }
        Ok(applied)
    };
    if !generics.is_empty() {
        item.application = Some(Box::new(MethodApplication {
            parameters: generics.to_vec(),
            bounds: bounds.clone(),
            receiver: substitution.clone(),
        }));
    }
    let (parameters, result) = signature;
    let parameters = parameters
        .map(|(name, declared)| render_type(declared).map(|ty| (name, declared, ty)))
        .collect::<Result<Vec<_>, _>>()?;
    let result = render_type(result)?;
    let display = |ty: &Ty| {
        ty.display_with(&|parameter| {
            generics
                .iter()
                .find(|generic| &generic.identity == parameter)
                .map(|generic| generic.name.as_str())
                .or_else(|| declarations.binder_name(parameter))
        })
    };
    item.detail = Some(callable_detail(
        display,
        // A receiver inferred from a call can be inaccessible by name.
        // Preserve a written Self for display and the applied type for checking.
        parameters.iter().map(|(name, declared, ty)| {
            let label = if matches!(declared.kind(), TyKind::SelfType(_)) {
                *declared
            } else {
                ty
            };
            (*name, label)
        }),
        &result,
    ));
    item.choice = Insertion::Invoke(CallParameters::Named(
        parameters
            .iter()
            .map(|(name, _, _)| (*name).to_owned())
            .collect(),
    ));
    item.ty = Some(Ty::new(TyKind::Function {
        params: parameters.into_iter().map(|(_, _, ty)| ty).collect(),
        result: Box::new(result),
    }));
    Ok(item)
}
