//! Bounded flat encoding keeps untrusted ABI type decoding off the Rust call stack.

use crate::{
    range::RangeKind,
    scalar::BuiltinType,
    ty::{
        NominalTy, Ty,
        binder::wire::BinderOwnerRecord,
        identity::IdentityTransformError,
        shape::{self, ShapeBudget},
        substitution::{
            MAX_TYPE_DEPTH as MAX_DEPTH, MAX_TYPE_NODES as MAX_NODES, TypeTransformError,
        },
    },
};

use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        wire::{DefinitionDecoding, DefinitionEncoding, PortableDefinitionRef},
    },
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, vec::IntoIter};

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

    Range(RangeKind),
    Array,

    Struct(PortableDefinitionRef, u32),
    NativeObject(PortableDefinitionRef, u32),
    Enum(PortableDefinitionRef, u32),
    Trait(
        PortableDefinitionRef,
        u32,
        #[serde(deserialize_with = "crate::decode_limits::nested")] Vec<PortableDefinitionRef>,
    ),
    Projection {
        member_arguments: u32,
        member: PortableDefinitionRef,
        owner: PortableDefinitionRef,
        arguments: u32,
        #[serde(deserialize_with = "crate::decode_limits::nested")]
        bindings: Vec<PortableDefinitionRef>,
    },
    // The retired reference node occupied tag 13. Leave it unassigned.
}

/// Codec-owned flat records. References are local to the enclosing file table.
/// Deserialization bounds node and binding counts without building a recursive type;
/// decode validates shape, depth, binding order and reference scope before adoption.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WireType {
    #[serde(deserialize_with = "crate::decode_limits::nested")]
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
            nodes: ty.wire_nodes(encoding, cancel)?,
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

impl NominalTy {
    pub(crate) fn within_wire_limits(&self, cancel: &CancellationToken) -> bool {
        shape::validate_nominal(self, cancel).is_ok()
    }
}

impl Ty {
    pub fn within_wire_limits(&self) -> bool {
        self.wire_node_count(None).is_ok()
    }

    /// Count the nodes of the flat wire type without encoding or allocating it.
    /// Returns a shape error if the type cannot be encoded within wire limits.
    pub fn wire_node_count(
        &self,
        cancel: Option<&CancellationToken>,
    ) -> Result<usize, TypeTransformError> {
        shape::validate(self, cancel)
    }

