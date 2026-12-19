use super::{
    compile, counted_entries, function_ref, instructions, link_jit, opcode_pc, scratch_for,
    warm_inline_call,
};
use crate::{edit::editor, release_lowering};
use kagari::engine::source::SourceSession;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    native::jit,
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands, ResultSlot, encode},
};
use kagari_codegen::compact::{
    effects,
    graph::{Binding, Graph},
};
use kagari_exec::{
    ids::FunctionRef,
    jit::{CallTarget, JitBody, JitInstruction, Transfer},
};
use kagari_runtime::{
    compact::{ExecutionError, Program, Runtime, RuntimeLimits},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;

const SOURCE: &str = include_str!("../fixtures/embedding/jit/managed-inline.kgr");

#[test]
fn admitted_private_store_precedes_a_later_trap_and_rejects_a_shallow_call() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///managed-inline.kgr", SOURCE, &cancel);
    let write_pc = opcode_pc(&product, "write_read", Opcode::CallDirect);
    let divide_pc = opcode_pc(&product, "write_read", Opcode::NumericBinary);
    let limits = scratch_for(&product, &["nested", "write_read"]);
    let program = link_jit(product, &cancel);
    let inspect = program.bind::<(), i32>("inspect").unwrap();
    let write_read = program.bind::<(i32, i32), i32>("write_read").unwrap();
    let nested = program.bind::<(i32,), i32>("nested").unwrap();
    let mut actor = program.runtime(limits);
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), 17);
    // Force materialization so the denied store cannot hide in an expansion.
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    let denied = actor.call_with_cancel(nested, (66,), &cancel).unwrap_err();
    actor.set_public_jit_entries(false);
    assert_eq!(actor.take_backend_observation().unwrap().jit, 2);
    assert_eq!(denied.kind(), RuntimeErrorKind::StackOverflow);
    let at = denied.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("write_read"));
    assert_eq!(at.word_pc(), write_pc);
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), 17);
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(
        actor
            .call_with_cancel(write_read, (42, 2), &cancel)
            .unwrap(),
        21
    );
    actor.set_public_jit_entries(false);
    assert_eq!(actor.take_backend_observation().unwrap().jit, 3);
    let before = actor.jit_entries();
    let trap = actor
        .call_with_cancel(write_read, (-21, 0), &cancel)
        .unwrap_err();
    assert_eq!(trap.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(trap.location().unwrap().word_pc(), divide_pc);
    assert_eq!(actor.jit_entries() - before, 1);
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), -21);

    let apply = program.bind::<(i32, i32), i32>("apply").unwrap();
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(actor.call_with_cancel(apply, (10, 4), &cancel).unwrap(), 25);
    actor.set_public_jit_entries(false);
    assert_eq!(actor.take_backend_observation().unwrap().jit, 3);
    let before = actor.jit_entries();
    assert_eq!(actor.call_with_cancel(apply, (-11, 5), &cancel).unwrap(), 3);
    // Both statically known views use ordinal zero, with distinct callees.
    assert_eq!(actor.jit_entries() - before, 1);
    check_retained_parent(program, &cancel);
}

fn check_retained_parent(program: Program, cancel: &CancellationToken) {
    let program = program.into_shared();
    let saved = program.bind::<(), i32>("saved_step").unwrap();
    let mut retained = program.runtime(Default::default());
    assert_eq!(retained.call(saved, ()).unwrap(), 19);

    // Neither new caller uses Base.bias. Only the retained closure still
    // invokes that slot, with its original Step box and the new Base body.
    let revised = SOURCE
        .replace("view.bias()", "view.step(5)")
        .replace("        19\n", "        self + 100\n");
    let session = SourceSession::core(None, cancel).unwrap();
    let first = session
        .compile_source(SourceFile::new("memory:///managed-inline.kgr", SOURCE))
        .unwrap();
    editor(&first, &release_lowering(cancel))(&program, &revised);
    let mut fresh = program.runtime(Default::default());
    assert_eq!(fresh.call(saved, ()).unwrap(), 32);
    warm_inline_call(&mut retained, saved, cancel, "saved_step", 137, 3);
    let before = retained.jit_entries();
    assert_eq!(retained.call(saved, ()).unwrap(), 137);
    assert_eq!(retained.jit_entries() - before, counted_entries(2, 3));
}

#[test]
fn private_objects_can_serve_multiple_reads_without_heap_storage() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///managed-inline.kgr", SOURCE, &cancel);
    let pc = opcode_pc(&product, "fresh", Opcode::MakeStruct);
    let call = opcode_pc(&product, "fresh", Opcode::CallDirect);
    let entry_only = scratch_for(&product, &["fresh"]);
    let program = link_jit(product, &cancel);
    let inspect = program.bind::<(), i32>("inspect").unwrap();
    let fresh = program.bind::<(i32,), i32>("fresh").unwrap();
    let twice = program.bind::<(i32,), i32>("twice").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 16,
        ..RuntimeLimits::default()
    });
    // Warm the call windows and keep the only physical slot live.
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), 17);
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    let error = actor.call_with_cancel(fresh, (71,), &cancel).unwrap_err();
    actor.set_public_jit_entries(false);
    assert_eq!(actor.take_backend_observation().unwrap().jit, 1);
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(error.location().unwrap().word_pc(), pc);
    actor.set_public_jit_entries(true);
    let error = actor.call_with_cancel(twice, (42,), &cancel).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    actor.set_public_jit_entries(false);
    assert_eq!(actor.call_with_cancel(fresh, (-82,), &cancel).unwrap(), -82);
    assert_eq!(actor.call_with_cancel(twice, (42,), &cancel).unwrap(), 84);
    let mut roomy = program.runtime(RuntimeLimits::default());
    assert_eq!(roomy.call_with_cancel(fresh, (71,), &cancel).unwrap(), 71);
    assert_eq!(roomy.call_with_cancel(twice, (-12,), &cancel).unwrap(), -24);
    let earlier = program.bind::<(i32,), i32>("earlier").unwrap();
    assert_eq!(roomy.call_with_cancel(earlier, (91,), &cancel).unwrap(), 13);
    let mut shallow = program.runtime(entry_only);
    shallow.set_public_jit_entries(true);
    shallow.start_backend_observation();
    let failure = shallow.call_with_cancel(fresh, (37,), &cancel).unwrap_err();
    shallow.set_public_jit_entries(false);
    assert_eq!(shallow.take_backend_observation().unwrap().jit, 1);
    assert_eq!(failure.kind(), RuntimeErrorKind::StackOverflow);
    assert_eq!(failure.location().unwrap().word_pc(), call);
    assert_eq!(shallow.call(fresh, (37,)).unwrap(), 37);
    assert_eq!(shallow.jit_entries(), 2);
}

