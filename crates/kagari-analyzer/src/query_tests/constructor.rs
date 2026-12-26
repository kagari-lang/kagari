use crate::file::FileQueries;
use crate::query_tests::{with_foundation, with_standard_sources};
use crate::{AnalyzerQueries, query_tests::common::assert_source_spelling};
use kagari_base::identity::ModuleIdentity;
use kagari_hir::hir::expr::ExprKind;
use kagari_sema::db::ProjectView;
use kagari_sema::db::SemanticDb;
use kagari_sema::declarations::DeclarationId;
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    language::binding,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

fn analyze(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(with_foundation(sources.snapshot()), &Default::default())
        .unwrap()
}

#[test]
fn core_and_local_variants_share_checked_constructor_and_pattern_facts() {
    let text = include_str!("../../tests/fixtures/core-and-local-variants.kgr");
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("variants.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let analysis = snapshot.module(file).unwrap();
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        analysis.analyze(&Default::default()).unwrap().diagnostics()
    );
    let facts = analysis.analyze(&Default::default()).unwrap().facts();
    let mut checked = 0;
    for (id, expression) in facts.lowered.module.nodes.expressions() {
        let ExprKind::Call { callee, .. } = &expression.kind else {
            continue;
        };
        let ExprKind::Name { path } = &facts.lowered.module.expr(*callee).kind else {
            continue;
        };
        let Some(name @ ("Some" | "LocalSome")) =
            path.names(&facts.lowered.module.nodes).single_name()
        else {
            continue;
        };
        let constructor = facts.typed.type_table().enum_constructor(id).unwrap();
        let variant = facts
            .aggregates
            .variant(constructor.variant.as_ref().unwrap())
            .unwrap();
        assert_eq!(variant.name, "Some");
        let owner = facts
            .aggregates
            .enumeration(&constructor.enumeration)
            .unwrap();
        assert_eq!(owner.id == binding::option_declaration(), name == "Some");
        let actual = facts.typed.type_table().expr_type(id).unwrap();
        assert_eq!(
            matches!((actual).kind(), TyKind::Enum(nominal) if nominal.declaration == binding::option_declaration()),
            name == "Some"
        );
        assert!(matches!((actual).kind(), TyKind::Enum(_)));
        checked += 1;
    }
    assert_eq!(checked, 2);
    for needle in ["Some(payload)", "None =>"] {
        let offset = text.find(needle).unwrap();
        let pattern = facts
            .lowered
            .module
            .nodes
            .expressions()
            .find_map(|(_, expression)| {
                let ExprKind::Match { arms, .. } = &expression.kind else {
                    return None;
                };
                arms.iter()
                    .find(|arm| facts.lowered.module.pattern_span(arm.pattern).start == offset)
                    .map(|arm| arm.pattern)
            })
            .unwrap();
        let variant = facts.typed.type_table().pattern_variant(pattern).unwrap();
        let variant = facts.aggregates.variant(variant).unwrap();
        assert_eq!(variant.owner.module().package().as_str(), "kagari-core");
        assert_eq!(
            snapshot
                .queries()
                .nominal_type_at(file, offset, &Default::default())
                .unwrap(),
            Some(binding::option_declaration()),
            "the matched pattern has type Option<i32> even though the arm returns i32",
        );
    }
    let core = snapshot
        .queries()
        .definition_at(file, text.find("Some(value)").unwrap(), &Default::default())
        .unwrap()
        .unwrap();
    let script = snapshot
        .queries()
        .definition_at(
            file,
            text.find("LocalSome(value)").unwrap(),
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    assert_ne!(core.id, script.id);
    assert_source_spelling(&snapshot, &core, "kagari-core:///core/option.kgr", "Some");
    assert_eq!(script.source_location().unwrap().file, file);
}

#[test]
fn explicit_variant_imports_shadow_prelude_in_calls_patterns_and_navigation() {
    let text = include_str!("../../tests/fixtures/variant-prelude-shadow.kgr");
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("shadowed-variants.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let analysis = snapshot.module(file).unwrap();
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        analysis.analyze(&Default::default()).unwrap().diagnostics()
    );
    let facts = analysis.analyze(&Default::default()).unwrap().facts();
    for (needle, spelling, core) in [
        ("Some(value)", "Some", false),
        ("None =>", "None", false),
        ("Some(payload)", "Some", false),
        ("Present(value)", "Some", true),
        ("Absent =>", "None", true),
        ("Present(payload)", "Some", true),
    ] {
        let declaration = snapshot
            .queries()
            .definition_at(file, text.find(needle).unwrap(), &Default::default())
            .unwrap()
            .unwrap();
        let uri = if core {
            "kagari-core:///core/option.kgr"
        } else {
            analysis.source().name()
        };
        assert_source_spelling(&snapshot, &declaration, uri, spelling);
        let DeclarationId::Definition(id) = &declaration.id else {
            panic!("variant declaration")
        };
        let variant = facts.aggregates.variant(id).unwrap();
        let enumeration = facts.aggregates.enumeration(&variant.owner).unwrap();
        assert_eq!(
            enumeration.id == binding::option_declaration(),
            core,
            "{needle}"
        );
    }
    let mut matches = 0;
    for (_, expression) in facts.lowered.module.nodes.expressions() {
        let ExprKind::Match { arms, .. } = &expression.kind else {
            continue;
        };
        for arm in arms.iter() {
            assert!(
                facts
                    .typed
                    .type_table()
                    .pattern_variant(arm.pattern)
                    .is_some()
            );
            assert!(
                !facts
                    .names
                    .pattern_is_irrefutable(&facts.lowered.module.nodes, arm.pattern)
            );
            matches += 1;
        }
    }
    assert_eq!(matches, 4);
}

#[test]
fn explicit_enum_navigation_separates_owner_arguments_and_variant_after_errors() {
    let text = "enum Event<T> { Empty, Data(T) } fn good() { Event<bool>::Data(true); } fn wrong() { Event<i32>::Data(false); } fn unknown() { Event<Missing>::Data(missing); }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("explicit-navigation.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let old = analyze(&mut db, &sources);
    assert!(old.check_program(file, &Default::default()).is_err());
    let changed = text.replace("Data(false)", "Data(1)");
    sources
        .set(
            "explicit-navigation.kgr",
            changed.clone(),
            SourceLayer::Base,
        )
        .unwrap();
    let new = analyze(&mut db, &sources);
    assert!(new.check_program(file, &Default::default()).is_err());
    for (snapshot, text) in [(&old, text), (&new, changed.as_str())] {
        let analysis = snapshot.module(file).unwrap();
        let enumeration = analysis
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .aggregates
            .enumerations()
            .find(|enumeration| {
                enumeration
                    .declaration
                    .source_location()
                    .is_some_and(|site| site.file == file)
            })
            .unwrap();
        for argument in ["bool", "i32", "Missing"] {
            let start = text.find(&format!("Event<{argument}>")).unwrap();
            assert_eq!(
                FileQueries::new(analysis, &Default::default())
                    .unwrap()
                    .definition_at(start)
                    .cloned(),
                Some(enumeration.declaration.clone())
            );
            let variant = start + format!("Event<{argument}>::").len();
            assert_eq!(
                FileQueries::new(analysis, &Default::default())
                    .unwrap()
                    .definition_at(variant)
                    .cloned(),
                Some(enumeration.variants[1].declaration.clone())
            );
            let Some(TyKind::Enum(ty)) = (FileQueries::new(analysis, &Default::default())
                .unwrap()
                .type_at(variant))
            .map(Ty::into_kind) else {
                panic!("variant type fact");
            };
            assert_eq!(ty.declaration, enumeration.id);
            assert_eq!(ty.arguments.len(), 1);
        }
        assert!(
            FileQueries::new(analysis, &Default::default())
                .unwrap()
                .definition_at(text.find("Missing").unwrap())
                .is_none()
        );
        assert_eq!(
            FileQueries::new(analysis, &Default::default())
                .unwrap()
                .type_at(text.find("bool>").unwrap()),
            Some(Ty::builtin(BuiltinType::Bool))
        );
        assert_eq!(
            FileQueries::new(analysis, &Default::default())
                .unwrap()
                .type_at(text.find("i32>").unwrap()),
            Some(Ty::builtin(BuiltinType::I32))
        );
        assert!(
            !analysis
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .is_empty()
        );
    }

    for (snapshot, has_mismatch) in [(&old, true), (&new, false)] {
        assert_eq!(
            snapshot
                .module(file)
                .unwrap()
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .iter()
                .any(|diagnostic| matches!(
                    diagnostic.kind,
                    DiagnosticKind::ArgumentTypeMismatch { .. }
                )),
            has_mismatch
        );
    }
}

#[test]
fn constructors_retain_nominal_targets_through_argument_errors() {
    let text = "enum Event { Empty, Data(i32, String) } fn good() -> Event { Event::Data(1, \"ok\") } fn empty() -> Event { Event::Empty } fn wrong() -> Event { Event::Data(true) } fn unknown() -> Event { Event::Absent(missing) }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("constructors.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = analyze(&mut SemanticDb::default(), &sources);
    let analysis = snapshot.module(file).unwrap();
    let facts = analysis.analyze(&Default::default()).unwrap().facts();
    let enumeration = facts
        .aggregates
        .enumerations()
        .find(|enumeration| {
            enumeration
                .declaration
                .source_location()
                .is_some_and(|site| site.file == file)
        })
        .unwrap();
    let good = text.find("Event::Data").unwrap();
    let wrong = text.rfind("Event::Data").unwrap();
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .type_at(good),
        Some(Ty::enumeration(NominalTy {
            associated_types: Default::default(),
            declaration: enumeration.id.clone(),
            arguments: Vec::new()
        }))
    );
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .type_at(wrong),
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .type_at(good)
    );
    for owner in [good, wrong, text.find("Event::Absent").unwrap()] {
        assert_eq!(
            FileQueries::new(analysis, &Default::default())
                .unwrap()
                .definition_at(owner)
                .cloned(),
            Some(enumeration.declaration.clone())
        );
        assert!(
            FileQueries::new(analysis, &Default::default())
                .unwrap()
                .definition_at(owner + "Event".len())
                .is_none()
        );
    }
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(good + "Event::".len()),
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(wrong + "Event::".len())
    );
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(good + "Event::".len())
            .cloned(),
        Some(enumeration.variants[1].declaration.clone())
    );
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(text.find("Event::Empty").unwrap() + "Event::".len())
            .cloned(),
        Some(enumeration.variants[0].declaration.clone())
    );
    assert!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(text.find("missing").unwrap())
            .is_none()
    );
    let codes = analysis
        .analyze(&Default::default())
        .unwrap()
        .diagnostics()
        .iter()
        .map(|d| d.kind.code())
        .collect::<Vec<_>>();
    assert_eq!(codes.iter().filter(|code| **code == "E0215").count(), 1);
    assert_eq!(codes.iter().filter(|code| **code == "E0204").count(), 1);
    let targets = facts
        .lowered
        .module
        .nodes
        .expressions()
        .filter_map(|(id, expr)| {
            matches!(expr.kind, ExprKind::Call { .. })
                .then(|| facts.typed.type_table().enum_constructor(id))
                .flatten()
        })
        .collect::<Vec<_>>();
    assert_eq!(targets.len(), 3);
    assert_eq!(
        targets
            .iter()
            .filter(|target| target.variant.is_none())
            .count(),
        1
    );
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .clone()
            .into_codegen()
            .is_err()
    );
}

