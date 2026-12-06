use crate::AnalyzerQueries;
use crate::file::FileQueries;
use kagari_sema::db::ProjectView;
use kagari_sema::db::SemanticDb;
use kagari_types::{
    names::NameNamespace,
    scalar::{BuiltinType, IntegerType},
    ty::Ty,
};

use crate::query_tests::{fixture_module, native::insert_bindings, project_packages, set_fixture};
use kagari_base::identity::ModuleIdentity;
use kagari_hir::{
    hir::expr::ExprKind,
    imports::scope::NameResolution,
    imports::{DirectiveResolution, bindings::LookupOutcome},
    lower::LoweredModule,
};
use kagari_sema::{
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
    typeck::{scalar::ScalarValue, table::CallTarget},
};
use kagari_source::identity::*;
use kagari_source::source_database::{SourceDatabase, SourceLayer, SourceSnapshot};

fn setup(text: &str) -> (SourceDatabase, SemanticDb, FileId) {
    let mut sources = SourceDatabase::default();
    sources
        .bind_module(
            "library.kgr",
            ModuleIdentity::new("pkg", ["library"]).unwrap(),
        )
        .unwrap();
    sources
        .set(
            "library.kgr",
            "pub struct Point {} pub fn number() -> i32 { 8 }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    sources
        .bind_module("root.kgr", ModuleIdentity::new("pkg", ["root"]).unwrap())
        .unwrap();
    let file = sources
        .set("root.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    insert_bindings(&mut sources);
    set_fixture(
        &mut sources,
        "exports/demo.kgr",
        fixture_module("demo", &[]),
        include_str!("../../tests/fixtures/native-number.kgr"),
    );
    (sources, SemanticDb::default(), file)
}

fn snapshot(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(inputs(sources), &Default::default()).unwrap()
}

fn inputs(sources: &SourceDatabase) -> SourceSnapshot {
    project_packages(sources.snapshot(), &[("pkg", "demo", "demo")])
}

#[test]
fn imported_constant_aliases_publish_checked_values_and_original_identity() {
    for text in [
        "use self::labels::CODE as code; mod labels {
    use super::*; pub const CODE: i32 = 7; } fn main() -> i32 { code }",
        "use self::labels::CODE as code; mod labels {
    use super::*; const BASE: i32 = 6; pub const CODE = BASE + 1; } fn main() -> i32 { code }",
        "mod labels {
    use super::*; pub const CODE: i32 = 7; } mod relay {
    use super::*; pub use super::labels::CODE as EXPORTED; } use self::relay::EXPORTED as code; fn main() -> i32 { code }",
    ] {
        let (sources, mut db, file) = setup(text);
        let snapshot = snapshot(&mut db, &sources);
        let analysis = snapshot.module(file).unwrap();
        assert!(
            analysis.analyze(&Default::default()).unwrap().diagnostics().is_empty(),
            "{:?}",
            analysis.analyze(&Default::default()).unwrap().diagnostics()
        );
        let facts = analysis.analyze(&Default::default()).unwrap().facts();
        let (id, _) = facts
            .lowered
            .module
            .nodes
            .expressions()
            .find(|(_, expr)| matches!(&expr.kind, ExprKind::Name { path } if path.names(&facts.lowered.module.nodes).single_name() == Some("code")))
            .unwrap();
        let Some(ResolvedName::Definition(definition)) = facts.names.expr_resolution(id) else {
            panic!("qualified imported identity");
        };
        let declaration = FileQueries::new(analysis, &Default::default()).unwrap().definition_at(text.rfind("code").unwrap()).unwrap();
        let origin = declaration.source_location().unwrap();
        assert_eq!(origin.file, file);
        assert_eq!(&text[origin.range.start..origin.range.end], "CODE");
        let owner_unit = facts.names.catalog.source_unit(definition.module()).unwrap();
        let owner = snapshot.module(owner_unit.file).unwrap().analyze(&Default::default()).unwrap().facts();
        let Some(ResolvedName::Const(constant)) = owner.declarations.definition_target(&definition) else {
            panic!("constant owner");
        };
        assert_eq!(owner.lowered.module.constant(constant).name, "CODE");
        assert_eq!(
            facts.typed.type_table().scalar_value(id),
            owner.typed.const_values().get(&constant)
        );
        assert_eq!(
            facts.typed.type_table().scalar_value(id),
            Some(&ScalarValue::integer(7, IntegerType::I32).unwrap())
        );
        assert_eq!(declaration.name, "CODE");
        assert_eq!(declaration.id, DeclarationId::Definition(definition));
        assert_eq!(
            declaration.id,
            owner
                .declarations
                .target(ResolvedName::Const(constant))
                .unwrap()
                .id
        );
    }
}

