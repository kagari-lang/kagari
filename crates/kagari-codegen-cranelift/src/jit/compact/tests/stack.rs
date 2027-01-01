//! Exercise the production Fast call with a real cold outgoing area.
use super::*;
use kagari_codegen::compact::graph::ObjectInput;
use kagari_exec::ids::FunctionRef;
use kagari_exec::jit::{
    Assumption, CallSite, DirectCall,
    JitInstruction::{Call, Direct},
};
use kagari_exec::roots::{LocalRoots, Point, RootFacts, Run, Usage};
use std::{sync::Arc, thread};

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

#[test]
fn standalone_calls_do_not_lower_a_jit_binding_directory() {
    let mut owner = host_module();
    let module = owner.0.get_mut().unwrap().as_mut().unwrap();
    assert!(Plan::direct_heap(module));
    let cancel = CancellationToken::default();
    let mut emit = |slot| {
        let mut caller = body(1, Some(0)).unwrap();
        let Direct(site) = &mut caller.blocks[0].instructions[0] else {
            unreachable!()
        };
        site.slot = slot;
        let input = ObjectInput {
            body: caller,
            has_polls: true,
            guards: Default::default(),
        };
        let (_, code, _) = lower::compile_object_body(module, true, input, &cancel).unwrap();
        assert!(code.buffer.call_sites().next().is_some());
        code.buffer.data().to_vec()
    };
    assert_eq!(emit(None), emit(Some(FunctionRef::new(42))));
}

#[test]
fn cleanup_failure_exits_generated_code_before_committing_success() {
    #[repr(C)]
    #[derive(Default)]
    struct State {
        banks: JitBanks,
        ctx: *mut JitVmCtx,
        released: Option<usize>,
    }

    unsafe extern "C" fn acquire(
        runtime: *mut c_void,
        _: usize,
        _: *const u64,
        _: *mut u64,
    ) -> i32 {
        // SAFETY: the synchronous entry lends the trace and context.
        unsafe { (*(*runtime.cast::<State>()).ctx).guard_len += 1 };
        JIT_STATUS_OK
    }

    unsafe extern "C" fn fail(runtime: *mut c_void, floor: usize) -> i32 {
        // SAFETY: model the terminal status of a caught cleanup panic.
        unsafe { (*runtime.cast::<State>()).released = Some(floor) };
        JIT_STATUS_ENGINE_FAULT
    }

    let mut child = body(1, None).unwrap();
    child.ssa.may_guard = true;
    let mut parent = body(1, Some(0)).unwrap();
    parent.blocks[0].terminator = Return {
        pc: 10,
        value: JitSlot::Scalar(0),
    };
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(child), Some(parent)],
            JitTargets::Eager(2),
            &CancellationToken::default(),
        )
        .unwrap();
    let mut ctx = isolated_context(ptr::null_mut());
    ctx.capacity = JitCapacity::CURRENT;
    ctx.stack_limit = 0;
    ctx.call = acquire;
    ctx.guard_len = 3;
    ctx.release_guards = Some(fail);
    let ctx_ptr = ptr::from_mut(&mut ctx);
    let mut state = State {
        ctx: ctx_ptr,
        ..Default::default()
    };
    let mut out = UNWRITTEN;
    // SAFETY: publish after setup. The trace and argument outlive the entry.
    unsafe { (*ctx_ptr).runtime = ptr::from_mut(&mut state).cast() };
    let status = unsafe {
        image
            .entry(1)
            .unwrap()
            .select(true)
            .invoke(ctx_ptr, [37].as_ptr(), &mut out)
    };
    assert_eq!(state.released, Some(3));
    assert_eq!(
        (status, ctx.return_pc, out),
        (JIT_STATUS_ENGINE_FAULT, usize::MAX, UNWRITTEN)
    );
}

#[repr(C)]
#[derive(Default)]
struct Trace {
    banks: JitBanks,
    visits: Vec<(usize, u64)>,
}

unsafe extern "C" fn stop(runtime: *mut c_void, pc: usize, args: *const u64, _: *mut u64) -> i32 {
    // SAFETY: both routes lend one evaluated scalar and the same trace.
    let trace = unsafe { &mut *runtime.cast::<Trace>() };
    trace.visits.push((pc, unsafe { args.read() }));
    JIT_STATUS_CANCELLED
}

