//! The linked interface preserves completed edits when the next pull traps.
use super::linked_compact;
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{
    compact::{DtoRoot, Limits},
    error::RuntimeErrorKind,
};

const SOURCE: &str = concat!(
    include_str!("../../../../tests/fixtures/collections/wrapped-source-failure.kgr"),
    "\n",
    include_str!("../../../../tests/fixtures/native/authored-list-witness.kgr"),
);

#[test]
fn aliased_list_edits_commit_before_wrapped_invalidation_and_allow_cutoff() {
    type State = (i32, i32, i32, i32, i32, i32);

    let cancel = CancellationToken::default();
    let program = linked_compact("wrapped-source-failure.kgr", SOURCE, &cancel);
    let attempt = program.bind::<(), ()>("attempt").unwrap();
    let committed = program.bind::<(), DtoRoot<State>>("committed").unwrap();
    let cutoff = program.bind::<(), bool>("cutoff").unwrap();
    let mut actor = program.runtime(Limits {
        max_heap_bytes: 4096,
        ..Default::default()
    });

    for _ in 0..128 {
        let error = actor.call(attempt, (), &cancel).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(error.to_string(), "integer division by zero");
        assert_eq!(
            error.location().unwrap().function().declaration.name(),
            Some("structurally_modified_iterator")
        );
        let snapshot = actor.call(committed, (), &cancel).unwrap();
        let snapshot = actor
            .decode_dto(&snapshot, Default::default(), &cancel)
            .unwrap();
        // On the failed pair, zip consumes the second left item before the
        // right cursor checks its generation. The right predicate and loop
        // body never see a second item. The first structural write survives.
        assert_eq!(snapshot, (2, 1, 1, 1, 2, 0));
        // A take cursor that reached its limit stops before observing another
        // mutation. A fresh cursor can still read the fully edited list.
        assert!(actor.call(cutoff, (), &cancel).unwrap());
    }
}
