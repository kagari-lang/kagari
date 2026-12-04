use super::*;
use crate::{
    language::{Protocol, binding},
    scalar::BuiltinType,
    ty::{
        GenericParam, NominalTy,
        binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
        substitution::TypeSubstitution,
    },
};
use bincode::{DefaultOptions, Options};
use kagari_common::identity::{DefinitionKind, ModuleIdentity};

fn path(kind: DefinitionKind, name: &str) -> DefinitionId {
    DefinitionId::root(ModuleIdentity::single_file("types.kgr"))
        .unwrap()
        .child(kind, name, 0)
        .unwrap()
}

fn fixture(reverse: bool) -> Vec<Ty> {
    let owner = path(DefinitionKind::Trait, "Collection");
    let item = owner
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let iter = owner
        .child(DefinitionKind::AssociatedType, "Iter", 0)
        .unwrap();
    let param = GenericParam {
        owner: (&owner).into(),
        position: 0,
    }
    .as_type();
    let mut outputs = [
        (item.clone(), Ty::Builtin(BuiltinType::I32)),
        (iter, Ty::Array(Box::new(Ty::Builtin(BuiltinType::I32)))),
    ];
    if reverse {
        outputs.reverse();
    }
    let nominal = NominalTy {
        declaration: owner.clone(),
        arguments: vec![param.clone()],
        associated_types: outputs.into(),
    };
    let plain = |kind, name| NominalTy {
        declaration: path(kind, name),
        arguments: vec![param.clone()],
        associated_types: Default::default(),
    };
    let wrapper = GenericParam {
        owner: BinderOwner::Tuple(Box::new(TupleBinder {
            module: ModuleIdentity::single_file("bridge.kgr"),
            protocol: TupleProtocol::PartialEq,
            arity: 2,
            role: TupleBinderRole::Wrapper(
                Protocol::PartialEq
                    .definition()
                    .child(DefinitionKind::Method, "eq", 0)
                    .unwrap(),
            ),
        })),
        position: 1,
    };
    vec![
        wrapper.as_type(),
        Ty::Trait(nominal.clone()),
        Ty::Projection {
            arguments: vec![Ty::Builtin(BuiltinType::Bool)],
            receiver: Box::new(Ty::SelfType(owner)),
            interface: Box::new(nominal),
            member: item,
        },
        Ty::Host(path(DefinitionKind::HostType, "Host")),
        Ty::Struct(plain(DefinitionKind::Struct, "Schema")),
        Ty::Enum(plain(DefinitionKind::Enum, "State")),
        Ty::NativeObject(plain(DefinitionKind::NativeType, "Storage")),
        Ty::Tuple(vec![Ty::Array(Box::new(Ty::Builtin(BuiltinType::I32)))]),
        Ty::Function {
            params: vec![
                GenericParam {
                    owner: path(DefinitionKind::Function, "run").into(),
                    position: 0,
                }
                .as_type(),
            ],
            result: Box::new(binding::option(Ty::Builtin(BuiltinType::Bool))),
        },
    ]
}

fn codec() -> impl Options {
    DefaultOptions::new()
        .with_fixint_encoding()
        .with_little_endian()
}

#[test]
fn portable_types_preserve_every_reference_and_use_canonical_bytes() {
    let types = fixture(false);
    let cancel = CancellationToken::default();
    let encoded = PortableTypes::encode(&types, &cancel).unwrap();
    let bytes = codec().serialize(&encoded).unwrap();
    let separately_constructed = fixture(true);
    let second = PortableTypes::encode(&separately_constructed, &cancel).unwrap();
    assert_eq!(bytes, codec().serialize(&second).unwrap());
    assert_eq!(
        codec()
            .deserialize::<PortableTypes>(&bytes)
            .unwrap()
            .decode(&cancel)
            .unwrap(),
        types,
    );
    cancel.cancel();
    assert!(matches!(
        encoded.decode(&cancel),
        Err(IdentityTransformError::Type(TypeTransformError::Cancelled))
    ));
    assert!(matches!(
        PortableTypes::encode(&types, &cancel),
        Err(IdentityTransformError::Type(TypeTransformError::Cancelled))
    ));
}

#[test]
fn out_of_range_wire_references_fail_before_adoption() {
    let cancel = CancellationToken::default();
    let types = [Ty::Host(path(DefinitionKind::HostType, "Host"))];
    let mut portable = PortableTypes::encode(&types, &cancel).unwrap();
    let mut deep = path(DefinitionKind::Struct, "Deep");
    for index in 0..20 {
        deep = deep
            .child(DefinitionKind::Field, &index.to_string(), 0)
            .unwrap();
    }
    let encoding = PortableDefinitionTable::encode([&deep]).unwrap();
    portable.types[0] = WireType::encode(&Ty::Host(deep), &encoding, &cancel).unwrap();
    let portable = codec()
        .deserialize::<PortableTypes>(&codec().serialize(&portable).unwrap())
        .unwrap();
    assert!(matches!(
        portable.decode(&cancel),
        Err(IdentityTransformError::Identity(
            PortableDefinitionError::InvalidReference
        ))
    ));
}

#[test]
fn substitution_matches_independently_constructed_binders_but_not_other_owners() {
    #[cfg(target_pointer_width = "64")]
    assert_eq!(size_of::<GenericParam>(), 24);
    let owner = path(DefinitionKind::Function, "run");
    let binder = GenericParam {
        owner: path(DefinitionKind::Function, "run").into(),
        position: 0,
    };
    let arguments = [Ty::Builtin(BuiltinType::I64)];
    let substitution = TypeSubstitution::for_owner(&owner, &arguments);
    let other = GenericParam {
        owner: path(DefinitionKind::Function, "other").into(),
        position: 0,
    }
    .as_type();
    assert_eq!(
        substitution
            .apply(
                &Ty::Tuple(vec![binder.as_type(), other.clone()]),
                &Default::default()
            )
            .unwrap(),
        Ty::Tuple(vec![arguments[0].clone(), other]),
    );
}
