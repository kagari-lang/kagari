use super::*;
use crate::{
    ide::{hover::hover_at, references::WorkspaceQueries},
    query_tests::with_standard_sources,
};
use kagari_base::{identity::ModuleIdentity, span::Span};
use kagari_core_source::include_foundation;
use kagari_sema::{db::SemanticDb, typeck::table::CallTarget};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
};

const API: &str = include_str!("../../../tests/fixtures/lsp/hierarchy/api.kgr");
const APP: &str = include_str!("../../../tests/fixtures/lsp/hierarchy/app.kgr");
const CYCLE: &str = include_str!("../../../tests/fixtures/lsp/hierarchy/cycle.kgr");

#[test]
fn method_definitions_specialize_without_retargeting_calls_or_references() {
    const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/navigation-dispatch.kgr");
    let cancel = CancellationToken::default();
    let app = Arc::new(SourceFile::new("dispatch.kgr", SOURCE));
    let physical = SourceSnapshot::single_file(app.clone());
    let views = [Arc::new(
        SemanticDb::default()
            .snapshot(with_standard_sources(physical.clone()), &cancel)
            .unwrap(),
    )];
    let view = &views[0];
    let file = app.id();
    let queries = view.queries();
    let definition = |offset| {
        queries
            .definition_location(file, offset, &cancel)
            .unwrap()
            .unwrap()
    };
    let concrete = SOURCE.find("next()").unwrap();
    let target = definition(concrete);
    let diagnostics = view.diagnostics(file, &cancel).unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let iter = view.source(target.file).unwrap();
    assert_eq!(iter.name(), "kagari-core:///core/iter.kgr");
    let core = |needle: &str, len| {
        let start = iter.text().find(needle).unwrap();
        iter.span(Span::new(start, start + len)).unwrap()
    };
    let implementation = iter.text().find("Iterator for MapIterator<I, U>").unwrap();
    let next = implementation + iter.text()[implementation..].find("next(self)").unwrap();
    assert_eq!(target, iter.span(Span::new(next, next + 4)).unwrap());
    let contract = core("next(self) -> Option<Self::Item>;", 4);
    for (at, _) in SOURCE.match_indices("next()") {
        if at != concrete {
            assert_eq!(definition(at), contract);
        }
        assert_eq!(
            prepare(&views, file, at, HierarchyKind::Call, &cancel)
                .unwrap()
                .unwrap()
                .selection,
            contract
        );
    }
    let workspace = WorkspaceQueries::new(&views, &views, &physical, None);
    let calls = SOURCE
        .match_indices("next()")
        .map(|(start, _)| app.span(Span::new(start, start + 4)).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        workspace
            .references(file, concrete, false, &cancel)
            .unwrap(),
        calls
    );
    assert_eq!(
        definition(SOURCE.find("map(").unwrap()),
        core("map<U>(self, transform:", 3)
    );
    let conversion = definition(SOURCE.find("from(42)").unwrap());
    assert_eq!(conversion.file, file);
    assert_eq!(conversion.range.start, SOURCE.find("from(value:").unwrap());
    let generic = definition(SOURCE.rfind("from(42)").unwrap());
    let convert = view.source(generic.file).unwrap();
    assert_eq!(convert.name(), "kagari-core:///core/convert.kgr");
    assert_eq!(
        generic.range.start,
        convert.text().find("from(value: S)").unwrap()
    );
}