#[test]
fn imported_constant_edits_invalidate_value_facts_without_retargeting_aliases() {
    let text = "use pkg::library::CODE as code; fn main() -> i32 { code }";
    let (mut sources, mut db, file) = setup(text);
    sources
        .set(
            "library.kgr",
            "pub const CODE: i32 = 7;".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let before = snapshot(&mut db, &sources);
    let old = before.module(file).unwrap();
    assert!(
        old.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        old.analyze(&Default::default()).unwrap().diagnostics()
    );
    let old_facts = old.analyze(&Default::default()).unwrap().facts();
    let code_id = |lowered: &LoweredModule| {
        lowered
            .module
            .nodes
            .expressions()
            .find(|(_, expr)| matches!(&expr.kind, ExprKind::Name { path } if path.names(&lowered.module.nodes).single_name() == Some("code")))
            .unwrap()
            .0
    };
    let original = FileQueries::new(old, &Default::default())
        .unwrap()
        .definition_at(text.rfind("code").unwrap())
        .unwrap()
        .id
        .clone();
    let owner = old_facts
        .declarations
        .definition(ResolvedName::Function(
            old_facts.lowered.module.headers.functions[0].id,
        ))
        .unwrap();
    let selected_old_project = db.snapshot(inputs(&sources), &Default::default()).unwrap();
    let selected_old = selected_old_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(
        selected_old.diagnostics().is_empty(),
        "{:?}",
        selected_old.diagnostics()
    );
    let selected_old_id = code_id(selected_old.lowered());
    assert_eq!(
        selected_old.type_table().scalar_value(selected_old_id),
        Some(&ScalarValue::integer(7, IntegerType::I32).unwrap())
    );
    sources
        .set(
            "library.kgr",
            "pub const CODE: i32 = 9;".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let after = snapshot(&mut db, &sources);
    let new = after.module(file).unwrap();
    assert!(
        new.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        new.analyze(&Default::default()).unwrap().diagnostics()
    );
    assert_eq!(
        old_facts
            .typed
            .type_table()
            .scalar_value(code_id(&old_facts.lowered)),
        Some(&ScalarValue::integer(7, IntegerType::I32).unwrap())
    );
    let new_facts = new.analyze(&Default::default()).unwrap().facts();
    assert_eq!(
        new_facts
            .typed
            .type_table()
            .scalar_value(code_id(&new_facts.lowered)),
        Some(&ScalarValue::integer(9, IntegerType::I32).unwrap())
    );
    assert_eq!(
        FileQueries::new(new, &Default::default())
            .unwrap()
            .definition_at(text.rfind("code").unwrap())
            .unwrap()
            .id,
        original
    );
    let selected_new_project = db.snapshot(inputs(&sources), &Default::default()).unwrap();
    let selected_new = selected_new_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(
        selected_new.diagnostics().is_empty(),
        "{:?}",
        selected_new.diagnostics()
    );
    assert_eq!(
        selected_new
            .type_table()
            .scalar_value(code_id(selected_new.lowered())),
        Some(&ScalarValue::integer(9, IntegerType::I32).unwrap())
    );
    assert_eq!(
        selected_old.type_table().scalar_value(selected_old_id),
        Some(&ScalarValue::integer(7, IntegerType::I32).unwrap())
    );
}

#[test]
fn qualified_standard_source_and_host_calls_use_type_prefixes() {
    let cases = [
        ("use demo::bindings as api;", "api::choose(1, 1, 1)", "api"),
        (
            "use demo::bindings;",
            "bindings::choose(1, 1, 1)",
            "bindings",
        ),
        ("use pkg::library as api;", "api::number()", "api"),
        ("use demo as api;", "api::number()", "api"),
        ("", "demo::number()", "demo"),
    ];
    for (imports, call, binding) in cases {
        let text = format!(
            "{imports} fn before() -> i32 {{ {call} }} fn shadow({binding}: i32) -> i32 {{ {call} }} fn after() -> i32 {{ {call} }}"
        );
        let (sources, mut db, file) = setup(&text);
        let snapshot = snapshot(&mut db, &sources);
        let analysis = snapshot.module(file).unwrap();
        let facts = analysis.analyze(&Default::default()).unwrap().facts();
        let names = facts
            .lowered
            .module
            .nodes
            .expressions()
            .filter(|(_, expr)| matches!(&expr.kind, ExprKind::Name { path } if !path.names(&facts.lowered.module.nodes).qualifier().is_empty()))
            .collect::<Vec<_>>();
        assert_eq!(names.len(), 3, "{text}");
        assert!(facts.names.expr_resolution(names[0].0).is_some(), "{text}");
        assert!(facts.names.expr_resolution(names[1].0).is_some(), "{text}");
        assert!(facts.names.expr_resolution(names[2].0).is_some(), "{text}");
        let calls = facts
            .lowered
            .module
            .nodes
            .expressions()
            .filter(|(_, expr)| matches!(expr.kind, ExprKind::Call { .. }))
            .collect::<Vec<_>>();
        assert!(
            facts
                .typed
                .type_table()
                .call_resolution(calls[1].0)
                .is_some(),
            "{text}"
        );
        assert_eq!(
            FileQueries::new(analysis, &Default::default())
                .unwrap()
                .type_at(text.find(call).unwrap()),
            Some(Ty::builtin(BuiltinType::I32))
        );
        assert!(
            analysis
                .analyze(&Default::default())
                .unwrap()
                .clone()
                .into_codegen()
                .is_ok(),
            "{text}"
        );
    }
}

#[test]
fn qualified_call_navigation_selects_only_the_terminal_name() {
    let text = "// 中文 😀\r\nuse pkg::library as api; fn source() -> i32 { api::number() } fn host() -> i32 { demo::number() }";
    let (sources, mut db, file) = setup(text);
    let snapshot = snapshot(&mut db, &sources);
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

    let source_call = text.find("api::number()").unwrap();
    for offset in source_call..source_call + "api::".len() {
        assert!(
            FileQueries::new(analysis, &Default::default())
                .unwrap()
                .source_function_at(offset)
                .is_none(),
            "offset {offset}"
        );
        assert!(
            snapshot
                .queries()
                .definition_at(file, offset, &Default::default())
                .unwrap()
                .is_none(),
            "offset {offset}"
        );
    }
    let source_name = source_call + "api::".len();
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .source_function_at(source_name)
            .unwrap()
            .signature
            .name,
        "number"
    );
    assert_eq!(
        snapshot
            .queries()
            .definition_at(file, source_name, &Default::default())
            .unwrap()
            .unwrap()
            .name,
        "number"
    );

    let host_call = text.find("demo::number()").unwrap();
    for offset in host_call..host_call + "demo::".len() {
        assert!(
            FileQueries::new(analysis, &Default::default())
                .unwrap()
                .source_function_at(offset)
                .is_none(),
            "offset {offset}"
        );
    }
    let host_name = host_call + "demo::".len();
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .source_function_at(host_name)
            .unwrap()
            .signature
            .name,
        "number"
    );
    assert!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .source_function_at(host_name + "number".len())
            .is_none()
    );
}

