//! Exercise the actual private-call spills, not a copy of the root map.
use super::*;
use cranelift_codegen::{
    ir::{AbiParam, types},
    isa::Builder as IsaBuilder,
    settings::{self, Configurable, Flags, OptLevel},
};
use kagari_exec::{
    jit::{JitEffectFn, JitImage, origins::Transition},
    roots::{LocalRoots, Point, RootFacts, Run, Usage},
};
use std::sync::Arc;

// Both a short straight-line restore and a disjoint tail requiring
// a clearing loop use the same three definitions and live masks.
fn reader(target: usize, locals: usize) -> JitBody {
    let args = |first, roots| CallArgs {
        deferred: true,
        ref_base: locals as u16,
        roots,
        scalars: ScalarSnapshot {
            first,
            base: 5,
            count: 1,
        },
    };
    let read = |pc, first, dst| Primitive {
        pc,
        kind: InstalledOp::Read(ArrayKind::I32),
        args: args(first, 1),
        result: JitSlot::Scalar(dst),
    };
    let add = |pc, lhs, rhs, dst| Numeric {
        pc,
        op: ScalarOperation::Integer {
            domain: IntegerType::I32,
            op: IntegerBinaryOp::Add,
        },
        lhs: Slot(lhs),
        rhs: Some(Slot(rhs)),
        dst,
    };
    // The middle input dies at handoff. Both the unmodified receiver and
    // its local copy must survive, even though they hold the same pointer.
    let facts = RootFacts {
        map: Arc::new(LocalRoots {
            locals,
            lanes: Box::new([Box::new([
                Run {
                    through: Point::before(1),
                    live: 0b011,
                },
                Run {
                    through: Point::before(4),
                    live: 0b111,
                },
                Run {
                    through: Point::before(6),
                    live: 0b101,
                },
                Run {
                    through: Point::before(8),
                    live: 0b100,
                },
            ])]),
        }),
        usage: {
            let mut usage = vec![
                Usage {
                    reads: 4,
                    writes: 0,
                },
                Usage {
                    reads: 1,
                    writes: 0,
                },
                Usage {
                    reads: 1,
                    writes: 1,
                },
            ];
            usage.resize(locals, Usage::default());
            usage.into()
        },
    };
    JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        ssa: NativeSsa {
            homes: Box::new([
                Scalar(0),
                Root(0),
                Root(1),
                Root(2),
                Scalar(1),
                Scalar(2),
                Scalar(3),
                Scalar(4),
                Scalar(1),
                Scalar(1),
                Scalar(1),
            ]),
            operands: Box::new([0, 1, 0, 1, 2, 0, 1, 0, 3]),
            local_roots: Some(facts),
            ..NativeSsa::default()
        },
        overflow: Default::default(),
        slots: vec![U64, I32, I32, I32, I32],
        param_count: 1,
        ref_count: 2,
        refs: vec![SlotType::Value(buffer(Ty::builtin(BuiltinType::I32))); locals].into(),
        outgoing_refs: 2,
        outgoing_scalars: 1,
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![
                CopyRoot { src: 1, dst: 3 },
                read(2, 0, 4),
                Direct(Box::new(DirectCall {
                    scalar_receiver: false,
                    slot: None,
                    captures: None,
                    pc: 4,
                    target,
                    result: JitSlot::Scalar(5),
                    args: args(2, 2),
                })),
                // Both reads use the same nonzero dynamic offset as before
                // collection. A cached element address still points at old.
                read(6, 5, 6),
                read(8, 7, 7),
                add(10, 4, 5, 8),
                add(11, 8, 6, 9),
                add(12, 9, 7, 10),
            ],
            terminator: Return {
                pc: 13,
                value: JitSlot::Scalar(10),
            },
        }],
    }
}

