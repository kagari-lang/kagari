//! Language protocols have declaration identities and ordinary trait contracts.

use crate::builtin::surface;
use crate::{
    aggregates::{AggregateCatalog, implementations::ImplementationSearchLimits},
    collections::HashSet,
    typeck::GenericBounds,
    types::{NominalType, TypeId},
};
use kagari_common::identity::{DefinitionKind, definition::DefinitionId};
use kagari_types::{
    conversion as scalar_numeric,
    language::{Protocol, binding, role::LangRole},
    scalar::BuiltinType,
};
use std::collections::BTreeMap;

/// HIR type views of compiler-recognized protocols whose declarations remain ordinary traits.
pub trait ProtocolSemantics {
    /// Builds the protocol's canonical nominal identity before applying arguments.
    fn nominal(self, catalog: &AggregateCatalog) -> Option<NominalType>;

    /// Applies intrinsic receiver-dependent arguments and associated outputs.
    fn intrinsic_view(self, catalog: &AggregateCatalog, receiver: &TypeId) -> Option<NominalType>;
}

impl ProtocolSemantics for Protocol {
    fn nominal(self, catalog: &AggregateCatalog) -> Option<NominalType> {
        Some(NominalType {
            declaration: catalog.protocol(self)?.clone(),
            arguments: vec![],
            associated_types: Default::default(),
        })
    }

