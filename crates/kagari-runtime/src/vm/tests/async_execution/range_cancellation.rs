use super::{compile, function, link_core_fixture};
use crate::vm::{
    Argument, CallFrame, Execution, Fault, GcHeap, RuntimeLimits, Scratch, StaticCells, Value,
    tests::assert_idle,
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_mir::passes::OptLevel;

const SOURCE: &str =
    include_str!("../../../../tests/fixtures/compact-kernel-range-cancellation.kgr");

#[test]
fn range_cancellation_observes_only_taken_transfers_even_at_max() {
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Debug, OptLevel::Release] {
        let product = compile(
            "compact-kernel-range-cancellation.kgr",
            SOURCE,
            level,
            &cancel,
        );
        let [open, closed] = ["open", "closed"].map(|name| function(&product, name).1);
        let image = link_core_fixture(product, &cancel);
        let max = i32::MAX as u64;
        for (target, args, expected) in [
            (&open, [3, 3], 11),
            (&open, [max - 1, max], 11),
            (&closed, [3, 2], 22),
            (&closed, [max, max], 22),
            (&closed, [max - 1, max], 22),
        ] {
            let entry = image.function_ref(target).unwrap();
            let body = image.revision.function(entry).unwrap();
            // Compare with the actual dynamic transfers. Even an exit can be a JumpBack,
            // while a fused loop that falls through must never poll.
            let run = |request: bool| {
                let token = CancellationToken::default();
                let mut path = Vec::new();
                let mut observe = |_: &mut GcHeap, _: &mut Scratch, frame: CallFrame, opcode| {
                    if request && path.is_empty() {
                        token.cancel();
                    }
                    assert!(path.len() < 256);
                    path.push((body.word_pc(frame.pc), opcode));
                };
                let mut scratch = Scratch::default();
                let result = Execution {
                    actor_data: &mut Default::default(),
                    conversion_limits: Default::default(),
                    native: None,
                    observation: None,
                    tasks: None,
                    image: &image.revision,
                    scratch: &mut scratch,
                    heap: &mut GcHeap::new(),
                    statics: &mut StaticCells::default(),
                    limits: RuntimeLimits::default(),
                    cancel: &token,
                    host: None,
                    #[cfg(feature = "debugger")]
                    debugger: None,
                    before_instruction: Some(&mut observe),
                }
                .run(entry, &args.map(Argument::Scalar));
                assert_idle(&scratch);
                (path, result)
            };
            let (path, baseline) = run(false);
            assert!(matches!(baseline.unwrap(), Value::Scalar(value) if value == expected));
            let edge = path.windows(2).position(|pair| {
                let (pc, opcode) = pair[0];
                matches!(opcode, Opcode::JumpBack | Opcode::JumpBackLong)
                    || opcode.loop_control().is_some() && pair[1].0 <= pc
            });
            let (observed, result) = run(true);
            if let Some(index) = edge.filter(|_| EXECUTION_CANCELLATION) {
                let Err(error) = result else {
                    panic!("missed taken edge in {path:?}")
                };
                assert!(matches!(error.fault, Fault::Cancelled));
                assert_eq!(error.location.unwrap().pc, path[index].0);
                assert_eq!(observed, &path[..=index]);
            } else {
                assert_eq!(observed, path);
                assert!(matches!(result.unwrap(), Value::Scalar(value) if value == expected));
            }
        }
    }
}