#[test]
fn promoted_reference_join_preserves_the_selected_child_identity() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///managed-inline.kgr", SOURCE, &cancel);
    let program = link_jit(product, &cancel);
    let update = program.bind::<(bool,), i32>("update_selected").unwrap();
    // Both mutable children fit. Either cursor would exceed the quota.
    // The read-only helper must see the same child after the branch.
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 32,
        ..Default::default()
    });
    for (second, score) in [(false, 72), (true, 17)] {
        assert_eq!(
            actor.call_with_cancel(update, (second,), &cancel).unwrap(),
            score
        );
    }
}

fn record_pc(product: &VerifiedCompactProgram, name: &str, opcode: Opcode) -> usize {
    let index = product
        .program()
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some(name))
        .unwrap();
    product
        .instructions(FunctionRef::new(index))
        .unwrap()
        .iter()
        .find(|op| op.opcode == opcode)
        .unwrap()
        .start_pc
}

#[test]
fn expanded_root_return_selects_the_outer_float_exit_and_recovers_on_a_late_miss() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///managed-inline.kgr", SOURCE, &cancel);
    let divide = record_pc(&product, "signal", Opcode::NumericBinary);
    let program = link_jit(product, &cancel);
    let call = program
        .bind::<(bool, i32, f32), f32>("nested_signal")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    // Initialize both statics outside observation. The selected Counter
    // must reach the enclosing private frame before its field read.
    let args = (true, 1, -0.0f32);
    let negative = (-0.0f32).to_bits();
    assert_eq!(actor.call(call, args).unwrap().to_bits(), negative);
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(actor.call(call, args).unwrap().to_bits(), negative);
    actor.set_public_jit_entries(false);
    let seen = actor.take_backend_observation().unwrap();
    assert_eq!((seen.jit, seen.interpreted, seen.aot), (3, 0, 0));

    for second in [false, true] {
        let before = actor.jit_entries();
        let result = actor.call(call, (second, 1, -0.0f32)).unwrap();
        assert_eq!(result.to_bits(), if second { negative } else { 0 });
        assert_eq!(actor.jit_entries() - before, 1);
    }
    let error = actor.call(call, (false, 0, -0.0f32)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    let at = error.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("signal"));
    assert_eq!(at.word_pc(), divide);
    assert_eq!(actor.call(call, args).unwrap().to_bits(), negative);
}

#[test]
fn terminal_writes_observe_aliases_and_preserve_the_prefix_on_a_nested_fault() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///managed-inline.kgr", SOURCE, &cancel);
    let store_pc = record_pc(&product, "exchange", Opcode::ArraySetScalar);
    record_pc(&product, "exchange", Opcode::SetStructFieldRef);
    let late_pc = record_pc(&product, "update_then_store", Opcode::ArraySetScalar);
    let nested_pc = record_pc(&product, "add_two", Opcode::AddI32Imm);
    let program = link_jit(product, &cancel);
    let inspect = program.bind::<(), i32>("inspect").unwrap();
    let replace = program.bind::<(bool, u64), i32>("replace").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());

    actor.start_backend_observation();
    assert_eq!(
        actor
            .call_with_cancel(replace, (false, 0), &cancel)
            .unwrap(),
        9
    );
    let calls = actor.take_backend_observation().unwrap();
    assert_eq!(calls.interpreted, 0);
    assert!(calls.jit >= 2);
    // The same alias determines both the array value and the branch
    // after both increments. Both successors publish the array
    // through a reference field after the scalar commit.
    for (alias, saved, after) in [(true, 53, 41), (false, 9, 50)] {
        let before = actor.jit_entries();
        assert_eq!(
            actor
                .call_with_cancel(replace, (alias, 0), &cancel)
                .unwrap(),
            saved
        );
        assert_eq!(actor.jit_entries() - before, 1);
        assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), after);
    }

    // Both increments precede the terminal bounds failure.
    // The conditional reset is beyond the failing store.
    let error = actor
        .call_with_cancel(replace, (true, 1 << 32), &cancel)
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
    let at = error.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("exchange"));
    assert_eq!(at.word_pc(), store_pc);
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), 53);

    // Both exits write through a possible alias after the entry increment.
    // Neither exit's final write may be forwarded into its sibling.
    let conditional = program
        .bind::<(u64, bool), i32>("conditional_store")
        .unwrap();
    for (args, stored, after) in [
        ((0, true), 0, 57),
        ((1, true), 58, 60),
        ((1, false), 9, 61),
        ((0, false), 0, 62),
    ] {
        let before = actor.jit_entries();
        assert_eq!(actor.call(conditional, args).unwrap(), stored);
        assert_eq!(actor.jit_entries() - before, 1);
        assert_eq!(actor.call(inspect, ()).unwrap(), after);
    }
    // Only the entry increment survives the failed store. An early commit
    // followed by a replay would leave 64, a reordered local write 65.
    let before = actor.jit_entries();
    let error = actor
        .call_with_cancel(conditional, (2, true), &cancel)
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
    let at = error.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("update_then_store"));
    assert_eq!(at.word_pc(), late_pc);
    assert_eq!(actor.jit_entries() - before, 1);
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), 63);

    // The alias sees MAX only after the entry increment. The nested
    // addition must trap in its own body without retrying the increment.
    let write = program.bind::<(i32, i32), i32>("write_read").unwrap();
    assert_eq!(actor.call(write, (i32::MAX - 1, 1)).unwrap(), i32::MAX - 1);
    let before = actor.jit_entries();
    let error = actor.call(conditional, (1, true)).unwrap_err();
    assert_eq!(actor.jit_entries() - before, 1);
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    let at = error.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("add_two"));
    assert_eq!(at.word_pc(), nested_pc);
    assert_eq!(actor.call(inspect, ()).unwrap(), i32::MAX);
}

