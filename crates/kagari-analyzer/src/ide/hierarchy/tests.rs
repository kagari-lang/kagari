use super::*;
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
fn checked_edges_group_exact_calls_with_and_without_lexical_candidates() {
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
