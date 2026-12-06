use crate::{
    aggregates::implementations::ImplementationSearchLimits,
    db::{ProjectView, SemanticDb},
    language::{semantics as traits, semantics::ProtocolSemantics},
    semantic::signatures::FunctionImplementation,
    tests::with_foundation_sources,
    types::{TyExt, TypeSubstitution},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_source::{
    identity::FileId,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{language::Protocol, scalar::BuiltinType, ty::Ty};

fn fixture_trait(name: &str) -> DefinitionId {
    let (package, module) = match name {
        "List" | "Map" | "Set" | "MutableList" | "MutableMap" => ("kagari-std", "collections"),
        "Sum" | "Product" | "FromIterator" => ("kagari-core", "iter"),
        _ => panic!("unexpected fixture trait {name}"),
    };
    DefinitionId::root(ModuleIdentity::new(package, [module]).unwrap())
        .unwrap()
        .child(DefinitionKind::Trait, name, 0)
        .unwrap()
}

/* stdlib test support paused (NC01-NC06).
fn fixture_native(name: &str, kind: DefinitionKind) -> DefinitionId {
    let (package, module) = match name {
        "Vec" => ("kagari-alloc", "vec"),
        "CollectionCursor" => ("kagari-core", "iter"),
        "HashMap" => ("kagari-std", "collections"),
        _ => panic!("unexpected fixture type {name}"),
    };
    DefinitionId::root(ModuleIdentity::new(package, [module]).unwrap()).unwrap().child(kind, name, 0).unwrap()
}

fn foundation_interface(definitions: &Declarations, name: &str) -> NominalTy {
    NominalTy {
        declaration: definitions.canonical_source_name(&fixture_trait(name)).cloned().unwrap(),
        arguments: vec![],
        associated_types: Default::default(),
    }
} */

fn snapshot(text: &str) -> (ProjectView, FileId) {
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("native-contracts.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(
            with_foundation_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    (snapshot, root)
}

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn native_receivers_require_installed_impls_and_exact_host_access() {
    let (snapshot, root) = snapshot("fn main() {}");
    let authoring_catalog = snapshot
        .file(root)
        .unwrap()
        .to_unverified();
    let definitions = &authoring_catalog.facts().declarations;
    let catalog = &authoring_catalog.facts().aggregates;
    let item = Ty::Builtin(BuiltinType::I32);
    let mutable = Ty::NativeObject(NominalTy {
        declaration: definitions.canonical_source_name(&fixture_native("Vec", DefinitionKind::NativeType)).cloned()
            .unwrap(),
        arguments: vec![item.clone()],
        associated_types: Default::default(),
    });
    let array = Ty::Array(Box::new(item.clone()));
    for kind in ["List", "MutableList"] {
        let mut interface = foundation_interface(definitions, kind);
        interface.arguments.push(item.clone());
        assert!(
            AggregateCatalog::default()
                .declared_implementation( &interface, &mutable, &Default::default())
                .is_none()
        );
        assert!(!traits::intrinsic_applies(
            definitions,
            &interface,
            &mutable,
            None,
            &Default::default()
        ));
        assert!(
            catalog
                .declared_implementation( &interface, &mutable, &Default::default())
                .is_some()
        );
        // Fixed arrays cannot acquire List/MutableList from shared buffer layout.
        assert!(
            catalog
                .declared_implementation( &interface, &array, &Default::default())
                .is_none()
        );
        assert!(
            catalog
                .concrete_interface_implementation(
                    &interface,
                    &array,
                    &Default::default(),
                    ImplementationSearchLimits {
                        max_checks: 4096,
                        max_depth: 64
                    },
                    &Default::default()
                )
                .unwrap()
                .is_none()
        );
    }
    assert!(
        traits::iteration_outputs(
            definitions,
            Protocol::Iterator,
            &Ty::NativeObject(NominalTy {
                declaration: definitions.canonical_source_name(&fixture_native(
                        "CollectionCursor",
                        DefinitionKind::NativeType
                    ))
                    .unwrap(),
                arguments: vec![item],
                associated_types: Default::default()
            }),
            None,
            &Default::default()
        )
        .is_none()
    );
    let key = Ty::Builtin(BuiltinType::F64);
    let target = Ty::NativeObject(NominalTy {
        declaration: definitions.canonical_source_name(&fixture_native("HashMap", DefinitionKind::NativeType)).cloned()
            .unwrap(),
        arguments: vec![key.clone(), Ty::Builtin(BuiltinType::I32)],
        associated_types: Default::default(),
    });
    let mut interface = foundation_interface(definitions, "Map");
    interface.arguments = vec![key, Ty::Builtin(BuiltinType::I32)];
    assert!(
        catalog
            .declared_implementation_pattern(&interface, &target)
            .is_some()
    );
    assert!(
        catalog
            .declared_implementation( &interface, &target, &Default::default())
            .is_none()
    );
}
*/

#[test]
fn algorithm_trait_names_are_ordinary_user_contracts() {
    let (snapshot, root) = snapshot(
        "use core::iter::{Sum as CoreSum, Product, FromIterator}; trait Sum<T> { fn sum(self, value: T) -> T; } struct Values {} impl Sum<i32> for Values { fn sum(self, value: i32) -> i32 { value } }",
    );
    let authoring_facts = snapshot
        .module(root)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .clone();
    let definitions = &authoring_facts.facts().declarations;
    let facts = authoring_facts.facts();
    let catalog = facts.aggregates.scope(&Default::default()).unwrap();
    let implementation = catalog
        .implementations()
        .find(|item| item.id.module() == facts.lowered.source.module_identity())
        .unwrap();
    let interface = &implementation.trait_type;
    assert!(Protocol::from_definition(&interface.declaration).is_none());
    assert!(
        catalog
            .declared_implementation(
                interface,
                &implementation.for_type,
                &Default::default(),
                &Default::default()
            )
            .is_some()
    );
    assert!(
        catalog
            .concrete_interface_implementation(
                interface,
                &implementation.for_type,
                &Default::default(),
                ImplementationSearchLimits {
                    max_checks: 4096,
                    max_depth: 64
                },
                &Default::default()
            )
            .unwrap()
            .is_some()
    );
    let mut wrong = interface.clone();
    wrong.arguments[0] = Ty::builtin(BuiltinType::Bool);
    assert!(
        catalog
            .concrete_interface_implementation(
                &wrong,
                &implementation.for_type,
                &Default::default(),
                ImplementationSearchLimits {
                    max_checks: 4096,
                    max_depth: 64
                },
                &Default::default()
            )
            .unwrap()
            .is_none()
    );
    for kind in ["Sum", "Product", "FromIterator"] {
        let contract = catalog
            .trait_(
                &definitions
                    .canonical_source_name(&fixture_trait(kind))
                    .cloned()
                    .unwrap(),
            )
            .expect("foundation construction contract");
        assert_eq!(contract.methods.len(), 1);
        assert_eq!(contract.methods[0].generic_params.len(), 2);
    }
}

#[test]
fn source_iterator_implementation_is_not_native_dispatch() {
    let (snapshot, root) = snapshot(
        r#"
use core::iter::Iterator;
use core::option::Option;
use core::option::Option::None;
struct Cursor {}
impl Iterator for Cursor {
    type Item = i32;
    fn next(self) -> Option<i32> { None }
}
fn main() {}
"#,
    );
    let authoring_facts = snapshot
        .module(root)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .clone();
    let definitions = &authoring_facts.facts().declarations;
    let facts = authoring_facts.facts();
    let catalog = facts.aggregates.scope(&Default::default()).unwrap();
    let implementation = catalog
        .implementations()
        .find(|implementation| implementation.id.module() == facts.lowered.source.module_identity())
        .unwrap();
    let receiver = &implementation.for_type;
    let interface = Protocol::Iterator.nominal(&catalog).unwrap();
    assert!(
        catalog
            .concrete_interface_implementation(
                &interface,
                receiver,
                &Default::default(),
                ImplementationSearchLimits {
                    max_checks: 4096,
                    max_depth: 64
                },
                &Default::default()
            )
            .unwrap()
            .is_some()
    );
    assert!(
        catalog
            .declared_implementation(
                &interface,
                receiver,
                &Default::default(),
                &Default::default()
            )
            .is_some()
    );
    // Iteration is a language protocol, even when its selected body is script.
    assert!(traits::intrinsic_applies(
        &interface,
        receiver,
        &catalog,
        &Default::default(),
        &Default::default(),
    ));
    let outputs =
        traits::iteration_outputs(Protocol::Iterable, receiver, &catalog, &Default::default())
            .unwrap();
    let iterable = Protocol::Iterable.nominal(&catalog).unwrap();
    assert_eq!(
        outputs[definitions
            .member(
                &iterable.declaration,
                DefinitionKind::AssociatedType,
                "Item",
                0
            )
            .unwrap()],
        Ty::builtin(BuiltinType::I32)
    );
    assert_eq!(
        outputs[definitions
            .member(
                &iterable.declaration,
                DefinitionKind::AssociatedType,
                "Iter",
                0
            )
            .unwrap()],
        *receiver
    );
}

#[test]
fn every_native_signature_retains_resolved_public_types() {
    let signatures = SemanticDb::default()
        .snapshot(
            with_foundation_sources(Default::default()),
            &Default::default(),
        )
        .unwrap();
    let mut count = 0;
    for source in signatures.modules() {
        let file = signatures.module(source.source().id()).unwrap();
        assert!(
            file.signature_diagnostics(&Default::default())
                .unwrap()
                .is_empty(),
            "{}: {:?}",
            source.source().name(),
            file.signature_diagnostics(&Default::default()).unwrap()
        );
        for function in file.signatures(&Default::default()).unwrap().functions() {
            if !matches!(function.implementation, FunctionImplementation::Native) {
                continue;
            }
            let substitution: TypeSubstitution = function
                .generic_params
                .iter()
                .map(|parameter| {
                    let ty = if parameter.name == "I" {
                        Ty::array(Box::new(Ty::builtin(BuiltinType::I32)))
                    } else {
                        Ty::builtin(BuiltinType::I32)
                    };
                    (parameter.clone(), ty)
                })
                .collect();
            for parameter in &function.params {
                assert!(
                    !parameter.ty.substitute(&substitution).is_unresolved(),
                    "{}::{}",
                    function.name,
                    parameter.name
                );
            }
            assert!(
                !function
                    .return_type
                    .substitute(&substitution)
                    .is_unresolved(),
                "{}",
                function.name
            );
            count += 1;
        }
    }
    assert!(count > 0);
}

#[test]
fn checked_native_enum_signatures_preserve_slots_and_payloads() {
    let (snapshot, root) = snapshot(
        "use core::option::Option; use core::result::Result; use core::cmp::Ordering; fn main() {}",
    );
    let authoring_catalog = snapshot
        .module(root)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .clone();
    let catalog = authoring_catalog
        .facts()
        .aggregates
        .scope(&Default::default())
        .unwrap();
    for (kind, arity, expected) in [
        ("Option", 1, vec![("Some", 1), ("None", 0)]),
        ("Result", 2, vec![("Ok", 1), ("Err", 1)]),
        (
            "Ordering",
            0,
            vec![("Less", 0), ("Equal", 0), ("Greater", 0)],
        ),
    ] {
        let enumeration = catalog
            .enumerations()
            .find(|item| item.id.name() == Some(kind))
            .unwrap();
        assert_eq!(enumeration.generic_params.len(), arity);
        assert_eq!(
            enumeration
                .variants
                .iter()
                .map(|variant| (variant.name.as_str(), variant.payload.len()))
                .collect::<Vec<_>>(),
            expected
        );
        for (slot, variant) in enumeration.variants.iter().enumerate() {
            assert_eq!(variant.slot, slot);
        }
    }
}
