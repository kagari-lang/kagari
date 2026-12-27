//! Bounded flat encoding keeps untrusted ABI type decoding off the Rust call stack.

pub mod binder;
pub mod identity;

use crate::type_wire::{binder::BinderOwnerRecord, identity::IdentityTransformError};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        wire::{DefinitionDecoding, DefinitionEncoding, PortableDefinitionRef},
    },
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{
        GenericParam, NominalTy, Ty, TyKind,
        shape::ShapeBudget,
        substitution::{
            MAX_TYPE_DEPTH as MAX_DEPTH, MAX_TYPE_NODES as MAX_NODES, TypeTransformError,
        },
    },
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, vec::IntoIter};

// Serde uses positional indices in both Postcard and canonical identity keys.
// Keep slot 6 uninhabited so later tags never acquire a different meaning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Unassigned {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Node {
    Host(PortableDefinitionRef),
    SelfType(PortableDefinitionRef),
    Parameter {
        owner: BinderOwnerRecord,
        position: usize,
    },
    Builtin(BuiltinType),
    Tuple(u32),
    Function(u32),
    Unassigned(Unassigned),
    Array,
    Struct(PortableDefinitionRef, u32),
    NativeObject(PortableDefinitionRef, u32),
    Enum(PortableDefinitionRef, u32),
    Trait(
        PortableDefinitionRef,
        u32,
        #[serde(
            deserialize_with = "crate::decode_limits::nested",
            serialize_with = "crate::decode_limits::write_nested"
        )]
        Vec<PortableDefinitionRef>,
    ),
    Projection {
        member_arguments: u32,
        member: PortableDefinitionRef,
        owner: PortableDefinitionRef,
        arguments: u32,
        #[serde(
            deserialize_with = "crate::decode_limits::nested",
            serialize_with = "crate::decode_limits::write_nested"
        )]
        bindings: Vec<PortableDefinitionRef>,
    },
    ValueStruct(PortableDefinitionRef, u32),
}

/// Codec-owned flat records. References are local to the enclosing file table.
/// Deserialization bounds node and binding counts without building a recursive type;
/// decode validates shape, depth, binding order and reference scope before adoption.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WireType {
    #[serde(
        deserialize_with = "crate::decode_limits::nested",
        serialize_with = "crate::decode_limits::write_nested"
    )]
    nodes: Vec<Node>,
}

impl WireType {
    /// Encode semantic types using the artifact's canonical file table.
    /// Returns identity, bounded shape or cancellation errors.
    pub fn encode(
        ty: &Ty,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, IdentityTransformError> {
        Ok(Self {
            nodes: wire_nodes(ty, encoding, cancel)?,
        })
    }

    /// Resolve bounded nodes into context-free types, without verification.
    /// Returns identity, bounded shape, canonical binding or cancellation errors.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<Ty, IdentityTransformError> {
        let mut nodes = self.nodes.into_iter();
        let ty = build(&mut nodes, 1, decoding, cancel)?;
        if nodes.next().is_some() {
            return Err(TypeTransformError::InvalidContract.into());
        }
        Ok(ty)
    }
}

fn ordered_bindings<'a, J: Ord>(
    bindings: &'a BTreeMap<DefinitionId, Ty>,
    convert: &mut impl FnMut(&DefinitionId) -> Result<J, IdentityTransformError>,
) -> Result<Vec<(J, &'a Ty)>, IdentityTransformError> {
    let mut result = bindings
        .iter()
        .map(|(id, ty)| Ok((convert(id)?, ty)))
        .collect::<Result<Vec<_>, IdentityTransformError>>()?;
    result.sort_by(|(left, _), (right, _)| left.cmp(right));
    if result.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err(TypeTransformError::InvalidContract.into());
    }
    Ok(result)
}

