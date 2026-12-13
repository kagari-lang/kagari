use crate::{
    aggregates::{AggregateCatalog, implementations::ImplementationSearchLimits},
    db::{ProjectView, SemanticDb},
    language::{semantics as traits, semantics::ProtocolSemantics},
    semantic::signatures::FunctionImplementation,
    tests::{analyze_with_standard, with_foundation_sources},
    types::{TyExt, TypeSubstitution},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_source::{
    identity::FileId,
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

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

fn collection_application(declaration: DefinitionId, arguments: Vec<Ty>) -> NominalTy {
    NominalTy {
        declaration,
        arguments,
        associated_types: Default::default(),
    }
}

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

#[test]
fn native_receivers_require_declared_impls_and_satisfied_bounds() {
    let source = SourceFile::new(
        "native-collections.kgr",
        "native struct BareCursor; fn inspect(cursor: BareCursor) {}",
    );
    let analysis = analyze_with_standard(&source).unwrap();
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    let facts = analysis.facts();
    let cancel = Default::default();
    let catalog = facts.aggregates.scope(&cancel).unwrap();
    let empty_catalog = AggregateCatalog::default();
    let empty = empty_catalog.scope(&cancel).unwrap();
    let bounds = Default::default();
    let collection = |family, module, name, arguments| {
        let owner = ModuleIdentity::new("kagari-std", ["collections", family, module]).unwrap();
        let declaration = facts
            .declarations
            .top_level(&owner, DefinitionKind::Struct, name)
            .unwrap();
        Ty::structure(collection_application(declaration.clone(), arguments))
    };
    let item = Ty::builtin(BuiltinType::I32);
    let vec = collection("sequence", "vec", "Vec", vec![item.clone()]);
    let array = Ty::array(Box::new(item.clone()));
    for kind in ["List", "MutableList"] {
        let interface = collection_application(fixture_trait(kind), vec![item.clone()]);
        assert!(
            empty
                .declared_implementation(&interface, &vec, &bounds, &cancel)
                .is_none()
        );
        assert!(!traits::intrinsic_applies(
            &interface, &vec, &empty, &bounds, &cancel
        ));
        assert!(
            catalog
                .declared_implementation(&interface, &vec, &bounds, &cancel)
                .is_some()
        );
        // Fixed arrays cannot acquire List/MutableList from shared buffer layout.
        assert!(
            catalog
                .concrete_interface_implementation(
                    &interface,
                    &array,
                    &bounds,
                    ImplementationSearchLimits {
                        max_checks: 4096,
                        max_depth: 64
                    },
                    &cancel,
                )
                .unwrap()
                .is_none()
        );
    }

    let cursor = &facts
        .typed
        .signatures
        .functions()
        .iter()
        .find(|f| f.name == "inspect")
        .unwrap()
        .params[0]
        .ty;
    assert!(matches!(cursor.kind(), TyKind::NativeObject(_)));
    let iterator = Protocol::Iterator.nominal(&catalog).unwrap();
    assert!(
        traits::select_intrinsic_application(&iterator, cursor, &catalog, &bounds, &cancel)
            .is_none()
    );

    for (key, admitted) in [(BuiltinType::I32, true), (BuiltinType::F64, false)] {
        let arguments = vec![Ty::builtin(key), item.clone()];
        let target = collection("hash", "map", "HashMap", arguments.clone());
        let interface = collection_application(fixture_trait("Map"), arguments);
        assert_eq!(
            catalog
                .declared_implementation(&interface, &target, &bounds, &cancel)
                .is_some(),
            admitted,
            "{key:?}"
        );
    }
}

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
    let cancel = kagari_base::cancellation::CancellationToken::default();
    let select = || {
        traits::select_intrinsic_application(
            &interface,
            receiver,
            &catalog,
            &Default::default(),
            &cancel,
        )
    };
    let outputs = select().unwrap().associated_types;
    cancel.cancel();
    assert_eq!(select(), None);
    assert_eq!(
        outputs[definitions
            .member(
                &interface.declaration,
                DefinitionKind::AssociatedType,
                "Item",
                0
            )
            .unwrap()],
        Ty::builtin(BuiltinType::I32)
    );
    assert_eq!(outputs.len(), 1);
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