#[test]
fn absent_imports_leave_names_available_and_ambiguous_names_block_lookup() {
    let cases = [
        (
            "use missing as released; fn released() -> i32 { 8 }",
            "released()",
            "released",
            None,
        ),
        (
            "const collide: i32 = 1; fn collide() {}",
            "collide()",
            "collide",
            Some(NameResolution::Ambiguous),
        ),
        (
            "use demo::bindings as api; use core::cmp as api;",
            "api::choose(1, 1, 1)",
            "api",
            Some(NameResolution::Ambiguous),
        ),
        (
            "use demo as api; use pkg::library as api;",
            "api::number()",
            "api",
            Some(NameResolution::Ambiguous),
        ),
        ("use missing as demo;", "demo::number()", "demo", None),
        (
            "use missing as bindings;",
            "bindings::choose(1, 1, 1)",
            "bindings",
            None,
        ),
        (
            "use demo::number; const number: i32 = 9;",
            "number()",
            "number",
            Some(NameResolution::Ambiguous),
        ),
    ];
    for (imports, call, alias, expected) in cases {
        let text = format!("{imports} fn bad() -> i32 {{ {call} }} fn good() -> i32 {{ 4 }}");
        let (sources, mut db, file) = setup(&text);
        let snapshot = snapshot(&mut db, &sources);
        let analysis = snapshot.module(file).unwrap();
        let facts = analysis.analyze(&Default::default()).unwrap().facts();
        if let Some(expected) = &expected {
            assert_eq!(
                facts.names.items.lookup(
                    alias,
                    if matches!(alias, "collide" | "number") {
                        NameNamespace::Value
                    } else {
                        NameNamespace::Type
                    }
                ),
                Some(expected.clone()),
                "{text}"
            );
        } else {
            assert!(facts.names.imports.directives.iter().any(|directive|
                matches!(&directive.resolution, DirectiveResolution::Named(outcomes)
                    if outcomes.types == LookupOutcome::Absent && outcomes.values == LookupOutcome::Absent)));
        }
        if alias == "released" {
            let target = facts
                .lowered
                .module
                .headers
                .functions
                .iter()
                .find(|function| function.name == alias)
                .unwrap();
            let (id, _) = facts
                .lowered
                .module
                .nodes
                .expressions()
                .find(|(_, expr)| matches!(expr.kind, ExprKind::Call { .. }))
                .unwrap();
            assert_eq!(
                facts.typed.type_table().call_resolution(id).unwrap().target,
                CallTarget::Function(target.id)
            );
        }
        for (id, expr) in facts
            .lowered
            .module
            .nodes
            .expressions()
            .filter(|_| expected.is_some())
        {
            if matches!(expr.kind, ExprKind::Call { .. }) {
                assert!(
                    facts.typed.type_table().call_resolution(id).is_none(),
                    "{text}"
                );
            }
            if matches!(expr.kind, ExprKind::Name { .. }) {
                assert!(facts.names.expr_resolution(id).is_none(), "{text}");
            }
        }
        assert_eq!(
            FileQueries::new(analysis, &Default::default())
                .unwrap()
                .type_at(text.rfind("4 }").unwrap()),
            Some(Ty::builtin(BuiltinType::I32))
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
}

#[test]
fn duplicate_type_imports_invalidate_all_alias_targets() {
    for imports in [
        "use pkg::library as api; use pkg::library as api;",
        "use pkg::library::Point as api; use pkg::library::Point as api;",
    ] {
        let ty = if imports.contains("::Point") {
            "api"
        } else {
            "api::Point"
        };
        let text = format!("{imports} fn bad(x: {ty}) {{ val y = {ty} {{}}; }}");
        let (sources, mut db, file) = setup(&text);
        let snapshot = snapshot(&mut db, &sources);
        let analysis = snapshot.module(file).unwrap();
        let facts = analysis.analyze(&Default::default()).unwrap().facts();
        assert!(
            facts
                .names
                .imports
                .directives
                .iter()
                .take(facts.lowered.module.headers.imports.len())
                .all(|import| import.resolution.target().is_none())
        );

        assert_eq!(
            FileQueries::new(analysis, &Default::default())
                .unwrap()
                .type_at(text.find("x: ").unwrap() + 3),
            Some(Ty::error())
        );
        assert!(
            FileQueries::new(analysis, &Default::default())
                .unwrap()
                .definition_at(text.find("x: ").unwrap() + 3)
                .is_none()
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
}

#[test]
fn local_bindings_can_shadow_ambiguous_module_names() {
    let text = "const clash: i32 = 1; fn clash() -> i32 { 2 } fn good(clash: i32) -> i32 { clash }";
    let (sources, mut db, file) = setup(text);
    let snapshot = snapshot(&mut db, &sources);
    let analysis = snapshot.module(file).unwrap();
    let facts = analysis.analyze(&Default::default()).unwrap().facts();
    let (id, _) = facts
        .lowered
        .module
        .nodes
        .expressions()
        .find(|(_, expr)| matches!(&expr.kind, ExprKind::Name { path } if path.names(&facts.lowered.module.nodes).single_name() == Some("clash")))
        .unwrap();
    assert!(matches!(
        facts.names.expr_resolution(id),
        Some(ResolvedName::Param(_))
    ));
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .type_at(text.rfind("clash }").unwrap()),
        Some(Ty::builtin(BuiltinType::I32))
    );
}
