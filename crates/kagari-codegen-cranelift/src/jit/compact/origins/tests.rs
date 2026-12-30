use super::*;
use crate::{
    host_isa,
    jit::compact::{abi, compact_isa},
};
use cranelift_codegen::{
    Context,
    control::ControlPlane,
    ir::{AbiParam, InstBuilder, MemFlagsData, StackSlotData, StackSlotKind, types::I64},
    isa::{Builder as IsaBuilder, CallConv},
    settings::{self, Configurable, Flags, OptLevel},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Module, default_libcall_names};
use kagari_base::cancellation::CancellationToken;

fn module(speed: bool) -> JITModule {
    let mut isa = host_isa(true).unwrap();
    if speed {
        let mut settings = settings::builder();
        for flag in isa.flags().iter() {
            settings.set(flag.name, &flag.value_string()).unwrap();
        }
        settings.set("opt_level", "speed").unwrap();
        isa = IsaBuilder::from_target_isa(isa.as_ref())
            .finish(Flags::new(settings))
            .unwrap();
    }
    let isa = compact_isa(&isa).unwrap();
    assert!(isa.flags().preserve_frame_pointers());
    JITModule::new(JITBuilder::with_isa(isa, default_libcall_names()))
}

fn define(
    module: &mut JITModule,
    maps: &mut Maps,
    params: usize,
    convention: CallConv,
    build: impl FnOnce(&mut FunctionBuilder, &mut Maps, &mut JITModule),
) -> FuncId {
    let mut ctx = module.make_context();
    ctx.func.signature.call_conv = convention;
    ctx.func.signature.params.resize(params, AbiParam::new(I64));
    ctx.func.signature.returns.push(AbiParam::new(I64));
    let id = module
        .declare_anonymous_function(&ctx.func.signature)
        .unwrap();
    let mut frontend = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut ctx.func, &mut frontend);
    let block = b.create_block();
    b.append_block_params_for_function_params(block);
    b.switch_to_block(block);
    build(&mut b, maps, module);
    b.seal_all_blocks();
    b.finalize(module.target_config());
    if module.isa().flags().opt_level() == OptLevel::None {
        // Same preconditions as the selective pass in lower_context.
        ctx.flowgraph();
        ctx.eliminate_unreachable_code(module.isa()).unwrap();
        ctx.remove_constant_phis(module.isa()).unwrap();
        ctx.func.dfg.resolve_all_aliases();
        ctx.egraph_pass(module.isa(), &mut ControlPlane::default())
            .unwrap();
    }
    abi::emit(module, &mut ctx, id, &mut Output::Image(maps), Part::Entry).unwrap();
    id
}

#[test]
fn active_frames_match_exact_return_pcs_and_machine_homes() {
    let baseline = host_isa(false).unwrap();
    assert!(!baseline.flags().preserve_frame_pointers());
    let platform = baseline.default_call_conv();
    for speed in [false, true] {
        for callee in [platform, CallConv::Fast] {
            check_active_frame(speed, platform, callee);
        }
    }
}

