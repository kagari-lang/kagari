use super::{collect_module_abi, const_abi_value};
use crate::source::lower::support::lower_scalar;
use crate::tests::common::compilation;
use crate::tests::standard::standard_modules;
use kagari_common::identity::{DefinitionKind, map::DefinitionContext};
use kagari_contract::{
    types as abi,
    types::{PublicItem, inherent::native_signatures_match, named::verify as named_verify, verify},
};
use kagari_hir::{
    aggregates::traits::MethodDefault, analysis::AnalysisDatabase, typeck::scalar::ScalarValue,
};
use kagari_mir::instruction::Constant;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{
    callable::CallableImplementation,
    declaration::{
        TypeDefKind,
        native::{NativeStorageLayout, NativeTypeConstructor},
        verify::validate_native_declarations,
    },
    language::{Protocol, binding, schema::CoreEnum},
    range::RangeKind,
    scalar::IntegerType,
    ty::{NominalTy, Ty, inheritance::trait_closure},
};
use std::{collections::BTreeMap, slice};

#[test]
fn char_constants_preserve_scalar_domain_and_canonical_public_encoding() {
    let definitions = DefinitionContext::new().unwrap().snapshot();
    for (value, encoded) in [
        ('\0', "const-v1:char:00000000"),
        ('\u{d7ff}', "const-v1:char:0000d7ff"),
        ('\u{e000}', "const-v1:char:0000e000"),
        ('🙂', "const-v1:char:0001f642"),
        ('\u{10ffff}', "const-v1:char:0010ffff"),
    ] {
        let scalar = ScalarValue::Char(value);
        assert_eq!(const_abi_value(&scalar, &definitions), encoded);
        assert_eq!(lower_scalar(scalar), Constant::Char(value));
    }
}

#[test]
fn unified_integers_preserve_constant_encoding_and_physical_lowering() {
    let definitions = DefinitionContext::new().unwrap().snapshot();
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
        assert_eq!(const_abi_value(&scalar, &definitions), encoded);
        assert_eq!(lower_scalar(scalar), constant);
    }
}

