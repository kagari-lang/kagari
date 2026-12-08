//! Public ABI codec ownership, canonical references and untrusted file limits.
use crate::declarations::{
    AssociatedConstDef, ConstDef, FieldDef, FnDecl, TraitDef, TypeDef, TypeDefKind,
    callable::{CallableImplementation, MethodPolicy},
    host::HostCallPolicy,
};
use crate::decode_limits::MAX_NESTED_RECORDS;
use crate::exec_types::{
    InterfaceTable, PublicItem, inherent::InherentTable, wire::PublicItemRecord,
};
use bincode::{DefaultOptions, Options};
use kagari_base::identity::definition::DefinitionId;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity, references::DefinitionReferenceError,
        references::DefinitionReferences, wire::PortableDefinitionTable,
    },
};
use kagari_types::{
    declaration::{AssociatedTypeDef, AssociatedTypeFamily, FnSignatureCore, Param, VariantDef},
    language::{binding, conversion::ConversionAdapter},
    scalar::BuiltinType,
    ty::{GenericBound, GenericParam, NominalTy, Ty},
    visibility::Visibility,
};
use std::collections::{BTreeMap, HashSet};

fn codec() -> impl Options {
    DefaultOptions::new()
        .with_fixint_encoding()
        .with_little_endian()
        .reject_trailing_bytes()
}

