use crate::AnalyzerQueries;
use crate::file::FileQueries;
use crate::query_tests::{native::insert_bindings, project_packages, with_foundation};
use kagari_base::identity::ModuleIdentity;
use kagari_sema::db::ProjectView;
use kagari_sema::db::SemanticDb;
use kagari_sema::resolver::resolved::*;
use kagari_sema::{
    aggregates::{
        implementations::{ImplementationSearchContext, ImplementationSearchLimits},
        traits::MethodDefault,
    },
    declarations::DeclarationId,
    typeck::table::CallTarget,
};
use kagari_source::identity::*;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

fn insert(sources: &mut SourceDatabase, name: &str, text: &str) -> FileId {
    sources
        .bind_module(name, ModuleIdentity::new("pkg", [name]).unwrap())
        .unwrap();
    sources.set(name, text.into(), SourceLayer::Base).unwrap()
}

fn analyze(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(with_foundation(sources.snapshot()), &Default::default())
        .unwrap()
}

#[test]
fn script_defaults_and_closed_native_helpers_keep_source_identity() {
    let mut sources = SourceDatabase::default();
    let root = insert(
        &mut sources,
        "root",
        include_str!("../../tests/fixtures/native-default-catalog.kgr"),
    );
    let provider = insert_bindings(&mut sources);
    let snapshot = SemanticDb::default()
        .snapshot(
            project_packages(sources.snapshot(), &[("pkg", "demo", "demo")]),
            &Default::default(),
        )
        .unwrap();
    let file = snapshot.module(root).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );

    let catalog = &file
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .aggregates;
    let local = catalog
        .traits()
        .find(|item| item.declaration.name == "Local")
        .unwrap();
    assert_eq!(local.methods[0].default, None);
    for method in &local.methods[1..] {
        assert_eq!(method.default, Some(MethodDefault::Script));
        assert_eq!(method.declaration.source_location().unwrap().file, root);
    }
    let iterator = catalog
        .traits()
        .find(|item| item.declaration.name == "NativeRead")
        .unwrap();
    for name in ["read", "fixed"] {
        let method = iterator
            .methods
            .iter()
            .find(|method| method.name == name)
            .unwrap();
        assert_eq!(method.default, Some(MethodDefault::Script));
        let source = snapshot
            .source(method.declaration.source_location().unwrap().file)
            .unwrap();
        assert_eq!(source.id(), provider);
        let native = snapshot
            .module(method.declaration.source_location().unwrap().file)
            .unwrap();
        assert!(
            native
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .is_empty(),
            "{:?}",
            native.analyze(&Default::default()).unwrap().diagnostics()
        );
        let facts = native.analyze(&Default::default()).unwrap().facts();
        let Some(ResolvedName::Function(function)) =
            facts.declarations.definition_target(&method.id)
        else {
            panic!("default method function");
        };
        assert!(facts.lowered.module.function_body(function).is_some());
        assert!(
            facts
                .typed
                .type_table()
                .call_resolution(
                    facts
                        .lowered
                        .module
                        .block(facts.lowered.module.function_body(function).unwrap())
                        .tail_expr()
                        .unwrap()
                )
                .is_some()
        );
        let call_offset = source
            .text()
            .find(&format!("self::default_{name}()"))
            .unwrap();
        assert_eq!(
            FileQueries::new(native, &Default::default())
                .unwrap()
                .definition_at(call_offset + "self::".len())
                .unwrap()
                .name,
            format!("default_{name}")
        );
        let range = method.declaration.source_location().unwrap().range;
        assert_eq!(&source.text()[range.start..range.end], name);
    }
    let point = Ty::structure(NominalTy {
        declaration: catalog
            .structures()
            .find(|item| item.declaration.name == "Point")
            .unwrap()
            .id
            .clone(),
        arguments: vec![],
        associated_types: Default::default(),
    });
    let interface = NominalTy {
        declaration: local.id.clone(),
        arguments: vec![],
        associated_types: Default::default(),
    };
    let assumptions = Default::default();
    let cancel = Default::default();
    let search = ImplementationSearchContext {
        assumptions: &assumptions,
        limits: ImplementationSearchLimits {
            max_checks: 4096,
            max_depth: 64,
        },
        cancel: &cancel,
    };
    let (default, _) = catalog
        .implementation_method(&local.methods[1].id, &interface, &point, search)
        .unwrap()
        .unwrap();
    assert_eq!(
        catalog.default_method(&default).unwrap().1.id,
        local.methods[1].id
    );
    let (overridden, _) = catalog
        .implementation_method(&local.methods[2].id, &interface, &point, search)
        .unwrap()
        .unwrap();
    assert!(catalog.default_method(&overridden).is_none());
}