#[test]
fn installed_native_declarations_keep_public_representation_and_payload_contracts() {
    let mut sources = SourceDatabase::default();
    sources
        .set("native-abi.kgr", "fn main() {}".into(), SourceLayer::Base)
        .unwrap();
    let snapshot = analysis_database()
        .snapshot(sources.snapshot(), &Default::default())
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
    for declared in snapshot.declaration_snapshot().files() {
        if !matches!(
            declared.source().module_identity().package.0.as_str(),
            "kagari-core" | "kagari-alloc" | "std"
        ) {
            continue;
        }
        let analyzed = snapshot.file(declared.source().id()).unwrap();
        assert!(
            analyzed.result().diagnostics().is_empty(),
            "{}: {:?}",
            declared.source().name(),
            analyzed.result().diagnostics()
        );
        let program = snapshot
            .check_program(declared.source().id(), &Default::default())
            .unwrap();
        let input = compilation(&program);
        let abi = collect_module_abi(input.module(input.root()).unwrap()).unwrap();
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
            analyzed.definitions(),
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
                let definitions = analyzed.definitions();
                let module = definitions
                    .lookup_root(declared.source().module_identity())
                    .unwrap();
                assert!(
                    definitions
                        .lookup_child(module, DefinitionKind::NativeType, &ty.name, 0)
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
                    assert_eq!(declared.source().module_identity(), &canonical.module);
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
                    assert_eq!(owner.package.0, "kagari-core");
                    assert_eq!(owner.path, ["char"]);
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
    let snapshot = analysis_database()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let root = snapshot
        .file(root)
        .unwrap()
        .to_unverified(&Default::default())
        .unwrap();
    let mut contracts = BTreeMap::new();
    for declared in snapshot.declaration_snapshot().files() {
        if declared.source().module_identity().package.0 != "kagari-core" {
            continue;
        }
        let analyzed = snapshot.file(declared.source().id()).unwrap();
        assert!(
            analyzed.result().diagnostics().is_empty(),
            "{}: {:?}",
            declared.source().name(),
            analyzed.result().diagnostics()
        );
        let program = snapshot
            .check_program(declared.source().id(), &Default::default())
            .unwrap();
        let input = compilation(&program);
        let checked = input.module(input.root()).unwrap();
        let module = collect_module_abi(checked).unwrap();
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
            let definitions = checked.environment().definitions();
            let owner = parameter.owner;
            assert_eq!(
                definitions.lookup_child(owner, DefinitionKind::AssociatedType, "Error", 0),
                Some(error.declaration)
            );
            let Ty::Enum(result) = &record.methods[0].return_type else {
                panic!("try_into returns the source-owned Result");
            };
            assert_eq!(
                definitions.lookup(&CoreEnum::Result.declaration()),
                Some(result.declaration)
            );
            assert_eq!(
                result.arguments,
                [
                    parameter.as_type(),
                    Ty::Projection {
                        arguments: vec![],
                        receiver: Box::new(Ty::SelfType(owner)),
                        interface: Box::new(NominalTy {
                            declaration: owner,
                            arguments: vec![parameter.as_type()],
                            associated_types: BTreeMap::new(),
                        }),
                        member: error.declaration,
                    }
                ]
            );
        }
        for kind in Protocol::ALL {
            let id = kind.definition(analyzed.definitions()).unwrap();
            let definitions = analyzed.definitions();
            let owner = definitions.resolve(id).unwrap().module();
            if owner != declared.source().module_identity() {
                continue;
            }
            let record = abi::trait_contract(
                owner,
                &module.public_items,
                &module.trait_contracts,
                &id,
                definitions,
            )
            .expect("lowered source trait");
            let source = root.records().facts().aggregates.trait_(&id).unwrap();
            assert_eq!(record.generic_params.len(), source.generic_params.len());
            assert_eq!(record.methods.len(), source.methods.len());
            for (slot, method) in source.methods.iter().enumerate() {
                assert_eq!(record.methods[slot].name, method.name);
                let expected = match &method.default {
                    None => CallableImplementation::Required,
                    Some(MethodDefault::Script) => CallableImplementation::Script,
                    Some(MethodDefault::Native(_)) => CallableImplementation::Native(method.id),
                };
                assert_eq!(record.methods[slot].implementation, expected);
            }
            assert!(contracts.insert(id, record.clone()).is_none());
        }
    }
    assert_eq!(contracts.len(), Protocol::ALL.len());
    for (id, record) in &contracts {
        let interface = NominalTy {
            declaration: *id,
            arguments: record
                .generic_params
                .iter()
                .map(|parameter| parameter.as_type())
                .collect(),
            associated_types: BTreeMap::new(),
        };
        assert!(
            trait_closure(&interface, &Ty::SelfType(*id), &Default::default(), &|id| {
                contracts.get(id)
            })
            .is_ok(),
            "{}",
            record.name
        );
    }
    let add = Protocol::Add.definition(root.definitions()).unwrap();
    let method = &contracts[&add].methods[0];
    assert_eq!(method.params[0].ty, Ty::SelfType(add));
    let Ty::Projection {
        receiver,
        interface,
        member,
        arguments,
    } = &method.return_type
    else {
        panic!("source-owned operator output projection");
    };
    assert_eq!(**receiver, Ty::SelfType(add));
    assert_eq!(interface.declaration, add);
    assert_eq!(
        *member,
        root.definitions()
            .lookup_child(add, DefinitionKind::AssociatedType, "Output", 0)
            .unwrap()
    );
    assert!(arguments.is_empty());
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
    let snapshot = analysis_database()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    for declared in snapshot.declaration_snapshot().files() {
        let analyzed = snapshot.file(declared.source().id()).unwrap();
        let program = snapshot
            .check_program(declared.source().id(), &Default::default())
            .unwrap();
        let input = compilation(&program);
        let abi = collect_module_abi(input.module(input.root()).unwrap()).unwrap();
        let identity = declared.source().module_identity();
        named_verify::validate(
            &abi.named_declarations,
            &abi.public_items,
            identity,
            analyzed.definitions(),
            &Default::default(),
        )
        .unwrap_or_else(|error| panic!("invalid named inventory {identity}: {error:?}"));
        for declaration in &abi.native_declarations {
            assert!(
                validate_native_declarations(
                    slice::from_ref(declaration),
                    identity,
                    analyzed.definitions(),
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
                verify::validate(
                    &context,
                    identity,
                    &Default::default(),
                    analyzed.definitions()
                )
                .is_ok(),
                "invalid public declaration {identity}: {item:#?}"
            );
        }
        verify::validate(
            &abi.public_items,
            identity,
            &Default::default(),
            analyzed.definitions(),
        )
        .unwrap();
        assert!(native_signatures_match(
            &abi.public_items,
            &abi.native_declarations,
            analyzed.definitions()
        ));
    }
}

fn analysis_database() -> AnalysisDatabase {
    let mut database = AnalysisDatabase::default();
    database.set_native_modules(standard_modules());
    database
}
