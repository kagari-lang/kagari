use super::*;
use kagari_exec::{
    inline::{Input, Right, ScalarExpr, Step},
    jit::{InlineArgs, InlineBody, InlineCall, JitInstruction::Inline},
};

#[test]
fn compact_jit_scalar_leaf_polls_once_on_the_selected_route() {
    let mut sources = [0; InlineCall::MAX_ARGS];
    sources[..3].copy_from_slice(&[0, 1, 2]);
    let site = InlineCall {
        pc: 42,
        args: InlineArgs::Snapshot { sources, count: 3 },
        depth: 1,
        slots: 3,
        body: InlineBody::Scalar {
            result: 0,
            value: ScalarExpr::Single(Step::Numeric {
                op: ScalarOperation::Integer {
                    domain: IntegerType::I32,
                    op: IntegerBinaryOp::Add,
                },
                lhs: Input::Param(0),
                rhs: Some(Right::Input(Input::Param(1))),
            }),
        },
    };
    let mut owner = host_module();
    let [entry] = compile(
        &mut owner,
        [JitBody {
            overflow: Default::default(),
            slots: vec![I32; 3],
            param_count: 3,
            outgoing_scalars: 3,
            blocks: vec![JitBlock {
                instructions: vec![Inline(Box::new(site))],
                terminator: Return {
                    pc: 44,
                    value: Some(0),
                },
            }],
        }],
    );
    let called = instruction(42);
    let (outcome, trace) = invoke_call(entry, &[3, 4, 5], CallReply::Scalar(99), Some(called));
    assert!(trace.calls.is_empty());
    if EXECUTION_CANCELLATION {
        assert_eq!(outcome, (JIT_STATUS_CANCELLED, UNWRITTEN));
        assert_eq!(trace.polls.sites, [called]);
        let (outcome, trace) = invoke_call(entry, &[3, 4, 5], CallReply::Scalar(99), None);
        assert_eq!(outcome, (JIT_STATUS_OK, 7));
        assert!(trace.calls.is_empty());
        assert_eq!(trace.polls.sites, [called]);
    } else {
        assert_eq!(outcome, (JIT_STATUS_OK, 7));
        assert!(trace.polls.sites.is_empty());
    }

    // Overflow replays the unmodified snapshot. The callback alone polls
    // and owns the outcome, here a recognizable stand-in for the callee.
    let args = [i32::MAX as u64, 1, 5];
    let (outcome, trace) = invoke_call(entry, &args, CallReply::Scalar(99), None);
    assert_eq!(trace.calls, [(42, args)]);
    assert_eq!(trace.polls.sites, [called]);
    assert_eq!(outcome, (JIT_STATUS_OK, 99));
}