#[test]
fn packed_stores_preserve_alias_order_before_a_late_bounds_trap() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///managed-inline.kgr", SOURCE, &cancel);
    let read = record_pc(&product, "overlap", Opcode::ArrayGetScalar);
    let write = record_pc(&product, "overlap", Opcode::ArraySetScalar);
    let late = record_pc(&product, "accumulate", Opcode::ArrayGetScalar);
    let mut rebound = product.program().clone();
    let program = link_jit(product, &cancel);
    let indexed = program.bind::<(bool, u64, u64), i32>("indexed").unwrap();
    let inspect = program.bind::<(), i32>("inspect").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());

    actor.start_backend_observation();
    assert_eq!(actor.call(indexed, (false, 0, 0)).unwrap(), 2211);
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!(counts.interpreted, 0);
    assert!(counts.jit >= 2);
    // A signed byte write separates two potentially aliasing word stores.
    // The helper and caller must agree on the last write to each address.
    for (args, seen, first) in [
        ((true, 0, 0), 17, 17),
        ((false, 0, 0), 11, 11),
        ((true, 1, 0), 11, 11),
        ((true, 1, 1), 17, 11),
        ((false, 1, 1), 5, 11),
    ] {
        let before = actor.jit_entries();
        assert_eq!(
            actor.call(indexed, args).unwrap(),
            (seen + first) * 100 + first
        );
        assert_eq!(actor.jit_entries() - before, 1);
    }

    let previous = actor.call(inspect, ()).unwrap();
    let error = actor.call(indexed, (true, 0, 1u64 << 32)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
    let at = error.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("overlap"));
    assert_eq!(at.word_pc(), read);
    assert_eq!(actor.call(inspect, ()).unwrap(), previous + 1);

    // The same read sees a shorter array on the backedge. Preserve
    // the first iteration's write exactly once across the bounds trap.
    let shorten = program.bind::<(), ()>("shorten").unwrap();
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    let error = actor.call(shorten, ()).unwrap_err();
    actor.set_public_jit_entries(false);
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.jit, counts.interpreted, counts.aot), (2, 0, 0));
    assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
    let at = error.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("accumulate"));
    assert_eq!(at.word_pc(), late);
    assert_eq!(actor.call(inspect, ()).unwrap(), previous + 1 + 11);

    // Source parameters are immutable, but verified Compact can reuse their
    // typed slots. Replace the initial a[0] store with a = b. The child can
    // now read b[2] while the caller still sees its own two-element array.
    let child = rebound
        .functions
        .iter_mut()
        .find(|body| body.identity.declaration.name() == Some("overlap"))
        .unwrap();
    let copy = encode(Opcode::MoveRef, Operands::Ab { a: 0, b: 1 }).unwrap();
    child.words[write] = copy.as_words()[0];
    let program = link_jit(
        VerifiedCompactProgram::new(rebound, &cancel).unwrap(),
        &cancel,
    );
    let indexed = program.bind::<(bool, u64, u64), i32>("indexed").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    assert_eq!(actor.call(indexed, (false, 0, 2)).unwrap(), 4003);
    let before = actor.jit_entries();
    assert_eq!(actor.call(indexed, (false, 0, 2)).unwrap(), 4003);
    assert_eq!(actor.jit_entries() - before, 1);
}

#[test]
fn a_recursive_exit_materializes_only_the_visits_that_cannot_expand() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///managed-inline.kgr", SOURCE, &cancel);
    let recursive = record_pc(&product, "walk", Opcode::CallDirect);
    let increment = record_pc(&product, "walk", Opcode::AddI32Imm);
    let limits = scratch_for(&product, &["traverse", "walk", "walk"]);
    let program = link_jit(product, &cancel);
    let walk = program.bind::<(i32,), ()>("traverse").unwrap();
    let inspect = program.bind::<(), i32>("inspect").unwrap();
    let mut actor = program.runtime(limits);
    assert_eq!(actor.call(inspect, ()).unwrap(), 17);
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    actor.call(walk, (1,)).unwrap();
    actor.set_public_jit_entries(false);
    assert_eq!(actor.take_backend_observation().unwrap().jit, 3);
    assert_eq!(actor.call(inspect, ()).unwrap(), 29);
    let before = actor.jit_entries();
    actor.call(walk, (1,)).unwrap();
    // The outer visit takes the residual call. The terminating visit
    // commits its increment in the caller after admission and polling.
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 2));
    assert_eq!(actor.call(inspect, ()).unwrap(), 41);

    // Both materialized visits increment. Neither resumes after the denied child.
    let error = actor.call(walk, (3,)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::StackOverflow);
    let at = error.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("walk"));
    assert_eq!(at.word_pc(), recursive);
    assert_eq!(actor.call(inspect, ()).unwrap(), 43);
    // A prior mutation rules out replay on the residual recursive call.
    let denied = actor.call(walk, (2,)).unwrap_err();
    assert_eq!(denied.kind(), RuntimeErrorKind::StackOverflow);
    assert_eq!(denied.location().unwrap().word_pc(), recursive);
    assert_eq!(actor.call(inspect, ()).unwrap(), 45);
    let mut roomy = program.runtime(RuntimeLimits::default());
    roomy.call(walk, (2,)).unwrap();
    assert_eq!(roomy.call(inspect, ()).unwrap(), 40);

    // The terminating visit traps after the outer write. Neither the
    // uncommitted increment nor the post-call update may run on unwind.
    let set = program.bind::<(i32, i32), i32>("write_read").unwrap();
    assert_eq!(roomy.call(set, (i32::MAX - 1, 1)).unwrap(), i32::MAX - 1);
    let error = roomy.call(walk, (1,)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    let at = error.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("walk"));
    assert_eq!(at.word_pc(), increment);
    assert_eq!(roomy.call(inspect, ()).unwrap(), i32::MAX);
}

