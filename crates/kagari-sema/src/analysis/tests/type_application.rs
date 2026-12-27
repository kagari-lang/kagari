use crate::{
    db::{ProjectView, SemanticDb},
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
    tests::{analyze_with_standard, import_test_identity, insert_import_test_source},
    typeck::table::ResolvedTypeTarget,
};
use kagari_hir::hir::{expr::ExprKind, ty::TypeKind};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

fn snapshot(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(sources.snapshot(), &Default::default())
        .unwrap()
}

#[test]
fn script_collection_constructors_infer_items_through_source_aliases() {
    let source = SourceFile::new(
        "conversion_aliases.kgr",
        include_str!("../../../tests/fixtures/analysis/conversion_aliases.kgr"),
    );
    let analysis = analyze_with_standard(&source).unwrap();
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    let facts = analysis.facts();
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
            .map(Ty::into_kind)
    };
    assert!(matches!(
        call_type("Sequence::new"),
        Some(TyKind::Struct(nominal)) if nominal.arguments == [Ty::builtin(BuiltinType::I32)]
    ));
    assert!(matches!(
        call_type("Dictionary::new"),
        Some(TyKind::Struct(nominal))
            if nominal.arguments == [Ty::builtin(BuiltinType::I32), Ty::builtin(BuiltinType::Bool)]
    ));
}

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
        let analysis = analyze_with_standard(&SourceFile::new("empty.kgr", &text)).unwrap();
        let facts = analysis.facts();
        let reference = facts
            .lowered
            .module
            .headers
            .functions
            .iter()
            .find(|f| f.name == "bad")
            .unwrap()
            .params[0]
            .ty;
        assert!(matches!(&facts.lowered.module.type_ref(reference).kind,
            TypeKind::Generic { path, arguments, .. } if path.single_name() == Some(name) && arguments.is_empty()));
        let resolved = facts.typed.type_table.type_ref(reference).unwrap();
        assert_eq!(resolved.ty, Ty::error(), "{name}");
        match (&resolved.target, name) {
            (None, "i32") => (),
            (Some(ResolvedTypeTarget::Generic { owner, position: 0 }), "T") => {
                assert_eq!(owner.name(), Some("bad"))
            }
            (Some(ResolvedTypeTarget::Source(id)), _) => assert_eq!(id.name(), Some(name)),
            (target, _) => panic!("{name}: unexpected type target {target:?}"),
        }
        let (value, _) = facts.lowered.module.nodes.expressions().find(|(_, expr)| {
            matches!(&expr.kind, ExprKind::Name { path } if path.names(&facts.lowered.module.nodes).single_name() == Some("x"))
        }).unwrap();
        assert_eq!(
            facts.typed.type_table.expr_type(value),
            Some(Ty::builtin(BuiltinType::I32))
        );
        assert!(
            analysis
                .diagnostics()
                .iter()
                .any(|d| matches!(d.kind, DiagnosticKind::UnknownType { .. }))
        );
        assert!(analysis.into_codegen().is_err());
    }
}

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
            let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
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
                assert!(
                    matches!(function.params[0].ty.kind(), TyKind::Enum(_)),
                    "{text}"
                );
            } else {
                assert_eq!(function.params[0].ty, Ty::error(), "{text}");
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
            let analysis = analyze_with_standard(&SourceFile::new("independent.kgr", &text))
                .expect("installed declaration analysis");
            assert!(
                analysis.diagnostics().is_empty(),
                "{text}: {:?}",
                analysis.diagnostics()
            );
            assert!(analysis.into_codegen().is_ok(), "{text}");
        }
        let text = format!("fn bad<{name}>(x: {name}<{args}>) {{}}");
        let analysis = analyze_with_standard(&SourceFile::new("binder.kgr", text)).unwrap();
        let facts = analysis.facts();
        let reference = facts
            .lowered
            .module
            .headers
            .functions
            .first()
            .unwrap()
            .params[0]
            .ty;
        let resolved = facts.typed.type_table.type_ref(reference).unwrap();
        assert_eq!(resolved.ty, Ty::error());
        let Some(ResolvedTypeTarget::Generic { owner, position }) = resolved.target.clone() else {
            panic!("{name}: expected a generic binder target");
        };
        let binder = facts
            .declarations
            .get(&DeclarationId::GenericParameter { owner, position })
            .unwrap();
        assert_eq!(
            binder.source_location().unwrap().range.start,
            "fn bad<".len()
        );
        assert!(analysis.into_codegen().is_err());
    }
}

#[test]
fn unit_value_paths_do_not_reselect_a_same_named_type() {
    let mut sources = SourceDatabase::default();
    insert_import_test_source(&mut sources, "api", "pub value struct Tag<T>;");
    let file = insert_import_test_source(
        &mut sources,
        "root",
        include_str!("../../../tests/fixtures/analysis/unit_value_imports.kgr"),
    );
    let project = snapshot(&mut SemanticDb::default(), &sources);
    let analysis = project
        .module(file)
        .unwrap()
        .analyze(&Default::default())
        .unwrap();
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    let facts = analysis.facts();
    let table = &facts.typed.type_table;
    let module = &facts.lowered.module;
    let mut values = Vec::new();
    for (id, expr) in module.nodes.expressions() {
        let init = table.struct_init(id).unwrap();
        match expr.kind {
            ExprKind::Name { path } => {
                values.push(path.names(&module.nodes).to_string());
                assert_eq!(init.structure.module(), &import_test_identity("api"));
                assert_eq!(
                    facts.names.expr_resolution(id),
                    Some(ResolvedName::UnitConstructor(init.structure.clone()))
                );
                assert!(
                    matches!(table.expr_type(id).unwrap().kind(), TyKind::ValueStruct(tag)
                    if tag.declaration == init.structure && tag.arguments == [Ty::builtin(BuiltinType::I32)])
                );
            }
            ExprKind::StructInit { .. } => {
                assert_eq!(init.structure.module(), &import_test_identity("root"));
                assert!(
                    matches!(table.expr_type(id).unwrap().kind(), TyKind::Struct(tag)
                    if tag.declaration == init.structure && tag.arguments.is_empty())
                );
            }
            _ => panic!("unexpected expression {expr:?}"),
        }
    }
    values.sort_unstable();
    assert_eq!(values, ["Imported", "Tag", "pkg::api::Tag"]);
}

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
