use super::{const_abi_value, project};
use crate::source::lower::{module_contract, support::lower_scalar};
use crate::tests::common::{compilation, program_ok};
use crate::tests::standard::capture;
use kagari_base::identity::DefinitionKind;
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::{
    declarations::{
        TraitDef, TypeDefKind, callable::CallableImplementation, native::NativeStorageLayout,
        verify::validate_native_declarations,
    },
    exec_types as abi,
    exec_types::{
        PublicItem,
        inherent::native_signatures_match,
        named::{NamedContract, verify as named_verify},
        verify,
    },
};
use kagari_mir::instruction::Constant;
use kagari_sema::{aggregates::traits::MethodDefault, db::SemanticDb, typeck::scalar::ScalarValue};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{
    language::{Protocol, binding, constructors::NativeTypeConstructor, schema::CoreEnum},
    range::RangeKind,
    scalar::IntegerType,
    ty::{NominalTy, Ty, TyKind, inheritance::trait_closure},
};
use std::{collections::BTreeMap, slice};

#[test]
fn char_constants_preserve_scalar_domain_and_canonical_public_encoding() {
    for (value, encoded) in [
        ('\0', "const-v1:char:00000000"),
        ('\u{d7ff}', "const-v1:char:0000d7ff"),
        ('\u{e000}', "const-v1:char:0000e000"),
        ('🙂', "const-v1:char:0001f642"),
        ('\u{10ffff}', "const-v1:char:0010ffff"),
    ] {
        let scalar = ScalarValue::Char(value);
        assert_eq!(const_abi_value(&scalar), encoded);
        assert_eq!(lower_scalar(scalar), Constant::Char(value));
    }
}

#[test]
fn unified_integers_preserve_constant_encoding_and_physical_lowering() {
    for (ty, value, encoded, constant) in [
        (
            IntegerType::I8,
            -128,
            "const-v2:i8:-128",
            Constant::I32(-128),
        ),
        (
            IntegerType::I16,
            -32768,
            "const-v2:i16:-32768",
            Constant::I32(-32768),
        ),
        (IntegerType::I32, 42, "const-v1:i32:42", Constant::I32(42)),
        (
            IntegerType::I64,
            i128::from(i64::MIN),
            "const-v2:i64:-9223372036854775808",
            Constant::I64(i64::MIN),
        ),
        (
            IntegerType::I64,
            i128::from(i64::MAX),
            "const-v2:i64:9223372036854775807",
            Constant::I64(i64::MAX),
        ),
        (IntegerType::U8, 255, "const-v2:u8:255", Constant::I64(255)),
        (
            IntegerType::U16,
            65535,
            "const-v2:u16:65535",
            Constant::I64(65535),
        ),
        (
            IntegerType::U32,
            i128::from(u32::MAX),
            "const-v2:u32:4294967295",
            Constant::I64(i64::from(u32::MAX)),
        ),
        (
            IntegerType::U64,
            i128::from(u64::MAX),
            "const-v2:u64:18446744073709551615",
            Constant::U64(u64::MAX),
        ),
    ] {
        let scalar = ScalarValue::integer(value, ty).unwrap();
        assert_eq!(const_abi_value(&scalar), encoded);
        assert_eq!(lower_scalar(scalar), constant);
    }
}