#[test]
fn guarded_writes_survive_partial_expansion_misses_exactly_once() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///managed-inline.kgr", SOURCE, &cancel);
    let forward = record_pc(&product, "forward", Opcode::CallDirect);
    let side = record_pc(&product, "guarded", Opcode::CallDirect);
    let store = record_pc(&product, "guarded", Opcode::ArraySetScalar);
    let short = scratch_for(&product, &["staged", "forward"]);
    // Spare bank capacity may survive between calls. Even with no spare
    // capacity the final materialized child would be one byte too large.
    let mut common = scratch_for(&product, &["staged", "forward", "guarded", "add_eight"]);
    common.max_stack_bytes -= 1;
    let program = link_jit(product, &cancel);
    let staged = program.bind::<(u64, bool), i32>("staged").unwrap();
    let inspect = program.bind::<(), i32>("inspect").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), 17);

    // Warm all four public calls, including the conditional arm.
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(
        actor.call_with_cancel(staged, (0, true), &cancel).unwrap(),
        28
    );
    actor.set_public_jit_entries(false);
    let seen = actor.take_backend_observation().unwrap();
    assert_eq!((seen.interpreted, seen.jit, seen.aot), (0, 4, 0));

    // A possible initializer after a committed write keeps both frames.
    // The extra arm reads the linked static for add_eight.
    for (extra, expected, entries) in [
        (false, 29, counted_entries(1, 3)),
        (true, 40, counted_entries(1, 3)),
    ] {
        let before = actor.jit_entries();
        assert_eq!(
            actor.call_with_cancel(staged, (0, extra), &cancel).unwrap(),
            expected
        );
        assert_eq!(actor.jit_entries() - before, entries);
        assert_eq!(
            actor.call_with_cancel(inspect, (), &cancel).unwrap(),
            expected
        );
    }

    // A miss after staging the increment must leave it to the ordinary call.
    let error = actor
        .call_with_cancel(staged, (1 << 32, false), &cancel)
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
    let at = error.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("guarded"));
    assert_eq!(at.word_pc(), store);
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), 41);

    // The terminal forwarder must not replay the write on a miss.
    let finish = program.bind::<(u64, bool), ()>("finish_stage").unwrap();
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    actor.call_with_cancel(finish, (0, false), &cancel).unwrap();
    actor.set_public_jit_entries(false);
    assert_eq!(actor.take_backend_observation().unwrap().jit, 3);
    let before = actor.jit_entries();
    actor.call_with_cancel(finish, (0, false), &cancel).unwrap();
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 3));
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), 43);

    // A miss at the store forces a real call. If only the forwarder fits,
    // no increment runs. The observed side call must see both increments.
    for (limits, args, caller, pc, saved) in [
        (short, (1 << 32, false), "forward", forward, 17),
        (common, (0, true), "guarded", side, 22),
    ] {
        let mut shallow = program.runtime(limits);
        assert_eq!(shallow.call_with_cancel(inspect, (), &cancel).unwrap(), 17);
        if args.1 {
            // Warm the common route and check its physical calls.
            shallow.set_public_jit_entries(true);
            shallow.start_backend_observation();
            assert_eq!(
                shallow
                    .call_with_cancel(staged, (0, false), &cancel)
                    .unwrap(),
                18
            );
            shallow.set_public_jit_entries(false);
            assert_eq!(shallow.take_backend_observation().unwrap().jit, 3);
            let before = shallow.jit_entries();
            assert_eq!(
                shallow
                    .call_with_cancel(staged, (0, false), &cancel)
                    .unwrap(),
                19
            );
            assert_eq!(shallow.jit_entries() - before, counted_entries(1, 3));
            shallow.set_public_jit_entries(true);
            shallow.start_backend_observation();
        }
        let error = shallow.call_with_cancel(staged, args, &cancel).unwrap_err();
        if args.1 {
            shallow.set_public_jit_entries(false);
            assert_eq!(shallow.take_backend_observation().unwrap().jit, 3);
        }
        assert_eq!(error.kind(), RuntimeErrorKind::StackOverflow);
        let at = error.location().unwrap();
        assert_eq!(at.function().declaration.name(), Some(caller));
        assert_eq!(at.word_pc(), pc);
        assert_eq!(
            shallow.call_with_cancel(inspect, (), &cancel).unwrap(),
            saved
        );
    }
}

#[test]
fn field_stability_follows_each_declaration_and_receiver() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///managed-inline.kgr", SOURCE, &cancel);
    let body = jit::project(&product, function_ref(&product, "sum_fields"), &cancel)
        .unwrap()
        .unwrap();
    let mut accesses = [false; 4];
    for op in body.blocks.iter().flat_map(|block| &block.instructions) {
        if let JitInstruction::Field {
            layout, transfer, ..
        } = op
        {
            let kind = match (layout.refs, transfer, layout.shape.stable()) {
                (1, Transfer::ReadRoot(_), true) => 0,
                (0, Transfer::ReadScalar(_), true) => 1,
                (1, Transfer::ReadScalar(_), false) => 2,
                (1, Transfer::WriteScalar(_), false) => 3,
                other => panic!("unexpected access {other:?}"),
            };
            accesses[kind] = true;
        }
    }
    assert_eq!(accesses, [true; 4]);

    let program = link_jit(product, &cancel);
    let sum = program.bind::<(bool, i32), i32>("mixed_fields").unwrap();
    let mut actor = program.runtime(Default::default());
    let distinct = 4 * (7 + 1) + 7 + 3 * 11;
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(actor.call(sum, (false, 4)).unwrap(), distinct);
    actor.set_public_jit_entries(false);
    assert_eq!(actor.take_backend_observation().unwrap().jit, 2);
    // At zero trips both samples have identical fixed fields and distinct
    // identities. In the loop the invariant receiver keeps its sample, the
    // other changes after the first read and only an alias sees each write.
    assert_eq!(actor.call(sum, (false, 0)).unwrap(), 0);
    assert_eq!(actor.call(sum, (true, 4)).unwrap(), 4 * (7 + 7) + 6);
    assert_eq!(actor.call(sum, (false, 4)).unwrap(), distinct);
}