    fn wire_nodes(
        &self,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Vec<Node>, IdentityTransformError> {
        let mut convert =
            |id: &DefinitionId| encoding.reference(id).map_err(IdentityTransformError::from);
        let mut pending = vec![(self, 1usize)];
        let mut nodes = Vec::new();
        let mut budget = ShapeBudget::new();
        while let Some((ty, depth)) = pending.pop() {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            budget.enter(ty, depth)?;
            let node = match ty {
                Self::Host(id) => Node::Host(convert(id)?),
                Self::SelfType(id) => Node::SelfType(convert(id)?),
                Self::Parameter { owner, position } => Node::Parameter {
                    owner: BinderOwnerRecord::encode(owner, encoding, cancel)?,
                    position: *position,
                },
                Self::Builtin(ty) => Node::Builtin(*ty),
                Self::Tuple(elements) => {
                    pending.extend(elements.iter().rev().map(|ty| (ty, depth + 1)));
                    Node::Tuple(elements.len() as u32)
                }
                Self::Function { params, result } => {
                    pending.push((result, depth + 1));
                    pending.extend(params.iter().rev().map(|ty| (ty, depth + 1)));
                    Node::Function(params.len() as u32)
                }
                Self::Range(element, kind) => {
                    pending.push((element, depth + 1));
                    Node::Range(*kind)
                }

                Self::Array(element) => {
                    pending.push((element, depth + 1));
                    Node::Array
                }

                Self::Struct(nominal) | Self::NativeObject(nominal) => {
                    pending.extend(nominal.arguments.iter().rev().map(|ty| (ty, depth + 1)));
                    if matches!(ty, Self::NativeObject(_)) {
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
                Self::Enum(ty) => {
                    pending.extend(ty.arguments.iter().rev().map(|ty| (ty, depth + 1)));
                    Node::Enum(convert(&ty.declaration)?, ty.arguments.len() as u32)
                }
                Self::Trait(ty) => {
                    let bindings = ordered_bindings(&ty.associated_types, &mut convert)?;
                    pending.extend(bindings.iter().rev().map(|(_, ty)| (*ty, depth + 1)));
                    pending.extend(ty.arguments.iter().rev().map(|ty| (ty, depth + 1)));
                    Node::Trait(
                        convert(&ty.declaration)?,
                        ty.arguments.len() as u32,
                        bindings.into_iter().map(|(id, _)| id).collect(),
                    )
                }
                Self::Projection {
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
        Node::Host(id) => Ty::Host(convert(id)?),
        Node::SelfType(id) => Ty::SelfType(convert(id)?),
        Node::Parameter { owner, position } => {
            let owner = owner.decode(decoding, cancel)?;
            owner.validate_position(position)?;
            Ty::Parameter { owner, position }
        }
        Node::Builtin(ty) => Ty::Builtin(ty),
        Node::Tuple(count) => Ty::Tuple(children(nodes, count, depth, decoding, cancel)?),
        Node::Function(count) => Ty::Function {
            params: children(nodes, count, depth, decoding, cancel)?,
            result: Box::new(build(nodes, depth + 1, decoding, cancel)?),
        },
        Node::Range(kind) => Ty::Range(Box::new(build(nodes, depth + 1, decoding, cancel)?), kind),

        Node::Array => Ty::Array(Box::new(build(nodes, depth + 1, decoding, cancel)?)),

        Node::Struct(id, count) => Ty::Struct(NominalTy {
            associated_types: Default::default(),
            declaration: convert(id)?,
            arguments: children(nodes, count, depth, decoding, cancel)?,
        }),
        Node::NativeObject(id, count) => Ty::NativeObject(NominalTy {
            associated_types: Default::default(),
            declaration: convert(id)?,
            arguments: children(nodes, count, depth, decoding, cancel)?,
        }),
        Node::Enum(id, count) => Ty::Enum(NominalTy {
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
            Ty::Trait(NominalTy {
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
            Ty::Projection {
                arguments: children(nodes, member_arguments, depth, decoding, cancel)?,
                receiver,
                interface: Box::new(NominalTy {
                    declaration: convert(owner)?,
                    arguments,
                    associated_types,
                }),
                member: convert(member)?,
            }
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
    use crate::ty::identity::PortableTypes;
    use bincode::Options;
    use kagari_common::identity::{DefinitionKind, ModuleIdentity, wire::PortableDefinitionTable};

    fn codec() -> impl Options {
        bincode::DefaultOptions::new()
            .with_fixint_encoding()
            .with_little_endian()
    }

    #[test]
    fn character_wire_type_is_distinct_from_u32() {
        let encoding = PortableDefinitionTable::encode([]).unwrap();
        let decoding = encoding.table.decode().unwrap();
        let cancel = CancellationToken::default();
        let character = Ty::Builtin(BuiltinType::Char);
        let wire = WireType::encode(&character, &encoding, &cancel).unwrap();
        let bytes = codec().serialize(&wire).unwrap();
        let decoded: WireType = codec().deserialize(&bytes).unwrap();
        assert_eq!(decoded.decode(&decoding, &cancel).unwrap(), character);
        let integer = WireType::encode(&Ty::Builtin(BuiltinType::U32), &encoding, &cancel).unwrap();
        assert_ne!(bytes, codec().serialize(&integer).unwrap());
    }

    #[test]
    fn associated_type_wire_preserves_identity_and_rejects_noncanonical_bindings() {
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
        let decoding = encoding.table.decode().unwrap();
        for bindings in [
            vec![item, item],
            vec![other, item],
            vec![item; MAX_NODES + 1],
        ] {
            let nodes = vec![
                Node::Trait(owner, 0, bindings),
                Node::Builtin(BuiltinType::I32),
                Node::Builtin(BuiltinType::Bool),
            ];
            match codec().deserialize::<WireType>(&codec().serialize(&nodes).unwrap()) {
                Err(_) => {}
                Ok(wire) => assert!(wire.decode(&decoding, &Default::default()).is_err()),
            }
        }
        let invalid = Ty::Struct(NominalTy {
            declaration: trait_name,
            arguments: Vec::new(),
            associated_types: [(item_name, Ty::Builtin(BuiltinType::I32))].into(),
        });
        assert!(!invalid.within_wire_limits());
        assert!(WireType::encode(&invalid, &encoding, &Default::default()).is_err());
    }

    #[test]
    fn abi_type_wire_rejects_malformed_and_oversized_nodes() {
        let decoding = PortableDefinitionTable::encode([])
            .unwrap()
            .table
            .decode()
            .unwrap();
        let reject = |nodes: Vec<Node>| {
            let bytes = codec().serialize(&nodes).unwrap();
            match codec().deserialize::<WireType>(&bytes) {
                Err(_) => {}
                Ok(wire) => assert!(wire.decode(&decoding, &Default::default()).is_err()),
            }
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
            reject(nodes);
        }
        reject(
            (0..MAX_NODES + 1)
                .map(|_| Node::Builtin(BuiltinType::I32))
                .collect(),
        );
        let at_limit = Ty::Tuple(vec![Ty::Builtin(BuiltinType::I32); MAX_NODES - 1]);
        assert!(at_limit.within_wire_limits());
        assert!(PortableTypes::encode(&[at_limit], &Default::default()).is_ok());
        let too_wide: Ty = Ty::Tuple(vec![Ty::Builtin(BuiltinType::I32); MAX_NODES]);
        assert!(!too_wide.within_wire_limits());
        assert!(PortableTypes::encode(&[too_wide], &Default::default()).is_err());

        let mut deep = Ty::Builtin(BuiltinType::I32);
        for _ in 1..MAX_DEPTH {
            deep = Ty::Array(Box::new(deep));
        }
        assert!(deep.within_wire_limits());
        assert!(PortableTypes::encode(&[deep.clone()], &Default::default()).is_ok());
        deep = Ty::Array(Box::new(deep));
        assert!(!deep.within_wire_limits());
        assert!(PortableTypes::encode(&[deep], &Default::default()).is_err());
        let mut nodes = (0..MAX_DEPTH).map(|_| Node::Array).collect::<Vec<_>>();
        nodes.push(Node::Builtin(BuiltinType::I32));
        reject(nodes);
    }
}
