use super::{
    compile, counted_entries, function_ref, instructions, link_jit, opcode_pc, release_lowering,
    scratch_for,
};
use kagari::engine::{
    core_engine,
    source::{SourceSession, prepare},
    with_jit,
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact,
    evidence::project_evidence,
    verify::{VerifiedCompactProgram, inline::InlineTarget},
    word::{Opcode, Operands, encode},
};
use kagari_exec::{abi::native_call::EXECUTION_CANCELLATION, ids::FunctionRef};
use kagari_runtime::{
    compact::{DriveStatus, RuntimeLimits},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;

const MIXED: &str = include_str!("../fixtures/embedding/jit/mixed-calls.kgr");
const RELOAD_V1: &str = include_str!("../fixtures/embedding/jit/call-reload-v1.kgr");
const RELOAD_V2: &str = include_str!("../fixtures/embedding/jit/call-reload-v2.kgr");
const TAIL: &str = include_str!("../../../kagari-compiler/tests/fixtures/compact-tail.kgr");

#[test]
fn scalar_calls_cross_the_interpreter_and_preserve_leaf_traps() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///jit-mixed-calls.kgr", MIXED, &cancel);
    opcode_pc(&product, "middle", Opcode::FormatBuiltin);
    let divide_pc = opcode_pc(&product, "leaf", Opcode::NumericBinary);
    let leaf = product
        .function(function_ref(&product, "leaf"))
        .unwrap()
        .identity
        .clone();
    let program = with_jit(core_engine(&cancel).unwrap())
        .unwrap()
        .link(product, &cancel)
        .unwrap();
    let middle = program.bind::<(i64, i64, u64, i64), i64>("middle").unwrap();
    let caller = program
        .bind::<(i64, i64, i64, bool), i64>("caller")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let (first, second) = (6_000_000_001, -9_000_000_008);

    // Builtin formatting keeps middle in the interpreter; only leaf runs natively.
    assert_eq!(
        actor
            .call_with_cancel(middle, (first, second, 1, 3), &cancel)
            .unwrap(),
        2_999_999_999
    );
    assert_eq!(actor.jit_entries(), 1);

    for (through_middle, expected) in [(false, 17_000_000_009), (true, 12_000_000_007)] {
        let before = actor.jit_entries();
        let error = actor
            .call_with_cancel(caller, (first, second, 0, through_middle), &cancel)
            .unwrap_err();
        // A complete expansion reports the leaf trap in the same
        // activation. A poll-aware summary still recovers the call.
        let fault_entries = if through_middle || EXECUTION_CANCELLATION {
            2
        } else {
            1
        };
        assert_eq!(
            actor.jit_entries() - before,
            fault_entries,
            "through_middle={through_middle}"
        );
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(error.to_string(), "integer division by zero");
        let location = error.location().expect("leaf trap must carry its word PC");
        assert_eq!(location.function(), &leaf);
        assert_eq!(location.word_pc(), divide_pc);

        // Retry on the same actor through the same mix of callers.
        assert_eq!(
            actor
                .call_with_cancel(caller, (first, second, 3, through_middle), &cancel)
                .unwrap(),
            expected
        );
        assert_eq!(
            actor.jit_entries() - before,
            fault_entries + if through_middle { 2 } else { 1 },
            "through_middle={through_middle}"
        );
    }
}

