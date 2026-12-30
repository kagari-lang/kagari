//! Exercise the production Fast call with a real cold outgoing area.
use super::*;
use kagari_exec::jit::{
    CallSite, DirectCall,
    JitInstruction::{Call, Direct},
};
use std::thread;

const LARGE: u16 = 24 * 1024;

fn body(outgoing: u16, target: Option<usize>) -> Option<JitBody> {
    let args = CallArgs {
        scalars: ScalarSnapshot {
            first: 0,
            base: outgoing,
            count: 1,
        },
        ..Default::default()
    };
    let call = match target {
        Some(target) => Direct(Box::new(DirectCall {
            scalar_receiver: false,
            slot: None,
            captures: None,
            pc: 4,
            target,
            result: JitSlot::Empty,
            args,
        })),
        None => Call(CallSite {
            pc: 9,
            target: CallTarget::Native(0),
            args,
            self_tail: false,
            result: JitSlot::Empty,
        }),
    };
    Some(JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        ssa: NativeSsa {
            operands: Box::new([0]),
            ..scalars(&[0])
        },
        overflow: Default::default(),
        slots: vec![I64],
        param_count: 1,
        ref_count: 0,
        refs: Box::new([]),
        outgoing_refs: 0,
        outgoing_scalars: usize::from(outgoing),
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![call],
            terminator: Return {
                pc: 10,
                value: JitSlot::Empty,
            },
        }],
    })
}

#[repr(C)]
#[derive(Default)]
struct Trace {
    banks: JitBanks,
    visits: Vec<(usize, u64, usize)>,
}

unsafe extern "C" fn stop(runtime: *mut c_void, pc: usize, args: *const u64, _: *mut u64) -> i32 {
    // SAFETY: both routes lend one evaluated scalar and the same trace.
    let trace = unsafe { &mut *runtime.cast::<Trace>() };
    trace
        .visits
        .push((pc, unsafe { args.read() }, trace.banks.pending));
    JIT_STATUS_CANCELLED
}

#[test]
fn a_large_cold_frame_is_refused_before_publication_without_blocking_a_small_sibling() {
    let mut backend = CraneliftBackend::for_host().unwrap();
    backend.optimize_jit = false;
    let image = backend
        .compile_jit(
            &[
                body(LARGE, None),
                body(1, None),
                body(1, Some(0)),
                body(1, Some(1)),
            ],
            4,
            &CancellationToken::default(),
        )
        .unwrap();
    assert!(image.checks_stack());
    assert!(image.entry(0).unwrap().select(true).stack_bytes() >= usize::from(LARGE) * 8);
    thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let mut storage = vec![0; usize::from(LARGE) + 2];
            storage[0] = 37;
            for (caller, expected, site) in [(2, (4, 37, 0), u32::MAX), (3, (9, 37, 1), 4)] {
                let entry = image.entry(caller).unwrap().select(true);
                assert!(entry.stack_bytes() < 4096);
                let mut pc = u32::MAX;
                let mut trace = Trace::default();
                trace.banks.sites = &mut pc;
                trace.banks.scalars = storage.as_mut_ptr();
                trace.banks.staged = storage.as_mut_ptr().wrapping_add(1);
                let mut ctx = isolated_context(ptr::from_mut(&mut trace).cast());
                ctx.call = stop;
                ctx.finish = Some(finish);
                ctx.capacity = JitCapacity::available(1, 1, [0, u32::from(LARGE) + 1]);
                // Model 64 KiB usable after the embedding and helper reserves.
                // Both children fit the packed lanes; only the small one fits SP.
                ctx.stack_limit = ptr::from_ref(&pc).addr() - 64 * 1024;
                let mut out = UNWRITTEN;
                // SAFETY: the small public callers fit the thread, and the banks
                // and pending slot cover either child. The callback stops once.
                let status = unsafe { entry.invoke(&mut ctx, storage.as_ptr(), &mut out) };
                assert_eq!((status, out, pc), (JIT_STATUS_CANCELLED, UNWRITTEN, site));
                assert_eq!(trace.visits, [expected]);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