fn check_active_frame(speed: bool, platform: CallConv, callee: CallConv) {
    let mut module = module(speed);
    let mut maps = Maps::default();
    let flags = MemFlagsData::trusted();
    // Observe the actual saved FP and return word from a second generated
    // frame, independent of both the call-site and stack-map tables.
    let child = define(&mut module, &mut maps, 10, callee, |b, _, _| {
        let args = b.block_params(b.current_block().unwrap());
        let (out, bank, value) = (args[0], args[1], args[9]);
        let fp = b.ins().get_frame_pointer(I64);
        let parent = b.ins().load(I64, flags, fp, 0);
        let ret = b.ins().load(I64, flags, fp, 8);
        b.ins().store(flags, parent, out, 0);
        b.ins().store(flags, value, bank, 16);
        b.ins().return_(&[ret]);
    });
    maps.body = 3;
    maps.runtime_body = 71;
    let caller = define(&mut module, &mut maps, 2, platform, |b, maps, module| {
        let args = b.block_params(b.current_block().unwrap());
        let (out, callback) = (args[0], args[1]);
        let target = module.declare_func_in_func(child, b.func);
        let sig = b.func.dfg.ext_funcs[target].signature;
        let bank = b.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            24 * 1024,
            3,
        ));
        let tail = b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
        let fp = b.ins().get_frame_pointer(I64);
        let sp = b.ins().get_stack_pointer(I64);
        let base = b.ins().stack_addr(I64, bank, 0);
        let flag = b.ins().stack_addr(I64, tail, 0);
        for (at, value) in [(8, fp), (16, sp), (24, base), (32, flag)] {
            b.ins().store(flags, value, out, at);
        }
        let initial = b.ins().iconst(I64, 0);
        b.ins().store(flags, initial, base, 0);
        b.ins().store(flags, initial, base, 16);
        b.ins().store(flags, initial, flag, 0);
        for (i, site) in [
            Transition::Adapter,
            Transition::Private(3),
            Transition::Poll(5),
            Transition::Call(7),
            Transition::ForLoopBackEdge(9),
            Transition::Effect(11),
        ]
        .into_iter()
        .enumerate()
        {
            let mut args = [initial; 10];
            args[0] = out;
            args[1] = base;
            args[9] = b.ins().iconst(I64, 42 + i as i64);
            let call = if i < 2 {
                let call = b.ins().call(target, &args);
                maps.direct(b.func, call, Some(site), child, false);
                call
            } else {
                let call = b.ins().call_indirect(sig, callback, &args);
                maps.tag(b.func, call, site);
                call
            };
            match site {
                Transition::Private(_) | Transition::Effect(_) => {
                    maps.safepoint(b.func, call, &[(bank, 16), (bank, 0)], Some(tail));
                }
                Transition::Call(_) => maps.safepoint(b.func, call, &[], Some(tail)),
                _ => {}
            }
            let ret = b.inst_results(call)[0];
            b.ins().store(flags, ret, out, 40 + i as i32 * 8);
        }
        let updated = b.ins().load(I64, flags, base, 16);
        b.ins().return_(&[updated]);
    });
    let cancel = CancellationToken::default();
    let peaks = maps.stack.solve(&cancel).unwrap();
    module.finalize_definitions().unwrap();
    let address = |id| module.get_finalized_function(id);
    // SAFETY: both definitions and their finalized bytes belong to module.
    unsafe { maps.stack.verify(address, &cancel).unwrap() };
    let functions = maps.resolve(|id| address(id).addr());
    let owner = &functions[1];
    assert_eq!((owner.body, owner.runtime_body), (3, 71));
    let mut observed = [0usize; 11];
    // SAFETY: the public platform signature takes two pointers and returns
    // one word. The trace has room for all writes and the child is live.
    let entry: unsafe extern "C" fn(*mut usize, *const u8) -> usize =
        unsafe { mem::transmute(address(caller)) };
    assert_eq!(unsafe { entry(observed.as_mut_ptr(), address(child)) }, 47);
    let [parent, fp, sp, bank, tail, pcs @ ..] = observed;
    assert_eq!(parent, fp);
    assert!(fp - sp >= 24 * 1024);
    assert!(peaks[caller.as_u32() as usize] as usize > fp - sp + 16);
    assert_eq!(owner.returns.len(), pcs.len());
    assert_eq!(owner.stack_maps.len(), 4);
    for (i, pc) in pcs.into_iter().enumerate() {
        assert_eq!(owner.start + owner.returns[i].offset as usize, pc);
        assert!(owner.stack_map(pc - 1).is_none());
        if matches!(i, 2 | 4) {
            assert!(owner.stack_map(pc).is_none());
            continue;
        }
        let map = owner.stack_map(pc).unwrap();
        assert_eq!(map.span as usize, fp - sp);
        assert_eq!(map.tail, (i != 0).then_some((tail - sp) as u32));
        if matches!(i, 1 | 5) {
            assert_eq!(&*map.roots, &[(bank - sp) as u32, (bank + 16 - sp) as u32]);
        } else {
            assert!(map.roots.is_empty());
        }
    }
    // SAFETY: neither function is invoked again.
    unsafe { module.free_memory() };
}

