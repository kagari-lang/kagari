use super::{
    ModuleIdx, ReachabilityOracle, SccId,
    storage::{ModuleFilter, Row},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::ModuleIdentity,
};
use std::{mem::size_of, sync::Arc};

#[test]
fn package_hub_members_share_one_cached_row() {
    let hub = ModuleIdentity::root("pkg");
    let member = hub.child("member").unwrap();
    let required = ModuleIdentity::root("required");
    let absent = ModuleIdentity::root("unknown");
    let source = [member.clone(), required.clone(), absent.clone()];
    let cancel = CancellationToken::default();
    let oracle = ReachabilityOracle::from_nodes(
        [
            (&hub, source.as_slice()),
            (&member, std::slice::from_ref(&hub)),
            (&required, &[]),
        ],
        &cancel,
        1024,
    )
    .unwrap();
    assert_eq!(size_of::<ModuleIdx>(), 4);
    assert_eq!(size_of::<SccId>(), 4);
    let all = oracle.all();
    let from_hub = oracle.for_module(&all, &hub);
    let from_member = oracle.for_module(&all, &member);
    assert_eq!(from_hub, from_member);
    assert_eq!(oracle.cache_stats(), (0, 0, 0));

    let left = oracle.scope(&from_hub, &cancel).unwrap();
    let right = oracle.scope(&from_member, &cancel).unwrap();
    let (Some(Row::Shared(left_row)), Some(Row::Shared(right_row))) = (&left.row, &right.row)
    else {
        panic!("the admissible row should be shared");
    };
    assert!(Arc::ptr_eq(left_row, right_row));
    assert!(right.contains(&hub) && right.contains(&member) && right.contains(&required));
    assert!(!right.contains(&absent));
    assert!(
        !oracle
            .scope(&oracle.for_module(&all, &absent), &cancel)
            .unwrap()
            .contains(&hub)
    );
    let (_, rows, builds) = oracle.cache_stats();
    assert_eq!((rows, builds), (1, 1));

    cancel.cancel();
    assert!(matches!(oracle.scope(&from_hub, &cancel), Err(Cancelled)));
    assert_eq!(oracle.cache_stats().2, 1);
}

#[test]
fn chain_keeps_only_bounded_cache_rows_while_all_specs_live() {
    const COUNT: usize = 512;
    const LIMIT: usize = 224;
    let modules: Vec<_> = (0..COUNT)
        .map(|i| ModuleIdentity::root(format!("m{i:04}")))
        .collect();
    let cancel = CancellationToken::default();
    let oracle = ReachabilityOracle::from_nodes(
        modules.iter().enumerate().map(|(i, module)| {
            let next = modules.get(i + 1).map_or(&[][..], std::slice::from_ref);
            (module, next)
        }),
        &cancel,
        LIMIT,
    )
    .unwrap();
    let all = oracle.all();
    let specs: Vec<_> = modules
        .iter()
        .map(|module| oracle.for_module(&all, module))
        .collect();
    assert_eq!(oracle.cache_stats(), (0, 0, 0));

    let active = oracle.scope(&specs[0], &cancel).unwrap();
    let Some(Row::Shared(first)) = active.row.as_ref() else {
        panic!("the dense row must fit the cache budget individually");
    };
    assert!(matches!(first.as_ref(), ModuleFilter::Dense { .. }));
    let first = Arc::downgrade(first);
    assert!(active.restricted_modules().unwrap().eq(&modules));

    for (i, (spec, module)) in specs.iter().zip(&modules).enumerate().skip(1) {
        let view = oracle.scope(spec, &cancel).unwrap();
        assert!(view.contains(module) && view.contains(&modules[COUNT - 1]));
        assert!(!view.contains(&modules[i - 1]));
        let (bytes, _, builds) = oracle.cache_stats();
        assert!((1..=LIMIT).contains(&bytes));
        assert_eq!(builds, i + 1, "membership must reuse the pass row");
        if i == COUNT - 1 {
            let Some(Row::Shared(row)) = view.row.as_ref() else {
                panic!("the sparse row must fit the same cache budget");
            };
            assert!(matches!(row.as_ref(), ModuleFilter::Sorted(_)));
            assert!(view.restricted_modules().unwrap().eq([module]));
        }
    }

    assert!(active.contains(&modules[COUNT - 1]));
    drop(active);
    assert!(
        first.upgrade().is_none(),
        "evicted row was pinned by a retained spec"
    );
    assert!(
        oracle
            .scope(&specs[0], &cancel)
            .unwrap()
            .contains(&modules[0])
    );
    assert_eq!(oracle.cache_stats().2, COUNT + 1);
}