#[test]
fn expanded_meter_requires_private_field_uses_without_a_stateful_transfer() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///managed-inline.kgr", SOURCE, &cancel);
    let division = opcode_pc(&product, "make_meter", Opcode::NumericBinary);
    let allocation = opcode_pc(&product, "make_meter", Opcode::MakeStruct);
    let program = link_jit(product, &cancel);
    let run = program.bind::<(i32, i32), i32>("run_meter").unwrap();
    let across = program.bind::<(i32,), i32>("meter_across_call").unwrap();
    let identity = program.bind::<(i32,), i32>("meter_identity").unwrap();
    // Sample and the static Counter fit together. A material Meter
    // would require another slot while its Sample is still live.
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 48,
        ..Default::default()
    });
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    let denied = actor.call(run, (3, 2)).unwrap_err();
    actor.set_public_jit_entries(false);
    let seen = actor.take_backend_observation().unwrap();
    assert_eq!((seen.jit, seen.interpreted), (2, 0));
    let check_denied = |error: ExecutionError| {
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        let at = error.location().unwrap();
        assert_eq!(at.function().declaration.name(), Some("make_meter"));
        assert_eq!(at.word_pc(), allocation);
    };
    check_denied(denied);
    let trap = actor.call(run, (3, 0)).unwrap_err();
    assert_eq!(trap.kind(), RuntimeErrorKind::ScriptTrap);
    let at = trap.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("make_meter"));
    assert_eq!(at.word_pc(), division);
    // Even with only field uses, inspect can collect between them.
    check_denied(actor.call(across, (3,)).unwrap_err());
    // Forwarding to same_meter exposes identity even below match_meter.
    check_denied(actor.call(identity, (3,)).unwrap_err());
    let before = actor.jit_entries();
    // add_sample writes through one argument and advance reads the alias.
    assert_eq!(actor.call(run, (3, 2)).unwrap(), 9 + 12 + 15);
    assert_eq!(actor.jit_entries() - before, 1);
    let mut roomy = program.runtime(Default::default());
    assert_eq!(roomy.call(across, (3,)).unwrap(), 9 + 17 + 12);
    assert_eq!(roomy.call(identity, (3,)).unwrap(), 7);
}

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
    assert_eq!(limited.call(positions, (0,)).unwrap(), 0);
    let denied = limited.call(positions, (1,)).unwrap_err();
    assert_eq!(denied.kind(), RuntimeErrorKind::StackOverflow);
    let at = denied.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("positions"));
    assert_eq!(at.word_pc(), offer_pc);
}