#[test]
fn native_caller_snapshots_outgoing_arguments_and_selects_reloaded_callee() {
    const URI: &str = "memory:///jit-call-reload.kgr";
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(URI, RELOAD_V1))
        .unwrap();
    let lowering = release_lowering(&cancel);
    let product = prepare(&checked, &lowering).unwrap();
    let overflow_pc = opcode_pc(&product, "combine", Opcode::AddI32);
    let call_pc = opcode_pc(&product, "through", Opcode::CallDirect);
    let wrapper_only = scratch_for(&product, &["through"]);
    let both = scratch_for(&product, &["through", "combine"]);
    let loop_body = instructions(&product, "make_loop")
        .iter()
        .find_map(|op| match op.operands {
            Operands::MakeClosure { target, .. } => Some(FunctionRef::new(target as usize)),
            _ => None,
        })
        .unwrap();
    let retained = product.function(loop_body).unwrap().identity.clone();
    let sum_pc = product
        .instructions(loop_body)
        .unwrap()
        .iter()
        .skip_while(|op| op.opcode != Opcode::CallDirect)
        .find(|op| op.opcode == Opcode::AddI32)
        .unwrap()
        .start_pc;
    let identity = |name| {
        product
            .function(function_ref(&product, name))
            .unwrap()
            .identity
            .clone()
    };
    let (combine, through) = (identity("combine"), identity("through"));
    let draft = product.program().clone();
    let program = with_jit(core_engine(&cancel).unwrap())
        .unwrap()
        .require_jit_entry()
        .link(product, &cancel)
        .unwrap()
        .into_shared();
    let caller = program.bind::<(i32, i32), i32>("caller").unwrap();
    let mut actor = program.runtime(Default::default());

    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(
        actor.run_entry(&cancel).unwrap().scalar::<i32>(),
        Some(7298)
    );
    actor.set_public_jit_entries(false);
    assert_eq!(actor.take_backend_observation().unwrap().jit, 3);
    assert_eq!(
        actor.jit_entries(),
        3,
        "main, caller, and callee must enter JIT"
    );

    // Every position matters: the outgoing values are (7, 2, 8, 9), not (9, 2, 9, 9).
    assert_eq!(
        actor.call_with_cancel(caller, (7, 2), &cancel).unwrap(),
        7298
    );
    assert_eq!(actor.jit_entries(), 4);

    // The public call requires a real child. Without space, admission
    // fails at the call before the overflowing operation can execute.
    let wrapper = program.bind::<(i32, i32), i32>("through").unwrap();
    let mut shallow = program.runtime(wrapper_only);
    let args = (i32::MAX, 1);
    shallow.set_public_jit_entries(true);
    shallow.start_backend_observation();
    let denied = shallow
        .call_with_cancel(wrapper, args, &cancel)
        .unwrap_err();
    assert_eq!(denied.kind(), RuntimeErrorKind::StackOverflow);
    let at = denied.location().unwrap();
    assert_eq!(at.function(), &through);
    assert_eq!(at.word_pc(), call_pc);
    shallow.set_public_jit_entries(false);
    assert_eq!(shallow.take_backend_observation().unwrap().jit, 1);
    assert_eq!(shallow.jit_entries(), 1);

    // A terminal arithmetic fault needs no storage for an expanded
    // callee. A poll-aware miss still needs a real child.
    let fault = shallow
        .call_with_cancel(wrapper, args, &cancel)
        .unwrap_err();
    let at = fault.location().unwrap();
    if EXECUTION_CANCELLATION {
        assert_eq!(fault.kind(), RuntimeErrorKind::StackOverflow);
        assert_eq!((at.function(), at.word_pc()), (&through, call_pc));
    } else {
        assert_eq!(fault.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(fault.to_string(), "integer overflow");
        assert_eq!((at.function(), at.word_pc()), (&combine, overflow_pc));
    }
    assert_eq!(shallow.jit_entries(), 2);
    assert_eq!(
        shallow.call_with_cancel(wrapper, (7, 2), &cancel).unwrap(),
        9
    );
    assert_eq!(shallow.jit_entries(), 3);

    let mut scalar = program.runtime(both);
    scalar.set_public_jit_entries(true);
    scalar.start_backend_observation();
    let trap = scalar.call_with_cancel(wrapper, args, &cancel).unwrap_err();
    assert_eq!(trap.kind(), RuntimeErrorKind::ScriptTrap);
    let at = trap.location().unwrap();
    assert_eq!(at.function(), &combine);
    assert_eq!(at.word_pc(), overflow_pc);
    let original_epoch = at.epoch();
    scalar.set_public_jit_entries(false);
    assert_eq!(scalar.take_backend_observation().unwrap().jit, 2);
    assert_eq!(scalar.jit_entries(), 2);
    assert_eq!(
        scalar.call_with_cancel(wrapper, (7, 2), &cancel).unwrap(),
        9
    );
    assert_eq!(scalar.jit_entries(), 3);

    // A scalar closure can substitute both through and combine while its
    // image is current. Warm the static and the complete chain first.
    let saved = program.bind::<(i32, i32), i32>("saved").unwrap();
    let mut pinned = program.runtime(Default::default());
    pinned.set_public_jit_entries(true);
    pinned.start_backend_observation();
    assert_eq!(pinned.call_with_cancel(saved, (7, 2), &cancel).unwrap(), 9);
    pinned.set_public_jit_entries(false);
    let counts = pinned.take_backend_observation().unwrap();
    // saved, static initializer, create, closure, through and combine.
    assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 6, 0));
    let before = pinned.jit_entries();
    assert_eq!(pinned.call_with_cancel(saved, (7, 2), &cancel).unwrap(), 9);
    // The region now composes the scalar action inside the current closure.
    // Cancellation preserves the ordinary closure and through entries.
    assert_eq!(
        pinned.jit_entries() - before,
        if EXECUTION_CANCELLATION { 3 } else { 1 }
    );

    // Warm a pinned two-trip loop with a bounded scalar result.
    let saved_loop = program.bind::<(), i32>("saved_loop").unwrap();
    let mut reader = program.runtime(Default::default());
    assert_eq!(reader.call_with_cancel(saved_loop, (), &cancel).unwrap(), 3);
    assert_eq!(reader.call_with_cancel(saved_loop, (), &cancel).unwrap(), 3);

    let stale = program.prepare_update(draft, &cancel).unwrap();
    let publish = |text| {
        let replacement = session
            .check_file_replacement(&checked, URI.into(), text, &cancel)
            .unwrap();
        let update = session
            .prepare_update(&program, &replacement, &lowering)
            .unwrap();
        program.publish(update).unwrap();
    };
    // Only v2's entry calls through. Keep it queued across two more updates.
    let second = RELOAD_V2.replace("caller(7, 2)", "through(7, 2)");
    publish(second.clone());
    let mut delayed = program.runtime(Default::default());
    let queued = delayed.start_entry(&cancel).unwrap();
    assert!(queued.outcome().is_none());
    assert_eq!(delayed.jit_entries(), 0);
    assert_eq!(
        actor.call_with_cancel(caller, (7, 2), &cancel).unwrap(),
        7280
    );
    assert_eq!(actor.jit_entries(), 5);
    // The same actor and wrapper must now subtract.
    assert_eq!(
        scalar.call_with_cancel(wrapper, (7, 2), &cancel).unwrap(),
        5
    );
    assert_eq!(scalar.jit_entries(), 4);

    // Both closures call the active subtraction helper. Only the new
    // body reverses its operands. Retaining the old helper would give 9.
    let mut fresh = program.runtime(Default::default());
    assert_eq!(fresh.call_with_cancel(saved, (7, 2), &cancel).unwrap(), -5);
    // Only the new subtraction with the old operand order overflows.
    // Observation keeps all four public frames as the diagnostic oracle.
    let overflow = (i32::MAX, -1);
    pinned.set_public_jit_entries(true);
    pinned.start_backend_observation();
    let observed = pinned
        .call_with_cancel(saved, overflow, &cancel)
        .unwrap_err();
    pinned.set_public_jit_entries(false);
    assert_eq!(pinned.take_backend_observation().unwrap().jit, 4);
    let expected = observed.location().unwrap();
    assert_eq!(expected.function(), &combine);
    assert_eq!(expected.epoch(), original_epoch + 1);
    let before = pinned.jit_entries();
    let trap = pinned
        .call_with_cancel(saved, overflow, &cancel)
        .unwrap_err();
    assert_eq!(trap.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(trap.to_string(), "integer overflow");
    let at = trap.location().unwrap();
    assert_eq!(at.function(), &combine);
    assert_eq!(at.image_id(), expected.image_id());
    assert_eq!(at.word_pc(), expected.word_pc());
    let source = at.source().unwrap();
    assert_eq!(source.uri(), URI);
    let span = source.span();
    assert_eq!(
        &second[span.start as usize..span.end as usize],
        "left - right"
    );
    // The current through body expands combine. A polled arithmetic
    // summary must recover the original call to report a fault.
    let entries = if EXECUTION_CANCELLATION {
        4
    } else {
        counted_entries(2, 3)
    };
    assert_eq!(pinned.jit_entries() - before, entries);
    let before = pinned.jit_entries();
    assert_eq!(pinned.call_with_cancel(saved, (7, 2), &cancel).unwrap(), 5);
    assert_eq!(pinned.jit_entries() - before, counted_entries(2, 3));

    // The retained loop adds one billion then two billion. Replaying
    // the first increment would exit after one call. Reusing its argument
    // would leave the second sum in range.
    assert_eq!(
        fresh.call_with_cancel(saved_loop, (), &cancel).unwrap(),
        1_000_000_000
    );
    let before = reader.jit_entries();
    let trap = reader
        .call_with_cancel(saved_loop, (), &cancel)
        .unwrap_err();
    assert_eq!(trap.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(trap.to_string(), "integer overflow");
    let at = trap.location().unwrap();
    assert_eq!(at.function(), &retained);
    assert_eq!(at.word_pc(), sum_pc);
    // Only the wrapper and retained closure need public entries.
    assert_eq!(reader.jit_entries() - before, counted_entries(2, 4));

    assert_eq!(
        program.publish(stale).unwrap_err().kind(),
        RuntimeErrorKind::StaleHandle
    );
    assert_eq!(
        actor.call_with_cancel(caller, (7, 2), &cancel).unwrap(),
        7280
    );
    assert_eq!(actor.jit_entries(), 6);

    // Keep the same v1 closure. The next through must enter Runtime,
    // commit a static write once before trapping, and keep it on retry.
    publish(RELOAD_V2.replace(
        "combine(left, right)",
        "CALLS += 1;\n    left - right + CALLS",
    ));
    let trap = pinned
        .call_with_cancel(saved, overflow, &cancel)
        .unwrap_err();
    assert_eq!(trap.kind(), RuntimeErrorKind::ScriptTrap);
    let at = trap.location().unwrap();
    assert_eq!(at.function(), &through);
    assert_eq!(at.epoch(), original_epoch + 2);
    let before = pinned.jit_entries();
    assert_eq!(pinned.call_with_cancel(saved, (7, 2), &cancel).unwrap(), 7);
    assert_eq!(pinned.jit_entries() - before, 3);

    // The same site can select a new pure body again. A stale subtraction
    // gives 5 and a fresh closure would divide in the opposite order.
    publish(RELOAD_V2.replace("left - right", "left / right"));
    let before = pinned.jit_entries();
    assert_eq!(pinned.call_with_cancel(saved, (7, 2), &cancel).unwrap(), 3);
    assert_eq!(pinned.jit_entries() - before, counted_entries(2, 3));

    // The queued v2 entry calls v4 division. Keeping v2 subtraction gives 5,
    // while admitting a new entry runs caller and gives 7280.
    assert!(queued.outcome().is_none());
    assert_eq!(delayed.drive_ready().unwrap(), DriveStatus::Idle);
    let outcome = queued.outcome().unwrap();
    assert_eq!(outcome.result().unwrap().scalar::<i32>(), Some(3));
    assert_eq!(delayed.jit_entries(), counted_entries(1, 2));
    assert_eq!(
        delayed.run_entry(&cancel).unwrap().scalar::<i32>(),
        Some(7280)
    );
}

#[test]
fn discarded_checked_step_precedes_remainder_and_preserves_the_leaf_pc() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///jit-mixed-calls.kgr", MIXED, &cancel);
    let index = function_ref(&product, "checked");
    let leaf = product.function(index).unwrap().identity.clone();
    // Six checked operations fit. The ninth exceeds the flattened budget
    // even though both wrappers and their call chains are short.
    let twice = product
        .inline_target(function_ref(&product, "twice"))
        .unwrap();
    assert!(matches!(twice, InlineTarget::Scalar { depth: 2, .. }));
    assert!(
        product
            .inline_target(function_ref(&product, "thrice"))
            .is_none()
    );
    let multiply = opcode_pc(&product, "checked", Opcode::MulI32Imm);
    let remainder = opcode_pc(&product, "checked", Opcode::NumericBinary);
    let outer_storage = scratch_for(&product, &["outer", "checked"]);
    let engine = core_engine(&cancel).unwrap();
    let reference = VerifiedCompactProgram::new(product.program().clone(), &cancel).unwrap();
    let interpreted = engine.link(reference, &cancel).unwrap();
    let program = with_jit(engine).unwrap().link(product, &cancel).unwrap();
    let outer = program.bind::<(i32, i32), i32>("outer").unwrap();
    let mut actor = program.runtime(outer_storage);
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(actor.call_with_cancel(outer, (5, 7), &cancel).unwrap(), 5);
    actor.set_public_jit_entries(false);
    assert_eq!(actor.take_backend_observation().unwrap().jit, 2);

    let mut vm = interpreted.runtime(Default::default());
    let baseline = interpreted.bind::<(i32, i32), i32>("outer").unwrap();
    assert_eq!(vm.call_with_cancel(baseline, (5, 7), &cancel).unwrap(), 5);
    for (args, reason, pc) in [
        // Only the discarded product fails. No later miss can mask its deletion.
        ((715_827_883, 7), "integer overflow", multiply),
        ((i32::MAX, 0), "integer overflow", multiply),
        ((1, 0), "integer remainder by zero", remainder),
    ] {
        let before = actor.jit_entries();
        for error in [
            actor.call_with_cancel(outer, args, &cancel).unwrap_err(),
            vm.call_with_cancel(baseline, args, &cancel).unwrap_err(),
        ] {
            assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
            assert_eq!(error.to_string(), reason);
            let at = error.location().unwrap();
            assert_eq!(at.function(), &leaf);
            assert_eq!(at.word_pc(), pc);
        }
        let fault_entries = if EXECUTION_CANCELLATION { 2 } else { 1 };
        assert_eq!(actor.jit_entries() - before, fault_entries);
        assert_eq!(
            actor.call_with_cancel(outer, (-12, 3), &cancel).unwrap(),
            -2
        );
        assert_eq!(actor.jit_entries() - before, fault_entries + 1);
    }

    let thrice = program.bind::<(i32, i32), i32>("thrice").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(actor.call_with_cancel(thrice, (5, 11), &cancel).unwrap(), 4);
    actor.set_public_jit_entries(false);
    assert_eq!(actor.take_backend_observation().unwrap().jit, 5);
    // With cancellation, twice must keep its nested call sites. Each of
    // the three checked leaves still has a single precise poll.
    let before = actor.jit_entries();
    assert_eq!(actor.call_with_cancel(thrice, (5, 11), &cancel).unwrap(), 4);
    assert_eq!(
        actor.jit_entries() - before,
        if EXECUTION_CANCELLATION { 2 } else { 1 }
    );
}

