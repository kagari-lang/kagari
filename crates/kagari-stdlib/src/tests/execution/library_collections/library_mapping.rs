use super::{linked_compact, run_compact, verified_compact};
use crate::authored_standard;
use kagari_analyzer::AnalyzerQueries;
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{
    compact::{DtoRoot, RuntimeLimits},
    error::RuntimeErrorKind,
};
use kagari_sema::db::SemanticDb;

const LIST_WITNESS: &str =
    include_str!("../../../../tests/fixtures/native/authored-list-witness.kgr");

type Pair = Option<(i32, i32)>;

#[test]
fn map_is_lazy_and_aliases_share_cursor_progress_and_gc_captures() {
    run_compact(
        "map-aliases.kgr",
        include_str!("../../../../tests/fixtures/collections/map-aliases.kgr"),
        true,
    );
}

#[test]
fn break_allows_source_writes_and_dynamic_views_preserve_shared_progress() {
    for (name, source) in [
        (
            "mapped-break-static.kgr",
            include_str!("../../../../tests/fixtures/collections/mapped-break-static.kgr"),
        ),
        (
            "mapped-break-dynamic.kgr",
            include_str!("../../../../tests/fixtures/collections/mapped-break-dynamic.kgr"),
        ),
    ] {
        run_compact(name, &format!("{source}\n{LIST_WITNESS}"), 72);
    }
}

#[test]
fn callback_failure_consumes_once_and_releases_callback_and_iteration_scopes() {
    let cancel = CancellationToken::default();
    let program = linked_compact(
        "mapped-callback-failure.kgr",
        include_str!("../../../../tests/fixtures/collections/mapped-callback-failure.kgr"),
        &cancel,
    );
    let start = program.bind::<(), ()>("start").unwrap();
    let pull = program.bind::<(), DtoRoot<Pair>>("pull").unwrap();
    let calls = program.bind::<(), i32>("calls").unwrap();
    let clear = program.bind::<(), ()>("clear").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 4096,
        ..Default::default()
    });

    for _ in 0..128 {
        actor.call_with_cancel(start, (), &cancel).unwrap();
        assert_eq!(actor.call_with_cancel(calls, (), &cancel).unwrap(), 0);
        let error = actor
            .call_with_cancel(pull, (), &cancel)
            .err()
            .expect("callback trap");
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(error.to_string(), "integer division by zero");
        assert_eq!(actor.call_with_cancel(calls, (), &cancel).unwrap(), 1);

        let pair = actor.call_with_cancel(pull, (), &cancel).unwrap();
        assert_eq!(
            actor
                .decode_dto(&pair, Default::default(), &cancel)
                .unwrap(),
            Some((200, 21))
        );
        let end = actor.call_with_cancel(pull, (), &cancel).unwrap();
        assert_eq!(
            actor.decode_dto(&end, Default::default(), &cancel).unwrap(),
            None
        );
        assert_eq!(actor.call_with_cancel(calls, (), &cancel).unwrap(), 2);
        actor.call_with_cancel(clear, (), &cancel).unwrap();
    }
}

#[test]
fn map_invokes_the_selected_custom_source_and_releases_its_roots() {
    run_compact(
        "mapped-custom-source.kgr",
        include_str!("../../../../tests/fixtures/collections/mapped-custom-source.kgr"),
        42,
    );
}

#[test]
fn nested_next_shares_progress_and_unreachable_capture_cycles_are_collected() {
    run_compact(
        "mapped-recursive-next.kgr",
        include_str!("../../../../tests/fixtures/collections/mapped-recursive-next.kgr"),
        12,
    );
}