#[test]
fn noncollecting_nested_fallback_restores_the_relocated_ingress() {
    #[repr(C)]
    struct Window {
        banks: JitBanks,
        ctx: *mut JitVmCtx,
        fresh: *mut *mut c_void,
        seen: Option<(usize, u64)>,
    }

    unsafe extern "C" fn resume(
        runtime: *mut c_void,
        pc: usize,
        args: *const u64,
        _: *mut u64,
    ) -> i32 {
        // SAFETY: the private middle frame supplies an evaluated scalar. Model
        // a Runtime stop that reuses the ingress, then renews its root bank.
        let window = unsafe { &mut *runtime.cast::<Window>() };
        if args.is_null() || window.seen.is_some() {
            return JIT_STATUS_ENGINE_FAULT;
        }
        unsafe {
            let ctx = &mut *window.ctx;
            ctx.stop_epoch = ctx.stop_epoch.saturating_add(1);
            window.seen = Some((pc, args.read()));
            window.banks.roots.write(ptr::null_mut());
        }
        window.banks.roots = window.fresh;
        JIT_STATUS_OK
    }

    let mut outer = body(1, Some(1)).unwrap();
    outer.ref_count = 1;
    const LOCALS: usize = 24;
    outer.refs = tag_slots(LOCALS);
    outer.ssa.homes = Box::new([Scalar(0), Root(0)]);
    outer.blocks[0].terminator = Return {
        pc: 10,
        value: JitSlot::Root(1),
    };
    let mut backend = CraneliftBackend::for_host().unwrap();
    backend.optimize_jit = false;
    // No live continuation inputs. Even an empty map must retire a
    // stale address in the replacement bank before the next operation.
    let mut dead = outer.clone();
    dead.blocks[0].terminator = Return {
        pc: 10,
        value: JitSlot::Empty,
    };
    for (body, live) in [(&mut outer, 1), (&mut dead, 0)] {
        let mut usage = vec![Usage::default(); LOCALS];
        usage[0].reads = live as u32;
        body.ssa.local_roots = Some(RootFacts {
            map: Arc::new(LocalRoots {
                locals: LOCALS,
                lanes: Box::new([Box::new([Run {
                    through: Point::after(10),
                    live,
                }])]),
            }),
            usage: usage.into(),
        });
    }
    // Recursive but allocation-free: the cold frame cannot be prepaid.
    let image = backend
        .compile_jit(
            &[
                body(LARGE, Some(0)),
                body(1, Some(0)),
                Some(outer),
                Some(dead),
            ],
            JitTargets::Eager(4),
            &CancellationToken::default(),
        )
        .unwrap();
    for (index, initial) in [(2, 0), (2, u64::MAX - 1), (2, u64::MAX), (3, 0)] {
        let tag = ptr::without_provenance_mut(3);
        let mut old = [ptr::null_mut(); LOCALS];
        old[0] = tag;
        let mut fresh = [ptr::without_provenance_mut(5); LOCALS];
        let mut scalars = [37, 0];
        let mut window = Window {
            banks: JitBanks {
                roots: old.as_mut_ptr(),
                scalars: scalars.as_mut_ptr(),
                ..Default::default()
            },
            ctx: ptr::null_mut(),
            fresh: fresh.as_mut_ptr(),
            seen: None,
        };
        let mut ctx = isolated_context(ptr::null_mut());
        ctx.stop_epoch = initial;
        ctx.call = resume;
        ctx.capacity = JitCapacity::CURRENT;
        ctx.stack_limit = ptr::from_ref(&ctx).addr() - 64 * 1024;
        let ctx_ptr = ptr::from_mut(&mut ctx);
        window.ctx = ctx_ptr;
        // SAFETY: publish the window only after completing setup.
        unsafe { (*ctx_ptr).runtime = ptr::from_mut(&mut window).cast() };
        let entry = image.entry(index).unwrap().select(true);
        let mut out = UNWRITTEN;
        // SAFETY: both banks and the scalar arguments remain live through return.
        let status = unsafe { entry.invoke(ctx_ptr, scalars.as_ptr(), &mut out) };
        assert_eq!(status, JIT_STATUS_OK);
        assert_eq!(ctx.direct_entries, counted_private(1));
        assert_eq!(window.seen, Some((4, 37)));
        assert_eq!(old, [ptr::null_mut(); LOCALS]);
        assert_eq!(fresh[0], if index == 2 { tag } else { ptr::null_mut() });
        assert!(fresh[1..].iter().all(|v| v.is_null()));
        assert_eq!(ctx.stop_epoch, initial.saturating_add(1));
    }
}