#[test]
fn certified_self_tail_call_reuses_one_native_frame() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///jit-self-tail.kgr", TAIL, &cancel);
    let rotate = function_ref(&product, "rotate");
    let subtract = opcode_pc(&product, "rotate", Opcode::SubI32);
    let limits = scratch_for(&product, &["rotate"]);
    assert_eq!(product.self_tail_calls(rotate).unwrap().len(), 1);
    let program = with_jit(core_engine(&cancel).unwrap())
        .unwrap()
        .link(product, &cancel)
        .unwrap();
    let rotate = program.bind::<(i32, i32, i32), i32>("rotate").unwrap();
    let mut actor = program.runtime(limits);

    assert_eq!(
        actor
            .call_with_cancel(rotate, (101, 30, 7), &cancel)
            .unwrap(),
        -23
    );
    assert_eq!(actor.jit_entries(), 1);

    // The same subtraction traps with and without an elided caller.
    // Reusing the actor must not carry the restart proof into the next entry.
    for (count, elided) in [(4, true), (0, false)] {
        let error = actor
            .call_with_cancel(rotate, (count, i32::MAX, -1), &cancel)
            .unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(error.to_string(), "integer overflow");
        let location = error.location().unwrap();
        assert_eq!(location.word_pc(), subtract);
        assert_eq!(location.tail_calls_elided(), elided);
    }
    assert_eq!(actor.jit_entries(), 3);
}