#[test]
fn imported_methods_keep_checked_parameters_self_types_and_source_targets() {
    let mut sources = SourceDatabase::default();
    let left = insert(
        &mut sources,
        "left",
        "pub trait View { fn read(self, value: i32) -> i32; fn copy(self) -> Self; } fn broken() { missing; }",
    );
    let right = insert(
        &mut sources,
        "right",
        "use alloc::string::String; pub trait View { fn read(self, value: String) -> String; }",
    );
    insert(
        &mut sources,
        "unused",
        "pub trait Hidden { fn read(self); }",
    );
    sources
        .bind_module(
            "unused",
            ModuleIdentity::new("independent", ["unused"]).unwrap(),
        )
        .unwrap();
    insert(&mut sources, "facade", "pub use pkg::left::View;");
    let text = "use alloc::string::String; use pkg::facade::View as L; use pkg::right::View as R; fn left(x: L) -> i32 { x.read(7) } fn right(x: R) -> String { x.read(\"ok\") } fn copy(x: L) -> L { x.copy() } fn bad(x: L) -> i32 { x.read(true) }";
    let root = insert(&mut sources, "root", text);
    let snapshot = analyze(&mut SemanticDb::default(), &sources);
    let analysis = snapshot.module(root).unwrap();
    let facts = analysis.analyze(&Default::default()).unwrap().facts();
    assert_eq!(
        facts
            .aggregates
            .traits()
            .filter(|t| t.id.module().package().as_str() == "pkg")
            .count(),
        2
    );
    assert!(
        facts
            .aggregates
            .traits()
            .all(|t| { !t.id.module().path_eq(&["unused"]) })
    );
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .type_at(text.find("x.read(7)").unwrap() + 2),
        Some(Ty::builtin(BuiltinType::I32))
    );
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .type_at(text.find("x.read(\"ok\")").unwrap() + 2),
        Some(Ty::builtin(BuiltinType::String))
    );
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(text.find("x.read(7)").unwrap() + 2)
            .unwrap()
            .source_location()
            .unwrap()
            .file,
        left
    );
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(text.find("x.read(\"ok\")").unwrap() + 2)
            .unwrap()
            .source_location()
            .unwrap()
            .file,
        right
    );
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .type_at(text.find("x.copy()").unwrap() + 2),
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .type_at(text.find("copy(x: L").unwrap() + "copy(x: ".len())
    );
    assert_eq!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .filter(|d| d.kind.code() == "KG_TYPE_ARGUMENT_TYPE_MISMATCH")
            .count(),
        1
    );
    assert!(
        !analysis
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| d.kind.code() == "KG_RESOLVE_UNKNOWN_NAME")
    );
    let methods = facts
        .lowered
        .module
        .nodes
        .expressions()
        .filter_map(
            |(id, _)| match facts.typed.type_table().call_resolution(id)?.target {
                CallTarget::TraitMethod { method, .. } => Some(method),
                _ => None,
            },
        )
        .collect::<Vec<_>>();
    assert_eq!(methods.len(), 4);
    assert_ne!(methods[0], methods[1]);
    assert_eq!(methods[0], methods[3]);
}

#[test]
fn invalid_method_parameter_does_not_discard_later_parameters_or_cascade_errors() {
    let mut sources = SourceDatabase::default();
    insert(
        &mut sources,
        "lib",
        "pub trait View { fn read(self, bad: Missing, later: i32) -> i32; }",
    );
    let text = "use pkg::lib::View; fn bad(x: View) -> i32 { x.read(true, \"wrong\") } fn good(x: i32) -> i32 { x }";
    let root = insert(&mut sources, "root", text);
    let snapshot = analyze(&mut SemanticDb::default(), &sources);
    let file = snapshot.module(root).unwrap();
    let method = &file
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .aggregates
        .traits()
        .find(|t| t.declaration.name == "View")
        .unwrap()
        .methods[0];
    assert_eq!(method.params.len(), 3);
    assert_eq!(method.params[1].ty, Ty::error());
    assert_eq!(method.params[2].ty, Ty::builtin(BuiltinType::I32));
    assert_eq!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .filter(|d| d.kind.code() == "KG_TYPE_ARGUMENT_TYPE_MISMATCH")
            .count(),
        1
    );
    assert!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(text.find("x.read").unwrap() + 2)
            .is_some()
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(text.rfind(" x }").unwrap() + 1),
        Some(Ty::builtin(BuiltinType::I32))
    );
}