#[test]
fn guarded_publication_preserves_one_key_across_collection_and_failure() {
    const SOURCE: &str = include_str!("../fixtures/embedding/jit/guarded-key.kgr");
    let cancel = CancellationToken::default();
    let product = compile("memory:///guarded-key.kgr", SOURCE, &cancel);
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
fn field_reuse_requires_the_live_value_and_the_same_receiver() {
    const SOURCE: &str = include_str!("../fixtures/embedding/async/selected-effects.kgr");
    let cancel = CancellationToken::default();
    let product = compile("memory:///selected-effects.kgr", SOURCE, &cancel);
    let id = function_ref(&product, "score");
    let check = |product: &VerifiedCompactProgram, id: FunctionRef, eligible: bool| {
        let image = jit::project_image(product, &cancel).unwrap();
        let reads = |body: &JitBody| {
            body.blocks
                .iter()
                .flat_map(|b| &b.instructions)
                .filter_map(|op| match op {
                    JitInstruction::Field {
                        transfer: Transfer::ReadScalar(dst),
                        ..
                    } => Some(*dst),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let body = image[id.index()].as_ref().unwrap();
        let [first, second] = reads(body)[..] else {
            panic!("both original field accesses must remain available")
        };
        for binding in [Binding::Current, Binding::Rebindable] {
            let graph = Graph::optimized(&image, Default::default(), binding, &cancel).unwrap();
            let active = graph.bodies()[id.index()].as_ref().unwrap();
            if eligible && binding == Binding::Current {
                assert_eq!(reads(active), [first]);
                assert!(active.blocks.iter().flat_map(|b| &b.instructions).any(
                    |op| matches!(op,JitInstruction::Copy{dst,src} if (*dst,*src)==(second,first))
                ));
                assert_eq!(graph.fallback(id.index()), Some(body));
            } else {
                assert_eq!(reads(active), [first, second]);
            }
        }
    };
    check(&product, id, true);
    check(&product, function_ref(&product, "indirect"), true);
    let mutation = SOURCE.replacen("    x + 1\n", "    enemy.hp = x;\n    x + 1\n", 1);
    let mutation = compile("memory:///selected-effects.kgr", &mutation, &cancel);
    check(&mutation, id, false);
    let program = link_jit(mutation, &cancel);
    let run = program.bind::<(bool, i32), i32>("run").unwrap();
    let mut actor = program.runtime(Default::default());
    assert_eq!(actor.call(run, (false, 2)).unwrap(), 7 + 7 + 3);
    assert_eq!(actor.call(run, (true, 2)).unwrap(), 7 + 2 + 3);
    let ops = product.instructions(id).unwrap();
    let [first, _, _, call, after, add, ..] = ops else {
        panic!("missing score sequence")
    };
    let Operands::AggregateRead {
        receiver,
        dst,
        layout,
        member,
    } = first.operands
    else {
        panic!("first read")
    };
    let Operands::CallDirect {
        result: ResultSlot::Scalar(result),
        ..
    } = call.operands
    else {
        panic!("helper")
    };
    let Operands::Abc { a, b, c } = add.operands else {
        panic!("sum")
    };
    assert_eq!(b, dst);
    assert_eq!(after.opcode, Opcode::GetStructFieldScalar);
    // The first read may legally target the result home if the sum
    // consumes x instead. Its distinct SSA definition still survives the call.
    let mut recycled = product.program().clone();
    let words = &mut recycled.functions[id.index()].words;
    let read = encode(
        first.opcode,
        Operands::AggregateRead {
            receiver,
            dst: result,
            layout,
            member,
        },
    )
    .unwrap();
    words[first.start_pc..first.next_pc].copy_from_slice(read.as_words());
    words[add.start_pc] = encode(Opcode::AddI32, Operands::Abc { a, b: 0, c })
        .unwrap()
        .as_words()[0];
    let recycled = VerifiedCompactProgram::new(recycled, &cancel).unwrap();
    check(&recycled, id, true);
    // A reused Compact home before staging also leaves the SSA value intact.
    let overwritten = SOURCE.replacen("val before = p.hp;", "val before = p.hp * x;", 1);
    let overwritten = compile("memory:///selected-effects.kgr", &overwritten, &cancel);
    let [read, multiply, ..] = overwritten.instructions(id).unwrap() else {
        panic!("missing read and multiply")
    };
    assert!(matches!(
        (read.operands, multiply.operands),
        (Operands::AggregateRead { dst, .. }, Operands::Abc { a, .. }) if a == dst
    ));
    check(&overwritten, id, true);
    let other = SOURCE.replace("val after = p.hp;", "val after = enemy.hp;");
    let other = compile("memory:///selected-effects.kgr", &other, &cancel);
    check(&other, id, false);
    // An edge entering the call may bypass the first load entirely.
    let join = SOURCE.replacen(
        "val before = p.hp;",
        "val before = if x == 2 { x } else { p.hp };",
        1,
    );
    let join = compile("memory:///selected-effects.kgr", &join, &cancel);
    check(&join, id, false);
    for (product, expected) in [
        (recycled, 2 + 7 + 3),
        (overwritten, 14 + 7 + 3),
        (other, 7 + 9 + 3),
        (join, 2 + 7 + 3),
    ] {
        let program = link_jit(product, &cancel);
        let run = program.bind::<(bool, i32), i32>("run").unwrap();
        let mut actor = program.runtime(Default::default());
        assert_eq!(actor.call(run, (false, 2)).unwrap(), expected);
        assert_ne!(actor.jit_entries(), 0);
    }
}

#[test]
fn checked_uses_survive_the_call_expansion_budget() {
    // Each pair has one poll-aware scalar leaf and one terminal store.
    let source = format!(
        "use core::cmp::PartialOrd;
         use core::option::{{Option, None, Some}};
         struct Cell {{ var n: i32 }}
         fn store(c: Cell, n: i32) {{ c.n = n; }}
         fn step(n: i32) -> i32 {{ n + 1 }}
         pub fn run(index: u64, present: bool) -> i32 {{
             val c = Cell {{ n: 0 }};
             val levels = [1, 2, 3, 4];
             val bonus: Option<i32> = if present {{ Some(7) }} else {{ None }};
             {}
             if index < 4u64 {{
                 val v = levels[index];
                 return match bonus {{ Some(n) => n + c.n + v, None => v, }};
             }}
             levels[index]
         }}",
        "store(c, step(c.n));\n".repeat(129),
    );
    let cancel = CancellationToken::default();
    let product = compile("memory:///budget.kgr", &source, &cancel);
    let id = function_ref(&product, "run");
    let expected = product
        .instructions(id)
        .unwrap()
        .iter()
        .filter_map(|op| {
            let Operands::CallDirect { target, .. } = op.operands else {
                return None;
            };
            Some((op.start_pc, CallTarget::Current(target)))
        })
        .collect::<Vec<_>>();
    let payload = opcode_pc(&product, "run", Opcode::GetEnumPayloadScalar);
    let reads = product
        .instructions(id)
        .unwrap()
        .iter()
        .filter(|op| op.opcode == Opcode::ArrayGetScalar)
        .map(|op| op.start_pc)
        .collect::<Vec<_>>();
    assert_eq!(expected.len(), 258);
    let &[guarded, unguarded] = reads.as_slice() else {
        panic!("two indexed reads")
    };
    {
        let image = jit::project_image(&product, &cancel).unwrap();
        let body = image[id.index()].as_ref().unwrap();
        let calls = body
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .filter_map(|op| match op {
                JitInstruction::Direct(call) => {
                    Some((call.pc, CallTarget::Current(call.target as u32)))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(calls, expected);
        let graph = Graph::new(&image, Default::default(), &cancel).unwrap();
        let summaries = effects::summarize(&graph, &cancel).unwrap().bodies;
        let guards = &summaries[id.index()].guards;
        assert!(guards.in_range(guarded));
        assert!(!guards.in_range(unguarded));
        assert!(guards.selected(payload));
    }
    let program = link_jit(product, &cancel);
    let run = program.bind::<(u64, bool), i32>("run").unwrap();
    let mut actor = program.runtime(Default::default());
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(actor.call(run, (3, true)).unwrap(), 140);
    actor.set_public_jit_entries(false);
    let seen = actor.take_backend_observation().unwrap();
    assert_eq!((seen.jit, seen.interpreted), (259, 0));
    let before = actor.jit_entries();
    assert_eq!(actor.call(run, (3, true)).unwrap(), 140);
    // 64 of the 258 sites fit the shared growth budget, including
    // ingress and CFG edges. The rest stay direct, even when polled.
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 195));
    assert_eq!(actor.call(run, (1, false)).unwrap(), 2);
    let err = actor.call(run, (4, false)).unwrap_err();
    assert_eq!(err.kind(), RuntimeErrorKind::IndexOutOfBounds);
    assert_eq!(err.location().unwrap().word_pc(), unguarded);
}

fn closure_factories(extra: usize) -> String {
    (1..=extra)
        .map(|i| format!("pub fn make{i}() -> fn(i32) -> i32 {{ |n| n - {i} }}\n"))
        .collect()
}

#[test]
fn forwarded_closure_keeps_its_constructor_after_dispatch_budget() {
    let cancel = CancellationToken::default();
    for (count, earlier) in [(1, false), (8, false), (9, false), (8, true)] {
        // The fallthrough block is projected first. With eight matches
        // it takes the dynamic candidates before the hot callback.
        let body = if earlier {
            "if hot { return f(x); } f(x + 1)"
        } else {
            "f(x)"
        };
        let source = format!(
            "fn apply(f: fn(i32) -> i32, x: i32, hot: bool) -> i32 {{
                 {body}
             }}
             pub fn run(x: i32, bias: i32, hot: bool) -> i32 {{
                 apply(|n| n + bias, x, hot)
             }}
             {}",
            closure_factories(count - 1)
        );
        let product = compile("memory:///forwarded.kgr", &source, &cancel);
        let program = link_jit(product, &cancel);
        let run = program.bind::<(i32, i32, bool), i32>("run").unwrap();
        let mut actor = program.runtime(Default::default());
        actor.set_public_jit_entries(true);
        actor.start_backend_observation();
        assert_eq!(actor.call(run, (5, 7, true)).unwrap(), 12);
        actor.set_public_jit_entries(false);
        let seen = actor.take_backend_observation().unwrap();
        assert_eq!((seen.jit, seen.interpreted), (3, 0));
        let before = actor.jit_entries();
        assert_eq!(actor.call(run, (5, 8, true)).unwrap(), 13);
        assert_eq!(
            actor.jit_entries() - before,
            1,
            "candidates={count} earlier={earlier}"
        );
        assert_eq!(
            actor.call(run, (5, 7, false)).unwrap(),
            if earlier { 13 } else { 12 }
        );
    }
}

#[test]
fn surviving_loop_predicts_each_closure_input_separately() {
    let cancel = CancellationToken::default();
    // The cold input overflows. The hot input still sees its own
    // two constructors, one of them returned through a factory.
    let mut source = include_str!("../fixtures/embedding/jit/forwarded-loop.kgr").to_owned();
    for i in 1..=8 {
        source.push_str(&format!(
            "pub fn extra{i}() -> i32 {{ walk(12, |x| x + {i}, other()) }}\n"
        ));
    }
    let product = compile("memory:///forwarded-loop.kgr", &source, &cancel);
    let program = link_jit(product, &cancel);
    let run = program.bind::<(i32, i32), i32>("run").unwrap();
    let extra = program.bind::<(), i32>("extra1").unwrap();
    let mut actor = program.runtime(Default::default());
    assert_eq!(actor.call(run, (-1, 3)).unwrap(), -2);
    let before = actor.jit_entries();
    assert_eq!(actor.call(extra, ()).unwrap(), 132);
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 15));
    // Expanding the factory callback no longer grows Scratch for the
    // distinct, allocating callback. Warm that frame independently.
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(actor.call(run, (12, 2)).unwrap(), 90);
    actor.set_public_jit_entries(false);
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.jit, counts.interpreted), (14, 0));
    let before = actor.jit_entries();
    assert_eq!(actor.call(run, (12, 3)).unwrap(), 102);
    // Both cold allocations prevent complete expansion. The physical
    // calls to walk and all twelve callbacks must still be present.
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 14));
}

