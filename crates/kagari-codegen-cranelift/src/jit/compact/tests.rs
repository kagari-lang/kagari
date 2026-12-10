use super::{compact_isa, lower};
use crate::{CraneliftBackend, jit::CodeMemory};
use cranelift_codegen::settings::ProbestackStrategy;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::default_libcall_names;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::{
        compact_native_call::overflow_status,
        native_call::{JIT_STATUS_CANCELLED, JIT_STATUS_OK},
        representation::ValueType::{F64, I64},
    },
    jit::{
        JitEntryFn, JitVmCtx, ScalarBody,
        ScalarInstruction::{Binary, Constant, Copy, Poll},
        ScalarOperand::Slot,
    },
    operations::BinaryOp,
};
use std::{ffi::c_void, mem, ptr, sync::Mutex};

const UNWRITTEN: u64 = 0xfeed_face_feed_face;

struct PollTrace {
    pcs: Vec<usize>,
    stop_at: Option<usize>,
}

unsafe extern "C" fn trace_poll(runtime: *mut c_void, pc: usize) -> i32 {
    // SAFETY: `invoke` lends this call its exclusive trace state.
    let trace = unsafe { &mut *runtime.cast::<PollTrace>() };
    trace.pcs.push(pc);
    if trace.stop_at == Some(pc) {
        JIT_STATUS_CANCELLED
    } else {
        JIT_STATUS_OK
    }
}

fn invoke(entry: JitEntryFn, args: &[u64], stop_at: Option<usize>) -> (i32, u64, Vec<usize>) {
    let mut trace = PollTrace {
        pcs: Vec::new(),
        stop_at,
    };
    let mut context = JitVmCtx {
        runtime: ptr::from_mut(&mut trace).cast(),
        poll: trace_poll,
    };
    let mut out = UNWRITTEN;
    // SAFETY: test bodies have matching arguments, and their code owner and all
    // invocation storage live through the call. Their frames fit the test stack.
    let status = unsafe { entry(&mut context, args.as_ptr(), &mut out) };
    (status, out, trace.pcs)
}

#[test]
fn compact_jit_uses_the_host_abi_and_leaves_output_untouched_on_fault() {
    let backend = CraneliftBackend::for_host().unwrap();
    let isa = compact_isa(&backend.isa).unwrap();
    if cfg!(windows) {
        assert!(isa.flags().enable_probestack());
        assert_eq!(
            isa.flags().probestack_strategy(),
            ProbestackStrategy::Inline
        );
        assert!(!backend.isa.flags().enable_probestack());
    }
    let jit = JITBuilder::with_isa(isa, default_libcall_names());
    let mut owner = CodeMemory(Mutex::new(Some(JITModule::new(jit))));
    let module = owner.0.get_mut().unwrap().as_mut().unwrap();
    let cancel = CancellationToken::default();
    let (integer, _) = lower::define(
        module,
        &ScalarBody {
            slots: vec![I64, I64],
            param_count: 2,
            instructions: vec![
                Poll { pc: 3 },
                Binary {
                    pc: 9,
                    op: BinaryOp::Add,
                    dst: 0,
                    lhs: 0,
                    rhs: Slot(1),
                },
            ],
            return_pc: 12,
            result: Some(0),
        },
        &cancel,
    )
    .unwrap();
    let (float, _) = lower::define(
        module,
        &ScalarBody {
            slots: vec![F64, F64, F64, F64],
            param_count: 2,
            instructions: vec![
                Copy { dst: 2, src: 0 },
                Constant {
                    dst: 3,
                    bits: 0.5f64.to_bits(),
                },
                Binary {
                    pc: 4,
                    op: BinaryOp::Sub,
                    dst: 2,
                    lhs: 2,
                    rhs: Slot(1),
                },
                Binary {
                    pc: 5,
                    op: BinaryOp::Mul,
                    dst: 2,
                    lhs: 2,
                    rhs: Slot(3),
                },
                Binary {
                    pc: 6,
                    op: BinaryOp::Add,
                    dst: 2,
                    lhs: 2,
                    rhs: Slot(3),
                },
            ],
            return_pc: 7,
            result: Some(2),
        },
        &cancel,
    )
    .unwrap();
    module.finalize_definitions().unwrap();
    let entry = |id| {
        let code = module.get_finalized_function(id);
        // SAFETY: `define` emitted the exact host JIT entry ABI into `code`.
        unsafe { mem::transmute::<*const u8, JitEntryFn>(code) }
    };

    let integer = entry(integer);
    let args = [(-20i64) as u64, 2];
    assert_eq!(
        invoke(integer, &args, None),
        (JIT_STATUS_OK, (-18i64) as u64, vec![3, 12])
    );
    assert_eq!(
        invoke(integer, &args, Some(12)),
        (JIT_STATUS_CANCELLED, UNWRITTEN, vec![3, 12])
    );
    assert_eq!(
        invoke(integer, &[i64::MAX as u64, 1], Some(12)),
        (overflow_status(9).unwrap(), UNWRITTEN, vec![3])
    );

    let float = entry(float);
    assert_eq!(
        invoke(float, &[6.5f64.to_bits(), 8.0f64.to_bits()], None),
        (JIT_STATUS_OK, (-0.25f64).to_bits(), vec![7])
    );
}