#[test]
fn ambiguous_methods_have_no_call_target_and_duplicate_bounds_do_not_create_ambiguity() {
    for bounds in ["Left + Right", "Right + Left"] {
        let text = format!(
            "trait Left {{ fn get(self, n: i32) -> i32; }} trait Right {{ fn get(self, n: i32) -> i32; }} fn read<T: {bounds}>(x: T) -> i32 {{ x.get(missing) }}"
        );
        let mut sources = SourceDatabase::default();
        let file = insert(&mut sources, "root", &text);
        let snapshot = analyze(&mut SemanticDb::default(), &sources);
        let file = snapshot.module(file).unwrap();
        assert!(
            file.analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .iter()
                .any(|d| d.kind.code() == "KG_TYPE_AMBIGUOUS_METHOD"),
            "{:?}",
            file.analyze(&Default::default()).unwrap().diagnostics()
        );
        assert_eq!(
            file.analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .iter()
                .filter(|d| d.kind.code() == "KG_RESOLVE_UNKNOWN_NAME")
                .count(),
            1
        );
        let facts = file.analyze(&Default::default()).unwrap().facts();
        assert!(
            !facts.lowered.module.nodes.expressions().any(|(id, _)| facts
                .typed
                .type_table()
                .call_resolution(id)
                .is_some())
        );
        assert!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .definition_at(text.find("x.get").unwrap() + 2)
                .is_none()
        );
        assert!(
            file.analyze(&Default::default())
                .unwrap()
                .clone()
                .into_codegen()
                .is_err()
        );
    }
    let mut sources = SourceDatabase::default();
    let file = insert(
        &mut sources,
        "root",
        "trait Left { fn get(self) -> i32; } fn read<T: Left + Left>(x: T) -> i32 { x.get() }",
    );
    let snapshot = analyze(&mut SemanticDb::default(), &sources);
    assert!(
        snapshot
            .module(file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
}

#[test]
fn imported_method_contract_edits_refresh_consumers_and_preserve_old_snapshots() {
    let mut sources = SourceDatabase::default();
    let library = "pub trait View { fn read(self) -> i32; } fn helper() -> i32 { 1 }";
    insert(&mut sources, "lib", library);
    let text = "use pkg::lib::View; fn read(x: View) -> i32 { x.read() }";
    let root = insert(&mut sources, "root", text);
    let method = text.find("x.read").unwrap() + 2;
    let mut db = SemanticDb::default();
    let old = analyze(&mut db, &sources);
    let before = old
        .module(root)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts();
    let DeclarationId::Definition(owner) = &before
        .declarations
        .iter()
        .find(|d| d.name == "read")
        .unwrap()
        .id
    else {
        panic!("function");
    };
    let body_project = db
        .snapshot(with_foundation(sources.snapshot()), &Default::default())
        .unwrap();
    let body = body_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(body.diagnostics().is_empty());

    sources
        .set(
            "lib",
            library.replace("{ 1 }", "{ val x = 2; x }"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let refreshed_project = db
        .snapshot(with_foundation(sources.snapshot()), &Default::default())
        .unwrap();
    let refreshed = refreshed_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(refreshed.diagnostics().is_empty());
    assert_eq!(
        refreshed_project.queries().body_type_at(&refreshed, method),
        Some(Ty::builtin(BuiltinType::I32))
    );

    sources
        .set(
            "lib",
            library.replace(
                "fn read(self) -> i32",
                "fn read(self) -> alloc::string::String",
            ),
            SourceLayer::Overlay,
        )
        .unwrap();
    let changed_project = db
        .snapshot(with_foundation(sources.snapshot()), &Default::default())
        .unwrap();
    let changed = changed_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(
        changed
            .diagnostics()
            .iter()
            .any(|d| d.kind.code() == "KG_TYPE_RETURN_TYPE_MISMATCH")
    );
    assert_eq!(
        changed_project.queries().body_type_at(&changed, method),
        Some(Ty::builtin(BuiltinType::String))
    );
    assert_eq!(
        FileQueries::new(old.module(root).unwrap(), &Default::default())
            .unwrap()
            .type_at(method),
        Some(Ty::builtin(BuiltinType::I32))
    );
}
