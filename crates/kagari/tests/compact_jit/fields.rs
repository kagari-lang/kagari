use super::{compile, link_jit, opcode_pc};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;
use kagari_exec::{abi::native_call::EXECUTION_CANCELLATION, ids::FunctionRef};
use kagari_runtime::{compact::RuntimeLimits, error::RuntimeErrorKind};

const SOURCE: &str = include_str!("../fixtures/embedding/jit/managed-inline.kgr");

#[test]
fn admitted_private_store_precedes_a_later_trap_and_rejects_a_shallow_call() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///managed-inline.kgr", SOURCE, &cancel);
    let write_pc = opcode_pc(&product, "write_read", Opcode::CallDirect);
    let divide_pc = opcode_pc(&product, "write_read", Opcode::NumericBinary);
    let program = link_jit(product, &cancel);
    let inspect = program.bind::<(), i32>("inspect").unwrap();
    let write_read = program.bind::<(i32, i32), i32>("write_read").unwrap();
    let nested = program.bind::<(i32,), i32>("nested").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        frames: 2,
        ..RuntimeLimits::default()
    });
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), 17);
    let denied = actor.call_with_cancel(nested, (66,), &cancel).unwrap_err();
    assert_eq!(denied.kind(), RuntimeErrorKind::StackOverflow);
    let at = denied.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("write_read"));
    assert_eq!(at.word_pc(), write_pc);
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), 17);
    actor.start_backend_observation();
    assert_eq!(
        actor
            .call_with_cancel(write_read, (42, 2), &cancel)
            .unwrap(),
        21
    );
    assert_eq!(actor.take_backend_observation().unwrap().jit, 3);
    let before = actor.jit_entries();
    let trap = actor
        .call_with_cancel(write_read, (-21, 0), &cancel)
        .unwrap_err();
    assert_eq!(trap.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(trap.location().unwrap().word_pc(), divide_pc);
    assert_eq!(
        actor.jit_entries() - before,
        if EXECUTION_CANCELLATION { 3 } else { 1 }
    );
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), -21);

    let apply = program.bind::<(i32, i32), i32>("apply").unwrap();
    actor.start_backend_observation();
    assert_eq!(actor.call_with_cancel(apply, (10, 4), &cancel).unwrap(), 25);
    assert_eq!(actor.take_backend_observation().unwrap().jit, 3);
    let before = actor.jit_entries();
    assert_eq!(actor.call_with_cancel(apply, (-11, 5), &cancel).unwrap(), 3);
    // The inherited method has the same ordinal in a different view.
    assert_eq!(
        actor.jit_entries() - before,
        if EXECUTION_CANCELLATION { 3 } else { 2 }
    );
}

#[test]
fn only_an_admitted_single_use_getter_can_skip_physical_storage() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///managed-inline.kgr", SOURCE, &cancel);
    let pc = opcode_pc(&product, "fresh", Opcode::MakeStruct);
    let call = opcode_pc(&product, "fresh", Opcode::CallDirect);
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
    actor.start_backend_observation();
    let error = actor.call_with_cancel(fresh, (71,), &cancel).unwrap_err();
    assert_eq!(actor.take_backend_observation().unwrap().jit, 1);
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(error.location().unwrap().word_pc(), pc);
    let result = actor.call_with_cancel(fresh, (-82,), &cancel);
    if EXECUTION_CANCELLATION {
        assert_eq!(
            result.unwrap_err().kind(),
            RuntimeErrorKind::ResourceLimitExceeded
        );
    } else {
        assert_eq!(result.unwrap(), -82);
    }
    assert_eq!(
        actor
            .call_with_cancel(twice, (42,), &cancel)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::ResourceLimitExceeded
    );
    let mut roomy = program.runtime(RuntimeLimits::default());
    assert_eq!(roomy.call_with_cancel(fresh, (71,), &cancel).unwrap(), 71);
    assert_eq!(roomy.call_with_cancel(twice, (-12,), &cancel).unwrap(), -24);
    let earlier = program.bind::<(i32,), i32>("earlier").unwrap();
    assert_eq!(roomy.call_with_cancel(earlier, (91,), &cancel).unwrap(), 13);
    let mut shallow = program.runtime(RuntimeLimits {
        frames: 1,
        ..RuntimeLimits::default()
    });
    let failure = shallow.call_with_cancel(fresh, (37,), &cancel).unwrap_err();
    assert_eq!(failure.kind(), RuntimeErrorKind::StackOverflow);
    assert_eq!(failure.location().unwrap().word_pc(), call);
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

#[test]
fn terminal_writes_observe_field_aliases_and_replay_only_the_uncommitted_call() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///managed-inline.kgr", SOURCE, &cancel);
    let store = |name| {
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
            .find(|op| op.opcode == Opcode::ArraySetScalar)
            .unwrap()
            .start_pc
    };
    let store_pc = store("exchange");
    let late_pc = store("update_then_store");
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
    // after staging the writes. Both successors are safe to commit.
    for (alias, saved, after) in [(true, 53, 41), (false, 9, 50)] {
        let before = actor.jit_entries();
        assert_eq!(
            actor
                .call_with_cancel(replace, (alias, 0), &cancel)
                .unwrap(),
            saved
        );
        assert_eq!(
            actor.jit_entries() - before,
            if EXECUTION_CANCELLATION { 2 } else { 1 }
        );
        assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), after);
    }

    // A miss must leave both increments to the ordinary call.
    // The conditional reset is beyond the failing store.
    let error = actor
        .call_with_cancel(replace, (true, 1 << 32), &cancel)
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
    let at = error.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("exchange"));
    assert_eq!(at.word_pc(), store_pc);
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), 53);

    // The other path returns immediately, but one successor can miss.
    // An early commit followed by a replay would increment twice.
    let conditional = program.bind::<(u64,), ()>("conditional_store").unwrap();
    actor.call_with_cancel(conditional, (0,), &cancel).unwrap();
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), 54);
    let error = actor
        .call_with_cancel(conditional, (1,), &cancel)
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
    let at = error.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("update_then_store"));
    assert_eq!(at.word_pc(), late_pc);
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), 55);
}
