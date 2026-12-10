//! Language protocols have declaration identities and ordinary trait contracts.

use crate::{
    aggregates::{CatalogView, implementations::ImplementationSearchLimits},
    builtin::surface,
    typeck::GenericBounds,
    types::TyExt,
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_hir::collections::HashSet;
use kagari_types::{
    conversion as scalar_numeric,
    language::{Protocol, binding, role::LangRole},
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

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
    select_intrinsic_application(interface, receiver, catalog, bounds, cancel).is_some()
}

pub(crate) fn intrinsic_applies_bounded(
    interface: &NominalTy,
    receiver: &Ty,
    catalog: &CatalogView<'_>,
    bounds: &GenericBounds,
    cancel: &CancellationToken,
) -> bool {
    Protocol::from_definition(&interface.declaration).is_some_and(|kind| {
        applied_shape(kind, interface, receiver, catalog, || {
            intrinsic_shape_holds(kind, receiver, None, bounds, cancel)
        })
    })
}

/// Select once and retain the associated outputs used to type the selected method.
pub(crate) fn select_intrinsic_application(
    requested: &NominalTy,
    receiver: &Ty,
    catalog: &CatalogView<'_>,
    bounds: &GenericBounds,
    cancel: &CancellationToken,
) -> Option<NominalTy> {
    cancel.check().ok()?;
    let kind = Protocol::from_definition(&requested.declaration);
    if kind.is_some_and(Protocol::iteration) {
        return iteration_application(requested, receiver, catalog, bounds, cancel);
    }
    if let Some(applied) = declared_application(requested, receiver, catalog, bounds, cancel) {
        return Some(applied);
    }
    cancel.check().ok()?;
    let kind = kind?;
    let mut applied = requested.clone();
    if kind.operator() {
        let output = intrinsic_output(requested, receiver)?;
        let member = catalog.associated_member(&requested.declaration, "Output")?;
        if requested
            .associated_types
            .iter()
            .any(|(key, ty)| key != member || *ty != output)
        {
            return None;
        }
        applied.associated_types.insert(member.clone(), output);
    } else if !applied_shape(kind, requested, receiver, catalog, || {
        if kind.equality_protocol() {
            catalog.standard_protocol_holds(kind, receiver, bounds, cancel)
        } else {
            intrinsic_shape_holds(kind, receiver, Some(catalog), bounds, cancel)
        }
    }) {
        return None;
    }
    Some(applied)
}

fn declared_application(
    requested: &NominalTy,
    receiver: &Ty,
    catalog: &CatalogView<'_>,
    bounds: &GenericBounds,
    cancel: &CancellationToken,
) -> Option<NominalTy> {
    let (implementation, substitution) =
        catalog.declared_implementation(requested, receiver, bounds, cancel)?;
    Some(NominalTy {
        declaration: implementation.trait_type.declaration.clone(),
        arguments: implementation
            .trait_type
            .arguments
            .iter()
            .map(|ty| ty.substitute(&substitution))
            .collect(),
        associated_types: implementation
            .trait_type
            .associated_types
            .iter()
            .map(|(member, ty)| (member.clone(), ty.substitute(&substitution)))
            .collect(),
    })
}

/// Tests non-iteration intrinsic rules after the caller has searched declarations.
pub(crate) fn intrinsic_shape_applies(
    kind: Protocol,
    interface: &NominalTy,
    receiver: &Ty,
    catalog: &CatalogView<'_>,
    bounds: &GenericBounds,
    cancel: &CancellationToken,
) -> bool {
    applied_shape(kind, interface, receiver, catalog, || {
        intrinsic_shape_holds(kind, receiver, Some(catalog), bounds, cancel)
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
    cancel: &CancellationToken,
) -> bool {
    if cancel.check().is_err() || LangRole::from_protocol(protocol).is_none() {
        return false;
    }
    if protocol.iteration() {
        return catalog.is_some_and(|catalog| {
            protocol.nominal(catalog).is_some_and(|requested| {
                iteration_application(&requested, ty, catalog, bounds, cancel).is_some()
            })
        });
    }
    if protocol.equality_protocol()
        && let Some(catalog) = catalog
    {
        return catalog.standard_protocol_holds(protocol, ty, bounds, cancel);
    }
    if intrinsic_shape_holds(protocol, ty, catalog, bounds, cancel) {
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
                cancel,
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
    cancel: &CancellationToken,
) -> bool {
    if cancel.check().is_err()
        || LangRole::from_protocol(protocol).is_none()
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
        if seen.len() >= 4096 || depth > 64 || cancel.check().is_err() {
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

fn iteration_application(
    requested: &NominalTy,
    receiver: &Ty,
    catalog: &CatalogView<'_>,
    bounds: &GenericBounds,
    cancel: &CancellationToken,
) -> Option<NominalTy> {
    if let TyKind::Trait(interface) = receiver.kind()
        && let Some(parent) = catalog
            .trait_closure(interface, receiver, cancel)
            .ok()?
            .into_iter()
            .find(|parent| parent.satisfies(requested))
    {
        return Some(parent);
    }
    declared_application(requested, receiver, catalog, bounds, cancel)
}