#[test]
fn a_large_cold_frame_is_refused_before_entry_without_blocking_a_small_sibling() {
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
            JitTargets::Eager(4),
            &CancellationToken::default(),
        )
        .unwrap();
    assert!(image.checks_stack());
    assert!(image.entry(0).unwrap().select(true).stack_bytes() >= usize::from(LARGE) * 8);
    // Positive control on the test thread: the same edge must really enter
    // the large prologue and reach the far end of its cold argument area.
    let mut trace = Trace::default();
    let mut ctx = isolated_context(ptr::from_mut(&mut trace).cast());
    ctx.call = stop;
    ctx.capacity = JitCapacity::CURRENT;
    ctx.stack_limit = ptr::from_ref(&ctx).addr() - 512 * 1024;
    let mut out = UNWRITTEN;
    let entry = image.entry(2).unwrap().select(true);
    // SAFETY: the ordinary test thread has space for the 192 KiB frame,
    // its probes and the callback. The only input is the scalar below.
    let status = unsafe { entry.invoke(&mut ctx, [37].as_ptr(), &mut out) };
    assert_eq!((status, out), (JIT_STATUS_CANCELLED, UNWRITTEN));
    assert_eq!(ctx.direct_entries, counted_private(1));
    assert_eq!(trace.visits, [(9, 37)]);

    thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let input = [37];
            for (caller, expected, children) in [(2, (4, 37), 0), (3, (9, 37), 1)] {
                let entry = image.entry(caller).unwrap().select(true);
                assert!(entry.stack_bytes() < 4096);
                let mut trace = Trace::default();
                let mut ctx = isolated_context(ptr::from_mut(&mut trace).cast());
                ctx.call = stop;
                ctx.capacity = JitCapacity::CURRENT;
                // Model 64 KiB usable after the embedding and helper reserves.
                ctx.stack_limit = ptr::from_ref(&ctx).addr() - 64 * 1024;
                let mut out = UNWRITTEN;
                // SAFETY: both small callers fit. Each route lends the callback
                // one stack word; no scalar or root bank is installed.
                let status = unsafe { entry.invoke(&mut ctx, input.as_ptr(), &mut out) };
                assert_eq!((status, out), (JIT_STATUS_CANCELLED, UNWRITTEN));
                assert_eq!(ctx.return_pc, usize::MAX);
                assert_eq!(ctx.direct_entries, counted_private(children));
                assert_eq!(trace.visits, [expected]);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn rejected_root_can_still_supply_a_private_core_to_a_larger_proof() {
    let cancel = CancellationToken::default();
    let mut backend = CraneliftBackend::for_host().unwrap();
    backend.optimize_jit = false;
    // The 33-edge ring exceeds a one-edge root's budget. Two distinct
    // private edges give the parent room for the entire ring.
    let mut parent = body(1, Some(1)).unwrap();
    let mut second = parent.blocks[0].instructions[0].clone();
    let Direct(call) = &mut second else {
        unreachable!()
    };
    call.target = 2;
    call.pc = 7;
    parent.blocks[0].instructions.push(second);
    let mut input = vec![Some(parent)];
    input.extend((1..=33).map(|i| body(1, Some(i % 33 + 1))));
    let image = backend
        .compile_jit(&input, JitTargets::Eager(2), &cancel)
        .unwrap();
    assert!(image.entry(0).unwrap().has_current());
    assert!(!image.entry(1).unwrap().has_current());
    assert!(image.entry(1).unwrap().leaf().is_none());
    assert!(image.core(1).is_some());
    assert!(image.entry(2).is_none());
    assert_eq!(
        image.code_bytes(),
        image
            .functions()
            .iter()
            .map(|f| f.bytes as usize)
            .sum::<usize>()
    );
    assert!(
        image
            .functions()
            .iter()
            .all(|f| f.valid_stack_maps() && (f.body != 1 || f.part != CodePart::Adapter))
    );
    let mut ring = (0..33)
        .map(|i| body(1, Some((i + 1) % 33)))
        .collect::<Vec<_>>();
    let eager = backend
        .compile_jit(&ring, JitTargets::Eager(1), &cancel)
        .unwrap();
    assert!(!eager.entry(0).unwrap().has_current());
    assert!(eager.cores().is_empty());
    let skip = backend
        .compile_jit(&ring, JitTargets::Worker, &cancel)
        .unwrap();
    assert!(skip.is_proof_skipped());
    assert_eq!((skip.entry_count(), skip.code_bytes()), (0, 0));
    let exact = backend
        .compile_jit(&ring, JitTargets::Exact, &cancel)
        .unwrap();
    assert!(exact.entry(0).unwrap().has_current());
    assert!(eager.code_bytes() < exact.code_bytes());
    assert!(!exact.entry(0).unwrap().allows_retained_current());

    // Keep every input but break the closing private edge. The worker
    // must emit the full 32-edge chain, not just a standalone fallback.
    ring[32] = body(1, None);
    let accepted = backend
        .compile_jit(&ring, JitTargets::Worker, &cancel)
        .unwrap();
    assert!(!accepted.is_proof_skipped());
    assert_eq!(accepted.entry_count(), 1);
    assert!(accepted.entry(0).unwrap().has_current());
    for i in 0..32 {
        assert_eq!(
            accepted.assumptions(i).unwrap(),
            [Assumption::Private((i + 1) as u32)]
        );
    }
    assert!(accepted.core(32).unwrap().assumptions.is_empty());
}
