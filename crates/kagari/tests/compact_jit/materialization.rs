//! Identity, call admission and publication at the first escape.
use super::{
    compile, counted_entries, function_ref, instructions, link_jit, opcode_pc, scratch_for,
};
use crate::{edit::editor, release_lowering};
use kagari::engine::source::SourceSession;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{native::jit, verify::VerifiedCompactProgram, word::Opcode};
use kagari_codegen::compact::graph::{Binding, Graph};
use kagari_exec::jit::JitInstruction;
use kagari_runtime::{
    compact::{Runtime, RuntimeLimits},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;

#[test]
fn a_rejected_point_still_requires_consumer_admission() {
    const SOURCE: &str = include_str!("../fixtures/embedding/jit/key-positions.kgr");
    let cancel = CancellationToken::default();
    let product = compile("memory:///key-positions.kgr", SOURCE, &cancel);
    let shallow = scratch_for(&product, &["positions", "point"]);
    // The first direct call constructs the point. The second consumes it.
    let offer_pc = instructions(&product, "positions")
        .iter()
        .filter(|i| i.opcode == Opcode::CallDirect)
        .nth(1)
        .unwrap()
        .start_pc;
    let program = link_jit(product, &cancel);
    let positions = program.bind::<(i32,), i32>("positions").unwrap();
    let mut limited = program.runtime(shallow);
    // The public constructor fits, but the first offer needs a larger window.
    limited.set_public_jit_entries(true);
    assert_eq!(limited.call(positions, (0,)).unwrap(), 0);
    limited.start_backend_observation();
    let denied = limited.call(positions, (1,)).unwrap_err();
    limited.set_public_jit_entries(false);
    let seen = limited.take_backend_observation().unwrap();
    assert_eq!((seen.jit, seen.interpreted, seen.aot), (2, 0, 0));
    assert_eq!(denied.kind(), RuntimeErrorKind::StackOverflow);
    let at = denied.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("positions"));
    assert_eq!(at.word_pc(), offer_pc);

    // Neither private offer publishes its point. The two original array
    // elements must still alias, without charging a public consumer frame.
    limited.start_backend_observation();
    let before = limited.jit_entries();
    assert_eq!(limited.call(positions, (1,)).unwrap(), 1);
    let seen = limited.take_backend_observation().unwrap();
    assert_eq!((seen.jit, seen.interpreted, seen.aot), (1, 0, 0));
    assert_eq!(limited.jit_entries() - before, 1);
}

const KEY_SOURCE: &str = include_str!("../fixtures/embedding/jit/guarded-key.kgr");
const KEY_URI: &str = "memory:///guarded-key.kgr";

#[test]
fn borrowed_key_is_private_until_publication_and_reverts_on_rebinding() {
    // The first decision fits but copying it a second time exceeds
    // expansion. Only recursive calls may share the decision.
    let checks = (1..=16)
        .map(|n| format!("if key.y > log.limit + {n}.0 {{ return false; }}\n"))
        .collect::<String>();
    let source = KEY_SOURCE
        .replace("if key.x < 0.0", &format!("{checks}if key.x < 0.0"))
        .replace("if change {", "if change && inside(seed, log) {");
    let cancel = CancellationToken::default();
    let decisions = |product: &VerifiedCompactProgram, name| {
        let image = jit::project_image(product, &cancel).unwrap();
        let id = function_ref(product, name).index();
        let graph =
            Graph::optimized(&image, Default::default(), Binding::Current, &cancel).unwrap();
        graph.bodies()[id]
            .as_ref()
            .unwrap()
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .filter_map(|op| match op {
                JitInstruction::Probe { call, view } => Some((call.target, view.map(|(i, _)| i))),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    // Even when a caller runs the same predicate first, an ordinary
    // guarded publication must not evaluate it twice on acceptance.
    assert!(decisions(&compile(KEY_URI, &source, &cancel), "submit").is_empty());
    // One recursive chain can repeat work at every step.
    let source = source.replacen(
        "publish(log, key);",
        "publish(log, key); offer(log, shift(key));",
        1,
    );
    assert!(decisions(&compile(KEY_URI, &source, &cancel), "offer").is_empty());
    // Two siblings share a decision. A shift raises y from 5 to 7
    // so both are rejected. Only the outer key is published.
    let source = source.replacen(
        "offer(log, shift(key));",
        "offer(log, shift(key)); offer(log, shift(key));",
        1,
    );
    let product = compile(KEY_URI, &source, &cancel);
    let inside = function_ref(&product, "inside").index();
    assert_eq!(decisions(&product, "offer"), [(inside, Some(0)); 2]);
    let program = link_jit(product, &cancel).into_shared();
    let submit = program.bind::<(f64, u64, bool), ()>("submit").unwrap();
    let writes = program.bind::<(), i32>("writes").unwrap();
    let first = program.bind::<(), f64>("first").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 12 * 1024,
        ..Default::default()
    });
    actor.call(submit, (2.0, 2048, false)).unwrap();
    assert_eq!(actor.call(first, ()).unwrap(), 4.0);
    // The outer call still runs submit, shift and offer. No callback
    // or publication can observe the rejected key.
    let before = actor.jit_entries();
    actor.call(submit, (-2.0, 65_536, false)).unwrap();
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 3));
    assert_eq!(actor.call(writes, ()).unwrap(), 1);

    // Only the decision changes. A retained caller must now provide a
    // managed key to the callback, which mutates it exactly once.
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(KEY_URI, &source))
        .unwrap();
    let changed = source
        .replace("if key.x < 0.0", "if (log.adjust)(key) < 0.0")
        .replacen("return false;", "log.second = key; return false;", 1);
    editor(&checked, &release_lowering(&cancel))(&program, &changed);
    actor.call(submit, (-2.0, 2048, false)).unwrap();
    assert_eq!(actor.call(writes, ()).unwrap(), 2);
    assert_eq!(actor.call(first, ()).unwrap(), 11.0);
    // The rejected recursive input now escapes from the decision itself.
    let second = program.bind::<(), f64>("second").unwrap();
    assert_eq!(actor.call(second, ()).unwrap(), 12.0);
}