#[test]
fn source_facades_and_value_parameters_preserve_constructor_owners() {
    let mut sources = SourceDatabase::default();
    let mut insert = |name: &str, text: &str| {
        let path = format!("memory://{name}");
        sources
            .bind_module(&path, ModuleIdentity::new("pkg", [name]).unwrap())
            .unwrap();
        sources.set(&path, text.into(), SourceLayer::Base).unwrap()
    };
    let left = insert("left", "pub enum Event { Data(i32) }");
    let right = insert("right", "pub enum Event { Data(String) }");
    insert("facade", "pub use pkg::left::Event;");
    let text = "use pkg::facade; use pkg::right; use pkg::left::Event; fn a() -> Event { facade::Event::Data(1) } fn b() -> right::Event { right::Event::Data(\"ok\") } fn same_name(Event: i32) -> Event { Event::Data(1) }";
    let root = insert("root", text);
    let snapshot = analyze(&mut SemanticDb::default(), &sources);
    let analysis = snapshot.module(root).unwrap();
    let a = FileQueries::new(analysis, &Default::default())
        .unwrap()
        .definition_at(text.find("facade::Event::Data").unwrap() + "facade::Event::".len())
        .unwrap();
    let b = FileQueries::new(analysis, &Default::default())
        .unwrap()
        .definition_at(text.find("right::Event::Data").unwrap() + "right::Event::".len())
        .unwrap();
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(text.find("facade::Event::Data").unwrap() + "facade::".len())
            .unwrap()
            .name,
        "Event"
    );
    assert_eq!(a.source_location().unwrap().file, left);
    assert_eq!(b.source_location().unwrap().file, right);
    assert_ne!(a.id, b.id);
    let same_name = text.rfind("Event::Data").unwrap();
    let owner = FileQueries::new(analysis, &Default::default())
        .unwrap()
        .definition_at(same_name)
        .unwrap();
    assert_eq!(owner.name, "Event");
    assert_eq!(owner.source_location().unwrap().file, left);
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(same_name + "Event::".len())
            .unwrap()
            .id,
        a.id
    );
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        analysis.analyze(&Default::default()).unwrap().diagnostics()
    );
}

