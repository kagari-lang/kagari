use super::{
    compile, counted_entries, function_ref, instructions, link_jit, opcode_pc, release_lowering,
    scratch_for,
};
use crate::{edit::editor, patch::replacement};
use kagari::{
    JitMode,
    engine::{
        core_engine,
        source::{SourceSession, prepare},
        with_jit,
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact,
    native::jit,
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands, encode},
};
use kagari_codegen::compact::graph::{Binding, Graph};
use kagari_exec::{ids::FunctionRef, jit::JitInstruction};
use kagari_runtime::{
    compact::{ArrayRoot, DriveStatus, RuntimeLimits, StringRoot},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use kagari_types::arithmetic::OverflowPolicy;

const MIXED: &str = include_str!("../fixtures/embedding/jit/mixed-calls.kgr");
const RELOAD_V1: &str = include_str!("../fixtures/embedding/jit/call-reload-v1.kgr");
const RELOAD_V2: &str = include_str!("../fixtures/embedding/jit/call-reload-v2.kgr");
const TAIL: &str = include_str!("../../../kagari-compiler/tests/fixtures/compact-tail.kgr");

#[test]
fn reserved_prefix_runs_both_exits_in_an_unframed_caller() {
    const SOURCE: &str = include_str!("../fixtures/embedding/jit/reserved-prefix.kgr");
    let cancel = CancellationToken::default();
    let product = compile("memory:///reserved-prefix.kgr", SOURCE, &cancel);
    // Keep the call tree deep enough to leave both a prefix and its direct
    // residual. Full inlining would no longer exercise frame admission.
    let image = jit::project_image(&product, &cancel).unwrap();
    let graph = Graph::optimized(&image, Default::default(), Binding::Current, &cancel).unwrap();
    let middle = graph.bodies()[function_ref(&product, "middle").index()]
        .as_ref()
        .unwrap();
    assert!(
        middle
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .any(|op| matches!(op, JitInstruction::FrameFits { .. }))
    );
    let entry_only = scratch_for(&product, &["run"]);
    let program = link_jit(product, &cancel);
    let run = program.bind::<(i32,), i32>("run").unwrap();
    let mut actor = program.runtime(entry_only);
    actor.start_backend_observation();
    assert_eq!(actor.call(run, (0,)).unwrap(), 43);
    assert_eq!(actor.call(run, (5,)).unwrap(), 15);
    let counts = actor.take_backend_observation().unwrap();
    assert!(counts.jit > 0 && counts.interpreted == 0, "{counts:?}");
}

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
    let program = super::mixed_engine(core_engine(&cancel).unwrap(), &product, "middle")
        .link(product, &cancel)
        .unwrap();
    let middle = program.bind::<(i64, i64, u64, i64), i64>("middle").unwrap();
    let caller = program
        .bind::<(i64, i64, i64, bool), i64>("caller")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let (first, second) = (6_000_000_001, -9_000_000_008);

    // The backend omits middle. Only leaf runs natively.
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
        // An expanded callee reports its own trap in the caller's frame.
        let fault_entries = if through_middle { 2 } else { 1 };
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
    let program = with_jit(core_engine(&cancel).unwrap(), JitMode::Eager)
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
        actor
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<i32>(),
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

    // Expansion polls before entry and faults without a child frame.
    let fault = shallow
        .call_with_cancel(wrapper, args, &cancel)
        .unwrap_err();
    let at = fault.location().unwrap();
    assert_eq!(fault.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(fault.to_string(), "integer overflow");
    assert_eq!((at.function(), at.word_pc()), (&combine, overflow_pc));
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
    // The current closure expands both through and combine.
    assert_eq!(pinned.jit_entries() - before, counted_entries(1, 2));

    // Warm a pinned two-trip loop with a bounded scalar result.
    let saved_loop = program.bind::<(), i32>("saved_loop").unwrap();
    let mut reader = program.runtime(Default::default());
    assert_eq!(reader.call_with_cancel(saved_loop, (), &cancel).unwrap(), 3);
    assert_eq!(reader.call_with_cancel(saved_loop, (), &cancel).unwrap(), 3);

    let index = draft
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some("combine"))
        .unwrap();
    let (patch, owners) = replacement(&draft, index, &cancel);
    let bytes = patch
        .encode(program.patch_predecessor().unwrap(), &cancel)
        .unwrap();
    let stale = program
        .patch_base()
        .prepare_bytes(&bytes, &owners, &cancel)
        .unwrap();
    let mut publish = editor(&checked, &lowering);
    // Only v2's entry calls through. Keep it queued across two more updates.
    let second = RELOAD_V2.replace("caller(7, 2)", "through(7, 2)");
    publish(&program, &second);
    let mut delayed = program.runtime(Default::default());
    let queued = delayed.start_entry_with_cancel(&cancel).unwrap();
    assert!(queued.outcome().is_none());
    assert_eq!(delayed.jit_entries(), 0);
    assert_eq!(
        actor.call_with_cancel(caller, (7, 2), &cancel).unwrap(),
        7280
    );
    // The surviving callers bind each changed leaf through its slot
    // instead of expanding a stale body.
    assert_eq!(actor.jit_entries(), counted_entries(5, 6));
    // The same actor and wrapper must now subtract.
    assert_eq!(
        scalar.call_with_cancel(wrapper, (7, 2), &cancel).unwrap(),
        5
    );
    assert_eq!(scalar.jit_entries(), counted_entries(4, 5));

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
    // through survives the edit, but its expansion of combine is invalid.
    // It must select the new entry even without a replacement caller.
    let entries = counted_entries(3, 4);
    assert_eq!(pinned.jit_entries() - before, entries);
    let before = pinned.jit_entries();
    assert_eq!(pinned.call_with_cancel(saved, (7, 2), &cancel).unwrap(), 5);
    assert_eq!(pinned.jit_entries() - before, entries);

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
    assert_eq!(actor.jit_entries(), counted_entries(6, 8));

    // Keep the same v1 closure. The next through must enter Runtime,
    // commit a static write once before trapping, and keep it on retry.
    publish(
        &program,
        &RELOAD_V2.replace(
            "combine(left, right)",
            "CALLS += 1;\n    left - right + CALLS",
        ),
    );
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
    publish(&program, &RELOAD_V2.replace("left - right", "left / right"));
    let before = pinned.jit_entries();
    assert_eq!(pinned.call_with_cancel(saved, (7, 2), &cancel).unwrap(), 3);
    assert_eq!(pinned.jit_entries() - before, counted_entries(2, 3));

    // The queued v2 entry calls v4 division. Keeping v2 subtraction gives 5,
    // while admitting a new entry runs caller and gives 7280.
    assert!(queued.outcome().is_none());
    assert_eq!(delayed.drive_ready().unwrap(), DriveStatus::Idle);
    let outcome = queued.outcome().unwrap();
    assert_eq!(outcome.result().unwrap().scalar::<i32>(), Some(3));
    // The pinned v2 entry can reach the v4 body without a second Runtime entry.
    assert_eq!(delayed.jit_entries(), counted_entries(1, 2));
    assert_eq!(
        delayed
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(7280)
    );
}