#[test]
fn stripped_recursive_cutoffs_ignore_encoding_but_preserve_entry_effects() {
    let cancel = CancellationToken::default();
    let template = compile("memory:///jit-cutoffs.kgr", MIXED, &cancel);
    let id = function_ref(&template, "amplify");
    let first = instructions(&template, "amplify")[0];
    let Operands::CompareBranchImm {
        lhs: 0,
        invert,
        offset,
        ..
    } = first.operands
    else {
        panic!("expected a signed comparison against the parameter")
    };
    // Keep the verified recurrence and replace only its predicate. Construct
    // the register forms after MIR so source normalization cannot hide them.
    let variant = |cut: i32, left: bool, trap: bool| {
        let mut draft = template.program().clone();
        let body = &mut draft.functions[id.index()];
        let mut prefix = Vec::new();
        if trap {
            let rem = encode(
                Opcode::RemI32Imm,
                Operands::AluImm {
                    dst: 1,
                    lhs: 0,
                    imm: 0,
                },
            )
            .unwrap();
            prefix.extend_from_slice(rem.as_words());
        }
        let branch = if left || i8::try_from(cut).is_err() {
            let load = encode(
                Opcode::LoadImmI,
                Operands::Imm {
                    dst: 1,
                    imm: if left { cut - 1 } else { cut },
                },
            )
            .unwrap();
            prefix.extend_from_slice(load.as_words());
            let (lhs, rhs) = if left { (1, 0) } else { (0, 1) };
            encode(
                Opcode::JumpIfLtI32,
                Operands::CompareBranch {
                    lhs,
                    rhs,
                    invert: invert ^ left,
                    offset,
                },
            )
        } else {
            encode(
                Opcode::JumpIfLtI32Imm,
                Operands::CompareBranchImm {
                    lhs: 0,
                    imm: cut,
                    invert,
                    offset,
                },
            )
        }
        .unwrap();
        assert_eq!(branch.as_words().len(), first.next_pc);
        for origin in &mut body.debug.origins {
            origin.pc += prefix.len() as u32;
        }
        if trap {
            let mut origin = body.debug.origins[0].clone();
            origin.pc = 0;
            body.debug.origins.insert(0, origin);
        }
        for local in &mut body.debug.locals {
            local.pcs.start += prefix.len() as u32;
            local.pcs.end += prefix.len() as u32;
        }
        prefix.extend_from_slice(branch.as_words());
        body.words.splice(..first.next_pc, prefix);
        project_evidence(&mut draft, &cancel).unwrap();
        let product = VerifiedCompactProgram::new(draft, &cancel).unwrap();
        let bytes = CompactArtifact::from_verified(product, &cancel)
            .unwrap()
            .to_bytes(&cancel)
            .unwrap();
        CompactArtifact::from_bytes(&bytes, &cancel)
            .unwrap()
            .into_parts()
            .0
    };
    for (cut, left) in [
        (2, false),
        (2, true),
        (127, false),
        (128, false),
        (-2, true),
    ] {
        let product = variant(cut, left, false);
        let limits = if EXECUTION_CANCELLATION {
            RuntimeLimits::default()
        } else {
            scratch_for(&product, &["amplify"])
        };
        let program = link_jit(product, &cancel);
        let tree = program.bind::<(i32,), i32>("amplify").unwrap();
        let mut actor = program.runtime(limits);
        assert_eq!(actor.call(tree, (cut - 1,)).unwrap(), 100_000_000);
        let before = actor.jit_entries();
        assert_eq!(
            actor.call(tree, (cut + 3,)).unwrap(),
            1_600_000_000,
            "cut={cut}, left={left}"
        );
        assert_eq!(
            actor.jit_entries() - before,
            if EXECUTION_CANCELLATION {
                31
            } else {
                counted_entries(1, 17)
            }
        );
    }
    let program = link_jit(variant(2, true, true), &cancel);
    let tree = program.bind::<(i32,), i32>("amplify").unwrap();
    let mut actor = program.runtime(Default::default());
    let error = actor.call(tree, (5,)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(error.to_string(), "integer remainder by zero");
    assert_eq!(error.location().unwrap().word_pc(), 0);
    assert_eq!(actor.jit_entries(), 1);
}

#[test]
fn a_checked_tree_preserves_the_first_fault_and_counts_only_machine_calls() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///jit-tree.kgr", MIXED, &cancel);
    let call_pc = opcode_pc(&product, "amplify", Opcode::CallDirect);
    let add_pc = opcode_pc(&product, "amplify", Opcode::AddI32);
    let entry_only = scratch_for(&product, &["amplify"]);
    let five = scratch_for(&product, &["amplify"; 5]);
    let program = link_jit(product, &cancel);
    let tree = program.bind::<(i32,), i32>("amplify").unwrap();

    // Observation materializes each visit. The sixth frame is needed
    // before the outer addition can overflow.
    let mut tight = program.runtime(five);
    tight.set_public_jit_entries(true);
    tight.start_backend_observation();
    assert_eq!(
        tight.call_with_cancel(tree, (4,), &cancel).unwrap(),
        1_600_000_000
    );
    let before = tight.jit_entries();
    let denied = tight.call_with_cancel(tree, (5,), &cancel).unwrap_err();
    assert_eq!(denied.kind(), RuntimeErrorKind::StackOverflow);
    assert_eq!(denied.location().unwrap().word_pc(), call_pc);
    assert_eq!(tight.jit_entries() - before, 5);
    tight.set_public_jit_entries(false);
    assert_eq!(tight.take_backend_observation().unwrap().jit, 31 + 5);

    // The bounded recursive worker keeps its safe subtrees on the machine stack.
    if !EXECUTION_CANCELLATION {
        let mut single = program.runtime(entry_only);
        assert_eq!(single.call(tree, (4,)).unwrap(), 1_600_000_000);
        assert_eq!(single.jit_entries(), counted_entries(1, 1 + 16));
    }
    let mut actor = program.runtime(RuntimeLimits::default());
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    for observed in [true, false] {
        let before = actor.jit_entries();
        let overflow = actor.call_with_cancel(tree, (5,), &cancel).unwrap_err();
        assert_eq!(overflow.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(overflow.to_string(), "integer overflow");
        assert_eq!(overflow.location().unwrap().word_pc(), add_pc);
        if observed {
            actor.set_public_jit_entries(false);
            let counts = actor.take_backend_observation().unwrap();
            assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 63, 0));
        }
        // The failing parent enters normally. Each safe subtree enters its
        // own core plus sixteen calls at depth four.
        let entries = if observed || EXECUTION_CANCELLATION {
            63
        } else {
            counted_entries(1, 1 + 2 * (1 + 16))
        };
        assert_eq!(actor.jit_entries() - before, entries);
    }
    assert_eq!(
        actor.call_with_cancel(tree, (4,), &cancel).unwrap(),
        1_600_000_000
    );
}