#[test]
fn dynamic_join_uses_incoming_closures_without_excluding_other_callers() {
    let cancel = CancellationToken::default();
    for count in [8, 9] {
        // Only a has an SSA path to the join. The known arm must not
        // displace the incoming prediction on the array-loaded arm.
        let source = format!(
            "use core::cmp::PartialOrd;
            fn walk(a: fn(i32) -> i32, b: fn(i32) -> i32) -> i32 {{
                val saved = [b];
                var i = 0; var s = 0;
                while i < 12 {{
                    val f = if (i & 1) == 0 {{ a }} else {{ saved[0] }};
                    s = f(s);
                    i += 1;
                }}
                s
            }}
            pub fn run(x: i32) -> i32 {{ walk(|n| n + x, |n| n + 2) }}
            pub fn other() -> i32 {{ val saved = [make1(), make2()]; walk(saved[0], saved[1]) }}
            {}",
            closure_factories(count - 2)
        );
        let product = compile("memory:///dynamic-join.kgr", &source, &cancel);
        let program = link_jit(product, &cancel);
        let run = program.bind::<(i32,), i32>("run").unwrap();
        let other = program.bind::<(), i32>("other").unwrap();
        let mut actor = program.runtime(Default::default());
        assert_eq!(actor.call(run, (1,)).unwrap(), 18);
        // A caller passing closures obtained through a factory still works
        // when their tags are not represented in the guarded group.
        assert_eq!(actor.call(other, ()).unwrap(), -18);
        let before = actor.jit_entries();
        assert_eq!(actor.call(run, (5,)).unwrap(), 42);
        assert_eq!(
            actor.jit_entries() - before,
            counted_entries(1, 14),
            "candidates={count}"
        );
    }
}