#[test]
fn guarded_publication_preserves_one_key_across_collection_and_failure() {
    let cancel = CancellationToken::default();
    let product = compile(KEY_URI, KEY_SOURCE, &cancel);
    let allocation = opcode_pc(&product, "publish", Opcode::ArrayRepeatScalar);
    let image = jit::project_image(&product, &cancel).unwrap();
    let index = |name| function_ref(&product, name).index();
    let graph = Graph::optimized(&image, Default::default(), Binding::Current, &cancel).unwrap();
    let caller = graph.bodies()[index("submit")].as_ref().unwrap();
    let offers = caller
        .ssa
        .working
        .fragments
        .iter()
        .map(|f| {
            let targets = caller.blocks[f.residual]
                .instructions
                .iter()
                .filter_map(|op| match op {
                    JitInstruction::Direct(site) => Some(site.target),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let polls = caller.blocks[f.success]
                .instructions
                .iter()
                .filter_map(|op| match op {
                    JitInstruction::Poll { pc } => caller
                        .ssa
                        .working
                        .scopes
                        .iter()
                        .find(|s| s.call == *pc)
                        .map(|s| s.target),
                    _ => None,
                })
                .collect::<Vec<_>>();
            (targets, polls)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        offers,
        [(
            vec![index("shift"), index("offer")],
            vec![index("shift"), index("offer"), index("inside")]
        )]
    );
    // The callback can both observe and change the key. Its call must
    // retain a fully materialized argument.
    assert!(caller.blocks.iter().flat_map(|b| &b.instructions).any(
        |op| matches!(op,JitInstruction::Direct(site) if site.target==index("offer_adjusted"))
    ));
    let program = link_jit(product, &cancel);
    let submit = program.bind::<(f64, u64, bool), ()>("submit").unwrap();
    let writes = program.bind::<(), i32>("writes").unwrap();
    let first = program.bind::<(), f64>("first").unwrap();
    let second = program.bind::<(), f64>("second").unwrap();
    let shared = program.bind::<(), bool>("shared").unwrap();
    let state = |actor: &mut Runtime| {
        (
            actor.call(writes, ()).unwrap(),
            actor.call(first, ()).unwrap(),
            actor.call(second, ()).unwrap(),
            actor.call(shared, ()).unwrap(),
        )
    };
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 12 * 1024,
        ..Default::default()
    });
    // Warm both statics before observing the four calls on rejection.
    actor.call(submit, (2.0, 1, false)).unwrap();
    assert_eq!(state(&mut actor), (1, 4.0, 4.0, true));
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    actor.call(submit, (-2.0, 65_536, false)).unwrap();
    actor.set_public_jit_entries(false);
    let seen = actor.take_backend_observation().unwrap();
    assert_eq!((seen.jit, seen.interpreted), (4, 0));
    let before = actor.jit_entries();
    actor.call(submit, (-2.0, 65_536, false)).unwrap();
    // With private credit, rejection needs no materialized key or
    // physical child. Until private admission is enabled, the ordinary
    // path still expands inside but enters shift and offer.
    assert_eq!(actor.jit_entries() - before, 1);
    assert_eq!(state(&mut actor), (1, 4.0, 4.0, true));

    // The callback changes the rejected key from -1 to 9 exactly once.
    // After the second publication, a write through first reaches second.
    actor.call(submit, (-2.0, 1, true)).unwrap();
    assert_eq!(state(&mut actor), (2, 11.0, 11.0, true));
    let error = actor.call(submit, (6.0, 65_536, false)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    let at = error.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("publish"));
    assert_eq!(at.word_pc(), allocation);
    assert_eq!(state(&mut actor), (3, 7.0, 11.0, false));

    // Only one 8 KiB scratch array fits at a time. Reuse the actor and
    // keep the published key alive across allocation in the child.
    for count in 4..=8 {
        actor.call(submit, (0.0, 2048, false)).unwrap();
        let expected = 1.0 + f64::from(count);
        assert_eq!(state(&mut actor), (count, expected, expected, true));
    }
}

#[test]
fn empty_traversal_avoids_capture_only_after_admission() {
    let cancel = CancellationToken::default();
    let product = compile(KEY_URI, KEY_SOURCE, &cancel);
    let pc = opcode_pc(&product, "accumulate", Opcode::MakeClosure);
    let program = link_jit(product, &cancel);
    let accumulate = program.bind::<(i32,), f64>("accumulate").unwrap();
    // Only the static fits. An ordinary call and a nonempty traversal
    // both need the physical closure at its original constructor PC.
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 32,
        ..Default::default()
    });
    for public in [true, false] {
        actor.set_public_jit_entries(public);
        let error = actor.call(accumulate, (i32::from(!public),)).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        let at = error.location().unwrap();
        assert_eq!(at.function().declaration.name(), Some("accumulate"));
        assert_eq!(at.word_pc(), pc);
    }
    let before = actor.jit_entries();
    assert_eq!(actor.call(accumulate, (0,)).unwrap(), 0.0);
    assert_eq!(actor.jit_entries() - before, 1);
    let mut actor = program.runtime(Default::default());
    assert_eq!(actor.call(accumulate, (3,)).unwrap(), 6.0);
    assert_eq!(actor.call(accumulate, (0,)).unwrap(), 6.0);
}
