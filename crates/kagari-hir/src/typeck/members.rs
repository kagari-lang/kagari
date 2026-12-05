//! Receiver method surfaces shared by body checking and source tooling.

use crate::{
    aggregates::{
        AggregateCatalog, InherentMethodSignature, implementations::ImplementationSearchLimits,
    },
    imports::ModuleImportFacts,
    language::semantics::{self as traits, ProtocolSemantics},
    typeck::{GenericBounds, inference},
    types::{NominalType, TypeId, TypeSubstitution},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_types::{
    language::{Protocol, role::LangRole},
    scalar::BuiltinType,
};

/// Inference alone does not prove that an impl owns this receiver.
pub(crate) fn inherent_substitution(
    aggregates: &AggregateCatalog,
    method: &InherentMethodSignature,
    receiver: &TypeId,
    cancel: &CancellationToken,
) -> Option<TypeSubstitution> {
    let mut substitution = TypeSubstitution::default();
    inference::infer(
        &method.owner,
        receiver,
        &method.function.generic_params,
        &mut substitution,
        cancel,
        None,
    )
    .ok()?;
    let owner = aggregates.normalize_type(&method.owner.instantiate(&substitution));

    (!owner.conflicts_with(receiver)).then_some(substitution)
}

/// Enumerates declared, assumed and intrinsic interfaces for this receiver.
/// No call is selected or admitted.
pub fn interfaces(
    aggregates: &AggregateCatalog,
    ty: &TypeId,
    assumptions: &GenericBounds,
    cancel: &CancellationToken,
) -> Vec<NominalType> {
    let mut implemented = aggregates
        .declared_interfaces(ty, assumptions, cancel)
        .unwrap_or_default();
    if !matches!(
        ty,
        TypeId::Trait(_) | TypeId::Generic(_) | TypeId::SelfType(_) | TypeId::Projection { .. }
    ) {
        for kind in LangRole::ALL.map(LangRole::protocol) {
            let Some(interface) = kind.intrinsic_view(aggregates, ty) else {
                continue;
            };
            if traits::intrinsic_holds(kind, ty, Some(aggregates), assumptions)
                && !implemented.iter().any(|available| {
                    available.declaration == interface.declaration
                        && available.arguments == interface.arguments
                })
            {
                implemented.push(interface);
            }
        }
    }
    add_iterator_view(aggregates, ty, &mut implemented);
    implemented
}

/// Matches an instance method's receiver and visibility in the requesting module.
/// Generic arguments and bounds are checked separately after candidate selection.
pub fn inherent_method_substitution(
    aggregates: &AggregateCatalog,
    method: &InherentMethodSignature,
    receiver: &TypeId,
    importer: &ModuleIdentity,
    cancel: &CancellationToken,
) -> Option<TypeSubstitution> {
    if !method
        .function
        .params
        .first()
        .is_some_and(|parameter| parameter.name == "self")
        || !method
            .visibility
            .allows(method.declaration.module(), importer)
    {
        return None;
    }
    inherent_substitution(aggregates, method, receiver, cancel)
}

fn add_iterator_view(
    aggregates: &AggregateCatalog,
    receiver: &TypeId,
    views: &mut Vec<NominalType>,
) {
    for kind in [Protocol::Iterator, Protocol::Iterable] {
        if matches!(
            receiver,
            TypeId::Range(_, _) | TypeId::Array(_) | TypeId::Builtin(BuiltinType::String)
        ) && let Some(outputs) =
            traits::iteration_outputs(kind, receiver, aggregates, &Default::default())
        {
            if let Some(view) = views
                .iter_mut()
                .find(|n| Protocol::from_definition(&n.declaration) == Some(kind))
            {
                view.associated_types.extend(outputs);
                continue;
            }
            let Some(mut view) = kind.nominal(aggregates) else {
                continue;
            };
            view.associated_types = outputs;
            views.push(view);
        }
    }
    if views
        .iter()
        .any(|n| Protocol::from_definition(&n.declaration) == Some(Protocol::Iterable))
    {
        return;
    }
    let Some(iterator) = views
        .iter()
        .find(|n| Protocol::from_definition(&n.declaration) == Some(Protocol::Iterator))
    else {
        return;
    };
    let Some(member) = aggregates
        .associated_member(&iterator.declaration, "Item")
        .cloned()
    else {
        return;
    };
    let item = iterator
        .associated_types
        .get(&member)
        .cloned()
        .unwrap_or_else(|| {
            aggregates.normalize_type(&TypeId::Projection {
                receiver: Box::new(receiver.clone()),
                interface: Box::new(iterator.clone()),
                member,
                arguments: vec![],
            })
        });
    let Some(mut into) = Protocol::Iterable.nominal(aggregates) else {
        return;
    };
    let Some(item_id) = aggregates
        .associated_member(&into.declaration, "Item")
        .cloned()
    else {
        return;
    };
    let Some(iter_id) = aggregates
        .associated_member(&into.declaration, "Iter")
        .cloned()
    else {
        return;
    };
    into.associated_types.insert(item_id, item);
    into.associated_types.insert(iter_id, receiver.clone());
    views.push(into);
}

/// Semantic receiver and constraint environment shared by member consumers.
/// Incomplete candidates never constitute positive checking evidence.
pub struct MemberQuery<'a> {
    pub aggregates: &'a AggregateCatalog,
    pub receiver: &'a TypeId,
    pub assumptions: &'a GenericBounds,
    pub cancel: &'a CancellationToken,
}

