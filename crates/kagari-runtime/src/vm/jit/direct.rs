//! Lend the youngest private core the VM ingress slot for one Runtime stop.

use std::slice;

use kagari_exec::jit::{JitVmCtx, ScalarWindow};

use crate::{
    heap::GcSlot,
    vm::{
        CallFrame, Execution, Fault, FaultOrigin, NATIVE_WINDOW, TAIL_ELIDED_BIT, roots::RootSite,
        segments::MachineSite,
    },
};

/// The callback publishes the exact operation and its root mask. On failure
/// leave that site (or its failing VM child) live for location and unwind.
///
/// # Safety
/// The stopped core is the ingress itself or the adopted descendant. Its disjoint
/// stack windows remain writable through this stop, independent of Scratch.
/// All root words, including outgoing slots, are initialized. Only `inputs`
/// are readable in the optional full-size scalar window. Suspended machine
/// callers own their live roots independently of the ingress mirrors.
pub(super) unsafe fn transition(
    execution: &mut Execution<'_>,
    ctx: &JitVmCtx,
    site: MachineSite,
    inputs: [ScalarWindow; 2],
    origin: &mut FaultOrigin,
    run: impl FnOnce(&mut Execution<'_>, &mut FaultOrigin) -> Result<i32, Fault>,
) -> Result<i32, Fault> {
    let mut saved = *execution.scratch.frames.last().ok_or(Fault::InvalidEntry)?;
    // An earlier Entry operation's mask must never retire restored homes.
    saved.publish(saved.pc, RootSite::All);
    let r = saved.ref_base as usize;
    let s = saved.scalar_base as usize;
    let (mut frame, function) = if let Some(index) = site.descendant {
        let function = execution
            .image
            .code
            .body(index)
            .ok_or(Fault::InvalidEntry)?;
        let frame = CallFrame::new(index, function.entry_pc, 0, [r, s], saved.destination())?;
        (frame, function)
    } else {
        (saved, execution.body(saved))
    };
    // Window admission itself may fail before the operation installs its mask.
    frame.publish(function.exec_pc(site.word as usize), RootSite::All);
    if site.tail {
        frame.destination |= TAIL_ELIDED_BIT;
    }
    frame.destination |= NATIVE_WINDOW;
    let ends = frame.bank_ends(function)?;
    let scratch = &mut *execution.scratch;
    let depth = scratch.frames.len();
    let images = scratch.images.len();
    let original = [scratch.refs.len(), scratch.scalars.len()];
    scratch.frames[depth - 1] = frame;
    scratch.refs.truncate(r);
    scratch.reserve_chain(ends, depth, images, execution.limits)?;
    let roots = ctx.frame_roots.cast::<GcSlot>();
    if ends[0] != r {
        if roots.is_null() {
            return Err(Fault::InvalidEntry);
        }
        // SAFETY: the core lends the entire initialized native root window.
        let source = unsafe { slice::from_raw_parts(roots, ends[0] - r) };
        scratch.refs.extend_from_slice(source);
    }
    scratch.scalars.expose(ends[1]);
    let scalars = ctx.frame_scalars;
    if ctx.frame_output != 0 && scalars.is_null() {
        return Err(Fault::InvalidEntry);
    }
    let words = &mut scratch.scalars[s..];
    for input in inputs.into_iter().filter(|input| input.count != 0) {
        let start = usize::from(input.base);
        let count = usize::from(input.count);
        if scalars.is_null() || start + count > words.len() {
            return Err(Fault::InvalidEntry);
        }
        // SAFETY: no slice spans an uninitialized hole in the stack slot.
        let source = unsafe { slice::from_raw_parts(scalars.add(start), count) };
        words[start..start + count].copy_from_slice(source);
    }

    let status = run(execution, origin)?;

    // A nested drive can relocate every vector. Only the stack destinations
    // and the saved indices survive; never copy a child's banks to the core.
    let scratch = &mut *execution.scratch;
    if scratch.frames.len() != depth
        || scratch.images.len() != images
        || [scratch.refs.len(), scratch.scalars.len()] != ends
    {
        return Err(Fault::InvalidEntry);
    }
    // SAFETY: the admitted extents are unchanged and each nonempty destination
    // is disjoint from the freshly borrowed, fully initialized Runtime banks.
    unsafe {
        if ends[0] != r {
            roots.copy_from_nonoverlapping(scratch.refs[r..].as_ptr(), ends[0] - r);
        }
        if ctx.frame_output != 0 {
            scalars.copy_from_nonoverlapping(scratch.scalars[s..].as_ptr(), ends[1] - s);
        }
    }
    scratch.reset_ref_tail(r, original[0]);
    scratch.scalars.expose(original[1]);
    scratch.frames[depth - 1] = saved;
    Ok(status)
}

#[cfg(test)]
mod tests {
    use std::{mem::MaybeUninit, ptr};

    use kagari_base::cancellation::CancellationToken;
    use kagari_bytecode::word::{Opcode, Operands, encode};
    use kagari_exec::{
        abi::{
            native_call::{EXECUTION_CANCELLATION, JIT_STATUS_OK},
            representation::SlotType,
        },
        jit::JIT_STATUS_TAIL,
    };
    use kagari_source::source::SourceFile;
    use kagari_types::{scalar::BuiltinType, ty::Ty};

    use super::*;
    use crate::{
        api::compact_fixture::compile_fixture,
        code::{
            BodyIndex,
            tests::{
                calling_product, i32_constant, patch, projection::link_projected, verify,
                wire_draft,
            },
        },
        vm::{
            ReturnTo, RuntimeLimits, Vm,
            jit::{
                effect::native_effect, invoke_effect_for_test, native_call, native_poll, remember,
            },
            tests::function,
        },
    };

    fn site(descendant: Option<BodyIndex>, word: u32) -> MachineSite {
        MachineSite {
            descendant,
            word,
            tail: false,
        }
    }

    fn context() -> JitVmCtx {
        JitVmCtx::new(
            ptr::null_mut(),
            native_poll,
            native_call,
            native_effect,
            remember,
        )
    }

    impl Execution<'_> {
        /// # Safety
        /// `pc` is a verified effect in the adopted body with one scalar input
        /// at `slot`. The core owns all live same-heap operands in `roots`.
        pub(in crate::vm) unsafe fn invoke_core_effect_for_test(
            &mut self,
            body: BodyIndex,
            pc: usize,
            roots: &mut [GcSlot],
            scalars: &mut [u64],
            slot: u16,
        ) -> Result<i32, Fault> {
            let function = self.image.code.body(body).unwrap();
            assert_eq!(function.frame_extent(true), [roots.len(), scalars.len()]);
            let mut ctx = context();
            ctx.frame_roots = roots.as_mut_ptr().cast();
            ctx.frame_scalars = scalars.as_mut_ptr();
            let inputs = [
                ScalarWindow {
                    base: slot,
                    count: 1,
                },
                ScalarWindow::default(),
            ];
            let depth = self.scratch.frames.len();
            // SAFETY: both checked windows are disjoint from Scratch and live
            // until transition returns. Use only the projected operand below.
            unsafe {
                transition(
                    self,
                    &ctx,
                    site(Some(body), pc as u32),
                    inputs,
                    &mut FaultOrigin::Instruction,
                    |e, _| {
                        assert_eq!(e.scratch.frames.len(), depth);
                        let frame = e.scratch.frames[depth - 1];
                        assert_eq!(frame.body, body);
                        assert!(frame.native_window());
                        let bits =
                            e.scratch.scalars[frame.scalar_base as usize + usize::from(slot)];
                        let status = invoke_effect_for_test(e, pc, (slot, bits));
                        assert_eq!(status, JIT_STATUS_OK);
                        assert_eq!(e.scratch.frames[depth - 1].pc, function.exec_pc(pc));
                        Ok(status)
                    },
                )
            }
        }
    }

    #[test]
    fn core_window_replaces_only_ingress_mirrors_across_growth_and_collection() {
        let cancel = CancellationToken::default();
        let mut product = calling_product(i32_constant(7), false);
        for (body, outgoing) in product.functions.iter_mut().zip([3, 1]) {
            body.refs
                .push(SlotType::Value(Ty::builtin(BuiltinType::String)));
            body.max_out_refs = outgoing;
        }
        product.functions[1].max_out_scalars = 40;
        let linked = link_projected(verify(product), &cancel).unwrap();
        let entry = linked.revision.entry().unwrap();
        let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
        vm.with_execution([4, 1], &cancel, |e| {
            e.enter(entry, &[]).unwrap();
            let parent = e.scratch.frames[0];
            e.enter_body(parent.body, None, None, None, &[]).unwrap();
            let saved = e.scratch.frames[1];
            e.publish_site(saved.pc, RootSite::Suspended);
            let prefix = e.heap.alloc_leaf(0, &[11]).unwrap();
            let retained = e.heap.live_bytes();
            let input = e.heap.alloc_leaf(0, &[13]).unwrap();
            let outgoing = e.heap.alloc_leaf(0, &[17]).unwrap();
            let live = e.heap.live_bytes();
            let stale = e.heap.alloc_leaf(0, &[19]).unwrap();
            e.scratch.refs[0] = prefix;
            e.scratch.refs[4..].fill(stale);
            e.scratch.scalars[0] = 71;

            let mut roots = [input, outgoing];
            let mut words = [MaybeUninit::<u64>::uninit(); 41];
            words[0].write(73);
            words[40].write(79);
            let mut ctx = context();
            ctx.frame_roots = roots.as_mut_ptr().cast();
            ctx.frame_scalars = words.as_mut_ptr().cast();
            ctx.frame_output = 1;
            let inputs = [0, 40].map(|base| ScalarWindow { base, count: 1 });
            let mut origin = FaultOrigin::Instruction;
            // SAFETY: both roots and only the two named words are initialized.
            let result = unsafe {
                transition(
                    e,
                    &ctx,
                    site(Some(BodyIndex::new(1)), 0),
                    inputs,
                    &mut origin,
                    |e, _| {
                        let frame = e.scratch.frames[1];
                        assert_eq!(e.scratch.frames.len(), 2);
                        assert_eq!(frame.body, BodyIndex::new(1));
                        assert!(frame.native_window());
                        assert_eq!(
                            e.scratch.refs,
                            [
                                prefix,
                                GcSlot::NULL,
                                GcSlot::NULL,
                                GcSlot::NULL,
                                input,
                                outgoing
                            ]
                        );
                        assert_eq!(e.scratch.scalars.len(), 42);
                        assert_eq!(&e.scratch.scalars[..2], &[71, 73]);
                        assert_eq!(e.scratch.scalars[41], 79);
                        // Only Scratch owns this stop's roots. The stale suffix
                        // must already be unreachable at the first collection.
                        e.heap.collect(&e.scratch.refs).unwrap();
                        assert_eq!(e.heap.live_bytes(), live);
                        e.scratch.reserve_chain([512, 512], 128, 0, e.limits)?;
                        e.scratch.refs[4..].copy_from_slice(&[outgoing, GcSlot::NULL]);
                        e.scratch.scalars[21] = 83;
                        e.publish_site(frame.pc, RootSite::Inputs);
                        Ok(JIT_STATUS_OK)
                    },
                )
            };
            assert_eq!(result.unwrap(), JIT_STATUS_OK);
            assert_eq!(roots, [outgoing, GcSlot::NULL]);
            // SAFETY: successful copy-out initialized the entire output area.
            assert_eq!(unsafe { words[20].assume_init() }, 83);
            assert_eq!(e.scratch.frames, [parent, saved]);
            assert_eq!(e.scratch.scalars.len(), 2);
            assert_eq!(e.scratch.scalars[0], 71);
            assert_eq!(e.scratch.refs.len(), 8);
            assert_eq!(e.scratch.refs[0], prefix);
            assert!(e.scratch.refs[1..].iter().all(|slot| slot.is_null()));
            // SAFETY: the core has relinquished its result and no stack
            // window is registered after the callback.
            unsafe { e.heap.collect(&e.scratch.refs) }.unwrap();
            assert_eq!(e.heap.live_bytes(), retained);
        });
    }

    #[test]
    fn projected_tail_restarts_keep_the_static_destination_through_cancellation() {
        let cancel = CancellationToken::default();
        let file = SourceFile::new(
            "tail.kgr",
            include_str!("../../../tests/fixtures/jit-static-tail.kgr"),
        );
        let product = verify(compile_fixture(file, None, &[], &cancel));
        let (wire, reader) = function(&product, "read_count");
        let (child, descend) = function(&product, "descend");
        let pc = product
            .instructions(wire)
            .unwrap()
            .iter()
            .find(|op| op.opcode == Opcode::LoadStaticRef)
            .unwrap()
            .start_pc;
        let call = product
            .instructions(child)
            .unwrap()
            .iter()
            .find(|op| op.opcode == Opcode::CallDirect)
            .unwrap()
            .start_pc;
        let linked = link_projected(product, &cancel).unwrap();
        let reader = linked.function_ref(&reader).unwrap();
        let child = linked
            .revision
            .body_index(linked.function_ref(&descend).unwrap())
            .unwrap();
        let banks = linked.revision.function(reader).unwrap().bank_extents;
        let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
        vm.adopt().unwrap();
        vm.with_execution(banks, &cancel, |e| {
            e.enter(reader, &[]).unwrap();
            let body = e.image.function(reader).unwrap();
            let frame = e.publish_pc(body.exec_pc(pc));
            assert!(
                !e.access_static(frame, &body.instruction(pc), body, false)
                    .unwrap()
            );
            let mut words = vec![0; e.image.code.body(child).unwrap().frame_extent(true)[1]];
            let mut ctx = context();
            ctx.frame_scalars = words.as_mut_ptr();
            let mut origin = FaultOrigin::Instruction;
            let mut site = site(Some(child), call as u32);
            let descendant = site.descendant.is_some();
            // SAFETY: the verified self-call takes one scalar snapshot and no roots.
            let result = unsafe {
                transition(
                    e,
                    &ctx,
                    site,
                    [ScalarWindow::default(); 2],
                    &mut origin,
                    |e, origin| {
                        assert!(
                            e.call_from_jit(call, [1].as_ptr(), origin, None, descendant)?
                                .is_none()
                        );
                        let frame = e.scratch.frames[1];
                        assert!(frame.tail_calls_elided());
                        assert_eq!(e.scratch.scalars[frame.scalar_base as usize], 1);
                        assert!(matches!(frame.destination(), ReturnTo::Static(0)));
                        Ok(JIT_STATUS_TAIL)
                    },
                )
            };
            assert_eq!(result.unwrap(), JIT_STATUS_TAIL);
            // Tail restarts consume the snapshot directly, without a scalar result.
            assert_eq!(words[0], 0);
            assert!(!e.scratch.frames[1].tail_calls_elided());
            cancel.cancel();
            site = MachineSite {
                descendant: Some(child),
                word: call as u32,
                tail: true,
            };
            // SAFETY: same frame and snapshot, now after one successful restart.
            let result = unsafe {
                transition(
                    e,
                    &ctx,
                    site,
                    [ScalarWindow::default(); 2],
                    &mut origin,
                    |e, origin| {
                        e.call_from_jit(call, [0].as_ptr(), origin, None, descendant)?;
                        Err(Fault::InvalidEntry)
                    },
                )
            };
            assert!(matches!(
                (EXECUTION_CANCELLATION, result),
                (true, Err(Fault::Cancelled)) | (false, Err(Fault::InvalidEntry))
            ));
            assert!(matches!(
                e.scratch.frames[1].destination(),
                ReturnTo::Static(0)
            ));
            assert!(e.location(origin).unwrap().tail_calls_elided);
        });
        assert!(
            matches!(vm.run(reader, &[], &CancellationToken::default()),Err(error) if matches!(error.fault,Fault::StaticFailed {slot:0,..}))
        );
    }

    #[test]
    fn bridge_quota_failure_preserves_the_initializer_destination() {
        let cancel = CancellationToken::default();
        let file = SourceFile::new(
            "static.kgr",
            include_str!("../../../tests/fixtures/compact-kernel-static-reload.kgr"),
        );
        let mut draft = compile_fixture(file, None, &[], &cancel);
        let seed = draft
            .functions
            .iter_mut()
            .find(|f| f.identity.declaration.name() == Some("seed"))
            .unwrap();
        seed.max_out_scalars = 1024;
        let product = verify(draft);
        let (wire, reader) = function(&product, "read_count");
        let (_, seed) = function(&product, "seed");
        let pc = product
            .instructions(wire)
            .unwrap()
            .iter()
            .find(|op| op.opcode == Opcode::LoadStaticRef)
            .unwrap()
            .start_pc;
        let linked = link_projected(product, &cancel).unwrap();
        let reader = linked.function_ref(&reader).unwrap();
        let seed = linked
            .revision
            .body_index(linked.function_ref(&seed).unwrap())
            .unwrap();
        let banks = linked.revision.function(reader).unwrap().bank_extents;
        let limits = RuntimeLimits {
            max_stack_bytes: 4096,
            ..RuntimeLimits::default()
        };
        let mut vm = Vm::dedicated(linked.revision, limits);
        vm.adopt().unwrap();
        vm.with_execution(banks, &cancel, |e| {
            e.enter(reader, &[]).unwrap();
            let body = e.image.function(reader).unwrap();
            let frame = e.publish_pc(body.exec_pc(pc));
            assert!(
                !e.access_static(frame, &body.instruction(pc), body, false)
                    .unwrap()
            );
            let mut origin = FaultOrigin::Instruction;
            // SAFETY: seed has no roots or scalar inputs at entry.
            let result = unsafe {
                transition(
                    e,
                    &context(),
                    site(Some(seed), 0),
                    [ScalarWindow::default(); 2],
                    &mut origin,
                    |_, _| panic!("bridge must be charged before the callback"),
                )
            };
            assert!(matches!(result, Err(Fault::StackOverflow)));
            assert_eq!(e.scratch.frames.len(), 2);
            assert_eq!(e.scratch.frames[1].body, seed);
            assert!(matches!(
                e.scratch.frames[1].destination(),
                ReturnTo::Static(0)
            ));
        });
        assert!(
            matches!(vm.run(reader, &[], &cancel), Err(error) if matches!(error.fault, Fault::StaticFailed { slot: 0, .. }))
        );
    }

    #[test]
    fn retained_ingress_and_renumbered_descendant_share_one_slot_until_fault() {
        let cancel = CancellationToken::default();
        let first =
            link_projected(verify(calling_product(i32_constant(0), false)), &cancel).unwrap();
        let old = first.revision.code.resolved(BodyIndex::new(0)).capture();
        let mut next = calling_product(i32_constant(1), true);
        let helper = next.functions[0].identity.clone();
        next.functions[0].words[4] = encode(Opcode::Trap, Operands::None).unwrap().as_words()[0];
        let draft = patch::bodies(&first, wire_draft(next));
        let next = patch::prepare(&first, &draft, &cancel).unwrap();
        assert_eq!(next.next.function_ref(&helper).unwrap().index(), 1);
        let mut vm = Vm::dedicated(next.next.revision, RuntimeLimits::default());
        vm.with_execution([0, 1], &cancel, |e| {
            e.enter_body(old.body.local(), None, Some(old), None, &[])
                .unwrap();
            let saved = e.scratch.frames[0];
            let ctx = context();
            let empty = [ScalarWindow::default(); 2];
            let mut origin = FaultOrigin::Instruction;
            // SAFETY: neither operation has any root or scalar operands.
            unsafe {
                transition(e, &ctx, site(None, 0), empty, &mut origin, |e, _| {
                    assert_eq!(
                        e.location(FaultOrigin::Instruction).unwrap().image_id,
                        first.revision.image_id()
                    );
                    Ok(JIT_STATUS_OK)
                })
                .unwrap();
            }
            assert_eq!(e.scratch.frames, [saved]);
            let result = unsafe {
                transition(
                    e,
                    &ctx,
                    MachineSite {
                        tail: true,
                        ..site(Some(BodyIndex::new(0)), 4)
                    },
                    empty,
                    &mut origin,
                    |e, _| {
                        assert_eq!(e.location(FaultOrigin::Instruction).unwrap().pc, 4);
                        Err(Fault::Trap)
                    },
                )
            };
            assert!(matches!(result, Err(Fault::Trap)));
            let location = e.location(origin).unwrap();
            assert!(location.tail_calls_elided);
            assert_eq!(*location.function, helper);
            assert_eq!((location.image_id, location.pc), (e.image.image_id(), 4));
            assert_eq!(e.scratch.frames.len(), 1);
            assert_eq!(e.scratch.frames[0].image, 0);
            assert_eq!(e.scratch.images.len(), 1);
        });
    }
}