fn collector() -> JitBody {
    JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        ssa: NativeSsa {
            homes: Box::new([Scalar(0), Root(0), Root(1), Scalar(1)]),
            ..NativeSsa::default()
        },
        overflow: Default::default(),
        slots: vec![U64, I32],
        param_count: 1,
        ref_count: 2,
        refs: vec![SlotType::Value(buffer(Ty::builtin(BuiltinType::I32))); 2].into(),
        outgoing_refs: 0,
        outgoing_scalars: 0,
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![
                Effect {
                    pc: 15,
                    inputs: [JitSlot::Root(1), JitSlot::Root(2), JitSlot::Empty],
                    output: JitSlot::Empty,
                },
                Constant { dst: 3, bits: 1 },
            ],
            terminator: Return {
                pc: 16,
                value: JitSlot::Scalar(3),
            },
        }],
    }
}

type Frame = (u32, CodePart, Transition, usize);

const FRAMES: [Frame; 3] = [
    (2, CodePart::Core, Transition::Effect(15), 0),
    (1, CodePart::Core, Transition::Private(4), 2),
    (0, CodePart::Entry, Transition::Private(4), 2),
];

#[repr(C)]
struct Trace<'a> {
    banks: JitBanks,
    ctx: *mut JitVmCtx,
    image: &'a JitImage,
    fresh: *mut *mut c_void,
    old: *mut c_void,
    moved: *mut c_void,
    last: *mut c_void,
    skip: Option<(CodePart, usize)>,
    frames: Vec<Frame>,
}

// The first frame is the C callback below. Walk only its three known JIT
// callers, cross-checking every span against the actual child linkage.
unsafe extern "C" fn collect(runtime: *mut c_void, pc: usize, mut child: usize) -> i32 {
    // SAFETY: the synchronous callback borrows this trace and live context.
    let trace = unsafe { &mut *runtime.cast::<Trace<'_>>() };
    let ctx = unsafe { &mut *trace.ctx };
    ctx.stop_epoch = ctx.stop_epoch.saturating_add(1);
    if pc != 15 || ctx.frame_roots.is_null() || ctx.frame_roots == trace.banks.roots {
        return JIT_STATUS_ENGINE_FAULT;
    }
    // SAFETY: the effect exposes the youngest core's two initialized inputs.
    let inputs = unsafe { ctx.frame_roots.cast::<[*mut c_void; 2]>().read() };
    if inputs != [trace.old, trace.last] {
        return JIT_STATUS_ENGINE_FAULT;
    }
    for expected in FRAMES {
        if !child.is_multiple_of(16) || child >= ctx.entry_fp {
            return JIT_STATUS_ENGINE_FAULT;
        }
        // SAFETY: the callback and these three JIT frames preserve the two
        // linkage words. No Rust frame is part of the walk.
        let [fp, ret] = unsafe { (child as *const [usize; 2]).read() };
        let Some((owner, site)) = trace.image.return_site(ret) else {
            return JIT_STATUS_ENGINE_FAULT;
        };
        let transition = site.transition;
        let Some(roots) = site.map.offsets(&owner.wide_roots) else {
            return JIT_STATUS_ENGINE_FAULT;
        };
        trace
            .frames
            .push((owner.body, owner.part, transition, roots.clone().count()));
        let sp = child + 16;
        if (owner.body, owner.part, transition, roots.clone().count()) != expected
            || !fp.is_multiple_of(16)
            || fp > ctx.entry_fp
            || fp.checked_sub(sp) != Some(owner.frame_span as usize)
            || (owner.part == CodePart::Entry) != (fp == ctx.entry_fp)
        {
            return JIT_STATUS_ENGINE_FAULT;
        }
        for (index, offset) in roots.enumerate() {
            if !offset.is_multiple_of(8) || offset >= owner.frame_span {
                return JIT_STATUS_ENGINE_FAULT;
            }
            // SAFETY: this aligned slot is inside the suspended caller's
            // frame and the exact return map identifies it as a live root.
            let slot = (sp + offset as usize) as *mut *mut c_void;
            if unsafe { slot.read() } != trace.old {
                return JIT_STATUS_ENGINE_FAULT;
            }
            if trace.skip != Some((owner.part, index)) {
                unsafe { slot.write(trace.moved) };
            }
        }
        child = fp;
    }
    // SAFETY: stop at the Entry linkage without following its saved FP.
    if ctx.stop_pc == 0 || unsafe { (child as *const usize).add(1).read() } != ctx.stop_pc {
        return JIT_STATUS_ENGINE_FAULT;
    }
    // Distinguish stale address reuse from both the old load and the new
    // load. Neither public bank is a source of the relocated references.
    unsafe {
        trace.old.cast::<u64>().add(1).write(97 << 32);
        ctx.frame_roots.write(trace.moved);
    }
    trace.banks.roots = trace.fresh;
    JIT_STATUS_OK
}

// Pass the actual callback FP to Rust without assuming rustc preserves FP.
fn callback(owner: &mut CodeMemory) -> JitEffectFn {
    let module = owner.0.get_mut().unwrap().as_mut().unwrap();
    let mut ctx = module.make_context();
    let pointer = module.target_config().pointer_type();
    ctx.func
        .signature
        .params
        .extend([AbiParam::new(pointer); 2]);
    ctx.func.signature.returns.push(AbiParam::new(types::I32));
    let id = module
        .declare_anonymous_function(&ctx.func.signature)
        .unwrap();
    let mut frontend = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut ctx.func, &mut frontend);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let [runtime, pc] = *b.block_params(entry).first_chunk::<2>().unwrap();
    let fp = b.ins().get_frame_pointer(pointer);
    let sig = abi::import_callback(module, &mut b, [pointer; 3], types::I32);
    let target = b.ins().iconst(pointer, collect as *const () as i64);
    let call = b.ins().call_indirect(sig, target, &[runtime, pc, fp]);
    let status = b.inst_results(call)[0];
    b.ins().return_(&[status]);
    b.seal_all_blocks();
    b.finalize(module.target_config());
    module.define_function(id, &mut ctx).unwrap();
    module.finalize_definitions().unwrap();
    // SAFETY: the definition has the platform effect signature and its
    // owner stays live through all invocations of the compiled image.
    unsafe { mem::transmute::<*const u8, JitEffectFn>(module.get_finalized_function(id)) }
}