/// The trait names and receiver bounds available to an unqualified method lookup.
pub struct MethodTraitScope<'a> {
    imports: &'a ModuleImportFacts,
    bounds: Vec<NominalType>,
}

impl MethodTraitScope<'_> {
    /// A reachable implementation alone doesn't put its ordinary trait in scope.
    pub fn allows(&self, trait_id: &DefinitionId) -> bool {
        self.imports.method_traits.contains(trait_id)
            || Protocol::from_definition(trait_id).is_some()
            || self
                .bounds
                .iter()
                .any(|bound| &bound.declaration == trait_id)
    }
}

impl MemberQuery<'_> {
    /// Retain the explicit interface surface of a trait value or a constrained receiver.
    pub fn method_trait_scope<'a>(&self, imports: &'a ModuleImportFacts) -> MethodTraitScope<'a> {
        let bounds = match self.receiver {
            TypeId::Trait(interface) => {
                self.aggregates
                    .interface_closure(interface, self.receiver, self.cancel)
            }
            TypeId::Generic(_) | TypeId::SelfType(_) | TypeId::Projection { .. } => self
                .aggregates
                .assumed_interfaces(self.receiver, self.assumptions, self.cancel),
            ty if self.assumptions.contains_key(ty) => {
                self.aggregates
                    .assumed_interfaces(ty, self.assumptions, self.cancel)
            }
            _ => Ok(Vec::new()),
        }
        .unwrap_or_default();
        MethodTraitScope { imports, bounds }
    }

    /// Tests substituted constraints using semantic interface and implementation search.
    /// `allow_unresolved` is a caller policy; it does not establish executable validity.
    pub fn bounds_allow(
        &self,
        bounds: &GenericBounds,
        substitution: &TypeSubstitution,
        interface: Option<&NominalType>,
        allow_unresolved: bool,
    ) -> bool {
        let instantiate = |ty: &TypeId| {
            let applied = if let Some(interface) = interface {
                ty.with_self(&interface.declaration, self.receiver)
                    .instantiate(substitution)
                    .with_associated_types(interface, self.receiver)
            } else {
                ty.instantiate(substitution)
            };
            self.aggregates.normalize_type(&applied)
        };
        bounds.iter().all(|(target, constraints)| {
            let actual = instantiate(target);

            if actual.is_unresolved() {
                return allow_unresolved;
            }
            constraints.iter().all(|required| {
                let required = instantiate(&TypeId::Trait(required.clone()));
                if required.is_unresolved() {
                    return allow_unresolved;
                }
                let TypeId::Trait(required) = required else {
                    return false;
                };
                self.aggregates
                    .intrinsic_implementation(&required, &actual, self.assumptions)
                    || interfaces(self.aggregates, &actual, self.assumptions, self.cancel)
                        .iter()
                        .any(|available| available.satisfies(&required))
                    || self
                        .aggregates
                        .concrete_interface_implementation(
                            &required,
                            &actual,
                            self.assumptions,
                            ImplementationSearchLimits {
                                max_checks: 4096,
                                max_depth: 64,
                            },
                            self.cancel,
                        )
                        .is_ok_and(|selected| selected.is_some())
            })
        })
    }
}