#[test]
fn discarded_checked_step_precedes_remainder_and_preserves_the_leaf_pc() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///jit-mixed-calls.kgr", MIXED, &cancel);
    let index = function_ref(&product, "checked");
    let leaf = product.function(index).unwrap().identity.clone();
    let multiply = opcode_pc(&product, "checked", Opcode::MulI32Imm);
    let remainder = opcode_pc(&product, "checked", Opcode::NumericBinary);
    let outer_storage = scratch_for(&product, &["outer", "checked"]);
    let engine = core_engine(&cancel).unwrap();
    let reference = VerifiedCompactProgram::new(product.program().clone(), &cancel).unwrap();
    let interpreted = engine.link(reference, &cancel).unwrap();
    let program = with_jit(engine, JitMode::Eager)
        .unwrap()
        .link(product, &cancel)
        .unwrap();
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
        let fault_entries = 1;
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
    // Each expanded leaf retains its own poll and exact fault site.
    let before = actor.jit_entries();
    assert_eq!(actor.call_with_cancel(thrice, (5, 11), &cancel).unwrap(), 4);
    assert_eq!(actor.jit_entries() - before, 1);
}

#[test]
fn certified_self_tail_call_reuses_one_native_frame() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///jit-self-tail.kgr", TAIL, &cancel);
    let rotate = function_ref(&product, "rotate");
    let subtract = opcode_pc(&product, "rotate", Opcode::SubI32);
    let limits = scratch_for(&product, &["rotate"]);
    assert_eq!(product.self_tail_calls(rotate).unwrap().len(), 1);
    let program = with_jit(core_engine(&cancel).unwrap(), JitMode::Eager)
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
fn private_tail_fault_records_only_the_failing_activations_restarts() {
    let cancel = CancellationToken::default();
    let product = compile(
        "memory:///tail-origin.kgr",
        include_str!("../fixtures/embedding/jit/tail-origin.kgr"),
        &cancel,
    );
    let subtract = opcode_pc(&product, "rotate", Opcode::SubI32);
    let child_pc = opcode_pc(&product, "difference", Opcode::SubI32);
    let program = link_jit(product, &cancel);
    let restart = program.bind::<(i32, i32, i32), i32>("restart").unwrap();
    let wrap = program.bind::<(i32, i32, i32), i32>("wrap").unwrap();
    let mut actor = program.runtime(Default::default());
    let before = actor.jit_entries();
    let error = actor.call(restart, (4, i32::MAX, -1)).unwrap_err();
    let at = error.location().unwrap();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(at.function().declaration.name(), Some("difference"));
    assert_eq!(at.word_pc(), child_pc);
    assert!(!at.tail_calls_elided());
    assert_eq!(actor.jit_entries() - before, 1, "child must be inlined");
    for (count, elided) in [(4, true), (0, false)] {
        let before = actor.jit_entries();
        actor.start_backend_observation();
        let error = actor.call(wrap, (count, i32::MAX, -1)).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
        let at = error.location().unwrap();
        assert_eq!(at.function().declaration.name(), Some("rotate"));
        assert_eq!(at.word_pc(), subtract);
        assert_eq!(at.tail_calls_elided(), elided);
        assert_eq!(actor.take_backend_observation().unwrap().jit, 1);
        // The zero-count return is an expanded prefix, with no private restart.
        let physical = if count == 0 { 1 } else { 2 };
        assert_eq!(actor.jit_entries() - before, counted_entries(1, physical));
    }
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
        let limits = scratch_for(&product, &["amplify"; 2]);
        let program = link_jit(product, &cancel);
        let tree = program.bind::<(i32,), i32>("amplify").unwrap();
        let mut actor = program.runtime(limits);
        assert_eq!(actor.call(tree, (cut - 1,)).unwrap(), 100_000_000);
        assert_eq!(
            actor.call(tree, (cut + 3,)).unwrap(),
            1_600_000_000,
            "cut={cut}, left={left}"
        );
        // Private recursion stays in the ingress segment on repeated calls.
        let before = actor.jit_entries();
        assert_eq!(actor.call(tree, (cut + 3,)).unwrap(), 1_600_000_000);
        assert_eq!(actor.jit_entries() - before, counted_entries(1, 9));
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

    // Public entries materialize each visit. The sixth frame is needed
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

    // The first public child cannot fit. With two levels expanded, the
    // eight physical children at depth three share the ingress slot.
    let mut single = program.runtime(entry_only);
    single.set_public_jit_entries(true);
    let error = single.call(tree, (3,)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::StackOverflow);
    assert_eq!(error.to_string(), "compact stack budget exceeded");
    assert_eq!(error.location().unwrap().word_pc(), call_pc);
    assert_eq!(single.jit_entries(), 1);
    single.set_public_jit_entries(false);
    assert_eq!(single.call(tree, (2,)).unwrap(), 400_000_000);
    assert_eq!(single.jit_entries(), 2);
    single.start_backend_observation();
    let before = single.jit_entries();
    assert_eq!(single.call(tree, (3,)).unwrap(), 800_000_000);
    let counts = single.take_backend_observation().unwrap();
    assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 1, 0));
    assert_eq!(single.jit_entries() - before, counted_entries(1, 9));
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
        // Eight physical children at depth three, including both
        // subtrees that complete before the outer overflow.
        let entries = if observed { 63 } else { counted_entries(1, 9) };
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
    let entry_only = scratch_for(&product, &["non_tail"]);
    let limits = scratch_for(&product, &["non_tail"; 16]);
    assert!(product.self_tail_calls(function).unwrap().is_empty());
    let program = with_jit(core_engine(&cancel).unwrap(), JitMode::Eager)
        .unwrap()
        .link(product, &cancel)
        .unwrap()
        .into_shared();
    let recur = program.bind::<(i32,), i32>("non_tail").unwrap();
    // Only public calls consume a VM frame per visit.
    let mut tight = program.runtime(limits);
    tight.set_public_jit_entries(true);
    assert_eq!(tight.call_with_cancel(recur, (15,), &cancel).unwrap(), 17);
    assert_eq!(tight.jit_entries(), 16);
    let before = tight.jit_entries();
    let denied = tight.call_with_cancel(recur, (16,), &cancel).unwrap_err();
    assert_eq!(denied.kind(), RuntimeErrorKind::StackOverflow);
    assert_eq!(denied.to_string(), "compact stack budget exceeded");
    assert_eq!(denied.location().unwrap().word_pc(), call_pc);
    assert_eq!(tight.jit_entries() - before, 16);
    tight.set_public_jit_entries(false);
    // Two expanded levels per machine entry. The seventeenth entry
    // needs machine stack, not a seventeenth Scratch frame.
    for (depth, entries) in [(47, 16), (48, 17)] {
        tight.start_backend_observation();
        let before = tight.jit_entries();
        assert_eq!(
            tight.call_with_cancel(recur, (depth,), &cancel).unwrap(),
            depth + 2
        );
        let counts = tight.take_backend_observation().unwrap();
        assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 1, 0));
        assert_eq!(tight.jit_entries() - before, counted_entries(1, entries));
    }
    assert_eq!(tight.call_with_cancel(recur, (1,), &cancel).unwrap(), 3);

    let scheduled = program
        .bind_async::<(i32,), i32>("scheduled_non_tail")
        .unwrap();
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(move || {
            // A private stack miss falls back to the original call. Runtime
            // reserves Scratch before checking the nested drive's headroom.
            let mut single = program.runtime(entry_only);
            let mut actor = program.runtime(RuntimeLimits::default());
            for (runtime, message) in [
                (&mut single, "compact stack budget exceeded"),
                (&mut actor, "Native/Rust stack admission exhausted"),
            ] {
                runtime.start_backend_observation();
                let error = runtime
                    .call_with_cancel(recur, (100_000,), &cancel)
                    .unwrap_err();
                assert_eq!(error.kind(), RuntimeErrorKind::StackOverflow);
                assert_eq!(error.to_string(), message);
                assert_eq!(error.location().unwrap().word_pc(), call_pc);
                let counts = runtime.take_backend_observation().unwrap();
                assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 1, 0));
                assert!(runtime.jit_entries() >= counted_entries(1, 17));
                assert_eq!(runtime.call_with_cancel(recur, (3,), &cancel).unwrap(), 5);
            }

            let before = actor.jit_entries();
            let failed = actor
                .submit_with_cancel(scheduled, (100_000,), &cancel)
                .unwrap();
            assert_eq!(
                actor.jit_entries(),
                before + 1,
                "native Future construction"
            );
            assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
            let outcome = failed.outcome().unwrap();
            let error = outcome.result().unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::StackOverflow);
            assert_eq!(error.to_string(), "Native/Rust stack admission exhausted");
            assert_eq!(error.location().unwrap().word_pc(), call_pc);
            assert!(actor.jit_entries() - before >= counted_entries(2, 18));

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
            assert_eq!(actor.jit_entries(), before + 1, "cancelled before resume");

            // Check recovery through both public and private calls.
            actor.set_public_jit_entries(true);
            actor.start_backend_observation();
            for observed in [true, false] {
                let before = actor.jit_entries();
                let recovered = actor.submit_with_cancel(scheduled, (3,), &cancel).unwrap();
                assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
                assert_eq!(recovered.outcome().unwrap().result().unwrap(), 5);
                let expected = if observed {
                    actor.set_public_jit_entries(false);
                    let counts = actor.take_backend_observation().unwrap();
                    assert_eq!((counts.jit, counts.interpreted), (5, 1));
                    5
                } else {
                    counted_entries(2, 3)
                };
                assert_eq!(actor.jit_entries() - before, expected);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn guarded_scalar_expansion_admits_only_the_reachable_child() {
    let cancel = CancellationToken::default();
    let product = compile(
        "memory:///guarded-scalar.kgr",
        include_str!("../fixtures/embedding/jit/guarded-scalar.kgr"),
        &cancel,
    );
    let literal_pc = opcode_pc(&product, "bounded", Opcode::LoadString);
    let panic_pc = opcode_pc(&product, "bounded", Opcode::CallNative);
    let call_pc = opcode_pc(&product, "dynamic", Opcode::CallDirect);
    let fixed_only = scratch_for(&product, &["fixed"]);
    let nested_only = scratch_for(&product, &["nested"]);
    let message_pc = opcode_pc(&product, "require_order", Opcode::CallNative);
    let range_pc = opcode_pc(&product, "guarded_range", Opcode::CallNative);
    let dynamic_only = scratch_for(&product, &["dynamic"]);

    let program = link_jit(product, &cancel);
    let fixed = program.bind::<(i32,), i32>("fixed").unwrap();
    let nested = program.bind::<(i32,), i32>("nested").unwrap();
    let guarded = program
        .bind::<(i32, i32, StringRoot), i32>("guarded_message")
        .unwrap();
    let make = program.bind::<(), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let dynamic = program
        .bind::<(ArrayRoot<i32>, i32, i32), i32>("dynamic")
        .unwrap();

    // Constant arguments exclude the only call that needs a materialized child.
    let mut tiny = program.runtime(fixed_only);
    assert_eq!(tiny.call(fixed, (300,)).unwrap(), 255);
    assert_eq!(tiny.jit_entries(), 1);

    // An unreachable predecessor of the cold call requires no physical frame.
    let mut tiny = program.runtime(nested_only);
    assert_eq!(tiny.call(nested, (42,)).unwrap(), 43);
    assert_eq!(tiny.jit_entries(), 1);

    let mut fresh = program.runtime(RuntimeLimits {
        max_heap_bytes: 32 * 1024,
        ..Default::default()
    });
    let message = fresh
        .root_string_with_cancel("from caller", &cancel)
        .unwrap();
    let captured = program
        .bind::<(i32, i32, StringRoot), i32>("captured")
        .unwrap();
    // A closure can retain one separate entry. Neither path should
    // materialize a child for each iteration, even on first use.
    for (run, max_entries) in [(guarded, 1), (captured, 2)] {
        for n in [16, 256] {
            fresh.start_backend_observation();
            assert_eq!(fresh.call(run, (n, 1, &message)).unwrap(), n);
            let seen = fresh.take_backend_observation().unwrap();
            assert_eq!(seen.interpreted, 0);
            assert!((1..=max_entries).contains(&seen.jit), "{seen:?}");
        }
        let error = fresh.call(run, (1, -1, &message)).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptPanic);
        assert!(error.to_string().contains("invalid bounds from caller"));
        assert_eq!(error.location().unwrap().word_pc(), message_pc);

        // Allocate more than the heap limit after unwinding. The caller
        // must still own its message after the intervening collection.
        let garbage = "a".repeat(4096);
        for _ in 0..12 {
            drop(fresh.root_string_with_cancel(&garbage, &cancel).unwrap());
        }
        assert_eq!(fresh.borrow(&message).unwrap(), "from caller");
    }

    // A local operation can still fault. Neither speculate it across
    // the branch nor undo the preceding store when it traps.
    let range = program
        .bind::<(ArrayRoot<i32>, bool, f64), f64>("guarded_range")
        .unwrap();
    let state = fresh.call(make, ()).unwrap();
    assert_eq!(fresh.call(range, (&state, false, 0.)).unwrap(), 3.);
    let error = fresh.call(range, (&state, true, 0.)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(error.location().unwrap().word_pc(), range_pc);
    assert_eq!(fresh.call(read, (&state,)).unwrap(), 2);

    let mut shallow = program.runtime(dynamic_only);
    let state = shallow.call(make, ()).unwrap();
    // Public admission fails before bounded starts. The private cold path
    // enters bounded but cannot project its larger root window into Scratch.
    for (public, function, writes) in [(true, "dynamic", 1), (false, "bounded", 2)] {
        shallow.set_public_jit_entries(public);
        shallow.start_backend_observation();
        let before = shallow.jit_entries();
        let denied = shallow.call(dynamic, (&state, 9, 2)).unwrap_err();
        assert_eq!(denied.kind(), RuntimeErrorKind::StackOverflow);
        assert_eq!(denied.to_string(), "compact stack budget exceeded");
        let at = denied.location().unwrap();
        assert_eq!(at.function().declaration.name(), Some(function));
        assert_eq!(at.word_pc(), if public { call_pc } else { literal_pc });
        let counts = shallow.take_backend_observation().unwrap();
        assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 1, 0));
        let entries = if public { 1 } else { counted_entries(1, 2) };
        assert_eq!(shallow.jit_entries() - before, entries);
        assert_eq!(shallow.call(read, (&state,)).unwrap(), writes);
    }
    let before = shallow.jit_entries();
    assert_eq!(shallow.call(dynamic, (&state, 4, 7)).unwrap(), 7);
    assert_eq!(shallow.jit_entries() - before, 1);
    assert_eq!(shallow.call(read, (&state,)).unwrap(), 3);

    let mut actor = program.runtime(Default::default());
    let state = actor.call(make, ()).unwrap();
    let error = actor.call(dynamic, (&state, 9, 2)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptPanic);
    let at = error.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("bounded"));
    assert_eq!(at.word_pc(), panic_pc);
    assert_eq!(actor.call(read, (&state,)).unwrap(), 1);
    actor.start_backend_observation();
    assert_eq!(actor.call(dynamic, (&state, 4, 7)).unwrap(), 6);
    let seen = actor.take_backend_observation().unwrap();
    assert_eq!((seen.interpreted, seen.jit, seen.aot), (0, 1, 0));
    assert_eq!(actor.call(read, (&state,)).unwrap(), 2);
}

