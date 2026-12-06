use crate::db::ProjectView;
use crate::db::SemanticDb;
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};

fn snapshot(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(sources.snapshot(), &Default::default())
        .unwrap()
}

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn native_collection_constructors_infer_items_through_source_aliases() {
    let text = "use std::collections::{HashMap};\nuse alloc::vec::Vec as Sequence; use std::collections::HashMap as Dictionary; fn collect() -> Vec<i32> { Sequence::new() } fn pairs() -> HashMap<i32, bool> { Dictionary::new() }";
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("conversion-aliases.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = snapshot(&mut SemanticDb::default(), &sources);
    let file = snapshot.file(id).unwrap();
    assert!(
        file.analyze(&Default::default()).unwrap().diagnostics().is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    let authoring_facts = file.to_unverified();
    let facts = authoring_facts.facts();
    let call_type = |name: &str| {
        facts
            .lowered
            .module
            .nodes
            .expressions()
            .find_map(|(id, expression)| {
                let ExprKind::Call { callee, .. } = &expression.kind else {
                    return None;
                };
                matches!(&facts.lowered.module.expr(*callee).kind,
                ExprKind::Name { path } if path.names(&facts.lowered.module.nodes).to_string() == name)
                .then(|| facts.typed.type_table.expr_type(id))
                .flatten()
            })
    };
    assert!(matches!(
        call_type("Sequence::new"),
        Some(Ty::NativeObject(nominal)) if nominal.arguments == [Ty::Builtin(BuiltinType::I32)]
    ));
    assert!(matches!(
        call_type("Dictionary::new"),
        Some(Ty::NativeObject(nominal))
            if nominal.arguments == [Ty::Builtin(BuiltinType::I32), Ty::Builtin(BuiltinType::Bool)]
    ));
}
*/

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn explicit_empty_applications_are_not_erased_to_bare_types() {
    for name in [
        "i32",
        "Point",
        "Mode",
        "View",
        "T",
        "String",
        "RangeFull",
        "Option",
        "Vec",
    ] {
        let text = format!(
            "use core::ops::RangeFull; struct Point {{}} enum Mode {{ Ready }} trait View {{}} fn bad<T>(value: {name}<>) {{}} fn good(x: i32) -> i32 {{ x }}"
        );
        let mut sources = SourceDatabase::default();
        let file = sources
            .set("empty.kgr", text.clone(), SourceLayer::Base)
            .unwrap();
        let analysis = snapshot(&mut SemanticDb::default(), &sources);
        let file = analysis.file(file).unwrap();
        let authoring_facts = file.to_unverified();
        let facts = authoring_facts.facts();
        let start = text.find(&format!("{name}<>")).unwrap();
        let reference = facts
            .lowered
            .module.headers
            .functions
            .iter()
            .find(|f| f.name == "bad")
            .unwrap()
            .params[0]
            .ty;
        assert!(matches!(&facts.lowered.module.type_ref(reference).kind,
            TypeKind::Generic { path, arguments, .. } if path.single_name() == Some(name) && arguments.is_empty()));
        assert_eq!(file.type_at(start), Some(Ty::Error), "{name}");
        assert_eq!(
            file.definition_at(start).map(|d| d.name.as_str()),
            (name != "i32").then_some(name)
        );
        assert_eq!(
            file.type_at(text.rfind(" x }").unwrap() + 1),
            Some(Ty::Builtin(BuiltinType::I32))
        );
        assert!(
            file.analyze(&Default::default()).unwrap()
                .diagnostics()
                .iter()
                .any(|d| d.kind.code() == "KG_TYPE_UNKNOWN_TYPE")
        );
        assert!(file.result().clone().into_codegen().is_err());
    }
}
*/

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn type_bindings_shadow_standard_constructors_independently_of_value_bindings() {
    for (name, args) in [
        ("HashMap", "i32, String"),
        ("Set", "i32"),
        ("Option", "i32"),
        ("Result", "i32, String"),
    ] {
        for declaration in [
            format!("struct {name} {{}}"),
            format!("enum {name} {{ Ready }}"),
            format!("trait {name} {{}}"),
            format!("use absent::{name};"),
        ] {
            let text = format!("{declaration} fn bad(x: {name}<{args}>) {{}}");
            let source = SourceFile::new("shadow.kgr", &text);
            let analysis = crate::tests::analyze_with_standard(&source)
                .expect("installed declaration analysis");
            let facts = analysis.facts();
            let function = facts
                .typed
                .signatures
                .functions()
                .iter()
                .find(|f| f.name == "bad")
                .unwrap();
            if declaration.starts_with("use ") && matches!(name, "Option" | "Result") {
                // An unresolved import binds neither namespace; prelude recovery remains available.
                assert!(matches!(function.params[0].ty, Ty::Enum(_)), "{text}");
            } else {
                assert_eq!(function.params[0].ty, Ty::Error, "{text}");
            }
            assert!(analysis.into_codegen().is_err(), "{text}");
        }
        let module = match name {
            "HashMap" | "Set" => "std::collections",
            "Option" => "core::option",
            "Result" => "core::result",
            _ => unreachable!(),
        };
        for declaration in [
            format!("fn {name}() {{}}"),
            format!("const {name}: i32 = 1;"),
        ] {
            let text =
                format!("use {module}::{name}; {declaration} fn accept(x: {name}<{args}>) {{}}");
            let analysis = crate::tests::analyze_with_standard(
                &SourceFile::new("independent.kgr", &text),
            )
            .expect("installed declaration analysis");
            assert!(
                analysis.diagnostics().is_empty(),
                "{text}: {:?}",
                analysis.diagnostics()
            );
            assert!(analysis.into_codegen().is_ok(), "{text}");
        }
        let text = format!("fn bad<{name}>(x: {name}<{args}>) {{}}");
        let mut sources = SourceDatabase::default();
        let id = sources
            .set("binder.kgr", text.clone(), SourceLayer::Base)
            .unwrap();
        let analysis = snapshot(&mut SemanticDb::default(), &sources);
        let file = analysis.file(id).unwrap();
        let application = text.find("x: ").unwrap() + 3;
        assert_eq!(file.type_at(application), Some(Ty::Error));
        assert_eq!(
            file.definition_at(application)
                .unwrap()
                .source_location().unwrap()
                .range
                .start,
            "fn bad<".len()
        );
    }
}
*/

#[test]
fn signature_applications_keep_recovery_facts_until_repaired() {
    let text = "fn before() {} fn bad<T>(x: T<>) {}";
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("edit.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let old = snapshot(&mut db, &sources);
    let edit = text.replace("fn before() {}", "fn before() { val n = 1; }");
    sources
        .set("edit.kgr", edit.clone(), SourceLayer::Overlay)
        .unwrap();
    let changed = snapshot(&mut db, &sources);
    let file = changed.module(id).unwrap();

    let fresh = snapshot(&mut SemanticDb::default(), &sources);
    file.analyze(&Default::default())
        .unwrap()
        .clone()
        .facts()
        .typed
        .type_table
        .assert_same_source_facts(
            &fresh
                .module(id)
                .unwrap()
                .analyze(&Default::default())
                .unwrap()
                .clone()
                .facts()
                .typed
                .type_table,
            file.analyze(&Default::default())
                .unwrap()
                .facts()
                .lowered
                .module
                .nodes
                .arena(),
            fresh
                .module(id)
                .unwrap()
                .analyze(&Default::default())
                .unwrap()
                .facts()
                .lowered
                .module
                .nodes
                .arena(),
        );
    sources
        .set("edit.kgr", edit.replace("T<>", "T"), SourceLayer::Overlay)
        .unwrap();
    let fixed = snapshot(&mut db, &sources);
    assert!(
        fixed
            .module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    for (snapshot, source) in [(&old, text), (&changed, edit.as_str())] {
        let file = snapshot.module(id).unwrap();
        let [diagnostic] = file.signature_diagnostics(&Default::default()).unwrap() else {
            panic!(
                "expected a signature error: {:?}",
                file.signature_diagnostics(&Default::default()).unwrap()
            );
        };
        assert!(matches!(
            diagnostic.kind,
            DiagnosticKind::UnknownType { .. }
        ));
        assert_eq!(diagnostic.span.unwrap().start, source.find("T<>").unwrap());
    }
}