fn wire_nodes(
    ty: &Ty,
    encoding: &DefinitionEncoding,
    cancel: &CancellationToken,
) -> Result<Vec<Node>, IdentityTransformError> {
    let mut convert =
        |id: &DefinitionId| encoding.reference(id).map_err(IdentityTransformError::from);
    let mut pending = vec![(ty, 1usize)];
    let mut nodes = Vec::new();
    let mut budget = ShapeBudget::default();
    while let Some((ty, depth)) = pending.pop() {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        budget.enter(ty, depth)?;
        let node = match ty.kind() {
            TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => {
                return Err(TypeTransformError::InvalidContract.into());
            }
            TyKind::Host(item) => {
                // Compiler library units describe source declarations. A closed
                // Host application can only come from a Compact type table.
                if !item.arguments.is_empty() {
                    return Err(TypeTransformError::InvalidContract.into());
                }
                Node::Host(convert(&item.declaration)?)
            }
            TyKind::SelfType(id) => Node::SelfType(convert(id)?),
            TyKind::Parameter(GenericParam { owner, position }) => Node::Parameter {
                owner: BinderOwnerRecord::encode(owner, encoding, cancel)?,
                position: *position,
            },
            TyKind::Builtin(ty) => Node::Builtin(*ty),
            TyKind::Tuple(elements) => {
                pending.extend(elements.iter().rev().map(|ty| (ty, depth + 1)));
                Node::Tuple(elements.len() as u32)
            }
            TyKind::Function { params, result } => {
                pending.push((result, depth + 1));
                pending.extend(params.iter().rev().map(|ty| (ty, depth + 1)));
                Node::Function(params.len() as u32)
            }
            TyKind::Array(element) => {
                pending.push((element, depth + 1));
                Node::Array
            }

            TyKind::Struct(nominal) | TyKind::NativeObject(nominal) => {
                pending.extend(nominal.arguments.iter().rev().map(|ty| (ty, depth + 1)));
                if matches!((ty).kind(), TyKind::NativeObject(_)) {
                    Node::NativeObject(
                        convert(&nominal.declaration)?,
                        nominal.arguments.len() as u32,
                    )
                } else {
                    Node::Struct(
                        convert(&nominal.declaration)?,
                        nominal.arguments.len() as u32,
                    )
                }
            }
            TyKind::ValueStruct(ty) => {
                pending.extend(ty.arguments.iter().rev().map(|ty| (ty, depth + 1)));
                Node::ValueStruct(convert(&ty.declaration)?, ty.arguments.len() as u32)
            }
            TyKind::Enum(ty) => {
                pending.extend(ty.arguments.iter().rev().map(|ty| (ty, depth + 1)));
                Node::Enum(convert(&ty.declaration)?, ty.arguments.len() as u32)
            }
            TyKind::Trait(ty) => {
                let bindings = ordered_bindings(&ty.associated_types, &mut convert)?;
                pending.extend(bindings.iter().rev().map(|(_, ty)| (*ty, depth + 1)));
                pending.extend(ty.arguments.iter().rev().map(|ty| (ty, depth + 1)));
                Node::Trait(
                    convert(&ty.declaration)?,
                    ty.arguments.len() as u32,
                    bindings.into_iter().map(|(id, _)| id).collect(),
                )
            }
            TyKind::Projection {
                receiver,
                interface,
                member,
                arguments,
            } => {
                pending.extend(arguments.iter().rev().map(|ty| (ty, depth + 1)));
                let bindings = ordered_bindings(&interface.associated_types, &mut convert)?;
                pending.extend(bindings.iter().rev().map(|(_, ty)| (*ty, depth + 1)));
                pending.extend(interface.arguments.iter().rev().map(|ty| (ty, depth + 1)));
                pending.push((receiver, depth + 1));
                Node::Projection {
                    member_arguments: arguments.len() as u32,
                    member: convert(member)?,
                    owner: convert(&interface.declaration)?,
                    arguments: interface.arguments.len() as u32,
                    bindings: bindings.into_iter().map(|(id, _)| id).collect(),
                }
            }
        };
        nodes.push(node);
        if nodes.len() + pending.len() > MAX_NODES {
            return Err(TypeTransformError::LimitExceeded.into());
        }
    }
    Ok(nodes)
}