#[test]
fn native_recursion_checks_the_thread_stack_and_leaves_the_actor_reusable() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///jit-machine-stack.kgr", MIXED, &cancel);
    let function = function_ref(&product, "non_tail");
    let call_pc = opcode_pc(&product, "non_tail", Opcode::CallDirect);
    let limits = scratch_for(&product, &["non_tail"; 16]);
    assert!(product.self_tail_calls(function).unwrap().is_empty());
    let program = with_jit(core_engine(&cancel).unwrap())
        .unwrap()
        .link(product, &cancel)
        .unwrap()
        .into_shared();
    let recur = program.bind::<(i32,), i32>("non_tail").unwrap();
    // Fill the storage budget. One more recursive step then
    // publishes the admitted chain before rejecting the next call.
    let mut tight = program.runtime(limits);
    assert_eq!(tight.call_with_cancel(recur, (15,), &cancel).unwrap(), 17);
    let before = tight.jit_entries();
    let denied = tight.call_with_cancel(recur, (16,), &cancel).unwrap_err();
    assert_eq!(denied.kind(), RuntimeErrorKind::StackOverflow);
    assert_eq!(denied.location().unwrap().word_pc(), call_pc);
    assert_eq!(tight.jit_entries() - before, counted_entries(1, 16));
    assert_eq!(tight.call_with_cancel(recur, (1,), &cancel).unwrap(), 3);

    let scheduled = program
        .bind_async::<(i32,), i32>("scheduled_non_tail")
        .unwrap();
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(move || {
            let mut actor = program.runtime(RuntimeLimits::default());
            let error = actor
                .call_with_cancel(recur, (100_000,), &cancel)
                .unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::StackOverflow);
            assert_eq!(error.to_string(), "Native/Rust stack admission exhausted");
            assert!(actor.jit_entries() > 1);
            assert_eq!(actor.call_with_cancel(recur, (3,), &cancel).unwrap(), 5);

            let before = actor.jit_entries();
            let failed = actor
                .submit_with_cancel(scheduled, (100_000,), &cancel)
                .unwrap();
            assert_eq!(actor.jit_entries(), before);
            assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
            let outcome = failed.outcome().unwrap();
            let error = outcome.result().unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::StackOverflow);
            assert_eq!(error.to_string(), "Native/Rust stack admission exhausted");
            assert!(actor.jit_entries() > before + 1);

            let before = actor.jit_entries();
            let cancelled = actor
                .submit_with_cancel(scheduled, (100_000,), &cancel)
                .unwrap();
            cancelled.cancel();
            assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
            assert_eq!(
                cancelled.outcome().unwrap().result().unwrap_err().kind(),
                RuntimeErrorKind::Cancelled
            );
            assert_eq!(actor.jit_entries(), before, "cancelled before native entry");

            // A failed deep chain can leave an oversized allocation outside
            // the Scratch pool. Establish the four frames before checking
            // the warm private route independently of that storage history.
            actor.set_public_jit_entries(true);
            actor.start_backend_observation();
            for observed in [true, false] {
                let before = actor.jit_entries();
                let recovered = actor.submit_with_cancel(scheduled, (3,), &cancel).unwrap();
                assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
                assert_eq!(recovered.outcome().unwrap().result().unwrap(), 5);
                let expected = if observed {
                    actor.set_public_jit_entries(false);
                    assert_eq!(actor.take_backend_observation().unwrap().jit, 4);
                    4
                } else {
                    counted_entries(1, 4)
                };
                assert_eq!(actor.jit_entries() - before, expected);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
