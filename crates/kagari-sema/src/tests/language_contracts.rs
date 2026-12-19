use crate::{
    aggregates::AggregateCatalog,
    compile_input::provider::project_provider_modules,
    db::SemanticDb,
    language::semantics::{ProtocolSemantics, intrinsic_holds},
    tests::with_standard_sources,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, inheritance, substitution::TypeTransformError},
};

#[test]
fn portable_collection_upcast_requires_exact_associated_bindings() {
    let cancel = CancellationToken::default();
    let list_path = DefinitionId::root(ModuleIdentity::new("kagari-std", ["collections"]).unwrap())
        .unwrap()
        .child(DefinitionKind::Trait, "List", 0)
        .unwrap();
    let owners = [list_path.module().clone(), Protocol::Index.module()];
    let signatures = SemanticDb::default()
        .snapshot(with_standard_sources(SourceSnapshot::default()), &cancel)
        .unwrap();
    let files = signatures
        .modules()
        .filter(|file| owners.contains(file.source().module_identity()))
        .map(|file| file.source().id());
    let modules = project_provider_modules(&signatures, files, &cancel).unwrap();
    let lookup = |id: &DefinitionId| {
        if id.kind() != Some(DefinitionKind::Trait) || id.occurrence() != Some(0) || id.depth() != 1
        {
            return None;
        }
        modules
            .iter()
            .find(|module| &module.identity == id.module())?
            .traits
            .iter()
            .find(|contract| Some(contract.name.as_str()) == id.name())
            .map(|contract| contract.ancestry())
    };
    let list = NominalTy {
        declaration: list_path,
        arguments: vec![Ty::builtin(BuiltinType::I32)],
        associated_types: Default::default(),
    };
    let receiver = Ty::interface(list.clone());
    let closed = |ty: &Ty| Ok(ty.clone());
    let targets =
        inheritance::interface_upcast_targets(&list, &receiver, &cancel, &lookup, &closed).unwrap();
    let declaration = Protocol::Index.definition();
    let output = declaration
        .child(DefinitionKind::AssociatedType, "Output", 0)
        .unwrap();
    let expected = NominalTy {
        declaration,
        arguments: vec![Ty::builtin(BuiltinType::U64)],
        associated_types: [(output, Ty::builtin(BuiltinType::I32))].into(),
    };
    assert!(targets.contains(&expected), "{targets:?}");
    let mut missing = expected;
    missing.associated_types.clear();
    assert_eq!(
        inheritance::interface_upcast_targets(
            &missing,
            &Ty::interface(missing.clone()),
            &cancel,
            &lookup,
            &closed,
        ),
        Err(TypeTransformError::InvalidContract)
    );
}

fn diagnostics(text: &str) -> Vec<DiagnosticKind> {
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("contracts.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &CancellationToken::default(),
        )
        .unwrap();
    snapshot
        .module(id)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .diagnostics()
        .iter()
        .map(|diagnostic| diagnostic.kind.clone())
        .collect()
}

#[test]
fn iteration_requires_the_selected_receiver_and_matching_cursor_item() {
    let errors = diagnostics(include_str!(
        "../../tests/fixtures/typeck/iteration-wrong-result.kgr"
    ));
    for output in ["Cursor", "Iterator<Item = bool>", "I"] {
        assert!(errors.iter().any(|error| matches!(error,
            DiagnosticKind::InvalidAssociatedType { name, reason }
                if name == "Iter" && reason.contains(&format!("`{output}`")) && reason.contains("declared bound")
        )), "{errors:#?}");
    }
    for (view, missing) in [("Partial", "Iter"), ("Iterable<Iter = Cursor>", "Item")] {
        assert!(
            errors.iter().any(|error| matches!(error,
                DiagnosticKind::InvalidInterfaceType { trait_name, reason }
                    if trait_name == view && reason.contains(&format!("missing `{missing}`"))
                        && reason.contains("generic bound")
            )),
            "{errors:#?}"
        );
    }
    assert!(
        errors.iter().any(|error| matches!(error,
            DiagnosticKind::InvalidAssociatedType { name, reason }
                if name == "Iter" && reason.contains("conflicting associated outputs")
        )),
        "{errors:#?}"
    );
    assert!(
        errors.iter().any(|error| matches!(error,
            DiagnosticKind::AmbiguousMethod {name} if name == "iter"
        )),
        "{errors:#?}"
    );
    for receiver in ["T", "C"] {
        assert!(
            errors.iter().any(|error| matches!(error,
                DiagnosticKind::InvalidForIterable { type_name } if type_name == receiver
            )),
            "{errors:#?}"
        );
    }
    assert!(
        errors.contains(&DiagnosticKind::ReturnTypeMismatch {
            function_name: "wrong_receiver".into(),
            expected: "<C as Iterable>::Iter".into(),
            found: "<D as Iterable>::Iter".into(),
        }),
        "{errors:#?}"
    );
    assert!(
        errors.contains(&DiagnosticKind::ReturnTypeMismatch {
            function_name: "wrong_dependent".into(),
            expected: "Option<bool>".into(),
            found: "Option<i32>".into(),
        }),
        "{errors:#?}"
    );
    assert_eq!(errors.len(), 11, "{errors:#?}");
}

#[test]
fn builtin_arrays_type_check_without_installed_library_declarations() {
    let mut sources = SourceDatabase::default();
    let file = sources.set("arrays-only.kgr", "fn first<T>(values: [T]) -> T { values[0] } fn main() -> i32 { val empty: [u8] = []; var data: [i32] = [1, 2]; val alias = data; alias[0] = 42; data = [9]; first(alias) }".into(), SourceLayer::Base).unwrap();
    let mut analysis = SemanticDb::default();
    let snapshot = analysis
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let errors = snapshot
        .module(file)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .diagnostics();
    assert!(errors.is_empty(), "{errors:#?}");
    snapshot.check_program(file, &Default::default()).unwrap();
}

#[test]
fn intrinsic_equality_without_providers_does_not_fabricate_nominal_views() {
    let aggregates = AggregateCatalog::default();
    let cancel = CancellationToken::default();
    let catalog = aggregates.scope(&cancel).unwrap();
    let bounds = Default::default();
    let integer = Ty::builtin(BuiltinType::I32);
    let float = Ty::builtin(BuiltinType::F64);
    for source in [None, Some(&catalog)] {
        for protocol in [Protocol::Eq, Protocol::Hash, Protocol::PartialEq] {
            assert!(intrinsic_holds(
                protocol, &integer, source, &bounds, &cancel
            ));
            assert!(intrinsic_holds(
                protocol,
                &Ty::tuple(vec![integer.clone()]),
                source,
                &bounds,
                &cancel,
            ));
            assert_eq!(
                intrinsic_holds(protocol, &float, source, &bounds, &cancel),
                protocol == Protocol::PartialEq
            );
            assert_eq!(protocol.nominal(&catalog), None);
        }
    }
}