    fn intrinsic_view(self, catalog: &AggregateCatalog, receiver: &TypeId) -> Option<NominalType> {
        let mut view = self.nominal(catalog)?;
        if self.binary_operator() {
            view.arguments.push(receiver.clone());
        }
        if self == Self::Fn
            && let TypeId::Function { params, .. } = receiver
        {
            view.arguments.push(callable_arguments(params));
        }
        if self == Self::Index {
            view.arguments.push(TypeId::Builtin(BuiltinType::I32));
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
pub fn callable_arguments(params: &[TypeId]) -> TypeId {
    if params.is_empty() {
        TypeId::Builtin(BuiltinType::Unit)
    } else {
        TypeId::Tuple(params.to_vec())
    }
}

/// Parameter context from a callable bound; an unspecified output remains unknown.
pub fn callable_signature(interface: &NominalType) -> Option<TypeId> {
    if Protocol::from_definition(&interface.declaration) != Some(Protocol::Fn) {
        return None;
    }
    let params = match interface.arguments.as_slice() {
        [TypeId::Tuple(params)] => params.clone(),
        [TypeId::Builtin(BuiltinType::Unit)] => vec![],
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
        .unwrap_or(TypeId::Unknown);
    Some(TypeId::Function {
        params,
        result: Box::new(result),
    })
}

/// Builtin associated outputs are computed from the applied protocol, not its spelling.
pub fn intrinsic_output(interface: &NominalType, receiver: &TypeId) -> Option<TypeId> {
    let kind = Protocol::from_definition(&interface.declaration)?;
    if kind == Protocol::Fn
        && let TypeId::Function { params, result } = receiver
    {
        return (interface.arguments == [callable_arguments(params)]).then(|| (**result).clone());
    }
    if kind == Protocol::Index
        && let TypeId::Array(element) = receiver
        && matches!(
            interface.arguments.as_slice(),
            [TypeId::Builtin(
                BuiltinType::I8
                    | BuiltinType::I16
                    | BuiltinType::I32
                    | BuiltinType::I64
                    | BuiltinType::U8
                    | BuiltinType::U16
                    | BuiltinType::U32
                    | BuiltinType::U64
            )]
        )
    {
        return Some((**element).clone());
    }
    if interface.arguments.is_empty()
        && (kind == Protocol::Not && *receiver == TypeId::Builtin(BuiltinType::Bool)
            || kind == Protocol::Neg
                && matches!(
                    receiver,
                    TypeId::Builtin(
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
        let [TypeId::Builtin(rhs)] = interface.arguments.as_slice() else {
            return None;
        };
        let TypeId::Builtin(lhs) = receiver else {
            return None;
        };
        return (lhs.integer_layout().is_some()
            && rhs.integer_layout().is_some()
            && (matches!(kind, Protocol::Shl | Protocol::Shr) || lhs == rhs))
            .then(|| receiver.clone());
    }
    if kind == Protocol::Not
        && interface.arguments.is_empty()
        && matches!(receiver, TypeId::Builtin(ty) if ty.integer_layout().is_some())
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
    interface: &NominalType,
    receiver: &TypeId,
    catalog: &AggregateCatalog,
    bounds: &GenericBounds,
) -> bool {
    applies(interface, receiver, catalog, bounds, true)
}

pub(crate) fn intrinsic_applies_bounded(
    interface: &NominalType,
    receiver: &TypeId,
    catalog: &AggregateCatalog,
    bounds: &GenericBounds,
) -> bool {
    applies(interface, receiver, catalog, bounds, false)
}

fn applies(
    interface: &NominalType,
    receiver: &TypeId,
    catalog: &AggregateCatalog,
    bounds: &GenericBounds,
    search: bool,
) -> bool {
    if search
        && catalog
            .declared_implementation(interface, receiver, bounds)
            .is_some()
    {
        return true;
    }
    let Some(kind) = Protocol::from_definition(&interface.declaration) else {
        return false;
    };
    if kind.iteration() {
        return iteration_output_types(kind, receiver, catalog, bounds, search).is_some_and(
            |outputs| {
                interface.arguments.is_empty()
                    && interface
                        .associated_types
                        .iter()
                        .all(|(member, ty)| outputs.get(member) == Some(ty))
            },
        );
    }
    if kind == Protocol::From {
        return interface.arguments.as_slice() == [receiver.clone()]
            && interface.associated_types.is_empty()
            || matches!((receiver, interface.arguments.as_slice()), (TypeId::Builtin(target), [TypeId::Builtin(source)]) if interface.associated_types.is_empty() && scalar_numeric::lossless_from(*source, *target));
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
        interface.arguments.is_empty()
            && interface.associated_types.is_empty()
            && intrinsic_holds(kind, receiver, search.then_some(catalog), bounds)
    }
}

/// Builds the ordinary Ordering type, optionally wrapped in the registered Option type.
pub fn ordering_type(catalog: &AggregateCatalog, optional: bool) -> TypeId {
    let Some(ordering) = catalog
        .language_enum(&binding::ordering_declaration())
        .cloned()
    else {
        return TypeId::Error;
    };
    let ordering = TypeId::Enum(NominalType {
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
        return TypeId::Error;
    };
    TypeId::Enum(NominalType {
        declaration: option,
        arguments: vec![ordering],
        associated_types: Default::default(),
    })
}

/// Intrinsic implementations preserve the language's value/identity contract.
/// Explicit Debug/Display implementations are selected before intrinsic fallbacks.
pub fn intrinsic_holds(
    protocol: Protocol,
    ty: &TypeId,
    catalog: Option<&AggregateCatalog>,
    bounds: &GenericBounds,
) -> bool {
    if LangRole::from_protocol(protocol).is_none() {
        return false;
    }
    if protocol.iteration() {
        return catalog
            .is_some_and(|catalog| iteration_outputs(protocol, ty, catalog, bounds).is_some());
    }
    if matches!(
        protocol,
        Protocol::From | Protocol::Try | Protocol::FromResidual
    ) {
        return false;
    }
    if protocol.operator() {
        return catalog
            .and_then(|catalog| protocol.intrinsic_view(catalog, ty))
            .is_some_and(|interface| intrinsic_output(&interface, ty).is_some());
    }
    if matches!(protocol, Protocol::PartialOrd | Protocol::Ord) {
        if bounds.get(ty).is_some_and(|constraints| {
            constraints.iter().any(|n| {
                Protocol::from_definition(&n.declaration) == Some(protocol)
                    || protocol == Protocol::PartialOrd
                        && Protocol::from_definition(&n.declaration) == Some(Protocol::Ord)
            })
        }) {
            return true;
        }
        if let Some(catalog) = catalog
            && let Some(interface) = protocol.nominal(catalog)
            && matches!(
                catalog.concrete_interface_implementation(
                    &interface,
                    ty,
                    bounds,
                    ImplementationSearchLimits {
                        max_checks: 4096,
                        max_depth: 64
                    },
                    &Default::default()
                ),
                Ok(Some(_))
            )
        {
            return true;
        }
        return match ty {
            TypeId::Unknown | TypeId::Error => true,
            TypeId::Builtin(BuiltinType::F32 | BuiltinType::F64) => {
                protocol == Protocol::PartialOrd
            }
            TypeId::Builtin(_) => true,
            TypeId::Enum(nominal) if nominal.declaration == binding::ordering_declaration() => true,
            _ => false,
        };
    }
    if protocol.equality_protocol()
        && let Some(catalog) = catalog
    {
        return catalog.standard_protocol_holds(protocol, ty, bounds);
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
        match ty {
            // Recovery holes cannot disprove a protocol; code generation rejects them.
            TypeId::Unknown | TypeId::Error => {}
            TypeId::Builtin(b) => {
                if matches!(protocol, Protocol::Eq | Protocol::Hash)
                    && matches!(b, BuiltinType::F32 | BuiltinType::F64)
                {
                    return false;
                }
            }
            TypeId::Enum(_) | TypeId::Host(_) if protocol == Protocol::Debug => {}
            TypeId::NativeObject(_) | TypeId::Struct(_) | TypeId::Array(_)
                if protocol == Protocol::Debug => {}
            TypeId::Tuple(elements) if protocol != Protocol::Display => {
                pending.extend(elements.into_iter().map(|ty| (ty, depth + 1)))
            }
            TypeId::Enum(instance)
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
                    .zip(instance.arguments)
                    .collect();
                for variant in &contract.variants {
                    pending.extend(
                        variant
                            .payload
                            .iter()
                            .map(|ty| (ty.instantiate(&substitution), depth + 1)),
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
    receiver: &TypeId,
    catalog: &AggregateCatalog,
    bounds: &GenericBounds,
) -> Option<BTreeMap<DefinitionId, TypeId>> {
    iteration_output_types(kind, receiver, catalog, bounds, true)
}

pub(crate) fn assumed_iteration_outputs(
    kind: Protocol,
    receiver: &TypeId,
    catalog: &AggregateCatalog,
    bounds: &GenericBounds,
) -> Option<BTreeMap<DefinitionId, TypeId>> {
    iteration_output_types(kind, receiver, catalog, bounds, false)
}

fn iteration_output_types(
    kind: Protocol,
    receiver: &TypeId,
    catalog: &AggregateCatalog,
    bounds: &GenericBounds,
    search: bool,
) -> Option<BTreeMap<DefinitionId, TypeId>> {
    if let TypeId::Trait(interface) = receiver {
        if !search {
            return None;
        }
        let inherited = catalog
            .interface_closure(interface, receiver, &Default::default())
            .ok()?;
        if let Some(parent) = inherited
            .iter()
            .find(|parent| Protocol::from_definition(&parent.declaration) == Some(kind))
        {
            return Some(parent.associated_types.clone());
        }
        if kind == Protocol::Iterable
            && let Some(iterator) = inherited.iter().find(|parent| {
                Protocol::from_definition(&parent.declaration) == Some(Protocol::Iterator)
            })
        {
            let item = iterator
                .associated_types
                .get(
                    &catalog
                        .associated_member(&iterator.declaration, "Item")?
                        .clone(),
                )?
                .clone();
            return Some(BTreeMap::from([
                (
                    catalog
                        .associated_member(&catalog.protocol(kind).cloned()?, "Item")?
                        .clone(),
                    item,
                ),
                (
                    catalog
                        .associated_member(&catalog.protocol(kind).cloned()?, "Iter")?
                        .clone(),
                    receiver.clone(),
                ),
            ]));
        }
        return None;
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
                .map(|(member, ty)| (member.clone(), ty.instantiate(&substitution)))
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
            let projection = TypeId::Projection {
                receiver: Box::new(receiver.clone()),
                interface: Box::new(iterator),
                member: member.clone(),
                arguments: vec![],
            };
            if search {
                catalog.normalize_type(&projection)
            } else {
                projection
            }
        });
    let id = catalog.protocol(kind).cloned()?;
    Some(
        [
            (catalog.associated_member(&id, "Item")?.clone(), item),
            (
                catalog.associated_member(&id, "Iter")?.clone(),
                receiver.clone(),
            ),
        ]
        .into_iter()
        .collect(),
    )
}

/// Identity Iterable's proof obligation, for recursive searches using one budget.
pub fn iterator_requirement(
    catalog: &AggregateCatalog,
    interface: &NominalType,
    receiver: &TypeId,
) -> Option<NominalType> {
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
