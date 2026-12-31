use std::thread;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;
use rstest::rstest;

use crate::{
    code::Published,
    debugger::{
        Breakpoint, DebugCommand, DebugError, DebugEvent, InspectQuery, InspectReply, Page,
        StopReason, ThreadKind, ThreadState,
    },
    vm::{
        Fault, RuntimeLimits, Value, Vm,
        tests::{assert_idle, compile_as, function},
    },
};

use super::{STATE, scalar};

#[rstest]
#[case::commit(false)]
#[case::cancel_before_commit(true)]
fn cold_static_stops_once_per_access_and_settles_once(#[case] cancel_at_return: bool) {
    let cancel = CancellationToken::default();
    let product = compile_as("compact-kernel-static-state.kgr", STATE);
    let (caller, update) = function(&product, "update");
    let effects = function(&product, "effects").1;
    let module = &product.program().modules[product.program().root.index()];
    let slot = module
        .statics
        .iter()
        .position(|cell| cell.contract.name == "COUNT")
        .unwrap();
    let initializer = module.statics[slot].initializer;
    let load = product
        .instructions(caller)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::LoadStaticScalar)
        .unwrap();
    let commit = product
        .instructions(initializer)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::ReturnScalar)
        .unwrap();

    let (load_pc, next_pc, commit_pc) = (load.start_pc, load.next_pc, commit.start_pc);
    let image = Published::link(product, &cancel).unwrap();
    let access = Breakpoint {
        image_id: image.revision.image_id(),
        body_index: caller.index() as u32,
        pc: load_pc,
    };
    let next = Breakpoint {
        pc: next_pc,
        ..access
    };
    let returning = Breakpoint {
        body_index: initializer.index() as u32,
        pc: commit_pc,
        ..access
    };
    let update = image.bind_named(&update).unwrap();
    let effects = image.bind_named(&effects).unwrap();
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    let endpoint = vm.listen_debugger(Default::default());
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint
        .send(DebugCommand::SetBreakpoints(vec![access, returning, next]))
        .unwrap();
    let token = cancel.clone();
    let worker = thread::spawn(move || {
        let result = vm.run_named(&update, &[], &token);
        // Only the initializer stop services inspection, before commit or cancellation.
        assert_eq!(vm.statics.inspected_initializer, Some(slot as u32));
        assert_idle(vm.dedicated.as_ref().unwrap());
        if cancel_at_return {
            let Err(error) = result else {
                panic!("cancelled initializer committed")
            };
            assert!(matches!(error.fault, Fault::Cancelled));
            let location = error.location.unwrap();
            assert_eq!(
                (location.image_id, location.body_index(), location.pc),
                (returning.image_id, returning.body_index, returning.pc)
            );
            // seed already incremented EFFECTS; the caller's +10 has not run.
            assert_eq!(scalar(&mut vm, &effects), 1);
            let Err(error) = vm.run_named(&update, &[], &CancellationToken::default()) else {
                panic!("failed initializer retried")
            };
            let Fault::StaticFailed {
                slot: failed,
                failure,
            } = error.fault
            else {
                panic!("missing sticky failure")
            };
            assert_eq!(failed as usize, slot);
            assert_eq!(failure.to_string(), Fault::Cancelled.to_string());
            assert_eq!(
                failure.location.as_ref().unwrap().body_index(),
                returning.body_index
            );
            assert_eq!(scalar(&mut vm, &effects), 1);
        } else {
            assert!(matches!(result, Ok(Value::Scalar(7))));
            assert_eq!(scalar(&mut vm, &effects), 11);
            assert_eq!(scalar(&mut vm, &update), 9);
            assert_eq!(scalar(&mut vm, &effects), 21);
        }
        assert_idle(vm.dedicated.as_ref().unwrap());
    });
    // One cold and one fresh warm access. The return resumes the first load
    // internally, so only its successor may stop before the warm invocation.
    let expected: &[_] = if cancel_at_return {
        &[(access, 1), (returning, 2), (access, 1)]
    } else {
        &[
            (access, 1),
            (returning, 2),
            (next, 1),
            (access, 1),
            (next, 1),
        ]
    };
    for &(expected_site, depth) in expected {
        let DebugEvent::Stopped {
            id,
            reason,
            site,
            frame_count,
            thread,
            ..
        } = endpoint.recv().unwrap()
        else {
            panic!("unexpected log output")
        };
        assert_eq!(
            (reason, site, frame_count),
            (StopReason::Breakpoint, expected_site, depth)
        );
        if site == returning {
            assert!(matches!(thread.kind(), ThreadKind::Sync(_)));
            let page = Page { start: 0, count: 2 };
            let InspectReply::Threads { total, threads } =
                endpoint.inspect(id, InspectQuery::Threads(page)).unwrap()
            else {
                panic!("expected the active synchronous execution")
            };
            assert_eq!((total, threads.len()), (1, 1));
            assert_eq!(
                (threads[0].id, threads[0].state),
                (thread, ThreadState::Active)
            );
            let InspectReply::Stack { total, frames } = endpoint
                .inspect(id, InspectQuery::ThreadStack { thread, page })
                .unwrap()
            else {
                panic!("expected live initializer and caller frames")
            };
            assert_eq!((total, frames.len()), (2, 2));
            assert_eq!([frames[0].site, frames[1].site], [returning, access]);
            if cancel_at_return {
                cancel.cancel();
                continue;
            }
        }
        endpoint.send(DebugCommand::Continue(id)).unwrap();
    }
    assert_eq!(endpoint.recv(), Err(DebugError::Closed));
    worker.join().unwrap();
}
