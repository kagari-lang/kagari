use crate::{
    file::FileQueries,
    ide::{
        completion::{
            CallParameters, CompletionCandidate, CompletionKind, CompletionRelevance, Insertion,
            MethodApplication, callable_detail, candidate,
        },
        imports::traits::MethodImports,
        visibility::{hidden_types, redacted},
    },
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_hir::hir::item::Item;
use kagari_sema::{
    aggregates::{
        CatalogView, InherentMethodSignature,
        implementations::{
            ImplementationSearchError, ImplementationSearchLimits, ImplementationSignature,
        },
    },
    callable::CallableSignature,
    db::ModuleView,
    declarations::{DeclarationId, Declarations},
    typeck::{
        GenericBounds,
        members::{self, MemberQuery},
    },
    types::{NamedGenericParam, TyExt, TypeSubstitution},
};
use kagari_types::ty::{
    NominalTy, Ty, TyKind,
    substitution::{TypeTransformError, resolve_associated_outputs},
};

use std::collections::{HashMap, HashSet};

#[cfg(test)]
mod tests;

struct Inherent<'a> {
    method: &'a InherentMethodSignature,
    substitution: TypeSubstitution,
}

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

    // Keep claimed names even when a bound or a competing specialization
    // prevents showing an item. A trait method must not take its place.
    fn inherent_items<'a>(
        &self,
        query: &MemberQuery<'a>,
        original: &MemberQuery<'_>,
    ) -> Result<HashMap<&'a str, Option<Inherent<'a>>>, ImplementationSearchError> {
        let mut result = HashMap::new();
        let importer = self.module.identity();
        for method in query
            .aggregates
            .inherent_methods_for(query.receiver, query.cancel)
        {
            let method = method.map_err(|_| ImplementationSearchError::Cancelled)?;
            let function = &method.function;
            let label = function.name.as_str();

            let Some(mut substitution) = query.inherent_method_substitution(method, importer)?
            else {
                if original.receiver.is_unresolved()
                    && original.inherent_method_may_apply(method, importer)?
                {
                    result.insert(label, None);
                }
                continue;
            };
            if result.insert(label, None).is_some() {
                continue;
            }
            for parameter in &function.generic_params {
                substitution
                    .entry(parameter.identity())
                    .or_insert_with(Ty::unknown);
            }
            if query.bounds_allow(&function.bounds, &substitution, None, true)? {
                substitution.retain(|_, ty| !ty.is_unresolved());
                result.insert(
                    label,
                    Some(Inherent {
                        method,
                        substitution,
                    }),
                );
            }
        }
        Ok(result)
    }

    fn collect_methods(
        &self,
        catalog: &CatalogView<'_>,
        receiver: &Ty,
        offset: usize,
        import: Option<&mut MethodImports<'_>>,
        cancel: &CancellationToken,
    ) -> Result<Vec<CompletionCandidate>, ImplementationSearchError> {
        let facts = self.facts();
        let expanded = self.method_bounds(catalog, offset, cancel)?;
        let original = MemberQuery {
            aggregates: catalog,
            receiver,
            assumptions: &expanded,
            cancel,
        };
        let mut needs_call = Vec::new();
        let template;
        let (query, actual, interfaces) = if receiver.is_unresolved() {
            let Some(surface) = original.partial_surface()? else {
                return Ok(Vec::new());
            };
            template = surface;
            let interfaces = template.interfaces(&original, &mut needs_call)?;
            (
                MemberQuery {
                    receiver: &template.receiver,
                    assumptions: &template.assumptions,
                    ..original
                },
                Some(&template.actual),
                interfaces,
            )
        } else {
            let interfaces = members::interfaces(
                catalog,
                receiver,
                None,
                &expanded,
                Some(&mut needs_call),
                cancel,
            )?;
            (MemberQuery { ..original }, None, interfaces)
        };
        let mut candidates = Vec::new();
        let inherent = self.inherent_items(&query, &original)?;
        for Inherent {
            method,
            substitution,
        } in inherent.values().flatten()
        {
            let function = &method.function;
            let mut item = candidate(&method.site, CompletionKind::Method);
            item.relevance = CompletionRelevance::Local;
            candidates.push(
                method_detail(
                    item,
                    (function.parameters().skip(1), function.return_type()),
                    (&function.generic_params, &function.bounds),
                    (self.module, facts.declarations, actual),
                    substitution,
                    None,
                    cancel,
                )
                .map_err(|_| ImplementationSearchError::Cancelled)?,
            );
        }
        let routes = if actual.is_some() { None } else { import };
        self.collect_trait_methods(
            &query,
            (interfaces, needs_call),
            &inherent,
            routes,
            actual,
            &mut candidates,
        )?;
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
        query: &MemberQuery<'_>,
        (interfaces, needs_call): (Vec<NominalTy>, Vec<DefinitionId>),
        inherent: &HashMap<&str, Option<Inherent<'_>>>,
        mut import: Option<&mut MethodImports<'_>>,
        actual: Option<&TypeSubstitution>,
        candidates: &mut Vec<CompletionCandidate>,
    ) -> Result<(), ImplementationSearchError> {
        let facts = self.facts();
        let scope = query.method_trait_scope(&facts.names.imports)?;
        let &MemberQuery {
            aggregates: catalog,
            receiver,
            assumptions,
            cancel,
        } = query;
        let mut surfaces = Vec::new();
        let mut scoped_names = HashSet::new();
        let mut ambiguous = HashSet::new();
        let mut missing_counts = HashMap::new();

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
                if inherent.contains_key(name)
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
                inherent
                    .keys()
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
            let implementation = if actual.is_none() {
                explicit_implementation(catalog, &interface, receiver, assumptions, cancel)
                    .map_err(|_| ImplementationSearchError::Cancelled)?
            } else {
                None
            };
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
                    (self.module, facts.declarations, actual),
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
    (module, declarations, actual): (ModuleView<'_>, &Declarations, Option<&TypeSubstitution>),
    substitution: &TypeSubstitution,
    interface: Option<(&NominalTy, &Ty)>,
    cancel: &CancellationToken,
) -> Result<CompletionCandidate, Cancelled> {
    let render_type = |ty: &Ty| {
        cancel.check()?;
        let mut applied = ty.substitute(substitution);
        if let Some((interface, receiver)) = interface
            && !interface.associated_types.is_empty()
            && applied.contains_projection()
        {
            match resolve_associated_outputs(&applied, interface, receiver, cancel) {
                Ok(resolved) => applied = resolved,
                Err(TypeTransformError::Cancelled) => return Err(Cancelled),
                Err(TypeTransformError::LimitExceeded | TypeTransformError::InvalidContract) => {}
            }
        }
        if let Some(actual) = actual {
            applied = applied.substitute(actual);
            applied.recover_from(ty);
        }
        Ok(applied)
    };
    if actual.is_none() && !generics.is_empty() {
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
    let types = || parameters.iter().map(|(_, _, ty)| ty).chain([&result]);
    let hidden = hidden_types(module, types(), cancel)?;
    let mut caller_names = HashSet::new();
    if actual.is_some() {
        for ty in types().filter(|ty| ty.contains_parameter()) {
            ty.any_component(|part| {
                if let TyKind::Parameter(p) = part.kind()
                    && !generics.iter().any(|g| &g.identity == p)
                    && let Some(name) = declarations.binder_name(p)
                {
                    caller_names.insert(name);
                }
                false
            });
        }
    }
    let display = |ty: &Ty| {
        redacted(ty, &hidden).display_with(&|parameter| {
            if let Some(generic) = generics
                .iter()
                .find(|generic| &generic.identity == parameter)
            {
                return Some(if caller_names.contains(generic.name.as_str()) {
                    "_"
                } else {
                    &generic.name
                });
            }
            declarations.binder_name(parameter).or(Some("_"))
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
    // A declaration template is not expected-type evidence.
    if actual.is_none() {
        item.ty = Some(Ty::new(TyKind::Function {
            params: parameters.into_iter().map(|(_, _, ty)| ty).collect(),
            result: Box::new(result),
        }));
    }
    Ok(item)
}