#[test]
fn nested_specs_intersect_transitive_closures_and_test_trims() {
    let [a, b, common, left, right] =
        ["a", "b", "common", "left", "right"].map(ModuleIdentity::root);
    let a_edges = [common.clone(), left.clone()];
    let b_edges = [common.clone(), right.clone()];
    let cancel = CancellationToken::default();
    let oracle = ReachabilityOracle::from_nodes(
        [
            (&a, a_edges.as_slice()),
            (&b, b_edges.as_slice()),
            (&common, &[]),
            (&left, &[]),
            (&right, &[]),
        ],
        &cancel,
        1024,
    )
    .unwrap();
    let left_view = oracle.for_module(&oracle.all(), &a);
    // b itself is outside the parent, but its dependency is visible in both.
    let shared = oracle.for_module(&oracle.for_module(&left_view, &b), &a);
    assert_eq!(oracle.cache_stats(), (0, 0, 0));
    let view = oracle.scope(&shared, &cancel).unwrap();
    assert!(view.contains(&common));
    for hidden in [&a, &b, &left, &right] {
        assert!(!view.contains(hidden));
    }
    let (_, rows, builds) = oracle.cache_stats();
    assert_eq!((rows, builds), (2, 2));

    let trimmed = oracle
        .trim_for_test(&left_view, |module| module != &common, &cancel)
        .unwrap();
    let trim = oracle.scope(&trimmed, &cancel).unwrap();
    assert!(trim.contains(&a) && trim.contains(&left) && !trim.contains(&common));
    let intersection = oracle
        .scope(&oracle.for_module(&trimmed, &b), &cancel)
        .unwrap();
    for hidden in [&a, &b, &common, &left, &right] {
        assert!(!intersection.contains(hidden));
    }
    assert_eq!(oracle.cache_stats().2, 2);
}

#[test]
#[should_panic(expected = "visibility belongs to another graph")]
fn scope_rejects_another_graph_even_with_identical_modules() {
    let module = ModuleIdentity::root("pkg");
    let cancel = CancellationToken::default();
    let left = ReachabilityOracle::standalone([&module], &cancel).unwrap();
    let right = ReachabilityOracle::standalone([&module], &cancel).unwrap();
    assert_ne!(left.graph_id(), right.graph_id());
    let spec = left.for_module(&left.all(), &module);
    let _ = right.scope(&spec, &cancel);
}

#[test]
fn cancellation_aborts_construction_and_oversized_rows_stay_transient() {
    let [a, b] = ["a", "b"].map(ModuleIdentity::root);
    let cancel = CancellationToken::default();
    let nodes = [(&a, std::slice::from_ref(&b)), (&b, &[])];
    let interrupted = nodes.into_iter().inspect(|(module, _)| {
        if *module == &b {
            cancel.cancel();
        }
    });
    assert!(matches!(
        ReachabilityOracle::from_nodes(interrupted, &cancel, 0),
        Err(Cancelled)
    ));

    let live = CancellationToken::default();
    let oracle = ReachabilityOracle::from_nodes(nodes, &live, 0).unwrap();
    let spec = oracle.for_module(&oracle.all(), &a);
    assert!(matches!(oracle.scope(&spec, &cancel), Err(Cancelled)));
    assert_eq!(oracle.cache_stats(), (0, 0, 0));
    let view = oracle.scope(&spec, &live).unwrap();
    assert!(view.contains(&a) && view.contains(&b));
    assert!(matches!(view.row, Some(Row::Transient(_))));
    assert_eq!(oracle.cache_stats(), (0, 0, 1));
}