#[test]
fn installed_native_declarations_keep_public_representation_and_payload_contracts() {
    let mut sources = SourceDatabase::default();
    sources
        .set("native-abi.kgr", "fn main() {}".into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(capture(sources.snapshot()), &Default::default())
        .unwrap();

    let language_types = [
        ("String", TypeDefKind::Native(NativeTypeConstructor::String)),
        (
            "Range",
            TypeDefKind::Native(NativeTypeConstructor::Range(RangeKind::Exclusive)),
        ),
        (
            "Future",
            TypeDefKind::NativeStorage(NativeStorageLayout::Future),
        ),
        (
            "Task",
            TypeDefKind::NativeStorage(NativeStorageLayout::Task),
        ),
        (
            "TaskScope",
            TypeDefKind::NativeStorage(NativeStorageLayout::TaskScope),
        ),
    ];
    let mut seen_language_types = language_types.map(|_| false);
    let mut seen_result = false;
    let mut seen_spawn_error = false;
    let mut seen_char_error = false;
    for declared in snapshot.modules() {
        if !matches!(
            declared.source().module_identity().package().as_str(),
            "kagari-core" | "kagari-alloc" | "kagari-std"
        ) {
            continue;
        }
        let analyzed = snapshot.module(declared.source().id()).unwrap();
        assert!(
            analyzed
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .is_empty(),
            "{}: {:?}",
            declared.source().name(),
            analyzed.analyze(&Default::default()).unwrap().diagnostics()
        );
        let program = snapshot
            .check_program(declared.source().id(), &Default::default())
            .unwrap();
        let input = compilation(&program);
        let abi =
            module_contract(input.module(input.root()).unwrap(), &Default::default()).unwrap();
        assert!(!abi.public_items.iter().any(|item| {
            matches!(item, PublicItem::Type(ty) if matches!(ty.name.as_str(), "Ref" | "RefMut"))
        }));
        let native: Vec<_> = abi
            .public_items
            .into_iter()
            .filter(|item| {
                matches!(item, PublicItem::Type(ty) if matches!(
                    ty.kind,
                    TypeDefKind::Native(_) | TypeDefKind::Enum | TypeDefKind::NativeStorage(_)
                ))
            })
            .collect();
        verify::validate(
            &native,
            declared.source().module_identity(),
            &Default::default(),
        )
        .unwrap();
        for item in &native {
            let PublicItem::Type(ty) = item else {
                unreachable!()
            };
            assert!(ty.fields.is_empty());
            if let Some((index, (_, expected))) = language_types
                .iter()
                .enumerate()
                .find(|(_, (name, _))| *name == ty.name)
            {
                assert_eq!(
                    ty.kind, *expected,
                    "executable representation of {}",
                    ty.name
                );
                let module =
                    DefinitionId::root(declared.source().module_identity().clone()).unwrap();
                let native = module
                    .child(DefinitionKind::NativeType, &ty.name, 0)
                    .unwrap();
                assert!(
                    snapshot
                        .module(declared.source().id())
                        .unwrap()
                        .analyze(&Default::default())
                        .unwrap()
                        .facts()
                        .aggregates
                        .scope(&Default::default())
                        .unwrap()
                        .native_type(&native)
                        .is_some()
                );
                seen_language_types[index] = true;
            }
            match ty.kind {
                TypeDefKind::Enum if ty.name == "Result" => {
                    assert_eq!(ty.name, "Result");
                    assert_eq!(ty.generic_params.len(), 2);
                    assert_eq!(
                        ty.variants
                            .iter()
                            .map(|variant| variant.name.as_str())
                            .collect::<Vec<_>>(),
                        ["Ok", "Err"]
                    );
                    assert_eq!(ty.variants[0].payload, [ty.generic_params[0].as_type()]);
                    assert_eq!(ty.variants[1].payload, [ty.generic_params[1].as_type()]);
                    seen_result = true;
                }
                TypeDefKind::NativeStorage(NativeStorageLayout::Future) => {
                    let canonical = binding::future_declaration();
                    assert_eq!(declared.source().module_identity(), canonical.module());
                    assert_eq!(ty.name, "Future");
                    assert_eq!(ty.generic_params.len(), 1);
                    assert!(ty.variants.is_empty());
                }
                TypeDefKind::Enum if ty.name == "SpawnError" => {
                    assert!(ty.generic_params.is_empty());
                    assert_eq!(
                        ty.variants
                            .iter()
                            .map(|variant| variant.name.as_str())
                            .collect::<Vec<_>>(),
                        ["ScopeClosed", "CapacityExceeded", "DispatchUnavailable"]
                    );
                    assert!(ty.variants.iter().all(|variant| variant.payload.is_empty()));
                    seen_spawn_error = true;
                }
                TypeDefKind::Enum if ty.name == "CharTryFromError" => {
                    let owner = declared.source().module_identity();
                    assert_eq!(owner.package().as_str(), "kagari-core");
                    assert!(owner.path_eq(&["char"]));
                    assert!(ty.generic_params.is_empty());
                    assert_eq!(ty.variants.len(), 1);
                    assert_eq!(ty.variants[0].name, "InvalidScalar");
                    assert!(ty.variants[0].payload.is_empty());
                    seen_char_error = true;
                }
                _ => {}
            }
        }
    }

    for ((name, _), seen) in language_types.into_iter().zip(seen_language_types) {
        assert!(seen, "missing language type {name}");
    }
    assert!(seen_result && seen_spawn_error && seen_char_error);
}

#[test]
fn installed_trait_contracts_and_defaults_lower_from_checked_source() {
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("trait-abi.kgr", "fn main() {}".into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(capture(sources.snapshot()), &Default::default())
        .unwrap();
    let root = snapshot
        .module(root)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .clone();
    let mut contracts = BTreeMap::new();
    for declared in snapshot.modules() {
        if declared.source().module_identity().package().as_str() != "kagari-core" {
            continue;
        }
        let analyzed = snapshot.module(declared.source().id()).unwrap();
        assert!(
            analyzed
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .is_empty(),
            "{}: {:?}",
            declared.source().name(),
            analyzed.analyze(&Default::default()).unwrap().diagnostics()
        );
        let program = snapshot
            .check_program(declared.source().id(), &Default::default())
            .unwrap();
        let input = compilation(&program);
        let checked = input.module(input.root()).unwrap();
        let module = module_contract(checked, &Default::default()).unwrap();
        if declared.source().module_identity() == &Protocol::From.module() {
            // The declaration of TryInto retains Self::Error even though its blanket
            // implementation returns the destination's TryFrom::Error.
            let trait_named = |name| {
                module
                    .public_items
                    .iter()
                    .find_map(|item| match item {
                        PublicItem::Trait(record) if record.name == name => Some(record),
                        _ => None,
                    })
                    .unwrap()
            };
            for name in ["From", "Into", "TryFrom", "TryInto"] {
                let [method] = trait_named(name).methods.as_slice() else {
                    panic!("{name} must retain its required method");
                };
                assert_eq!(method.implementation, CallableImplementation::Required);
            }
            let record = trait_named("TryInto");
            let [parameter] = record.generic_params.as_slice() else {
                panic!("TryInto has one destination parameter");
            };
            let [error] = record.associated_types.as_slice() else {
                panic!("TryInto has one associated error");
            };
            let owner = parameter.owner.authored().expect("authored TryInto binder");
            assert_eq!(
                owner
                    .child(DefinitionKind::AssociatedType, "Error", 0)
                    .unwrap(),
                error.declaration
            );
            let TyKind::Enum(result) = record.methods[0].signature.return_type.kind() else {
                panic!("try_into returns the source-owned Result");
            };
            assert_eq!(CoreEnum::Result.declaration(), result.declaration);
            assert_eq!(
                result.arguments,
                [
                    parameter.as_type(),
                    Ty::new(TyKind::Projection {
                        arguments: vec![],
                        receiver: Box::new(Ty::self_type(owner.clone())),
                        interface: Box::new(NominalTy {
                            declaration: owner.clone(),
                            arguments: vec![parameter.as_type()],
                            associated_types: BTreeMap::new(),
                        }),
                        member: error.declaration.clone(),
                    })
                ]
            );
        }
        for kind in Protocol::ALL {
            let id = kind.definition();
            let owner = id.module();
            if owner != declared.source().module_identity() {
                continue;
            }
            let record =
                abi::trait_contract(owner, &module.public_items, &module.trait_contracts, &id)
                    .expect("lowered source trait");
            let catalog = root.facts().aggregates.scope(&Default::default()).unwrap();
            let source = catalog.trait_(&id).unwrap();
            assert_eq!(record.generic_params.len(), source.generic_params.len());
            assert_eq!(record.methods.len(), source.methods.len());
            for (slot, method) in source.methods.iter().enumerate() {
                assert_eq!(record.methods[slot].signature.name, method.name);
                let expected = match &method.default {
                    None => CallableImplementation::Required,
                    Some(MethodDefault::Script) => CallableImplementation::Script,
                    Some(MethodDefault::Native) => panic!("open Native default on {id:?}"),
                };
                assert_eq!(record.methods[slot].implementation, expected);
            }
            assert!(contracts.insert(id, record.clone()).is_none());
        }
    }
    assert_eq!(contracts.len(), Protocol::ALL.len());
    for (id, record) in &contracts {
        let interface = NominalTy {
            declaration: id.clone(),
            arguments: record
                .generic_params
                .iter()
                .map(|parameter| parameter.as_type())
                .collect(),
            associated_types: BTreeMap::new(),
        };
        assert!(
            trait_closure(
                &interface,
                &Ty::self_type(id.clone()),
                &Default::default(),
                &|id| contracts.get(id).map(TraitDef::ancestry)
            )
            .is_ok(),
            "{}",
            record.name
        );
    }
    let add = Protocol::Add.definition();
    let method = &contracts[&add].methods[0];
    assert_eq!(method.signature.params[0].ty, Ty::self_type(add.clone()));
    let TyKind::Projection {
        receiver,
        interface,
        member,
        arguments,
    } = method.signature.return_type.kind()
    else {
        panic!("source-owned operator output projection");
    };
    assert_eq!(**receiver, Ty::self_type(add.clone()));
    assert_eq!(interface.declaration, add);
    assert_eq!(
        *member,
        add.child(DefinitionKind::AssociatedType, "Output", 0)
            .unwrap()
    );
    assert!(arguments.is_empty());
}

#[test]
fn derived_method_keeps_its_impl_scope_only_on_the_standalone_signature() {
    let program = program_ok(include_str!("../../../../tests/fixtures/derive/abi.kgr"));
    let input = compilation(&program);
    let module = input.module(input.root()).unwrap();
    let cancel = Default::default();
    let catalog = module.environment().aggregates().scope(&cancel).unwrap();
    let full = module_contract(module, &cancel).unwrap();
    let records = named_verify::validate(
        &full.named_declarations,
        &full.public_items,
        input.root(),
        &cancel,
    )
    .unwrap();
    assert_eq!(records.len(), 3, "two impls and only PartialEq::eq");
    assert_eq!(full.public_items.len(), 2);
    for (item, protocol) in full
        .public_items
        .iter()
        .zip([Protocol::PartialEq, Protocol::Eq])
    {
        let PublicItem::InterfaceTable(table) = item else {
            panic!("expected a derived interface table");
        };
        let owner = table.key.authored().unwrap();
        let delta = project(module, &catalog, Some(slice::from_ref(owner)), false).unwrap();
        assert_eq!(delta.public_items.as_slice(), slice::from_ref(item));
        assert!(
            delta.named_declarations.iter().eq(full
                .named_declarations
                .iter()
                .filter(|record| owner.contains(&record.declaration)))
        );
        assert!(table.method_origins.is_empty());
        let TyKind::Trait(interface) = table.trait_type.kind() else {
            panic!("expected a Core trait");
        };
        assert_eq!(interface.declaration, protocol.definition());
        let [parameter] = table.generic_params.as_slice() else {
            panic!("Key<T> has one impl binder");
        };
        assert_eq!(parameter.owner.authored(), Some(owner));
        let [bound] = table.bounds.as_slice() else {
            panic!("the member requires T to satisfy the derived protocol");
        };
        assert_eq!(bound.ty, parameter.as_type());
        assert_eq!(bound.constraints.as_slice(), slice::from_ref(interface));
        if protocol == Protocol::Eq {
            assert!(table.methods.is_empty());
            continue;
        }
        let [member] = table.methods.as_slice() else {
            panic!("PartialEq supplies one implementation method");
        };
        assert_eq!(member.implementation, CallableImplementation::Script);
        assert!(member.signature.generic_params.is_empty());
        assert!(member.signature.bounds.is_empty());
        let [receiver, other] = member.signature.params.as_slice() else {
            panic!("eq(self, other: Self)");
        };
        assert_eq!(receiver.ty, table.for_type);
        assert_eq!(other.ty, table.for_type);
        let target = owner.child(DefinitionKind::Method, "eq", 0).unwrap();
        let NamedContract::Function(function) = &records[&target].contract else {
            panic!("missing standalone eq");
        };
        assert_eq!(function.signature.generic_params, table.generic_params);
        assert_eq!(function.signature.bounds, table.bounds);
        assert_eq!(function.signature.params, member.signature.params);
    }
}

#[test]
fn every_installed_callable_and_public_contract_passes_portable_validation() {
    let mut sources = SourceDatabase::default();
    sources
        .set(
            "native-contracts.kgr",
            "fn main() {}".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(capture(sources.snapshot()), &Default::default())
        .unwrap();
    for declared in snapshot.modules() {
        let program = snapshot
            .check_program(declared.source().id(), &Default::default())
            .unwrap();
        let input = compilation(&program);
        let abi =
            module_contract(input.module(input.root()).unwrap(), &Default::default()).unwrap();
        let identity = declared.source().module_identity();
        named_verify::validate(
            &abi.named_declarations,
            &abi.public_items,
            identity,
            &Default::default(),
        )
        .unwrap_or_else(|error| panic!("invalid named inventory {identity}: {error:?}"));
        for declaration in &abi.native_declarations {
            assert!(
                validate_native_declarations(
                    slice::from_ref(declaration),
                    identity,
                    &Default::default()
                )
                .is_ok(),
                "invalid native declaration {declaration:#?}"
            );
        }
        for item in &abi.public_items {
            // Inherent receiver ownership requires the native constructor's
            // declaration from this same module.
            let mut context = vec![item.clone()];
            if matches!(item, PublicItem::InherentTable(_)) {
                context.extend(
                    abi.public_items
                        .iter()
                        .filter(|item| matches!(item, PublicItem::Type(_)))
                        .cloned(),
                );
            }
            assert!(
                verify::validate(&context, identity, &Default::default()).is_ok(),
                "invalid public declaration {identity}: {item:#?}"
            );
        }
        verify::validate(&abi.public_items, identity, &Default::default()).unwrap();
        assert!(native_signatures_match(
            &abi.public_items,
            &abi.native_declarations,
        ));
    }
}
