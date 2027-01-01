//! Derived methods preserve the member's trap site and completed effects.

use super::{build, covered, engines, input, load, standard, stripped_route};
use kagari::engine::source::SourceSession;
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{
    compact::{RuntimeLimits, StringRoot},
    error::RuntimeErrorKind,
};

#[test]
fn member_traps_stop_generated_methods_and_leave_the_actor_reusable() {
    let path = "language/derive/callbacks.kgr";
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let bytes = build(&session, &format!("memory://{path}"), &input(path))
        .to_bytes(&cancel)
        .unwrap();
    for (engine, jit) in engines(|| standard(&cancel)) {
        let linked = engine.link(load(&bytes, &cancel), &cancel).unwrap();
        let mut actor = linked.runtime(RuntimeLimits {
            max_stack_bytes: 32 * 1024,
            ..Default::default()
        });
        let cycle = linked.bind::<(), bool>("cycle").unwrap();
        assert_eq!(
            actor.call(cycle, ()).unwrap_err().kind(),
            RuntimeErrorKind::StackOverflow
        );
        let trace = linked.bind::<(), i32>("take_trace").unwrap();
        let mismatch = linked.bind::<(), bool>("mismatch").unwrap();
        assert!(!actor.call(mismatch, ()).unwrap());
        assert_eq!(actor.call(trace, ()).unwrap(), 1);
        for (entry, method) in [("compare", "eq"), ("digest", "hash"), ("render", "debug")] {
            let run = linked.bind::<(), ()>(entry).unwrap();
            let error = actor.call(run, ()).unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
            assert_eq!(error.to_string(), "integer division by zero");
            assert_eq!(
                error.location().unwrap().function().declaration.name(),
                Some(method)
            );
            assert_eq!(actor.call(trace, ()).unwrap(), 12, "{entry}");
        }
        let join = linked
            .bind::<(StringRoot,), StringRoot>("join_parts")
            .unwrap();
        let text = "x".repeat(1 << 19);
        let half = actor.root_string_with_cancel(&text, &cancel).unwrap();
        let result = actor.call(join, (&half,)).unwrap();
        assert_eq!(
            actor.borrow(&result).unwrap(),
            format!("Parts {{ left: \"{text}\", marker: 1, right: \"{text}\" }}")
        );
        assert_eq!(actor.call(trace, ()).unwrap(), 1);
        let oversized = actor
            .root_string_with_cancel(&text.repeat(2), &cancel)
            .unwrap();
        let Err(error) = actor.call(join, (&oversized,)) else {
            panic!("the first member exceeds the Debug limit after quoting");
        };
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        assert_eq!(
            error.to_string(),
            "String display exceeds the one MiB formatting limit"
        );
        assert_eq!(actor.call(trace, ()).unwrap(), 0);
        stripped_route(path, jit, actor.jit_entries() > 0);
    }
    covered("callback", path);
}