fn items(reverse: bool) -> Vec<PublicItem> {
    let root = DefinitionId::root(ModuleIdentity::single_file("abi.kgr")).unwrap();
    let mut declarations = vec![
        (DefinitionKind::Trait, "View"),
        (DefinitionKind::Trait, "Parent"),
        (DefinitionKind::Trait, "Key"),
        (DefinitionKind::Function, "factory"),
        (DefinitionKind::Impl, "Impl"),
    ];
    if reverse {
        declarations.reverse();
    }
    let ids = declarations
        .into_iter()
        .map(|(kind, name)| (name, root.child(kind, name, 0).unwrap()))
        .collect::<BTreeMap<_, _>>();
    let view = ids["View"].clone();
    let parent = ids["Parent"].clone();
    let mut members = vec!["Input", "Output"];
    if reverse {
        members.reverse();
    }
    let outputs = members
        .into_iter()
        .map(|name| {
            (
                name,
                parent
                    .child(DefinitionKind::AssociatedType, name, 0)
                    .unwrap(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let method = view.child(DefinitionKind::Method, "read", 0).unwrap();
    let item = view
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let constant = view.child(DefinitionKind::Const, "DEFAULT", 0).unwrap();
    let integer = Ty::builtin(BuiltinType::I32);
    let text = Ty::builtin(BuiltinType::String);
    let nominal = NominalTy {
        declaration: parent,
        arguments: vec![integer.clone()],
        associated_types: BTreeMap::from([
            (outputs["Input"].clone(), integer.clone()),
            (outputs["Output"].clone(), text.clone()),
        ]),
    };
    let parameter = GenericParam {
        owner: (&method).into(),
        position: 0,
    };
    let bound = GenericBound {
        ty: Ty::parameter(GenericParam {
            owner: (&method).into(),
            position: 0,
        }),
        constraints: vec![
            NominalTy {
                declaration: ids["Key"].clone(),
                arguments: vec![],
                associated_types: BTreeMap::new(),
            },
            nominal.clone(),
        ],
    };
    let function = FnDecl {
        host_policy: None,
        method_policy: Default::default(),
        implementation: CallableImplementation::Native(ids["factory"].clone()),
        signature: FnSignatureCore {
            name: "read".into(),
            generic_params: vec![parameter.clone()],
            bounds: vec![bound.clone()],
            params: vec![Param {
                name: "value".into(),
                ty: integer.clone(),
                mutable: false,
            }],
            return_type: Ty::interface(nominal.clone()),
        },
    };
    let associated = AssociatedTypeDef {
        generic_params: vec![],
        parameter_bounds: vec![],
        declaration: item.clone(),
        bounds: vec![nominal.clone()],
    };
    let result = binding::result_declaration().clone();
    let trait_def = TraitDef {
        associated_consts: vec![AssociatedConstDef {
            declaration: constant,
            ty: integer.clone(),
            default_value: Some("7".into()),
        }],
        name: "View".into(),
        supertraits: vec![nominal],
        generic_params: vec![],
        bounds: vec![],
        methods: vec![function.clone()],
        associated_types: vec![associated],
        conversion_adapter: Some(ConversionAdapter {
            method,
            error: item.clone(),
            result: result.clone(),
        }),
    };
    let parameters = [0, 1].map(|position| GenericParam {
        owner: (&result).into(),
        position,
    });
    let value = ConstDef {
        name: "DEFAULT".into(),
        ty: integer.clone(),
        value: "7".into(),
    };
    vec![
        PublicItem::Function(function.clone()),
        PublicItem::Const(value.clone()),
        PublicItem::Type(TypeDef {
            name: "Result".into(),
            kind: TypeDefKind::Enum,
            generic_params: parameters.to_vec(),
            bounds: vec![],
            fields: vec![],
            variants: vec![
                VariantDef {
                    name: "Ok".into(),
                    reports_failure: false,
                    shape: Default::default(),
                    payload: vec![parameters[0].as_type()],
                },
                VariantDef {
                    name: "Err".into(),
                    reports_failure: true,
                    shape: Default::default(),
                    payload: vec![parameters[1].as_type()],
                },
            ],
        }),
        PublicItem::Type(TypeDef {
            name: "State".into(),
            kind: TypeDefKind::Struct,
            generic_params: vec![],
            bounds: vec![],
            fields: vec![FieldDef {
                host_policy: None,
                visibility: Visibility::Public,
                name: "key".into(),
                ty: text,
                mutable: false,
            }],
            variants: vec![],
        }),
        PublicItem::Trait(trait_def),
        PublicItem::InterfaceTable(Box::new(InterfaceTable {
            method_origins: Vec::new(),
            associated_type_families: vec![AssociatedTypeFamily {
                declaration: item,
                generic_params: vec![],
                bounds: vec![],
                value: integer.clone(),
            }],
            associated_consts: vec![value],
            key: ids["Impl"].clone().into(),
            name: "Impl".into(),
            generic_params: vec![parameter.clone()],
            bounds: vec![bound.clone()],
            trait_type: Ty::interface(NominalTy {
                declaration: view,
                arguments: vec![],
                associated_types: BTreeMap::new(),
            }),
            for_type: integer.clone(),
            methods: vec![function.clone()],
        })),
        PublicItem::InherentTable(Box::new(InherentTable {
            declaration: ids["Impl"].clone(),
            name: "Impl".into(),
            generic_params: vec![parameter],
            bounds: vec![bound],
            for_type: integer,
            methods: vec![function],
        })),
    ]
}

fn encode(item: &PublicItem) -> Vec<u8> {
    let cancel = CancellationToken::default();
    let mut ids = HashSet::new();
    item.visit_definition_ids(
        &mut |id| {
            ids.insert(id.clone());
            Ok(())
        },
        &cancel,
    )
    .unwrap();
    let encoding = PortableDefinitionTable::encode(&ids).unwrap();
    let record = PublicItemRecord::encode(item, &encoding, &cancel).unwrap();
    codec().serialize(&(record, encoding.table)).unwrap()
}

#[test]
fn public_abi_records_roundtrip_independently_constructed_ids_and_preserve_binding_pairs() {
    let values = items(false);
    let reordered = items(true);
    let cancel = CancellationToken::default();
    // Reference-free constants may use any empty file table. Exercise a record
    // with an actual Native/binder reference at this scope boundary.
    let foreign = PortableDefinitionTable::encode([]).unwrap();
    assert!(PublicItemRecord::encode(&values[0], &foreign, &cancel).is_err());
    for (item, other) in values.iter().zip(&reordered) {
        let bytes = encode(item);
        assert_eq!(bytes, encode(other));
        let (wire, table): (PublicItemRecord, PortableDefinitionTable) =
            codec().deserialize(&bytes).unwrap();
        let decoding = table.decode().unwrap();
        let value = wire.decode(&decoding, &cancel).unwrap();
        assert_eq!(&value, item);
        let (wire, table): (PublicItemRecord, PortableDefinitionTable) =
            codec().deserialize(&bytes).unwrap();
        let cancelled = CancellationToken::default();
        cancelled.cancel();
        assert!(matches!(
            wire.decode(&table.decode().unwrap(), &cancelled),
            Err(DefinitionReferenceError::Cancelled)
        ));
    }
}

#[test]
fn public_abi_reader_bounds_declarations_before_reading_elements() {
    // Function tag, absent host policy, full method policy, and name. Only the
    // following vector count is malformed, so rejection must reach its reader.
    let header = (
        0u32,
        None::<HostCallPolicy>,
        MethodPolicy::default(),
        "read",
    );
    let generics = codec().serialize(&(&header, 0u32, u64::MAX)).unwrap();
    {
        let bytes = generics;
        let error = match codec().deserialize::<PublicItemRecord>(&bytes) {
            Ok(_) => panic!("accepted an unbounded signature vector"),
            Err(error) => error,
        };
        assert!(
            error
                .to_string()
                .contains("nested declaration count limit exceeded"),
            "{error}"
        );
    }
}

#[test]
fn public_abi_writer_enforces_nested_signature_counts() {
    let mut function = items(false)
        .into_iter()
        .find_map(|item| match item {
            PublicItem::Function(function) => Some(function),
            _ => None,
        })
        .unwrap();
    let parameter = function.signature.params[0].clone();
    function
        .signature
        .params
        .resize(MAX_NESTED_RECORDS, parameter.clone());
    let value = PublicItem::Function(function.clone());
    let bytes = encode(&value);
    let (wire, table): (PublicItemRecord, PortableDefinitionTable) =
        codec().deserialize(&bytes).unwrap();
    assert_eq!(
        wire.decode(&table.decode().unwrap(), &Default::default())
            .unwrap(),
        value
    );

    function.signature.params.push(parameter);
    let value = PublicItem::Function(function);
    let cancel = CancellationToken::default();
    let mut ids = HashSet::new();
    value
        .visit_definition_ids(
            &mut |id| {
                ids.insert(id.clone());
                Ok(())
            },
            &cancel,
        )
        .unwrap();
    let encoding = PortableDefinitionTable::encode(&ids).unwrap();
    let wire = PublicItemRecord::encode(&value, &encoding, &cancel).unwrap();
    let error = codec().serialize(&wire).unwrap_err();
    assert_eq!(error.to_string(), "nested declaration count limit exceeded");
}