fn sample(
    module: &JITModule,
    site: Transition,
    register: impl FnOnce(&mut Maps, &mut ir::Function, ir::Inst, ir::StackSlot),
) -> (Maps, Context) {
    let mut maps = Maps::default();
    let mut ctx = module.make_context();
    let mut frontend = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut ctx.func, &mut frontend);
    let block = b.create_block();
    b.switch_to_block(block);
    let slot = b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
    let sig = b.import_signature(module.make_signature());
    let ptr = b.ins().iconst(I64, 0);
    let call = b.ins().call_indirect(sig, ptr, &[]);
    maps.tag(b.func, call, site);
    register(&mut maps, b.func, call, slot);
    b.ins().return_(&[]);
    b.seal_all_blocks();
    b.finalize(module.target_config());
    ctx.compile(module.isa(), &mut ControlPlane::default())
        .unwrap();
    (maps, ctx)
}

#[test]
fn reject_missing_extra_duplicate_and_invalid_registrations() {
    let module = module(false);
    let reject = |(mut maps, ctx): (Maps, Context), message: &str| {
        let code = ctx.compiled_code().unwrap();
        let reach = abi::bounds(code, module.isa().flags(), None).unwrap();
        let error = maps
            .record(FuncId::from_u32(0), code, &ctx.func, Part::Entry, reach)
            .unwrap_err();
        assert_eq!(error.diagnostics[0].message, message);
    };
    let inventory = "incorrect Compact safepoint inventory";
    let invalid = "invalid Compact call or safepoint registration";
    let site = Transition::Effect(0);
    reject(sample(&module, site, |_, _, _, _| {}), inventory);
    reject(
        sample(&module, Transition::Poll(0), |m, f, call, _| {
            m.safepoint(f, call, &[], None);
        }),
        inventory,
    );
    reject(
        sample(&module, site, |m, f, call, _| {
            m.safepoint(f, call, &[], None);
            m.safepoint(f, call, &[], None);
        }),
        invalid,
    );
    reject(
        sample(&module, site, |m, f, call, slot| {
            m.safepoint(f, call, &[(slot, u32::MAX)], None);
        }),
        invalid,
    );
    reject(
        sample(&module, site, |m, f, call, slot| {
            f.sized_stack_slots[slot].size = 1;
            m.safepoint(f, call, &[], Some(slot));
        }),
        invalid,
    );
    reject(
        sample(&module, site, |m, f, call, slot| {
            m.safepoint(f, call, &[(slot, 1)], None);
        }),
        "invalid Compact stack map home",
    );
    reject(
        sample(&module, site, |m, f, call, slot| {
            m.safepoint(f, call, &[(slot, 8), (slot, 8)], None);
        }),
        "mismatched Compact user stack map",
    );
    reject(
        sample(&module, site, |m, f, call, slot| {
            m.safepoint(f, call, &[(slot, 0)], Some(slot));
        }),
        "mismatched Compact user stack map",
    );
    reject(
        sample(&module, site, |m, f, call, slot| {
            m.safepoint(f, call, &[], None);
            f.dfg.append_user_stack_map_entry(
                call,
                ir::UserStackMapEntry {
                    slot,
                    offset: 0,
                    ty: I64,
                },
            );
        }),
        "unexpected Compact user stack map",
    );
}

#[test]
fn a_surviving_call_cannot_lose_its_post_call_tag() {
    for speed in [false, true] {
        let module = module(speed);
        let (mut maps, ctx) = sample(&module, Transition::Call(3), |maps, f, call, _| {
            maps.safepoint(f, call, &[], None);
            f.debug_tags.set(call, []);
        });
        let code = ctx.compiled_code().unwrap();
        assert_eq!(code.buffer.call_sites().count(), 1);
        let reach = abi::bounds(code, module.isa().flags(), None).unwrap();
        let error = maps
            .record(FuncId::from_u32(0), code, &ctx.func, Part::Entry, reach)
            .unwrap_err();
        assert_eq!(
            error.diagnostics[0].message,
            "unaudited Compact machine call"
        );
    }
}