#[test]
fn installed_numeric_fault_keeps_the_call_word() {
    let cancel = CancellationToken::default();
    let product = compile(
        "memory:///jit-numeric.kgr",
        include_str!("../fixtures/aot/core.kgr"),
        &cancel,
    );
    let pc = opcode_pc(&product, "range", Opcode::CallNative);
    let program = link_jit(product, &cancel);
    let range = program.bind::<(f64, f64, f64), f64>("range").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let error = actor.call(range, (f64::NAN, 1., f64::NAN)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert!(error.to_string().contains("min <= max"));
    assert_eq!(error.location().unwrap().word_pc(), pc);
    assert_eq!(actor.call(range, (3., -1., 2.)).unwrap(), 2.);
    assert_eq!(actor.jit_entries(), 2);
}

#[test]
fn native_integer_results_use_the_linked_case_under_either_arithmetic_policy() {
    let cancel = CancellationToken::default();
    let checked = SourceSession::core(None, &cancel)
        .unwrap()
        .compile_source(SourceFile::new(
            "memory:///methods.kgr",
            include_str!("../fixtures/aot/core.kgr"),
        ))
        .unwrap();
    for policy in [OverflowPolicy::Checked, OverflowPolicy::Wrapping] {
        let mut options = release_lowering(&cancel);
        options.overflow = policy;
        let bytes = CompactArtifact::from_verified(prepare(&checked, &options).unwrap(), &cancel)
            .unwrap()
            .to_bytes(&cancel)
            .unwrap();
        for machine in [false, true] {
            let (image, source) = CompactArtifact::from_bytes(&bytes, &cancel)
                .unwrap()
                .into_parts();
            assert!(source.is_none());
            let engine = core_engine(&cancel).unwrap();
            let engine = if machine {
                with_jit(engine, JitMode::Eager).unwrap()
            } else {
                engine
            };
            let program = engine.link(image, &cancel).unwrap();
            let div = program.bind::<(i64, i64), i64>("quotients").unwrap();
            let signed = program.bind::<(i8, i8), i32>("signed_pair").unwrap();
            let carried = program.bind::<(u64, u64, i32), u64>("carried").unwrap();
            let mut actor = program.runtime(RuntimeLimits {
                max_heap_bytes: 1,
                ..Default::default()
            });
            actor.start_backend_observation();
            for (x, y) in [(i64::MIN, -1), (i64::MIN, 1), (9, 0), (0, -3), (-13, 5)] {
                assert_eq!(
                    actor.call(div, (x, y)).unwrap(),
                    x.checked_div(y).unwrap_or(-11) ^ x.checked_rem(y).unwrap_or(37)
                );
            }
            for (x, y) in [(i8::MIN, 1), (i8::MIN, -1), (127, -2), (-9, 8), (0, 0)] {
                let (product, carry) = x.overflowing_mul(y);
                let diff = x.checked_sub(y).map(i32::from).unwrap_or(256);
                assert_eq!(
                    actor.call(signed, (x, y)).unwrap(),
                    diff * 1024 + i32::from(product) + i32::from(carry) * 512
                );
            }
            for (x, y, n) in [
                (u64::MAX, 0, 0),
                (u64::MAX, 1, 1),
                (1 << 63, 2, 2),
                (0, 0, 3),
                (7, 11, 5),
            ] {
                let mut expected = x.checked_add(y);
                for _ in 0..n {
                    expected = expected.unwrap_or(x).checked_mul(y);
                }
                assert_eq!(
                    actor.call(carried, (x, y, n)).unwrap(),
                    expected.unwrap_or(59)
                );
            }
            let counts = actor.take_backend_observation().unwrap();
            assert_eq!(
                (counts.interpreted, counts.jit),
                if machine { (0, 15) } else { (15, 0) }
            );
        }
    }
}