#[test]
fn forwarded_closure_across_the_expansion_budget() {
    let cancel = CancellationToken::default();
    // The callback competes with many small scalar calls. No dynamic
    // target group can save the callback if the exact argument is lost.
    for (count, hot_then) in [
        (128, true),
        (129, false),
        (256, true),
        (256, false),
        (257, true),
        (257, false),
    ] {
        let cold = format!(
            "var value = x; {} value",
            "value = step(value);\n".repeat(count - 1)
        );
        let hot = "val callback: fn(i32) -> i32 = |n| n + bias; apply(callback, x)";
        let (yes, no) = if hot_then {
            (hot, cold.as_str())
        } else {
            (cold.as_str(), hot)
        };
        let source = format!(
            "fn apply(f: fn(i32) -> i32, x: i32) -> i32 {{ f(x) }}
             fn step(x: i32) -> i32 {{ (x + 1) % 97 }}
             pub fn run(x: i32, bias: i32, flag: bool) -> i32 {{
                 if flag {{ {yes} }} else {{ {no} }}
             }}
             {}",
            closure_factories(8)
        );
        let product = compile("memory:///forwarded-budget.kgr", &source, &cancel);
        let apply = function_ref(&product, "apply");
        let image = jit::project_image(&product, &cancel).unwrap();
        let calls = image[function_ref(&product, "run").index()]
            .as_ref()
            .unwrap()
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .filter_map(|op| match op {
                JitInstruction::Direct(call) => Some(CallTarget::Current(call.target as u32)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(calls.len(), count);
        assert_eq!(
            calls[if hot_then { count - 1 } else { 0 }],
            CallTarget::Current(apply.index() as u32)
        );
        let program = link_jit(product, &cancel);
        let run = program.bind::<(i32, i32, bool), i32>("run").unwrap();
        let mut actor = program.runtime(Default::default());
        let before = actor.jit_entries();
        assert_eq!(actor.call(run, (5, 8, hot_then)).unwrap(), 13);
        assert_eq!(
            actor.jit_entries() - before,
            1,
            "calls={count} hot_then={hot_then}"
        );
        let before = actor.jit_entries();
        assert_eq!(
            actor.call(run, (5, 7, !hot_then)).unwrap(),
            (5 + count as i32 - 1) % 97
        );
        // Step includes the parameter, two checked operations and exit.
        // The forwarded closure consumes part of the same caller budget.
        assert_eq!(
            actor.jit_entries() - before,
            counted_entries(1, count as u64 - 62),
            "count={count}"
        );
    }
}

#[test]
fn repeated_region_precedes_equal_cost_callbacks_on_either_exit() {
    // All three call the same target with the
    // same copied closure. Only the middle site is on a cycle.
    const SOURCE: &str = include_str!("../fixtures/embedding/jit/competing-regions.kgr");
    let cancel = CancellationToken::default();
    let program = link_jit(compile("memory:///competing.kgr", SOURCE, &cancel), &cancel);
    let run = program.bind::<(i32, i32), i32>("run").unwrap();
    let mut actor = program.runtime(Default::default());
    for (n, expected) in [(-1, 123), (11, 1408), (0, 124)] {
        let calls = if n > 0 { 111 } else { 11 };
        actor.set_public_jit_entries(true);
        actor.start_backend_observation();
        assert_eq!(actor.call(run, (n, 3)).unwrap(), expected);
        actor.set_public_jit_entries(false);
        let seen = actor.take_backend_observation().unwrap();
        assert_eq!((seen.jit, seen.interpreted), (calls, 0));
        let before = actor.jit_entries();
        assert_eq!(actor.call(run, (n, 3)).unwrap(), expected);
        let entries = if n > 0 { 1 } else { 3 };
        assert_eq!(
            actor.jit_entries() - before,
            counted_entries(1, entries),
            "n={n}"
        );
        let error = actor.call(run, (n, i32::MAX)).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
        let span = error.location().unwrap().source().unwrap().span();
        assert_eq!(
            &SOURCE[span.start as usize..span.end as usize],
            "value + bonus"
        );
    }
}

#[test]
fn escaping_factories_do_not_displace_an_independent_loop() {
    let cancel = CancellationToken::default();
    for count in [1, 129] {
        let source = format!(
            "use core::cmp::PartialOrd;
             struct Row {{ val a: i32, val b: i32 }}
             struct View {{ var row: Row }}
             static val VIEW: View = View {{ row: Row {{ a: 0, b: 0 }} }};
             fn step(x: i32) -> i32 {{ x + 1 }}
             fn make(x: i32) -> Row {{ Row {{ a: step(step(x)), b: step(x) }} }}
             pub fn run(n: i32) -> i32 {{
                 if n < 0 {{
                     val v = VIEW;
                     {}
                     return v.row.b;
                 }}
                 var i = 0;
                 var total = 0;
                 while i < n {{
                     total += step(i);
                     i += 1;
                 }}
                 total
             }}",
            "v.row = make(v.row.a);\n".repeat(count),
        );
        let product = compile("memory:///factories.kgr", &source, &cancel);
        let image = jit::project_image(&product, &cancel).unwrap();
        let graph =
            Graph::optimized(&image, Default::default(), Binding::Current, &cancel).unwrap();
        let run = graph.bodies()[function_ref(&product, "run").index()]
            .as_ref()
            .unwrap();
        let scopes = &run.ssa.working.scopes;
        assert_eq!(scopes.len(), 1, "factory count {count}");
        assert_eq!(scopes[0].target, function_ref(&product, "step").index());
        let program = link_jit(product, &cancel);
        let mut actor = program.runtime(Default::default());
        let run = program.bind::<(i32,), i32>("run").unwrap();
        assert_eq!(actor.call(run, (9,)).unwrap(), 45);
        let before = actor.jit_entries();
        assert_eq!(actor.call(run, (9,)).unwrap(), 45);
        assert_eq!(actor.jit_entries() - before, 1);
        assert_eq!(actor.call(run, (-1,)).unwrap(), 2 * count as i32 - 1);
    }
}