fn build(
    nodes: &mut IntoIter<Node>,
    depth: usize,
    decoding: &DefinitionDecoding,
    cancel: &CancellationToken,
) -> Result<Ty, IdentityTransformError> {
    cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
    let convert = |id| decoding.resolve(id);
    if depth > MAX_DEPTH {
        return Err(TypeTransformError::LimitExceeded.into());
    }
    let next = nodes.next().ok_or(TypeTransformError::InvalidContract)?;
    Ok(match next {
        Node::Host(id) => Ty::host(convert(id)?),
        Node::SelfType(id) => Ty::self_type(convert(id)?),
        Node::Parameter { owner, position } => {
            let owner = owner.decode(decoding, cancel)?;
            Ty::parameter(GenericParam { owner, position })
        }
        Node::Builtin(ty) => Ty::builtin(ty),
        Node::Tuple(count) => Ty::tuple(children(nodes, count, depth, decoding, cancel)?),
        Node::Function(count) => Ty::new(TyKind::Function {
            params: children(nodes, count, depth, decoding, cancel)?,
            result: Box::new(build(nodes, depth + 1, decoding, cancel)?),
        }),
        Node::Unassigned(never) => match never {},
        Node::Array => Ty::array(Box::new(build(nodes, depth + 1, decoding, cancel)?)),
        Node::Struct(id, count) => Ty::structure(NominalTy {
            associated_types: Default::default(),
            declaration: convert(id)?,
            arguments: children(nodes, count, depth, decoding, cancel)?,
        }),
        Node::ValueStruct(id, count) => Ty::value_struct(NominalTy {
            associated_types: Default::default(),
            declaration: convert(id)?,
            arguments: children(nodes, count, depth, decoding, cancel)?,
        }),
        Node::NativeObject(id, count) => Ty::native_object(NominalTy {
            associated_types: Default::default(),
            declaration: convert(id)?,
            arguments: children(nodes, count, depth, decoding, cancel)?,
        }),
        Node::Enum(id, count) => Ty::enumeration(NominalTy {
            associated_types: Default::default(),
            declaration: convert(id)?,
            arguments: children(nodes, count, depth, decoding, cancel)?,
        }),
        Node::Trait(id, count, bindings) => {
            let arguments = children(nodes, count, depth, decoding, cancel)?;
            let mut associated_types = BTreeMap::new();
            let mut previous = None;
            for id in bindings {
                if previous.as_ref().is_some_and(|previous| previous >= &id) {
                    return Err(TypeTransformError::InvalidContract.into());
                }
                previous = Some(id);
                let id = convert(id)?;
                if associated_types
                    .insert(id, build(nodes, depth + 1, decoding, cancel)?)
                    .is_some()
                {
                    return Err(TypeTransformError::InvalidContract.into());
                }
            }
            Ty::interface(NominalTy {
                declaration: convert(id)?,
                arguments,
                associated_types,
            })
        }
        Node::Projection {
            member_arguments,
            member,
            owner,
            arguments,
            bindings,
        } => {
            let receiver = Box::new(build(nodes, depth + 1, decoding, cancel)?);
            let arguments = children(nodes, arguments, depth, decoding, cancel)?;
            let mut associated_types = BTreeMap::new();
            let mut previous = None;
            for id in bindings {
                if previous.as_ref().is_some_and(|previous| previous >= &id) {
                    return Err(TypeTransformError::InvalidContract.into());
                }
                previous = Some(id);
                let id = convert(id)?;
                if associated_types
                    .insert(id, build(nodes, depth + 1, decoding, cancel)?)
                    .is_some()
                {
                    return Err(TypeTransformError::InvalidContract.into());
                }
            }
            Ty::new(TyKind::Projection {
                arguments: children(nodes, member_arguments, depth, decoding, cancel)?,
                receiver,
                interface: Box::new(NominalTy {
                    declaration: convert(owner)?,
                    arguments,
                    associated_types,
                }),
                member: convert(member)?,
            })
        }
    })
}