#[test]
fn struct_update_base_reads_are_resolved_and_captured() {
    let text =
        "struct Item { val value: i32 } fn copy(base: Item) -> fn() -> Item { || Item { ..base } }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("update-capture.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = analyze(&mut SemanticDb::default(), &sources);
    let analysis = snapshot.module(file).unwrap();
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        analysis.analyze(&Default::default()).unwrap().diagnostics()
    );
    let facts = analysis.analyze(&Default::default()).unwrap().facts();
    let closure = facts
        .lowered
        .module
        .nodes
        .expressions()
        .find(|(_, expr)| matches!(expr.kind, ExprKind::Closure { .. }))
        .unwrap()
        .0;
    assert_eq!(facts.names.closure_captures(closure).len(), 1);

    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(text.find("..base").unwrap() + 2)
            .unwrap()
            .name,
        "base"
    );
    analysis
        .analyze(&Default::default())
        .unwrap()
        .clone()
        .into_codegen()
        .expect("captured update base");
}

#[test]
fn selected_body_queries_keep_constructor_targets_and_detect_payload_changes() {
    let text =
        "enum Event { Data(i32) } fn first() -> i32 { 1 } fn keep() -> Event { Event::Data(7) }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("cache.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let old = analyze(&mut db, &sources);
    let old_facts = old
        .module(file)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts();
    let DeclarationId::Definition(owner) = &old_facts
        .declarations
        .iter()
        .find(|d| d.name == "keep")
        .unwrap()
        .id
    else {
        panic!("function")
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
    let old_expr = body
        .lowered()
        .module
        .nodes
        .expressions()
        .find(|(id, e)| {
            matches!(e.kind, ExprKind::Call { .. })
                && body.type_table().enum_constructor(*id).is_some()
        })
        .unwrap()
        .0;
    let changed = text.replace("{ 1 }", "{ val n = 2; n }");
    sources
        .set("cache.kgr", changed.clone(), SourceLayer::Overlay)
        .unwrap();
    let current_project = db
        .snapshot(with_foundation(sources.snapshot()), &Default::default())
        .unwrap();
    let current = current_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(current.diagnostics().is_empty());
    assert!(current.type_table().enum_constructor(old_expr).is_none());
    let current_constructor = current
        .lowered()
        .module
        .nodes
        .expressions()
        .find_map(|(id, _)| current.type_table().enum_constructor(id))
        .expect("current constructor target");
    assert_eq!(
        current_constructor,
        body.type_table().enum_constructor(old_expr).unwrap()
    );

    sources
        .set(
            "cache.kgr",
            changed.replace("Data(i32)", "Data(alloc::string::String)"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let mismatched_project = db
        .snapshot(with_foundation(sources.snapshot()), &Default::default())
        .unwrap();
    let mismatched = mismatched_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(
        mismatched
            .diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::ArgumentTypeMismatch { .. }))
    );
    assert!(body.diagnostics().is_empty());
    assert_eq!(
        body_project
            .queries()
            .body_type_at(&body, text.find("(7)").unwrap() + 1),
        Some(Ty::builtin(BuiltinType::I32))
    );
}
