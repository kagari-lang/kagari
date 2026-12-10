use super::*;
use crate::db::ProjectView;
use crate::db::SemanticDb;
use crate::{
    declarations::DeclarationId, tests::with_foundation_sources, typeck::table::CallTarget,
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity};
use kagari_hir::hir::expr::ExprKind;
use kagari_source::{
    diagnostic::DiagnosticKind,
    identity::FileId,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

fn owner(db: &mut SemanticDb, sources: &SourceDatabase, file: FileId, name: &str) -> DefinitionId {
    let declarations = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let declaration = declarations
        .module(file)
        .unwrap()
        .declarations()
        .iter()
        .find(|d| d.name == name)
        .unwrap();
    let DeclarationId::Definition(id) = &declaration.id else {
        panic!("function definition");
    };
    id.clone()
}

fn query<'a>(project: &'a ProjectView, owner: &DefinitionId) -> BodyView<'a> {
    project
        .module_by_identity(owner.module())
        .unwrap()
        .body(owner, &Default::default())
        .unwrap()
        .unwrap()
}

#[test]
fn unrelated_applied_bound_errors_stay_in_the_signature_snapshot() {
    let text = "use core::hash::{Hash};\nstruct Key<T: Hash> { val value: T } fn bad(x: Key<f32>) {} fn good() -> i32 { 7 }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("application.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let good = owner(&mut db, &sources, file, "good");
    let result_project = db
        .snapshot(
            with_foundation_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let result = query(&result_project, &good);
    assert_eq!(result.eligibility(), BodyEligibility::Unavailable);
    assert!(
        result.diagnostics().is_empty(),
        "{:?}",
        result.diagnostics()
    );
    assert_eq!(
        result_project
            .module(file)
            .unwrap()
            .signature_diagnostics(&Default::default())
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn selected_body_eligibility_uses_the_current_shared_signatures() {
    let mut sources = SourceDatabase::default();
    for package in ["root", "other"] {
        sources
            .bind_module(&format!("mem://{package}"), ModuleIdentity::root(package))
            .unwrap();
    }
    let root_text = "fn good() -> i32 { 42 }";
    let valid_other = "fn helper() -> i32 { 2 }";
    let root = sources
        .set("mem://root", root_text.into(), SourceLayer::Base)
        .unwrap();
    let other = sources
        .set("mem://other", valid_other.into(), SourceLayer::Base)
        .unwrap();
    let original_source = sources.snapshot();
    let mut db = SemanticDb::default();
    let good = owner(&mut db, &sources, root, "good");
    let original_project = db
        .snapshot(
            with_foundation_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let original = query(&original_project, &good);
    assert_eq!(original.eligibility(), BodyEligibility::Complete);

    let mut retained = vec![];
    for (text, eligibility) in [
        ("fn helper() -> Missing { 2 }", BodyEligibility::Unavailable),
        (valid_other, BodyEligibility::Complete),
        ("const BAD: i32 = 1 / 0;", BodyEligibility::Complete),
    ] {
        sources
            .set("mem://other", text.into(), SourceLayer::Overlay)
            .unwrap();
        let updated_project = db
            .snapshot(
                with_foundation_sources(sources.snapshot()),
                &Default::default(),
            )
            .unwrap();
        let updated = query(&updated_project, &good);
        let fresh_project = SemanticDb::default()
            .snapshot(
                with_foundation_sources(sources.snapshot()),
                &Default::default(),
            )
            .unwrap();
        let fresh = query(&fresh_project, &good);
        assert_eq!(updated.eligibility(), eligibility);
        assert_eq!(updated.eligibility(), fresh.eligibility());
        assert_eq!(updated.diagnostics(), fresh.diagnostics());

        assert_eq!(updated_project.revision(), sources.snapshot().revision());
        let updated_other = updated_project.module(other).unwrap();
        assert_eq!(updated_other.source().text(), text);
        assert_eq!(
            updated_other
                .signature_diagnostics(&Default::default())
                .unwrap(),
            fresh_project
                .module(other)
                .unwrap()
                .signature_diagnostics(&Default::default())
                .unwrap()
        );
        assert!(updated.diagnostics().is_empty());
        updated.type_table().assert_same_source_facts(
            fresh.type_table(),
            updated.lowered().module.nodes.arena(),
            fresh.lowered().module.nodes.arena(),
        );

        let old_request_project = db
            .snapshot(original_source.clone(), &Default::default())
            .unwrap();
        let old_request = old_request_project
            .module_by_identity((original.owner()).module())
            .expect("selected module")
            .body(original.owner(), &Default::default())
            .unwrap()
            .unwrap();
        assert_eq!(old_request.eligibility(), BodyEligibility::Complete);
        assert_eq!(old_request_project.revision(), original_source.revision());
        retained.push(updated_project);
    }

    assert_eq!(original.eligibility(), BodyEligibility::Complete);
    assert_eq!(
        original_project.module(other).unwrap().source().text(),
        valid_other
    );
    assert_eq!(
        query(&retained[0], &good).eligibility(),
        BodyEligibility::Unavailable
    );
    assert_eq!(
        retained[0].module(other).unwrap().source().text(),
        "fn helper() -> Missing { 2 }"
    );
    assert_eq!(
        query(&retained[1], &good).eligibility(),
        BodyEligibility::Complete
    );
}

#[test]
fn single_function_query_does_not_check_or_bind_its_neighbors() {
    let mut sources = SourceDatabase::default();
    let text = include_str!("../../../tests/fixtures/analysis/body-constant-bindings.kgr");
    let id = sources
        .set("single.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let good = owner(&mut db, &sources, id, "good");
    let result_project = db
        .snapshot(
            with_foundation_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let result = query(&result_project, &good);
    assert_eq!(result.eligibility(), BodyEligibility::Complete);
    assert!(
        result.diagnostics().is_empty(),
        "{:?}",
        result.diagnostics()
    );

    assert!(
        result
            .declarations()
            .iter()
            .all(|d| d.name != "wrong" && d.name != "x")
    );
    let local = result
        .declarations()
        .iter()
        .find(|d| d.name == "answer")
        .unwrap();
    assert!(matches!(local.id, DeclarationId::Binding(_)));
    // A different import environment need not induce a new source lowering.
    // Use a fresh source cache to exercise the independent-arena comparison.
    let complete = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let complete = complete
        .module(id)
        .unwrap()
        .analyze(&Default::default())
        .unwrap();
    assert!(complete.diagnostics().iter().any(|diagnostic| matches!(&diagnostic.kind, DiagnosticKind::UnknownName { name } if name == "missing")));
    let check_constant_binding = |lowered: &LoweredModule, names: &ResolvedNames| {
        let module = &lowered.module;
        let [base, derived] = module.headers.consts.as_slice() else {
            panic!("expected base and derived constants");
        };
        let ExprKind::Binary { lhs, .. } = module.expr(module.const_initializer(derived.id)).kind
        else {
            panic!("expected a constant reference in the sum");
        };
        assert_eq!(
            names.expr_resolution(lhs),
            Some(ResolvedName::Const(base.id))
        );
    };
    check_constant_binding(result.lowered(), result.names());
    check_constant_binding(&complete.facts().lowered, &complete.facts().names);
    let selected_nodes = &result.lowered().module.nodes;
    let full_nodes = &complete.facts().lowered.module.nodes;
    assert_ne!(selected_nodes.arena(), full_nodes.arena());
    assert_eq!(
        selected_nodes.expressions().count(),
        full_nodes.expressions().count()
    );
    let mut saw_selected_type = false;
    for ((selected_id, _), (full_id, _)) in
        selected_nodes.expressions().zip(full_nodes.expressions())
    {
        assert_eq!(
            selected_nodes.expr_span(selected_id),
            full_nodes.expr_span(full_id)
        );
        if let Some(ty) = result.type_table().expr_type(selected_id) {
            assert_eq!(
                complete.facts().typed.type_table.expr_type(full_id),
                Some(ty)
            );
            saw_selected_type = true;
        }
    }
    assert!(saw_selected_type);
}

#[test]
fn selected_body_facts_and_bindings_follow_edited_source() {
    let mut sources = SourceDatabase::default();
    let text = include_str!("../../../tests/fixtures/analysis/body_parameter_reuse.kgr");
    let id = sources
        .set("reuse.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let good = owner(&mut db, &sources, id, "good");
    let first_project = db
        .snapshot(
            with_foundation_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let first = query(&first_project, &good);
    let old_local = first
        .declarations()
        .iter()
        .find(|d| d.name == "answer")
        .unwrap()
        .clone();
    let edit = text.replace(
        "{\n    1\n}",
        "{ fn shifted(input: (i32, [i32])) -> i32 { 1 } missing }",
    );
    assert_ne!(edit, text);
    sources
        .set("reuse.kgr", edit.clone(), SourceLayer::Overlay)
        .unwrap();
    let second_project = db
        .snapshot(
            with_foundation_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let before = db.semantic_cache.hits();
    let second = query(&second_project, &good);
    let after = db.semantic_cache.hits();
    assert!(after.signatures > before.signatures);
    assert_eq!(after.constants - before.constants, 1);
    assert_eq!(after.bodies - before.bodies, 1);
    assert!(second.diagnostics().is_empty());
    assert!(second.declarations().get(&old_local.id).is_none());
    assert_eq!(first.declarations().get(&old_local.id), Some(&old_local));
    let fresh_project = SemanticDb::default()
        .snapshot(
            with_foundation_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let fresh = query(&fresh_project, &good);
    second.type_table().assert_same_source_facts(
        fresh.type_table(),
        second.lowered().module.nodes.arena(),
        fresh.lowered().module.nodes.arena(),
    );
    assert_eq!(second.diagnostics(), fresh.diagnostics());
    let old_parameter = first.lowered().module.headers.functions[1].params[0].id;
    let lowered = second.lowered();
    let old_function = &first.lowered().module.headers.functions[1];
    let function = lowered
        .module
        .headers
        .functions
        .iter()
        .find(|f| f.name == "good")
        .unwrap();
    assert_ne!(old_function.id, function.id);
    assert_ne!(
        old_function.params[0].ty.index(),
        function.params[0].ty.index()
    );
    assert_eq!(
        first.lowered().module.items_fingerprint(),
        lowered.module.items_fingerprint()
    );
    assert_eq!(
        first.lowered().module.body_content_hash(first.body_owner()),
        lowered.module.body_content_hash(second.body_owner())
    );
    let parameter = function.params[0].id;
    assert_eq!((old_parameter.index(), parameter.index()), (0, 0));
    assert_ne!(old_parameter, parameter);
    let old_binding = ResolvedName::Param(old_parameter);
    let new_binding = ResolvedName::Param(parameter);
    assert!(second.names().binding(&old_binding).is_none());
    assert!(fresh.names().binding(&new_binding).is_none());
    assert_eq!(first.names().binding(&old_binding).unwrap().name, "value");
    assert_eq!(second.names().binding(&new_binding).unwrap().name, "value");
    assert_eq!(lowered.module.parameter(parameter).name, "value");
    assert!(std::panic::catch_unwind(|| lowered.module.parameter(old_parameter)).is_err());
    let span = lowered.module.parameter_site(parameter).name_or_full();
    assert_eq!(span.start, edit.find("value: i32").unwrap());
    assert_eq!(&edit[span.start..span.end], "value");
    let binding = second
        .declarations()
        .iter()
        .find(|item| item.name == "value")
        .unwrap();
    assert_eq!(binding.source_location().unwrap().range, span);

    sources
        .set(
            "reuse.kgr",
            edit.replace("var n: i32", "var n: bool"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let third_project = db
        .snapshot(
            with_foundation_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let third = query(&third_project, &good);
    assert!(!third.diagnostics().is_empty());
    assert_eq!(third.eligibility(), BodyEligibility::Unavailable);
}

#[test]
fn selected_body_reports_constant_prerequisite_failures() {
    let mut sources = SourceDatabase::default();
    let text = "const BAD: i32 = 1 / 0; fn selected() -> i32 { 42 } fn unrelated() { missing; }";
    let id = sources
        .set("member.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let selected = owner(&mut db, &sources, id, "selected");
    let result_project = db
        .snapshot(
            with_foundation_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let result = query(&result_project, &selected);

    assert!(matches!(
        result.diagnostics(),
        [diagnostic] if matches!(&diagnostic.kind, DiagnosticKind::InvalidConstInitializer { const_name, reason } if const_name == "BAD" && reason == "integer division by zero")
    ));
}

#[test]
fn selected_call_uses_current_imported_signature() {
    let mut sources = SourceDatabase::default();
    for name in ["dep", "root"] {
        sources
            .bind_module(
                &format!("mem://{name}"),
                ModuleIdentity::new("pkg", [name]).unwrap(),
            )
            .unwrap();
    }
    let dependency = sources
        .set(
            "mem://dep",
            "pub fn value() -> i32 { 1 }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let text = "use pkg::dep; fn value() -> i32 { dep::value() }";
    let root = sources
        .set("mem://root", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let dep_owner = owner(&mut db, &sources, dependency, "value");
    let root_owner = owner(&mut db, &sources, root, "value");
    assert_ne!(dep_owner, root_owner);
    let first_project = db
        .snapshot(
            with_foundation_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let first = query(&first_project, &root_owner);
    let check_call = |body: &BodyView<'_>, return_type| {
        let module = &body.lowered().module;
        let BodyOwner::Function(id) = body.body_owner() else {
            panic!("selected function")
        };
        let function = &module.headers.functions[id.index()];
        let call = module
            .block(module.function_body(function.id).unwrap())
            .tail_expr()
            .unwrap();
        let resolution = body.type_table().call_resolution(call).unwrap();
        let CallTarget::SourceFunction(target) = resolution.target else {
            panic!("expected a cross-module source call");
        };
        assert_eq!(target.clone(), dep_owner);
        assert_eq!(
            resolution.signature.unwrap().return_type,
            Ty::builtin(return_type)
        );
    };
    sources
        .set(
            "mem://dep",
            "pub fn value() -> bool { true }".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let second_project = db
        .snapshot(
            with_foundation_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let second = query(&second_project, &root_owner);
    check_call(&second, BuiltinType::Bool);
    assert!(matches!(
        second.diagnostics(),
        [diagnostic] if matches!(&diagnostic.kind, DiagnosticKind::ReturnTypeMismatch { expected, found, .. } if expected == "i32" && found == "bool")
    ));
    let fresh_project = SemanticDb::default()
        .snapshot(
            with_foundation_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let fresh = query(&fresh_project, &root_owner);
    second.type_table().assert_same_source_facts(
        fresh.type_table(),
        second.lowered().module.nodes.arena(),
        fresh.lowered().module.nodes.arena(),
    );
    assert_eq!(second.diagnostics(), fresh.diagnostics());
    check_call(&first, BuiltinType::I32);
    assert!(first.diagnostics().is_empty());
}

#[test]
fn selected_same_named_impl_bodies_keep_their_own_field_types() {
    let mut sources = SourceDatabase::default();
    let text = "fn first() -> i32 { 1 } struct P { val n: i32 } struct Q { val n: bool } trait Show { fn show(self) -> i32; } impl Show for P { fn show(self) -> i32 { self.n } } impl Show for Q { fn show(self) -> i32 { if self.n { 7 } else { 8 } } }";
    let id = sources
        .set("methods.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let declarations = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let declarations = declarations.module(id).unwrap().declarations();
    for (method, ty) in [
        ("show(self) -> i32 { self.n", BuiltinType::I32),
        ("show(self) -> i32 { if self.n", BuiltinType::Bool),
    ] {
        let start = text.find(method).unwrap();
        let declaration = declarations
            .iter()
            .find(|declaration| {
                declaration.name == "show"
                    && declaration.source_location().unwrap().range.start == start
            })
            .unwrap();
        let DeclarationId::Definition(ref id) = declaration.id else {
            panic!("method definition");
        };
        let path = id.clone();
        assert_eq!(path.segments().first().unwrap().kind, DefinitionKind::Impl);
        let result_project = db
            .snapshot(
                with_foundation_sources(sources.snapshot()),
                &Default::default(),
            )
            .unwrap();
        let result = query(&result_project, &path);
        assert_eq!(result.owner(), id);
        assert!(
            result.diagnostics().is_empty(),
            "{:?}",
            result.diagnostics()
        );
        let table = result.type_table();
        let field_types = result
            .lowered()
            .module
            .nodes
            .expressions()
            .filter(|(expr, _)| table.expr_field(*expr).is_some())
            .map(|(expr, _)| table.expr_type(expr).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(field_types, [Ty::builtin(ty)]);
    }
}

#[test]
fn deleted_function_is_only_selectable_in_old_source() {
    let mut sources = SourceDatabase::default();
    let id = sources
        .set(
            "delete.kgr",
            "fn value() -> i32 { 1 }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let mut db = SemanticDb::default();
    let value = owner(&mut db, &sources, id, "value");
    let old_source = sources.snapshot();
    let old_project = db
        .snapshot(
            with_foundation_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let old = query(&old_project, &value);
    let value = old.owner().clone();
    sources
        .set(
            "delete.kgr",
            "fn next() -> bool { true }".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    assert!(
        db.snapshot(sources.snapshot(), &Default::default())
            .unwrap()
            .module_by_identity((value).module())
            .expect("selected module")
            .body(&value, &Default::default())
            .unwrap()
            .is_none()
    );
    let token = CancellationToken::default();
    token.cancel();
    assert!(
        db.snapshot(old_source.clone(), &Default::default())
            .unwrap()
            .module_by_identity((value).module())
            .expect("selected module")
            .body(&value, &token)
            .is_err()
    );
    let stale_project = db.snapshot(old_source, &Default::default()).unwrap();
    let stale = stale_project
        .module_by_identity((value).module())
        .expect("selected module")
        .body(&value, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(stale.source().revision(), old.source().revision());
    for body in [&old, &stale] {
        assert_eq!(*body.owner(), value);
        assert_eq!(body.eligibility(), BodyEligibility::Complete);
    }
    assert!(
        db.snapshot(sources.snapshot(), &Default::default())
            .unwrap()
            .module_by_identity((value).module())
            .expect("selected module")
            .body(&value, &Default::default())
            .unwrap()
            .is_none()
    );
}