#[test]
fn optimized_away_calls_do_not_require_phantom_return_pcs() {
    for speed in [false, true] {
        let mut module = module(speed);
        let mut maps = Maps::default();
        let platform = module.isa().default_call_conv();
        define(&mut module, &mut maps, 1, platform, |b, maps, module| {
            let target = b.block_params(b.current_block().unwrap())[0];
            let sig = b.import_signature(module.make_signature());
            let call = b.ins().call_indirect(sig, target, &[]);
            maps.tag(b.func, call, Transition::Call(3));
            maps.safepoint(b.func, call, &[], None);
            b.ins().return_(&[target]);

            // A second, nonempty map exists before unreachable-code elimination.
            let dead = b.create_block();
            b.switch_to_block(dead);
            let slot =
                b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
            let zero = b.ins().iconst(I64, 0);
            b.ins().stack_store(I64, zero, slot, 0);
            let call = b.ins().call_indirect(sig, zero, &[]);
            maps.tag(b.func, call, Transition::Effect(7));
            maps.safepoint(b.func, call, &[(slot, 0)], None);
            b.ins().return_(&[zero]);
        });
        let function = &maps.functions[0].1;
        assert_eq!(function.returns.len(), 1);
        assert_eq!(function.returns[0].transition, Transition::Call(3));
        assert_eq!(function.stack_maps.len(), 1);
        assert_eq!(function.stack_maps[0].offset, function.returns[0].offset);
        assert!(function.stack_maps[0].roots.is_empty());
        // SAFETY: no executable pointers escape this emission-only test.
        unsafe { module.free_memory() };
    }
}

#[test]
fn an_empty_inventory_still_requires_a_real_frame_and_call() {
    let module = module(false);
    let (mut maps, mut ctx) = sample(&module, Transition::Call(0), |m, f, call, slot| {
        m.safepoint(f, call, &[], Some(slot));
    });
    let mut code = ctx.take_compiled_code().unwrap();
    assert!(code.buffer.user_stack_maps().is_empty());
    let pc = code.buffer.call_sites().next().unwrap().ret_addr;
    let layout = stack::checked_layout(&code).unwrap();
    let span = layout.frame_to_fp_offset;
    let reach = abi::bounds(&code, module.isa().flags(), None).unwrap();
    maps.record(FuncId::from_u32(0), &code, &ctx.func, Part::Entry, reach)
        .unwrap();
    let published = &maps.functions[0].1.stack_maps[0];
    assert_eq!((published.offset, published.span), (pc, span));
    assert!(published.roots.is_empty());
    assert!(published.tail.is_some());

    // Keep all metadata intact, corrupt only the emitted instruction bytes.
    code.buffer.data_mut()[pc as usize - 1] = 0;
    assert!(!stack::is_call(code.buffer.data(), pc, false));
    code.buffer.data_mut()[0] = 0;
    assert!(stack::checked_layout(&code).is_err());
}

#[test]
fn recheck_emitted_pc_span_type_and_exact_root_set() {
    let module = module(true);
    let (maps, ctx) = sample(&module, Transition::Private(0), |m, f, call, slot| {
        m.safepoint(f, call, &[(slot, 8)], None);
    });
    let plan = maps.tags[0].safepoint.as_ref().unwrap();
    let code = ctx.compiled_code().unwrap();
    let layout = stack::checked_layout(code).unwrap();
    let [(pc, span, emitted)] = code.buffer.user_stack_maps() else {
        panic!("expected one map")
    };
    let check =
        |records: &[(u32, u32, ir::UserStackMap)]| plan.reconcile(layout, *pc, &mut records.iter());
    let good = check(code.buffer.user_stack_maps()).unwrap();
    assert!(check(&[]).is_err());
    assert!(check(&[(*pc - 1, *span, emitted.clone())]).is_err());
    assert!(check(&[(*pc, *span + 16, emitted.clone())]).is_err());
    // from_sp_offsets produces I32 entries, even with the right offsets.
    let wrong = ir::UserStackMap::from_sp_offsets(good.roots.iter().copied());
    assert!(check(&[(*pc, *span, wrong)]).is_err());
    let (_, other) = sample(&module, Transition::Private(0), |m, f, call, slot| {
        m.safepoint(f, call, &[(slot, 0)], None);
    });
    let different = &other.compiled_code().unwrap().buffer.user_stack_maps()[0].2;
    assert!(check(&[(*pc, *span, different.clone())]).is_err());
}
