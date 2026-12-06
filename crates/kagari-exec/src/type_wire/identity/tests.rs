use super::*;
use bincode::{DefaultOptions, Options};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_types::{
    language::{Protocol, binding},
    scalar::BuiltinType,
    ty::{
        GenericParam, NominalTy, Ty, TyKind,
        binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
    },
};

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
        (item.clone(), Ty::builtin(BuiltinType::I32)),
        (iter, Ty::array(Box::new(Ty::builtin(BuiltinType::I32)))),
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
        Ty::interface(nominal.clone()),
        Ty::new(TyKind::Projection {
            arguments: vec![Ty::builtin(BuiltinType::Bool)],
            receiver: Box::new(Ty::self_type(owner)),
            interface: Box::new(nominal),
            member: item,
        }),
        Ty::host(path(DefinitionKind::HostType, "Host")),
        Ty::structure(plain(DefinitionKind::Struct, "Schema")),
        Ty::enumeration(plain(DefinitionKind::Enum, "State")),
        Ty::native_object(plain(DefinitionKind::NativeType, "Storage")),
        Ty::tuple(vec![Ty::array(Box::new(Ty::builtin(BuiltinType::I32)))]),
        Ty::new(TyKind::Function {
            params: vec![
                GenericParam {
                    owner: path(DefinitionKind::Function, "run").into(),
                    position: 0,
                }
                .as_type(),
            ],
            result: Box::new(binding::option(Ty::builtin(BuiltinType::Bool))),
        }),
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
fn wire_encoding_rejects_recovery_nested_in_generic_contracts() {
    let cancel = CancellationToken::default();
    let owner = path(DefinitionKind::Function, "apply");
    let encoding = PortableDefinitionTable::encode([&owner]).unwrap();
    let parameter = GenericParam {
        owner: (&owner).into(),
        position: 0,
    }
    .as_type();
    let signature = |child| {
        Ty::new(TyKind::Function {
            params: vec![parameter.clone()],
            result: Box::new(Ty::array(Box::new(Ty::tuple(vec![child])))),
        })
    };
    assert!(WireType::encode(&signature(parameter.clone()), &encoding, &cancel).is_ok());
    for recovery in [Ty::infer(17), Ty::unknown(), Ty::error()] {
        assert!(matches!(
            WireType::encode(&signature(recovery), &encoding, &cancel),
            Err(IdentityTransformError::Type(
                TypeTransformError::InvalidContract
            ))
        ));
    }
}

#[test]
fn out_of_range_wire_references_fail_before_adoption() {
    let cancel = CancellationToken::default();
    let types = [Ty::host(path(DefinitionKind::HostType, "Host"))];
    let mut portable = PortableTypes::encode(&types, &cancel).unwrap();
    let mut deep = path(DefinitionKind::Struct, "Deep");
    for index in 0..20 {
        deep = deep
            .child(DefinitionKind::Field, &index.to_string(), 0)
            .unwrap();
    }
    let encoding = PortableDefinitionTable::encode([&deep]).unwrap();
    portable.types[0] = WireType::encode(&Ty::host(deep), &encoding, &cancel).unwrap();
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