#[test]
fn retained_zip_keeps_sources_and_closures_but_calls_current_methods() {
    const NAME: &str = "retained-custom-zip.kgr";
    const SOURCE: &str =
        include_str!("../../../../tests/fixtures/collections/retained-custom-zip.kgr");
    let cancel = CancellationToken::default();
    let shared = linked_compact(NAME, SOURCE, &cancel).into_shared();
    let retain = shared.bind::<(), ()>("retain").unwrap();
    let pull = shared.bind::<(), DtoRoot<Pair>>("pull").unwrap();
    let release = shared.bind::<(), ()>("release").unwrap();
    let mut actor = shared.runtime(RuntimeLimits {
        max_heap_bytes: 4096,
        ..Default::default()
    });
    actor.call_with_cancel(retain, (), &cancel).unwrap();

    let first = actor.call_with_cancel(pull, (), &cancel).unwrap();
    assert_eq!(
        actor
            .decode_dto(&first, Default::default(), &cancel)
            .unwrap(),
        Some((11, 31))
    );
    drop(first);

    let offset = "Vec::from([1])";
    let map_body = "item + offset[0]";
    let bias = "fn bias() -> i32 {\n    0\n}";
    assert_eq!(SOURCE.matches(offset).count(), 1);
    assert_eq!(SOURCE.matches(map_body).count(), 2);
    assert_eq!(SOURCE.matches(bias).count(), 1);
    let updated_source = SOURCE
        .replace(offset, "Vec::from([100])")
        .replace(map_body, "item + offset[0] + 1000")
        .replace(bias, "fn bias() -> i32 {\n    100\n}");
    let replacement = verified_compact(NAME, &updated_source, &cancel);
    let update = shared
        .prepare_update(replacement.program().clone(), &cancel)
        .unwrap();
    shared.publish(update).unwrap();

    // The saved zipper is the only owner of the old closures and captured Vec.
    let ballast = actor.root_string(&"b".repeat(3 * 1024), &cancel).unwrap();
    let pressure = "p".repeat(2 * 1024);
    let Err(error) = actor.root_string(&pressure, &cancel) else {
        panic!("both live Strings must not fit in the 4 KiB heap");
    };
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    drop(ballast);
    drop(actor.root_string(&pressure, &cancel).unwrap());

    let pair = actor.call_with_cancel(pull, (), &cancel).unwrap();
    assert_eq!(
        actor
            .decode_dto(&pair, Default::default(), &cancel)
            .unwrap(),
        Some((121, 141))
    );

    actor.call_with_cancel(retain, (), &cancel).unwrap();
    let pair = actor.call_with_cancel(pull, (), &cancel).unwrap();
    assert_eq!(
        actor
            .decode_dto(&pair, Default::default(), &cancel)
            .unwrap(),
        Some((1210, 1230))
    );

    actor.call_with_cancel(release, (), &cancel).unwrap();
    let end = actor.call_with_cancel(pull, (), &cancel).unwrap();
    assert_eq!(
        actor.decode_dto(&end, Default::default(), &cancel).unwrap(),
        None
    );
}

#[test]
fn adapter_completion_navigates_to_its_authored_next_method() {
    let text =
        "fn inspect(source: Iterator<Item = i32>) { val cursor = source.map(|x| x); cursor. }";
    let (input, file) = authored_standard::capture("completion.kgr", text, false);
    let cancel = Default::default();
    let snapshot = SemanticDb::default().snapshot(input, &cancel).unwrap();
    let candidates = snapshot
        .queries()
        .module(file, &cancel)
        .unwrap()
        .unwrap()
        .method_completions(text.find("cursor. }").unwrap() + 7, &cancel)
        .unwrap();
    let next = candidates
        .iter()
        .find(|candidate| candidate.label == "next")
        .expect("next completion");
    let declaration = snapshot
        .declaration(next.declaration.as_ref().unwrap())
        .unwrap();
    let source = snapshot
        .source(declaration.source_location().unwrap().file)
        .unwrap();
    assert_eq!(source.name(), "kagari-core:///core/iter.kgr");
    assert_eq!(
        &source.text()[declaration.source_location().unwrap().range.start
            ..declaration.source_location().unwrap().range.end],
        "next"
    );
}
