use std::sync::Arc;

use kagari_bytecode::{
    artifact::{AdmissionMode, admit, encode_unverified},
    program::{
        PcOrigin,
        sections::{Diagnostics, Document},
    },
};

use crate::vm::Location;

use super::{
    CancellationToken, CompactProgram, ExecutionError, Fault, FaultOrigin, Opcode, Operands,
    Origin, Published, RuntimeLimits, SharedProgram, Vm, calling_product, changes, emit,
    i32_constant,
};

fn counted_program() -> CompactProgram {
    let mut program = calling_product(i32_constant(i32::MAX), false);
    program.source_manifest = Some(Diagnostics {
        documents: vec![Document {
            uri: "old.kgr".into(),
            byte_length: 30,
            fingerprint: [7; 32],
        }],
    });
    let source = |span| Origin::Source { file: 0, span };
    program.functions[0].debug.origins[0].origin = source(1..5);
    let body = &mut program.functions[1];
    body.scalars.push(body.scalars[0].clone());
    body.words.pop();
    body.debug.origins.pop();
    emit(body, Opcode::LoadImmI, Operands::Imm { dst: 1, imm: 10 });
    emit(
        body,
        Opcode::ForLoopI32,
        Operands::ForLoop {
            index: 0,
            limit: 1,
            step: 1,
            offset: -1,
        },
    );
    body.debug.origins.last_mut().unwrap().origin = source(10..13);
    body.debug.origins.push(PcOrigin {
        pc: (body.words.len() - 1) as u32,
        origin: source(20..29),
    });
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    program
}

fn link(program: CompactProgram, mode: AdmissionMode, cancel: &CancellationToken) -> Published {
    let bytes = encode_unverified(&program, cancel).unwrap();
    let verified = admit(&bytes, &[], mode, cancel).unwrap();
    assert!(
        verified
            .lazy_diagnostics()
            .is_none_or(|map| !map.is_materialized())
    );
    Published::link(verified, cancel).unwrap()
}

#[test]
fn eager_and_lazy_traps_and_backtraces_distinguish_counted_poll_words() {
    let cancel = CancellationToken::default();
    for mode in [AdmissionMode::Debuggable, AdmissionMode::Execution] {
        let execution_only = matches!(mode, AdmissionMode::Execution);
        let image = link(counted_program(), mode, &cancel);
        let entry = image.revision.entry().unwrap();
        let caller = image.revision.function(entry).unwrap();
        let lazy = caller.symbols.image.lazy_diagnostics.as_ref();
        assert_eq!(lazy.is_some(), execution_only);
        let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
        vm.with_execution(caller.bank_extents, &cancel, |execution| {
            execution.enter(entry, &[]).unwrap();
            let frame = execution.scratch.frames[0];
            let saved = Location::frame(execution.resolved(frame), frame);
            let mut origin = FaultOrigin::Instruction;
            assert!(matches!(
                execution.run_loop(&mut origin),
                Err(Fault::Overflow)
            ));
            let trace = execution.capture_backtrace().unwrap();
            assert!(lazy.is_none_or(|map| !map.is_materialized()));
            let step = execution.location(origin).unwrap();
            assert!(lazy.is_none_or(|map| map.is_materialized()));
            assert_eq!(step.function().declaration.name(), Some("helper"));
            assert_eq!(step.word_pc(), 5);
            assert_eq!(step.source().unwrap().span(), 10..13);
            // Same stopped frame, but the taken-edge poll uses the offset word.
            let poll = execution.location(FaultOrigin::ForLoopBackEdge).unwrap();
            assert_eq!(poll.word_pc(), step.word_pc());
            assert_eq!(poll.source().unwrap().span(), 20..29);
            let [helper, main] = trace.frames() else {
                panic!("missing caller")
            };
            assert_eq!(helper.function(), step.function());
            assert_eq!(helper.word_pc(), step.word_pc());
            assert_eq!(main.function().declaration.name(), Some("main"));
            assert_eq!(main.word_pc(), 0);
            assert_eq!(saved.source().unwrap().span(), 1..5);
            for (frame, span) in [(helper, 10..13), (main, 1..5)] {
                assert_eq!(frame.image_id(), step.image_id());
                let source = frame.source().unwrap();
                assert_eq!(source.span(), span);
                assert_eq!(source.uri(), "old.kgr");
                assert_eq!(source.fingerprint(), [7; 32]);
            }
        });
    }
}

#[test]
fn lazy_retained_trace_retries_cancelled_lookup_after_reload_without_pinning_code() {
    let cancel = CancellationToken::default();
    let first = link(counted_program(), AdmissionMode::Execution, &cancel);
    let old = Arc::downgrade(&first.revision);
    let old_id = first.revision.image_id();
    let entry = first.revision.entry().unwrap();
    let caller = first.revision.function(entry).unwrap();
    let map = Arc::downgrade(caller.symbols.image.lazy_diagnostics.as_ref().unwrap());
    let mut vm = Vm::dedicated(first.revision.clone(), RuntimeLimits::default());
    let drive = CancellationToken::default();
    let trace = vm.with_execution(caller.bank_extents, &drive, |execution| {
        execution.enter(entry, &[]).unwrap();
        let mut origin = FaultOrigin::Instruction;
        let Err(fault) = execution.run_loop(&mut origin) else {
            panic!("expected overflow")
        };
        let trace = execution.capture_backtrace().unwrap();
        drive.cancel();
        let error = ExecutionError::at(fault, execution.location(origin));
        assert!(matches!(error.fault, Fault::Overflow));
        let site = error.location.unwrap();
        assert_eq!(site.word_pc(), 5);
        assert!(site.source().is_none());
        trace
    });
    drop(vm);
    let patch = changes::bodies(&first, calling_product(i32_constant(19), true));
    let next = changes::prepare(&first, &patch, &cancel).unwrap();
    let shared = SharedProgram::new(first);
    shared.publish(next).unwrap();
    assert_ne!(shared.snapshot().image_id(), old_id);
    assert!(old.upgrade().is_none());
    assert!(!map.upgrade().unwrap().is_materialized());
    let [helper, main] = trace.frames() else {
        panic!("missing old frames")
    };
    assert!(map.upgrade().unwrap().is_materialized());
    for (frame, span) in [(helper, 10..13), (main, 1..5)] {
        assert_eq!(frame.image_id(), old_id);
        assert_eq!(frame.epoch(), 0);
        let source = frame.source().unwrap();
        assert_eq!(source.fingerprint(), [7; 32]);
        assert_eq!(source.span(), span);
    }
    drop(trace);
    assert!(map.upgrade().is_none());
}

#[test]
fn malformed_lazy_caller_map_does_not_replace_the_callee_fault() {
    let cancel = CancellationToken::default();
    let mut program = counted_program();
    // The caller's span is invalid, but the callee's own origins are valid.
    program.functions[0].debug.origins[0].origin = Origin::Source {
        file: 0,
        span: 1..31,
    };
    let image = link(program, AdmissionMode::Execution, &cancel);
    let entry = image.revision.entry().unwrap();
    let caller = image.revision.function(entry).unwrap();
    let map = caller.symbols.image.lazy_diagnostics.as_ref().unwrap();
    let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
    assert!(!map.is_materialized());
    let Err(error) = vm.run(entry, &[], &cancel) else {
        panic!("expected overflow")
    };
    assert!(matches!(error.fault, Fault::Overflow));
    assert!(map.is_materialized());
    let site = error.location.unwrap();
    assert_eq!(site.function().declaration.name(), Some("helper"));
    assert_eq!(site.word_pc(), 5);
    assert!(site.source().is_none());
}
