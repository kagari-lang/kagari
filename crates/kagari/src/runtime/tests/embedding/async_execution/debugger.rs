//! Debug observation follows an owned root across slices and observer replacement.
use super::{Fixture, lifecycle::providers};
use crate::engine::source::LegacyArtifactOptions;
use kagari_mir::passes::OptLevel;
use kagari_runtime::{
    debug::{DebugPauseReason, DebugSession, DebugWatch, SourceBreakpoint},
    error::RuntimeErrorKind,
    execution::owned::DriveResult,
    native::{completion::CompletionStatus, conversion::context::ConversionContext},
    session::owned::OwnedExecution,
};
use rstest::rstest;
use std::{num::NonZeroUsize, sync::atomic::Ordering};

const SOURCE: &str = include_str!("../../../../../tests/fixtures/embedding/async/debugger.kgr");

fn drive(f: &mut Fixture, execution: &OwnedExecution) -> DriveResult {
    for _ in 0..1000 {
        let result = f
            .runtime
            .drive(execution, NonZeroUsize::new(1).unwrap())
            .unwrap();
        f.runtime.collect_garbage().unwrap();
        if !matches!(result, DriveResult::Runnable) {
            return result;
        }
    }
    panic!("bounded debug driver");
}

#[rstest]
#[case::none(OptLevel::None)]
#[case::release(OptLevel::Release)]
fn async_debugger_drive_contract(#[case] level: OptLevel) {
    let mut options = LegacyArtifactOptions::default();
    options.lowering.optimization.level = level;
    let mut f = Fixture::with_authored(
        Default::default(),
        Vec::new(),
        Default::default(),
        |engine, packages| providers::decode_with_options(engine, SOURCE, packages, options),
    );
    f.runtime.collect_garbage().unwrap();
    let baseline = f.runtime.gc_stats();
    let left_future = f.invoke("left", &[]);
    let right_future = f.invoke("right", &[]);
    let mut debug = DebugSession::new(&f.runtime).unwrap();
    let breakpoint = debug
        .add_breakpoint(SourceBreakpoint::at_source_offset(
            f.runtime.select_program(&f.module).unwrap().name.clone(),
            SOURCE.find("request(tag).await").unwrap(),
        ))
        .unwrap();
    f.runtime.set_execution_observer(debug).unwrap();
    let left = f.start_future(&left_future);
    let right = f.start_future(&right_future);
    assert_ne!(left.execution_id(), right.execution_id());
    drop((left_future, right_future));
    assert!(matches!(drive(&mut f, &left), DriveResult::Waiting));
    let depth = {
        let debug = f.runtime.execution_observer::<DebugSession>().unwrap();
        let pause = debug.pauses().last().unwrap();
        assert_eq!(pause.execution, left.execution_id());
        assert_eq!(pause.reason, DebugPauseReason::Breakpoint(breakpoint));
        assert!(
            pause
                .frames
                .iter()
                .any(|frame| frame.function_name.contains("left"))
        );
        assert!(
            pause
                .frames
                .iter()
                .all(|frame| !frame.function_name.contains("right"))
        );
        pause.frames.len()
    };
    f.runtime
        .execution_observer_mut::<DebugSession>()
        .unwrap()
        .step_over(depth)
        .unwrap();
    assert!(matches!(drive(&mut f, &right), DriveResult::Waiting));
    {
        let debug = f.runtime.execution_observer::<DebugSession>().unwrap();
        assert!(
            debug
                .pauses()
                .iter()
                .any(|pause| pause.execution == right.execution_id()
                    && pause.reason == DebugPauseReason::Breakpoint(breakpoint))
        );
        assert!(
            debug
                .pauses()
                .iter()
                .all(|pause| pause.reason != DebugPauseReason::Step),
            "an unrelated root cannot consume left's step request"
        );
        for pause in debug
            .pauses()
            .iter()
            .filter(|pause| pause.execution == right.execution_id())
        {
            assert!(
                pause
                    .frames
                    .iter()
                    .all(|frame| !frame.function_name.contains("left"))
            );
        }
    }
    assert_eq!(*f.inputs.lock().unwrap(), [10, 20]);
    let left_reply = f.sent.lock().unwrap().remove(0);
    left_reply.complete(Ok(4));
    assert_eq!(
        f.starts.load(Ordering::SeqCst),
        2,
        "wake never drives debugged code"
    );
    let DriveResult::Complete(result) = drive(&mut f, &left) else {
        panic!("left completes")
    };
    assert_eq!(result.unwrap().as_i32().unwrap(), 5);
    {
        let debug = f.runtime.execution_observer::<DebugSession>().unwrap();
        let step = debug
            .pauses()
            .iter()
            .find(|pause| pause.reason == DebugPauseReason::Step)
            .unwrap();
        assert_eq!(step.execution, left.execution_id());
    }
    // Detaching between activations must not leave a sticky observer-attached flag.
    f.runtime.clear_execution_observer().unwrap();
    f.sent.lock().unwrap().pop().unwrap().complete(Ok(7));
    let DriveResult::Complete(result) = drive(&mut f, &right) else {
        panic!("right completes after detach")
    };
    assert_eq!(result.unwrap().as_i32().unwrap(), 8);
    assert!(!f.runtime.is_quarantined());
    drop((left, right));
    let future = f.invoke("left", &[]);
    let resumed = f.start_future(&future);
    drop(future);
    // `drive` collects while parked, with no observer snapshot rooting `parked_payload`.
    assert!(matches!(drive(&mut f, &resumed), DriveResult::Waiting));
    // Attaching to an already parked root resolves its pinned code before resumption.
    let mut replacement = DebugSession::new(&f.runtime).unwrap();
    let after = replacement
        .add_breakpoint(SourceBreakpoint::at_source_offset(
            f.runtime.select_program(&f.module).unwrap().name.clone(),
            SOURCE.find("reply + 1").unwrap(),
        ))
        .unwrap();
    f.runtime.set_execution_observer(replacement).unwrap();
    f.sent.lock().unwrap().pop().unwrap().complete(Ok(8));
    let DriveResult::Complete(result) = drive(&mut f, &resumed) else {
        panic!("reattached root completes")
    };
    assert_eq!(result.unwrap().as_i32().unwrap(), 9);
    {
        let pause = f
            .runtime
            .execution_observer::<DebugSession>()
            .unwrap()
            .pauses()
            .iter()
            .find(|pause| {
                pause.execution == resumed.execution_id()
                    && pause.reason == DebugPauseReason::Breakpoint(after)
            })
            .expect("reattached root hits the post-await breakpoint")
            .clone();
        let frame = pause.top_frame().unwrap().id;
        assert_eq!(
            pause
                .evaluate_watch(&mut f.runtime, frame, &DebugWatch::Binding("reply".into()))
                .unwrap()
                .as_i32(),
            Some(8)
        );
        let payload = pause
            .evaluate_watch(
                &mut f.runtime,
                frame,
                &DebugWatch::Binding("parked_payload".into()),
            )
            .expect("debug-only local remains available after the await");
        let owner = f.runtime.select_program(&f.module).unwrap();
        assert_eq!(
            ConversionContext::new(&mut f.runtime, &owner)
                .unwrap()
                .decode::<(i32, i32)>(&payload)
                .unwrap(),
            (10, 37)
        );
    }
    f.runtime.clear_execution_observer().unwrap();
    drop(resumed);
    let future = f.invoke("right", &[]);
    let cancelled = f.start_future(&future);
    drop(future);
    assert!(matches!(drive(&mut f, &cancelled), DriveResult::Waiting));
    let late = f.sent.lock().unwrap().pop().unwrap();
    f.runtime
        .set_execution_observer(DebugSession::new(&f.runtime).unwrap())
        .unwrap();
    cancelled.cancel();
    assert!(matches!(
        drive(&mut f, &cancelled),
        DriveResult::Complete(Err(error)) if matches!(error.clone(), ref error if error.kind() == RuntimeErrorKind::Cancelled)
    ));
    assert_eq!(f.cancels.load(Ordering::SeqCst), 1);
    assert_eq!(late.complete(Ok(10)), CompletionStatus::Stale);
    assert!(!f.runtime.is_quarantined());
    f.runtime.clear_execution_observer().unwrap();
    drop(cancelled);
    f.runtime.collect_garbage().unwrap();
    assert_eq!(
        f.runtime.gc_stats().root_registrations,
        baseline.root_registrations
    );
    assert_eq!(f.runtime.gc_stats().objects, baseline.objects);
}