fn children(
    nodes: &mut IntoIter<Node>,
    count: u32,
    depth: usize,
    decoding: &DefinitionDecoding,
    cancel: &CancellationToken,
) -> Result<Vec<Ty>, IdentityTransformError> {
    if count as usize > nodes.len() {
        return Err(TypeTransformError::InvalidContract.into());
    }
    (0..count)
        .map(|_| build(nodes, depth + 1, decoding, cancel))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode_limits::excessive_sequence;
    use crate::{decode_limits::MAX_NESTED_RECORDS, type_wire::identity::PortableTypes};
    use kagari_base::identity::{DefinitionKind, ModuleIdentity, wire::PortableDefinitionTable};
    use postcard::{from_bytes, to_allocvec};

    #[test]
    fn character_wire_type_is_distinct_from_u32() {
        let encoding = PortableDefinitionTable::encode([]).unwrap();
        let decoding = encoding.table.decode(&Default::default()).unwrap();
        let cancel = CancellationToken::default();
        let character = Ty::builtin(BuiltinType::Char);
        let wire = WireType::encode(&character, &encoding, &cancel).unwrap();
        let bytes = to_allocvec(&wire).unwrap();
        let decoded: WireType = from_bytes(&bytes).unwrap();
        assert_eq!(decoded.decode(&decoding, &cancel).unwrap(), character);
        let integer = WireType::encode(&Ty::builtin(BuiltinType::U32), &encoding, &cancel).unwrap();
        assert_ne!(bytes, to_allocvec(&integer).unwrap());
    }

    #[test]
    fn associated_type_wire_rejects_noncanonical_and_oversized_bindings() {
        let trait_name = DefinitionId::root(ModuleIdentity::single_file("associated.kgr"))
            .unwrap()
            .child(DefinitionKind::Trait, "Read", 0)
            .unwrap();
        let item_name = trait_name
            .child(DefinitionKind::AssociatedType, "Item", 0)
            .unwrap();
        let other_name = trait_name
            .child(DefinitionKind::AssociatedType, "Other", 0)
            .unwrap();
        let encoding =
            PortableDefinitionTable::encode([&trait_name, &item_name, &other_name]).unwrap();
        let owner = encoding.reference(&trait_name).unwrap();
        let item = encoding.reference(&item_name).unwrap();
        let other = encoding.reference(&other_name).unwrap();
        let decoding = encoding.table.decode(&Default::default()).unwrap();
        for bindings in [vec![item, item], vec![other, item]] {
            let nodes = vec![
                Node::Trait(owner, 0, bindings),
                Node::Builtin(BuiltinType::I32),
                Node::Builtin(BuiltinType::Bool),
            ];
            let bytes = to_allocvec(&nodes).unwrap();
            let wire = from_bytes::<WireType>(&bytes).unwrap();
            assert!(matches!(
                wire.decode(&decoding, &Default::default()),
                Err(IdentityTransformError::Type(
                    TypeTransformError::InvalidContract
                ))
            ));
        }
        let oversized = vec![Node::Trait(owner, 0, vec![item; MAX_NESTED_RECORDS + 1])];
        assert_eq!(
            to_allocvec(&oversized).unwrap_err(),
            postcard::Error::SerdeSerCustom
        );
        // Supply the reader with a raw excessive count even though the
        // ordinary writer now refuses to emit one.
        let mut bytes = to_allocvec(&vec![Node::Trait(owner, 0, vec![])]).unwrap();
        assert_eq!(bytes.pop(), Some(0));
        bytes.extend(excessive_sequence(MAX_NESTED_RECORDS + 1));
        let error = from_bytes::<WireType>(&bytes).unwrap_err();
        assert_eq!(error, postcard::Error::SerdeDeCustom);

        let invalid = Ty::structure(NominalTy {
            declaration: trait_name,
            arguments: Vec::new(),
            associated_types: [(item_name, Ty::builtin(BuiltinType::I32))].into(),
        });
        assert!(!invalid.within_wire_limits());
        assert!(WireType::encode(&invalid, &encoding, &Default::default()).is_err());
    }

    #[test]
    fn abi_type_wire_rejects_malformed_and_oversized_nodes() {
        // An unassigned node must fail during deserialization, not become Array.
        assert!(from_bytes::<WireType>(&[1, 6, 0]).is_err());
        assert_eq!(to_allocvec(&Node::Array).unwrap(), [7]);
        let decoding = PortableDefinitionTable::encode([])
            .unwrap()
            .table
            .decode(&Default::default())
            .unwrap();
        let decode = |nodes: Vec<Node>| {
            let bytes = to_allocvec(&nodes).unwrap();
            from_bytes::<WireType>(&bytes)
                .unwrap()
                .decode(&decoding, &Default::default())
        };
        for nodes in [
            vec![],
            vec![Node::Array],
            vec![Node::Function(1), Node::Builtin(BuiltinType::I32)],
            vec![Node::Tuple(2), Node::Builtin(BuiltinType::I32)],
            vec![
                Node::Builtin(BuiltinType::I32),
                Node::Builtin(BuiltinType::I64),
            ],
        ] {
            assert!(matches!(
                decode(nodes),
                Err(IdentityTransformError::Type(
                    TypeTransformError::InvalidContract
                ))
            ));
        }
        let count_without_nodes = excessive_sequence(MAX_NESTED_RECORDS + 1);
        let error = from_bytes::<WireType>(&count_without_nodes).unwrap_err();
        assert_eq!(error, postcard::Error::SerdeDeCustom);
        let at_limit = Ty::tuple(vec![Ty::builtin(BuiltinType::I32); MAX_NODES - 1]);
        assert!(at_limit.within_wire_limits());
        assert!(PortableTypes::encode(&[at_limit], &Default::default()).is_ok());
        let too_wide: Ty = Ty::tuple(vec![Ty::builtin(BuiltinType::I32); MAX_NODES]);
        assert!(!too_wide.within_wire_limits());
        assert!(PortableTypes::encode(&[too_wide], &Default::default()).is_err());

        let mut deep = Ty::builtin(BuiltinType::I32);
        for _ in 1..MAX_DEPTH {
            deep = Ty::array(Box::new(deep));
        }
        assert!(deep.within_wire_limits());
        assert!(PortableTypes::encode(&[deep.clone()], &Default::default()).is_ok());
        deep = Ty::array(Box::new(deep));
        assert!(!deep.within_wire_limits());
        assert!(PortableTypes::encode(&[deep], &Default::default()).is_err());
        let mut nodes = (0..MAX_DEPTH).map(|_| Node::Array).collect::<Vec<_>>();
        nodes.push(Node::Builtin(BuiltinType::I32));
        assert!(matches!(
            decode(nodes),
            Err(IdentityTransformError::Type(
                TypeTransformError::LimitExceeded
            ))
        ));
    }
}
