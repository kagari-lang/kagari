use crate::AnalysisError;
use crate::db::ProjectView;
use crate::db::SemanticDb;
use crate::{
    aggregates::traits::MethodDefault,
    db::BodyView,
    declarations::DeclarationId,
    semantic::signatures::FunctionImplementation,
    tests::{authored_sources, with_foundation_sources, with_standard_sources},
    typeck::table::CallTarget,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity, span::Span};
use kagari_hir::hir::ids::BodyOwner;
use kagari_source::identity::FileId;
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

fn insert(sources: &mut SourceDatabase, name: &str, text: &str) -> FileId {
    sources
        .bind_module(name, ModuleIdentity::new("pkg", [name]).unwrap())
        .unwrap();
    sources.set(name, text.into(), SourceLayer::Base).unwrap()
}

fn analyze(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(
        with_standard_sources(sources.snapshot()),
        &Default::default(),
    )
    .unwrap()
}

#[test]
fn source_trait_defaults_keep_their_owners_and_body_check_boundaries() {
    let mut docs = SourceDatabase::default();
    let provider = include_str!("../../../tests/fixtures/native/defaults.kgr");
    let invalid = include_str!("../../../tests/fixtures/native/defaults_invalid.kgr");
    let consumer = include_str!("../../../tests/fixtures/native/defaults_client.kgr");
    let capture = |docs: &mut SourceDatabase, provider| {
        with_foundation_sources(authored_sources(
            docs,
            [("demo", "bindings", provider), ("pkg", "root", consumer)],
            &[("pkg", "demo", "demo")],
        ))
    };
    let sources = capture(&mut docs, provider);
    let root = sources
        .files()
        .find(|file| file.module_identity().package().as_str() == "pkg")
        .unwrap()
        .id();
    let provider = sources
        .files()
        .find(|file| file.module_identity().package().as_str() == "demo")
        .unwrap()
        .id();
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let snapshot = db.snapshot(sources, &cancel).unwrap();
    let file = snapshot.module(root).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    let authoring_catalog = file.analyze(&Default::default()).unwrap().clone();
    let catalog = authoring_catalog
        .facts()
        .aggregates
        .scope(&Default::default())
        .unwrap();
    let implementation = catalog
        .implementations()
        .find(|item| {
            item.id.module()
                == file
                    .analyze(&Default::default())
                    .unwrap()
                    .facts()
                    .lowered
                    .source
                    .module_identity()
        })
        .unwrap();
    assert!(implementation.methods.is_empty());
    assert_eq!(catalog.implementation_methods(implementation).len(), 3);
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .facts()
            .typed
            .signatures
            .functions()
            .is_empty()
    );
    let contract = catalog
        .trait_(&implementation.trait_type.declaration)
        .unwrap();
    assert_eq!(contract.methods.len(), 3);
    for method in &contract.methods {
        let position = method.declaration.source_location().unwrap();
        assert_eq!(position.file, provider);
        assert!(matches!(method.default, Some(MethodDefault::Script)));
    }
    let native = snapshot.module(provider).unwrap();
    let native_facts = native.analyze(&Default::default()).unwrap().facts();
    let native_read = native_facts
        .lowered
        .module
        .headers
        .functions
        .iter()
        .find(|f| f.name == "leaf")
        .unwrap();
    assert!(
        native_facts
            .lowered
            .module
            .function_body(native_read.id)
            .is_none()
    );
    let defaults = || {
        native
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .typed
            .signatures
            .functions()
            .iter()
            .filter(|function| matches!(function.name.as_str(), "read" | "fixed" | "native_read"))
    };
    assert!(defaults().all(|function| {
        native
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .typed
            .type_table
            .call_resolution(
                native
                    .analyze(&Default::default())
                    .unwrap()
                    .facts()
                    .lowered
                    .module
                    .block(
                        native_facts
                            .lowered
                            .module
                            .function_body(function.id)
                            .unwrap(),
                    )
                    .tail_expr()
                    .unwrap(),
            )
            .is_some()
    }));

    // The extra bound is legal on the helper, but the first default cannot prove it for Self.
    let sources = capture(&mut docs, invalid);
    let signatures = db.snapshot(sources.clone(), &cancel).unwrap();
    let native_file = provider;
    let signature_file = signatures.module(native_file).unwrap();
    assert!(
        signature_file
            .signature_diagnostics(&Default::default())
            .unwrap()
            .is_empty(),
        "{:?}",
        signature_file
            .signature_diagnostics(&Default::default())
            .unwrap()
    );
    let methods = signature_file
        .signatures(&Default::default())
        .unwrap()
        .functions();
    assert_eq!(
        methods
            .iter()
            .filter(|method| matches!(method.name.as_str(), "read" | "fixed")
                && matches!(method.implementation, FunctionImplementation::Script))
            .count(),
        2
    );
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(matches!(
        db.snapshot(sources.clone(), &cancel),
        Err(AnalysisError::Cancelled)
    ));
    let failed = db.snapshot(sources, &Default::default()).unwrap();
    let failed = failed.module(native_file).unwrap();
    assert!(
        failed
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|diagnostic| matches!(
                &diagnostic.kind,
                DiagnosticKind::GenericBoundNotSatisfied { trait_name, .. } if trait_name == "Hash"
            )),
        "{:?}",
        failed.analyze(&Default::default()).unwrap().diagnostics()
    );
    for (name, valid) in [("read", false), ("fixed", true)] {
        let function = failed
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .typed
            .signatures
            .functions()
            .iter()
            .find(|function| function.name == name)
            .unwrap();
        assert_eq!(
            failed
                .analyze(&Default::default())
                .unwrap()
                .facts()
                .typed
                .body_is_valid(BodyOwner::Function(function.id)),
            valid,
            "{name}"
        );
    }
    assert!(defaults().all(|function| {
        native
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .typed
            .type_table
            .call_resolution(
                native
                    .analyze(&Default::default())
                    .unwrap()
                    .facts()
                    .lowered
                    .module
                    .block(
                        native_facts
                            .lowered
                            .module
                            .function_body(function.id)
                            .unwrap(),
                    )
                    .tail_expr()
                    .unwrap(),
            )
            .is_some()
    }));
}