#[test]
fn collecting_private_call_reloads_aliases_and_rebuilds_addresses_with_egraph() {
    check_moving(OptLevel::None);
}

#[test]
fn collecting_private_call_reloads_aliases_and_rebuilds_addresses_with_speed() {
    check_moving(OptLevel::Speed);
}

fn check_moving(level: OptLevel) {
    let mut owner = host_module();
    let effect = callback(&mut owner);
    let mut backend = CraneliftBackend::for_host().unwrap();
    if level == OptLevel::Speed {
        let mut flags = settings::builder();
        for flag in backend.isa.flags().iter() {
            flags.set(flag.name, &flag.value_string()).unwrap();
        }
        flags.set("opt_level", "speed").unwrap();
        let isa = IsaBuilder::from_target_isa(backend.isa.as_ref())
            .finish(Flags::new(flags))
            .unwrap();
        backend = CraneliftBackend::from_isa(isa).unwrap();
    }
    // Installed reads select the explicit e-graph pass at None.
    assert!(backend.optimize_jit);
    assert_eq!(backend.isa.flags().opt_level(), level);
    for locals in [3, 24] {
        let image = backend
            .compile_jit(
                &[
                    Some(reader(1, locals)),
                    Some(reader(2, locals)),
                    Some(collector()),
                ],
                JitTargets::Eager(3),
                &CancellationToken::default(),
            )
            .unwrap();
        // Omit each write in isolation, keeping the old buffer valid. Exactly
        // one of the four resumed reads must then see its poisoned payload.
        for skip in [
            None,
            Some((CodePart::Core, 0)),
            Some((CodePart::Core, 1)),
            Some((CodePart::Entry, 0)),
            Some((CodePart::Entry, 1)),
        ] {
            let header =
                (2u64 << 32) | ((ArrayKind::I32 as u64) << 16) | (u64::from(heap::ARRAY) << 8);
            let mut old = [header, 11 << 32];
            let mut moved = [header, 23 << 32];
            let mut last = [header, 41 << 32];
            let old = old.as_mut_ptr().cast();
            let moved = moved.as_mut_ptr().cast();
            let last = last.as_mut_ptr().cast();
            let null = ptr::null_mut();
            let mut roots = vec![null; locals + 2];
            roots[..2].copy_from_slice(&[old, last]);
            let mut fresh = vec![null; locals + 2];
            fresh[..locals].fill(last);
            let mut scalars = [UNWRITTEN; 6];
            let mut trace = Trace {
                banks: JitBanks {
                    roots: roots.as_mut_ptr(),
                    scalars: scalars.as_mut_ptr(),
                    ..Default::default()
                },
                ctx: ptr::null_mut(),
                image: &image,
                fresh: fresh.as_mut_ptr(),
                old,
                moved,
                last,
                skip,
                frames: Vec::with_capacity(FRAMES.len()),
            };
            let mut ctx = isolated_context(ptr::null_mut());
            ctx.capacity = JitCapacity::CURRENT;
            ctx.stack_limit = 0;
            ctx.effect = effect;
            let ctx_ptr = ptr::from_mut(&mut ctx);
            trace.ctx = ctx_ptr;
            unsafe { (*ctx_ptr).runtime = ptr::from_mut(&mut trace).cast() };
            let mut out = UNWRITTEN;
            let entry = image.entry(0).unwrap().select(true);
            // SAFETY: the pinned code, buffers, context and both complete public
            // banks outlive the call, including the simulated collection.
            let status = unsafe { entry.invoke(ctx_ptr, [1_u64].as_ptr(), &mut out) };
            assert_eq!(ctx.stop_epoch, 1);
            assert_eq!(trace.frames, FRAMES, "{skip:?}");
            let expected = 1 + 2 * 11 + if skip.is_some() { 3 * 23 + 97 } else { 4 * 23 };
            assert_eq!(
                (status, ctx.return_pc, out),
                (JIT_STATUS_OK, 13, expected),
                "{skip:?}"
            );
            assert_eq!(ctx.direct_entries, counted_private(2));
            let mut restored = vec![null; locals + 2];
            restored[0] = moved;
            restored[2] = moved;
            if let Some((CodePart::Entry, index)) = skip {
                restored[[0, 2][index]] = old;
            }
            assert_eq!(fresh, restored, "{skip:?}");
            assert_eq!(scalars, [UNWRITTEN; 6]);
        }
    }
}