#[test]
fn cross_package_field_types_and_exact_call_edges() {
    let cancel = CancellationToken::default();
    let api =
        Arc::new(SourceFile::new_in_module("api.kgr", API, ModuleIdentity::root("api")).unwrap());
    let app =
        Arc::new(SourceFile::new_in_module("app.kgr", APP, ModuleIdentity::root("app")).unwrap());
    let packages = PackageEnvironment::new(
        [
            ("api".into(), PackageScope::default()),
            (
                "app".into(),
                PackageScope {
                    dependency_aliases: [("api".into(), "api".into())].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let physical = SourceSnapshot::single_file(app.clone())
        .include_files([api.clone()], &cancel)
        .unwrap()
        .with_packages(packages);
    let view = Arc::new(
        SemanticDb::default()
            .snapshot(
                include_foundation(physical.clone(), &cancel).unwrap(),
                &cancel,
            )
            .unwrap(),
    );
    let views = [view];
    check_applied_fields(&views, &app, &api, &cancel);
    let index = LexicalIndex::update(None, &physical, &cancel).unwrap();
    let target = prepare(
        &views,
        api.id(),
        API.find("target()").unwrap(),
        HierarchyKind::Call,
        &cancel,
    )
    .unwrap()
    .unwrap();
    let expected: Vec<_> = APP
        .match_indices("aliased()")
        .map(|(start, call)| app.span(Span::new(start, start + call.len())).unwrap())
        .collect();
    let local = prepare(
        &views,
        app.id(),
        APP.find("local_target()").unwrap(),
        HierarchyKind::Call,
        &cancel,
    )
    .unwrap()
    .unwrap();
    let analysis = views[0].module(app.id()).unwrap().analyze(&cancel).unwrap();
    let facts = analysis.facts();
    let value_offset = APP.find("local_target;").unwrap();
    let value = facts
        .lowered
        .module
        .nodes
        .expressions()
        .find_map(|(id, _)| {
            (facts.lowered.module.expr_span(id).start == value_offset).then_some(id)
        })
        .unwrap();
    let CallTarget::Function(local_function) = facts
        .typed
        .type_table()
        .call_resolution(value)
        .unwrap()
        .target
    else {
        panic!("named local function value should have a static specialization record");
    };
    assert_eq!(
        facts
            .declarations
            .definition(ResolvedName::Function(local_function)),
        Some(&local.definition)
    );
    for lexical in [None, Some(&index)] {
        let hierarchy = Hierarchy::new(&views, &physical, lexical);
        assert!(
            hierarchy
                .calls(&local, CallDirection::Incoming, &cancel)
                .unwrap()
                .is_empty()
        );
        let incoming = hierarchy
            .calls(&target, CallDirection::Incoming, &cancel)
            .unwrap();
        let [edge] = incoming.as_slice() else {
            panic!("exactly the direct caller");
        };
        assert_eq!(edge.item.name, "real_caller");
        assert_eq!(edge.ranges, expected);
        let outgoing = hierarchy
            .calls(&edge.item, CallDirection::Outgoing, &cancel)
            .unwrap();
        let [reverse] = outgoing.as_slice() else {
            panic!("exactly the declared callee");
        };
        assert_eq!(reverse.item, target);
        assert_eq!(reverse.ranges, edge.ranges);
    }
}

fn check_applied_fields(
    views: &[Arc<ProjectView>],
    app: &SourceFile,
    api: &SourceFile,
    cancel: &CancellationToken,
) {
    let queries = views[0].queries();
    let field = APP.find("item: T").unwrap();
    let expected = app.span(Span::new(field, field + 4));
    let handle = API.find("Handle;").unwrap();
    let host = api.span(Span::new(handle, handle + 6)).unwrap();
    for spelling in ["item: local", "item: extracted", "item;"] {
        let at = APP.find(spelling).unwrap() + 1;
        let hover = hover_at(&views[0], app.id(), at, cancel).unwrap().unwrap();
        assert_eq!(hover.declaration, expected, "{spelling}");
        assert!(hover.markdown.contains("\nHandle\n"), "{hover:?}");
        let root = prepare(views, app.id(), at, HierarchyKind::Type, cancel)
            .unwrap()
            .unwrap();
        assert_eq!(root.selection, host);
    }
    let binding = queries
        .definition_at(app.id(), APP.find("extracted;").unwrap(), cancel)
        .unwrap()
        .unwrap();
    assert!(matches!(binding.id, DeclarationId::Binding(_)));
    assert_eq!(binding.origin.range.start, APP.find("extracted }").unwrap());
    let file = queries.module(app.id(), cancel).unwrap().unwrap();
    let field = file.field_at(APP.find("item;").unwrap()).unwrap();
    for spelling in ["item: local", "item: extracted"] {
        let at = APP.find(spelling).unwrap();
        assert_eq!(file.field_at(at).as_ref(), Some(&field));
        assert_eq!(file.field_at(at + 4), None);
        assert_eq!(
            queries.definition_location(app.id(), at, cancel).unwrap(),
            expected
        );
    }
    assert_eq!(file.field_at(binding.origin.range.start), None);
}

#[test]
fn cyclic_trait_contracts_do_not_offer_recursive_hierarchy_edges() {
    let cancel = CancellationToken::default();
    let file = Arc::new(SourceFile::new("cycle.kgr", CYCLE));
    let physical = SourceSnapshot::single_file(file.clone());
    let view = Arc::new(
        SemanticDb::default()
            .snapshot(physical.clone(), &cancel)
            .unwrap(),
    );
    let views = [view];
    let hierarchy = Hierarchy::new(&views, &physical, None);
    for spelling in ["Alpha:", "Beta:"] {
        let selected = prepare(
            &views,
            file.id(),
            CYCLE.find(spelling).unwrap(),
            HierarchyKind::Type,
            &cancel,
        )
        .unwrap()
        .unwrap();
        for direction in [TypeDirection::Super, TypeDirection::Sub] {
            assert!(
                hierarchy
                    .related_types(&selected, direction, &cancel)
                    .unwrap()
                    .is_empty()
            );
        }
    }
}