#[test]
fn adding_a_script_default_satisfies_old_impls_without_changing_method_identity() {
    let mut sources = SourceDatabase::default();
    let text = "trait Action { fn act(self) -> i32; } struct Point {} impl Action for Point {}";
    let root = insert(&mut sources, "root", text);
    let mut db = SemanticDb::default();
    let old = analyze(&mut db, &sources);
    sources
        .set(
            "root",
            text.replace("-> i32;", "-> i32 { 1 }"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let new = analyze(&mut db, &sources);
    let before = old.module(root).unwrap();
    let after = new.module(root).unwrap();
    assert!(
        !before
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    assert!(
        after
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        after.analyze(&Default::default()).unwrap().diagnostics()
    );
    let authoring_before = before.analyze(&Default::default()).unwrap().clone();
    let before = &authoring_before.facts().aggregates;
    let authoring_after = after.analyze(&Default::default()).unwrap().clone();
    let after = &authoring_after.facts().aggregates;
    let a = before
        .traits()
        .find(|item| item.declaration.name == "Action")
        .unwrap();
    let b = after
        .traits()
        .find(|item| item.declaration.name == "Action")
        .unwrap();
    assert_eq!(a.methods[0].id, b.methods[0].id);
    assert_eq!(a.methods[0].default, None);
    assert_eq!(b.methods[0].default, Some(MethodDefault::Script));
}

#[test]
fn method_catalog_preserves_checked_bounds_beside_an_invalid_constraint() {
    let mut sources = SourceDatabase::default();
    let root = insert(
        &mut sources,
        "root",
        "use core::cmp::Eq; use core::hash::Hash; trait Reader<T: Eq + Hash> { fn read<U>(self, value: U) -> U where U: Missing + Eq + Hash; }",
    );
    let snapshot = analyze(&mut SemanticDb::default(), &sources);
    let file = snapshot.module(root).unwrap();
    assert_eq!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .len(),
        1
    );
    assert_eq!(
        file.analyze(&Default::default()).unwrap().diagnostics()[0]
            .kind
            .code(),
        "E0114"
    );
    let authoring_facts = file.analyze(&Default::default()).unwrap().clone();
    let facts = authoring_facts.facts();
    let method = &facts
        .aggregates
        .traits()
        .find(|t| t.declaration.name == "Reader")
        .unwrap()
        .methods[0];
    let signature = facts
        .typed
        .signatures
        .functions()
        .iter()
        .find(|f| f.name == "read")
        .unwrap();
    assert_eq!(method.bounds, signature.bounds);
    assert_eq!(method.bounds.len(), 2);
    for parameter in &method.generic_params {
        assert!(matches!(
            method.bounds[&parameter.as_type()].as_slice(),
            [_, _]
        ));
    }
    assert_ne!(
        method.generic_params[0].owner,
        method.generic_params[1].owner
    );
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .clone()
            .into_codegen()
            .is_err()
    );
}

#[test]
fn duplicate_trait_and_impl_methods_are_diagnosed_before_codegen() {
    for text in [
        "trait View { fn get(self) -> i32; fn get(self) -> bool; } fn call(x: View) { x.get(); }",
        "struct Point {} impl Point { fn get(self) -> i32 { 1 } fn get(self) -> i32 { 2 } }",
    ] {
        let mut sources = SourceDatabase::default();
        let file = insert(&mut sources, "root", text);
        let snapshot = analyze(&mut SemanticDb::default(), &sources);
        let file = snapshot.module(file).unwrap();
        let duplicate = file
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .find(|d| d.kind.code() == "E0111")
            .unwrap();
        let mut sites = text
            .match_indices("get")
            .map(|(index, _)| Span::new(index, index + 3));
        assert_eq!(duplicate.related(), sites.next());
        assert_eq!(duplicate.span, sites.next());
        assert!(
            file.analyze(&Default::default())
                .unwrap()
                .clone()
                .into_codegen()
                .is_err()
        );
    }
}

#[test]
fn imported_method_contract_edits_invalidate_consumers_and_preserve_old_snapshots() {
    let mut sources = SourceDatabase::default();
    let library = "pub trait View { fn read(self) -> i32; } fn helper() -> i32 { 1 }";
    insert(&mut sources, "lib", library);
    let text = "use pkg::lib::View; fn read(x: View) -> i32 { x.read() }";
    let root = insert(&mut sources, "root", text);
    let mut db = SemanticDb::default();
    let declarations = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let DeclarationId::Definition(ref owner) = declarations
        .module(root)
        .unwrap()
        .declarations()
        .iter()
        .find(|d| d.name == "read")
        .unwrap()
        .id
    else {
        panic!("function");
    };
    let body_project = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let body = body_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    let call = |body: &BodyView, return_type| {
        let module = &body.lowered().module;
        let function = &module.headers.functions[match body.body_owner() {
            BodyOwner::Function(id) => id.index(),
            _ => panic!("selected function"),
        }];
        let tail = module
            .block(module.function_body(function.id).unwrap())
            .tail_expr()
            .unwrap();
        let call = body.type_table().call_resolution(tail).unwrap();
        assert!(matches!(call.target, CallTarget::TraitMethod { .. }));
        assert_eq!(
            call.signature.unwrap().return_type,
            Ty::builtin(return_type)
        );
        call.target
    };
    assert!(body.diagnostics().is_empty());
    let target = call(&body, BuiltinType::I32);
    sources
        .set(
            "lib",
            library.replace("{ 1 }", "{ val x = 2; x }"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let refreshed_project = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let refreshed = refreshed_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(refreshed.diagnostics().is_empty());
    assert_eq!(call(&refreshed, BuiltinType::I32), target);
    sources
        .set(
            "lib",
            library.replace("fn read(self) -> i32", "fn read(self) -> String"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let invalidated_project = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let invalidated = invalidated_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(call(&invalidated, BuiltinType::String), target);
    assert_eq!(call(&body, BuiltinType::I32), target);
    assert!(
        invalidated
            .diagnostics()
            .iter()
            .any(|d| d.kind.code() == "E0229")
    );
    let mut fresh_db = SemanticDb::default();
    let fresh_declarations = fresh_db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let query = owner.clone();
    let fresh_owner = fresh_declarations
        .module(root)
        .unwrap()
        .declarations()
        .canonical_source_name(&query)
        .unwrap();
    let fresh_project = fresh_db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let fresh = fresh_project
        .module_by_identity((fresh_owner).module())
        .expect("selected module")
        .body(fresh_owner, &Default::default())
        .unwrap()
        .unwrap();
    invalidated.type_table().assert_same_source_facts(
        fresh.type_table(),
        invalidated.lowered().module.nodes.arena(),
        fresh.lowered().module.nodes.arena(),
    );
}
