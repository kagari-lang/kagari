//! Language protocols have declaration identities and ordinary trait contracts.

use crate::{
    aggregates::{CatalogView, implementations::ImplementationSearchLimits},
    builtin::surface,
    typeck::GenericBounds,
    types::TyExt,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_hir::collections::HashSet;
use kagari_types::{
    conversion as scalar_numeric,
    language::{Protocol, binding, role::LangRole},
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};
use std::collections::BTreeMap;

/// HIR type views of compiler-recognized protocols whose declarations remain ordinary traits.
pub trait ProtocolSemantics {
    /// Builds the protocol's canonical nominal identity before applying arguments.
    fn nominal(self, catalog: &CatalogView<'_>) -> Option<NominalTy>;

    /// Applies intrinsic receiver-dependent arguments and associated outputs.
    fn intrinsic_view(self, catalog: &CatalogView<'_>, receiver: &Ty) -> Option<NominalTy>;
}

impl ProtocolSemantics for Protocol {
    fn nominal(self, catalog: &CatalogView<'_>) -> Option<NominalTy> {
        Some(NominalTy {
            declaration: catalog.protocol(self)?.clone(),
            arguments: vec![],
            associated_types: Default::default(),
        })
    }

    fn intrinsic_view(self, catalog: &CatalogView<'_>, receiver: &Ty) -> Option<NominalTy> {
        let mut view = self.nominal(catalog)?;
        if self.binary_operator() {
            view.arguments.push(receiver.clone());
        }
        if self == Self::Fn
            && let TyKind::Function { params, .. } = receiver.kind()
        {
            view.arguments.push(callable_arguments(params));
        }
        if self == Self::Index {
            view.arguments.push(Ty::builtin(BuiltinType::I32));
        }
        if let Some(output) = intrinsic_output(&view, receiver) {
            view.associated_types.insert(
                catalog
                    .associated_member(&view.declaration, "Output")?
                    .clone(),
                output,
            );
        }
        Some(view)
    }
}

/// A zero-argument call uses unit; all other calls pass a positional tuple.
pub fn callable_arguments(params: &[Ty]) -> Ty {
    if params.is_empty() {
        Ty::builtin(BuiltinType::Unit)
    } else {
        Ty::tuple(params.to_vec())
    }
}

/// Parameter context from a callable bound; an unspecified output remains unknown.
pub fn callable_signature(interface: &NominalTy) -> Option<Ty> {
    if Protocol::from_definition(&interface.declaration) != Some(Protocol::Fn) {
        return None;
    }
    let params = match interface.single_argument().map(Ty::kind) {
        Some(TyKind::Tuple(params)) => params.clone(),
        Some(TyKind::Builtin(BuiltinType::Unit)) => vec![],
        _ => return None,
    };
    let result = interface
        .associated_types
        .iter()
        .find_map(|(id, ty)| {
            (id.parent() == Some(&interface.declaration)
                && id.kind() == Some(DefinitionKind::AssociatedType)
                && id.name() == Some("Output")
                && id.occurrence() == Some(0))
            .then_some(ty)
        })
        .cloned()
        .unwrap_or(Ty::unknown());
    Some(Ty::new(TyKind::Function {
        params,
        result: Box::new(result),
    }))
}

/// Builtin associated outputs are computed from the applied protocol, not its spelling.
pub fn intrinsic_output(interface: &NominalTy, receiver: &Ty) -> Option<Ty> {
    let kind = Protocol::from_definition(&interface.declaration)?;
    if kind == Protocol::Fn
        && let TyKind::Function { params, result } = receiver.kind()
    {
        return (interface.arguments == [callable_arguments(params)]).then(|| (**result).clone());
    }
    if kind == Protocol::Index
        && let TyKind::Array(element) = receiver.kind()
        && matches!(
            interface.single_argument().map(Ty::kind),
            Some(TyKind::Builtin(
                BuiltinType::I8
                    | BuiltinType::I16
                    | BuiltinType::I32
                    | BuiltinType::I64
                    | BuiltinType::U8
                    | BuiltinType::U16
                    | BuiltinType::U32
                    | BuiltinType::U64
            ))
        )
    {
        return Some((**element).clone());
    }
    if interface.arguments.is_empty()
        && (kind == Protocol::Not && *receiver == Ty::builtin(BuiltinType::Bool)
            || kind == Protocol::Neg
                && matches!(
                    (receiver).kind(),
                    TyKind::Builtin(
                        BuiltinType::I8
                            | BuiltinType::I16
                            | BuiltinType::I32
                            | BuiltinType::I64
                            | BuiltinType::F32
                            | BuiltinType::F64
                    )
                ))
    {
        return Some(receiver.clone());
    }
    if matches!(
        kind,
        Protocol::BitAnd | Protocol::BitOr | Protocol::BitXor | Protocol::Shl | Protocol::Shr
    ) {
        let Some(TyKind::Builtin(rhs)) = interface.single_argument().map(Ty::kind) else {
            return None;
        };
        let TyKind::Builtin(lhs) = receiver.kind() else {
            return None;
        };
        return (lhs.integer_layout().is_some()
            && rhs.integer_layout().is_some()
            && (matches!(kind, Protocol::Shl | Protocol::Shr) || lhs == rhs))
            .then(|| receiver.clone());
    }
    if kind == Protocol::Not
        && interface.arguments.is_empty()
        && matches!((receiver).kind(), TyKind::Builtin(ty) if ty.integer_layout().is_some())
    {
        return Some(receiver.clone());
    }
    if kind.binary_operator()
        && interface.arguments.as_slice() == [receiver.clone()]
        && surface::supports_arithmetic(receiver, receiver)
    {
        Some(receiver.clone())
    } else {
        None
    }
}

/// Checks whether a protocol application is supported by intrinsic receiver semantics and available assumptions.
pub fn intrinsic_applies(
    interface: &NominalTy,
    receiver: &Ty,
    catalog: &CatalogView<'_>,
    bounds: &GenericBounds,
    cancel: &CancellationToken,
) -> bool {
    applies(interface, receiver, catalog, bounds, Some(cancel))
}

pub(crate) fn intrinsic_applies_bounded(
    interface: &NominalTy,
    receiver: &Ty,
    catalog: &CatalogView<'_>,
    bounds: &GenericBounds,
) -> bool {
    applies(interface, receiver, catalog, bounds, None)
}

fn applies(
    interface: &NominalTy,
    receiver: &Ty,
    catalog: &CatalogView<'_>,
    bounds: &GenericBounds,
    cancel: Option<&CancellationToken>,
) -> bool {
    if let Some(cancel) = cancel {
        if catalog
            .declared_implementation(interface, receiver, bounds, cancel)
            .is_some()
        {
            return true;
        }
        if cancel.check().is_err() {
            return false;
        }
    }
    let search = cancel.is_some();
    let Some(kind) = Protocol::from_definition(&interface.declaration) else {
        return false;
    };
    if kind.iteration() {
        return iteration_output_types(kind, receiver, catalog, bounds, search)
            .is_some_and(|outputs| iteration_outputs_match(interface, &outputs));
    }
    applied_shape(kind, interface, receiver, catalog, || {
        intrinsic_holds(kind, receiver, search.then_some(catalog), bounds)
    })
}

/// Tests non-iteration intrinsic rules after the caller has searched declarations.
pub(crate) fn intrinsic_shape_applies(
    kind: Protocol,
    interface: &NominalTy,
    receiver: &Ty,
    catalog: &CatalogView<'_>,
    bounds: &GenericBounds,
) -> bool {
    applied_shape(kind, interface, receiver, catalog, || {
        intrinsic_shape_holds(kind, receiver, Some(catalog), bounds)
    })
}

fn applied_shape(
    kind: Protocol,
    interface: &NominalTy,
    receiver: &Ty,
    catalog: &CatalogView<'_>,
    holds: impl FnOnce() -> bool,
) -> bool {
    if kind == Protocol::From {
        return interface.arguments.as_slice() == [receiver.clone()]
            && interface.associated_types.is_empty()
            || matches!((receiver.kind(), interface.single_argument().map(Ty::kind)), (TyKind::Builtin(target), Some(TyKind::Builtin(source))) if interface.associated_types.is_empty() && scalar_numeric::lossless_from(*source, *target));
    }
    if kind.operator() {
        let Some(output) = intrinsic_output(interface, receiver) else {
            return false;
        };
        interface.associated_types.iter().all(|(member, ty)| {
            Some(member.clone())
                == catalog
                    .associated_member(&interface.declaration, "Output")
                    .cloned()
                && *ty == output
        })
    } else {
        interface.arguments.is_empty() && interface.associated_types.is_empty() && holds()
    }
}

/// Builds the ordinary Ordering type, optionally wrapped in the registered Option type.
pub fn ordering_type(catalog: &CatalogView<'_>, optional: bool) -> Ty {
    let Some(ordering) = catalog
        .language_enum(&binding::ordering_declaration())
        .cloned()
    else {
        return Ty::error();
    };
    let ordering = Ty::enumeration(NominalTy {
        declaration: ordering,
        arguments: vec![],
        associated_types: Default::default(),
    });
    if !optional {
        return ordering;
    }
    let Some(option) = catalog
        .language_enum(&binding::option_declaration())
        .cloned()
    else {
        return Ty::error();
    };
    Ty::enumeration(NominalTy {
        declaration: option,
        arguments: vec![ordering],
        associated_types: Default::default(),
    })
}

/// Intrinsic implementations preserve the language's value/identity contract.
/// Explicit Debug/Display implementations are selected before intrinsic fallbacks.
pub fn intrinsic_holds(
    protocol: Protocol,
    ty: &Ty,
    catalog: Option<&CatalogView<'_>>,
    bounds: &GenericBounds,
) -> bool {
    if LangRole::from_protocol(protocol).is_none() {
        return false;
    }
    if protocol.iteration() {
        return catalog
            .is_some_and(|catalog| iteration_outputs(protocol, ty, catalog, bounds).is_some());
    }
    if protocol.equality_protocol()
        && let Some(catalog) = catalog
    {
        return catalog.standard_protocol_holds(protocol, ty, bounds);
    }
    if intrinsic_shape_holds(protocol, ty, catalog, bounds) {
        return true;
    }
    if matches!(protocol, Protocol::PartialOrd | Protocol::Ord)
        && let Some(catalog) = catalog
        && let Some(interface) = protocol.nominal(catalog)
    {
        return catalog
            .concrete_interface_implementation(
                &interface,
                ty,
                bounds,
                ImplementationSearchLimits {
                    max_checks: 4096,
                    max_depth: 64,
                },
                &Default::default(),
            )
            .is_ok_and(|selected| selected.is_some());
    }
    false
}

fn intrinsic_shape_holds(
    protocol: Protocol,
    ty: &Ty,
    catalog: Option<&CatalogView<'_>>,
    bounds: &GenericBounds,
) -> bool {
    if LangRole::from_protocol(protocol).is_none()
        || protocol.iteration()
        || matches!(
            protocol,
            Protocol::From | Protocol::Try | Protocol::FromResidual
        )
    {
        return false;
    }
    if protocol.operator() {
        return catalog
            .and_then(|catalog| protocol.intrinsic_view(catalog, ty))
            .is_some_and(|interface| intrinsic_output(&interface, ty).is_some());
    }
    if matches!(protocol, Protocol::PartialOrd | Protocol::Ord) {
        return bounds.get(ty).is_some_and(|constraints| {
            constraints.iter().any(|n| {
                Protocol::from_definition(&n.declaration) == Some(protocol)
                    || protocol == Protocol::PartialOrd
                        && Protocol::from_definition(&n.declaration) == Some(Protocol::Ord)
            })
        }) || match ty.kind() {
            TyKind::Unknown | TyKind::Error => true,
            TyKind::Builtin(BuiltinType::F32 | BuiltinType::F64) => {
                protocol == Protocol::PartialOrd
            }
            TyKind::Builtin(_) => true,
            TyKind::Enum(nominal) if nominal.declaration == binding::ordering_declaration() => true,
            _ => false,
        };
    }
    let mut pending = vec![(ty.clone(), 0usize)];
    let mut seen = HashSet::default();
    while let Some((ty, depth)) = pending.pop() {
        if seen.len() >= 4096 || depth > 64 {
            return false;
        }
        if !seen.insert(ty.clone()) {
            continue;
        }
        if bounds.get(&ty).is_some_and(|bounds| {
            bounds.iter().any(|n| {
                Protocol::from_definition(&n.declaration).is_some_and(|p| {
                    p == protocol || p == Protocol::Eq && protocol == Protocol::PartialEq
                })
            })
        }) {
            continue;
        }
        match ty.kind() {
            // Recovery holes cannot disprove a protocol; code generation rejects them.
            TyKind::Unknown | TyKind::Error => {}
            TyKind::Builtin(b) => {
                if matches!(protocol, Protocol::Eq | Protocol::Hash)
                    && matches!(b, BuiltinType::F32 | BuiltinType::F64)
                {
                    return false;
                }
            }
            TyKind::Enum(_) | TyKind::Host(_) if protocol == Protocol::Debug => {}
            TyKind::NativeObject(_) | TyKind::Struct(_) | TyKind::Array(_)
                if protocol == Protocol::Debug => {}
            TyKind::Tuple(elements) if protocol != Protocol::Display => {
                pending.extend(elements.iter().cloned().map(|ty| (ty, depth + 1)))
            }
            TyKind::Enum(instance)
                if protocol != Protocol::Display
                    && binding::member_comparison(&instance.declaration) =>
            {
                let Some(catalog) = catalog else {
                    continue;
                };
                let Some(contract) = catalog.enumeration(&instance.declaration) else {
                    return false;
                };
                let substitution = contract
                    .generic_params
                    .iter()
                    .cloned()
                    .zip(instance.arguments.iter().cloned())
                    .collect();
                for variant in &contract.variants {
                    pending.extend(
                        variant
                            .payload
                            .iter()
                            .map(|ty| (ty.substitute(&substitution), depth + 1)),
                    );
                }
            }
            _ => return false,
        }
    }
    true
}

/// Returns supported Iterable/Iterator associated outputs under the current catalog/bounds, or `None`.
pub fn iteration_outputs(
    kind: Protocol,
    receiver: &Ty,
    catalog: &CatalogView<'_>,
    bounds: &GenericBounds,
) -> Option<BTreeMap<DefinitionId, Ty>> {
    iteration_output_types(kind, receiver, catalog, bounds, true)
}

pub(crate) fn assumed_iteration_outputs(
    kind: Protocol,
    receiver: &Ty,
    catalog: &CatalogView<'_>,
    bounds: &GenericBounds,
) -> Option<BTreeMap<DefinitionId, Ty>> {
    iteration_output_types(kind, receiver, catalog, bounds, false)
}

fn iteration_output_types(
    kind: Protocol,
    receiver: &Ty,
    catalog: &CatalogView<'_>,
    bounds: &GenericBounds,
    search: bool,
) -> Option<BTreeMap<DefinitionId, Ty>> {
    if let TyKind::Trait(interface) = receiver.kind() {
        if !search {
            return None;
        }
        let inherited = catalog
            .interface_closure(interface, receiver, &Default::default())
            .ok()?;
        return iteration_view_outputs(kind, receiver, catalog, &inherited);
    }
    if search
        && let Some((implementation, arguments)) = (|| {
            catalog
                .concrete_interface_implementation(
                    &kind.nominal(catalog)?,
                    receiver,
                    bounds,
                    ImplementationSearchLimits {
                        max_checks: 4096,
                        max_depth: 64,
                    },
                    &Default::default(),
                )
                .ok()
                .flatten()
        })()
    {
        let implementation = catalog.implementation_signature(&implementation)?;
        let substitution = implementation
            .generic_params
            .iter()
            .cloned()
            .zip(arguments)
            .collect();
        return Some(
            implementation
                .trait_type
                .associated_types
                .iter()
                .map(|(member, ty)| (member.clone(), ty.substitute(&substitution)))
                .collect(),
        );
    }
    if kind != Protocol::Iterable {
        return None;
    }
    let iterator = Protocol::Iterator.nominal(catalog)?;
    let available = bounds
        .get(receiver)
        .into_iter()
        .flatten()
        .any(|n| n.declaration == iterator.declaration)
        || (search
            && catalog
                .concrete_interface_implementation(
                    &iterator,
                    receiver,
                    bounds,
                    ImplementationSearchLimits {
                        max_checks: 4096,
                        max_depth: 64,
                    },
                    &Default::default(),
                )
                .is_ok_and(|i| i.is_some()));
    if !available {
        return None;
    }
    let member = catalog.associated_member(&iterator.declaration, "Item")?;
    let item = bounds
        .get(receiver)
        .into_iter()
        .flatten()
        .find_map(|b| match b {
            n if n.declaration == iterator.declaration => n.associated_types.get(member).cloned(),
            _ => None,
        })
        .unwrap_or_else(|| {
            let projection = Ty::new(TyKind::Projection {
                receiver: Box::new(receiver.clone()),
                interface: Box::new(iterator),
                member: member.clone(),
                arguments: vec![],
            });
            if search {
                catalog.normalize_type(&projection)
            } else {
                projection
            }
        });
    iterable_outputs(catalog, receiver, item)
}

/// Iteration outputs from an already resolved dynamic interface view.
pub(crate) fn iteration_view_outputs(
    kind: Protocol,
    receiver: &Ty,
    catalog: &CatalogView<'_>,
    inherited: &[NominalTy],
) -> Option<BTreeMap<DefinitionId, Ty>> {
    if let Some(parent) = inherited
        .iter()
        .find(|parent| Protocol::from_definition(&parent.declaration) == Some(kind))
    {
        return Some(parent.associated_types.clone());
    }
    if kind != Protocol::Iterable {
        return None;
    }
    let iterator = inherited.iter().find(|parent| {
        Protocol::from_definition(&parent.declaration) == Some(Protocol::Iterator)
    })?;
    let member = catalog.associated_member(&iterator.declaration, "Item")?;
    iterable_outputs(
        catalog,
        receiver,
        iterator.associated_types.get(member)?.clone(),
    )
}

fn iterable_outputs(
    catalog: &CatalogView<'_>,
    receiver: &Ty,
    item: Ty,
) -> Option<BTreeMap<DefinitionId, Ty>> {
    let id = catalog.protocol(Protocol::Iterable)?;
    Some(BTreeMap::from([
        (catalog.associated_member(id, "Item")?.clone(), item),
        (
            catalog.associated_member(id, "Iter")?.clone(),
            receiver.clone(),
        ),
    ]))
}

pub(crate) fn iteration_outputs_match(
    interface: &NominalTy,
    outputs: &BTreeMap<DefinitionId, Ty>,
) -> bool {
    interface.arguments.is_empty()
        && interface
            .associated_types
            .iter()
            .all(|(member, ty)| outputs.get(member) == Some(ty))
}

/// Identity Iterable's proof obligation, for recursive searches using one budget.
pub fn iterator_requirement(
    catalog: &CatalogView<'_>,
    interface: &NominalTy,
    receiver: &Ty,
) -> Option<NominalTy> {
    if Protocol::from_definition(&interface.declaration) != Some(Protocol::Iterable)
        || !interface.arguments.is_empty()
    {
        return None;
    }
    let item = catalog.associated_member(&interface.declaration, "Item")?;
    let iterator = catalog.associated_member(&interface.declaration, "Iter")?;
    let mut required = Protocol::Iterator.nominal(catalog)?;
    for (member, ty) in &interface.associated_types {
        if *member == *item {
            required.associated_types.insert(
                catalog
                    .associated_member(&required.declaration, "Item")?
                    .clone(),
                ty.clone(),
            );
        } else if *member != *iterator || ty != receiver {
            return None;
        }
    }
    Some(required)
}