#[test]
fn framed_hit_without_a_stop_keeps_the_entry_bank_untouched() {
    let mut child = collector();
    child.ssa.homes = Box::new([Scalar(0), Root(0), Root(1), Scalar(1), Root(0)]);
    // A cold static would require an Effect. The ready cell never stops.
    child.blocks[0].instructions[0] = StaticRoot {
        pc: 15,
        slot: Some(0),
        dst: 4,
    };
    const LOCALS: usize = 24;
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[
                Some(reader(1, LOCALS)),
                Some(reader(2, LOCALS)),
                Some(child),
            ],
            JitTargets::Eager(3),
            &CancellationToken::default(),
        )
        .unwrap();
    let header = (2u64 << 32) | ((ArrayKind::I32 as u64) << 16) | (u64::from(heap::ARRAY) << 8);
    let mut array = [header, 11 << 32];
    let value = array.as_mut_ptr().cast();
    let mut roots = [ptr::null_mut(); LOCALS + 2];
    roots[..2].fill(value);
    let mut scalars = [UNWRITTEN; 6];
    let mut banks = JitBanks {
        roots: roots.as_mut_ptr(),
        scalars: scalars.as_mut_ptr(),
        static_roots: &value,
        ..Default::default()
    };
    let mut ctx = isolated_context(ptr::from_mut(&mut banks).cast());
    ctx.capacity = JitCapacity::CURRENT;
    ctx.stack_limit = 0;
    let mut out = UNWRITTEN;
    let entry = image.entry(0).unwrap().select(true);
    // SAFETY: the cell, both banks and the array stay live through return.
    let status = unsafe { entry.invoke(&mut ctx, [1_u64].as_ptr(), &mut out) };
    assert_eq!((status, out, ctx.stop_epoch), (JIT_STATUS_OK, 67, 0));
    assert_eq!(ctx.direct_entries, counted_private(2));
    // This input dies at handoff. Unconditional recovery would clear it.
    assert_eq!(roots[1], value);
}
