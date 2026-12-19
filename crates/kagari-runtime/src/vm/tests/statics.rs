use std::sync::Arc;

use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION, exec_types::ConcreteFunctionIdentity,
    ids::FunctionRef, updates::UpdateError,
};

use crate::{
    code::{LinkError, NamedEntry},
    vm::ReturnTo,
};

use super::{
    CallFrame, CancellationToken, CompactProgram, Execution, ExecutionError, Fault, GcHeap, Opcode,
    RuntimeLimits, Scratch, SharedProgram, StagedProgram, Value, VerifiedCompactProgram, Vm,
    assert_idle, compile_as, compile_draft,
};

const RELOAD: &str = include_str!("../../../tests/fixtures/compact-kernel-static-reload.kgr");
const STATE: &str = include_str!("../../../tests/fixtures/compact-kernel-static-state.kgr");
const RELOAD_URI: &str = "compact-kernel-static-reload.kgr";

fn identity(product: &CompactProgram, name: &str) -> ConcreteFunctionIdentity {
    product
        .functions
        .iter()
        .find(|body| body.identity.declaration.name() == Some(name))
        .unwrap()
        .identity
        .clone()
}

fn scalar(vm: &mut Vm, entry: &NamedEntry) -> u64 {
    let Value::Scalar(bits) = vm
        .run_named(entry, &[], &CancellationToken::default())
        .unwrap()
    else {
        panic!("expected scalar result")
    };
    bits
}

fn observed(
    vm: &mut Vm,
    entry: &NamedEntry,
    cancel: &CancellationToken,
    mut observe: impl FnMut(&mut GcHeap, &mut Scratch, CallFrame, Opcode),
) -> Result<Value, ExecutionError> {
    vm.adopt()?;
    let function = vm.active.resolve_named(entry).unwrap();
    let mut scratch = Scratch::default();
    let result = Execution {
        conversion_limits: Default::default(),
        native: None,
        observation: None,
        tasks: None,
        image: &vm.active,
        scratch: &mut scratch,
        heap: &mut vm.heap,
        statics: &mut vm.statics,
        limits: vm.limits,
        cancel,
        host: None,
        before_instruction: Some(&mut observe),
    }
    .run(function, &[]);
    assert_idle(&scratch);
    result
}

#[test]
fn skipped_initializer_keeps_its_recipe_and_uses_current_calls_until_ready_or_failed() {
    let cancel = CancellationToken::default();
    let (initial, _) = RELOAD.split_once("// Introduced in B.").unwrap();
    let a = StagedProgram::link(compile_as(RELOAD_URI, initial), &cancel).unwrap();
    let mut uncommitted = compile_draft(RELOAD_URI, RELOAD, &cancel);
    uncommitted.reload = None;
    let fresh = VerifiedCompactProgram::new(uncommitted.clone(), &cancel).unwrap();
    StagedProgram::link(fresh, &cancel).unwrap();
    assert!(matches!(
        a.prepare_successor(&cancel, |_| Ok(uncommitted)),
        Err(LinkError::MissingReloadContract)
    ));
    for (replacement, succeeds) in [("30", true), ("2147483647", false)] {
        let shared = Arc::new(SharedProgram::new(a.clone()));
        let mut identities = None;
        let b = shared
            .prepare(&cancel, |_| {
                let draft = compile_draft(RELOAD_URI, RELOAD, &cancel);
                identities = Some([identity(&draft, "read_count"), identity(&draft, "seed")]);
                Ok(draft)
            })
            .unwrap();
        let [read_identity, seed_identity] = identities.unwrap();
        let read = b.bind_named(&read_identity).unwrap();
        let b_id = b.image.image_id();
        let (recipe, initializer) = b.image.static_recipe(0).target();
        let old = Arc::downgrade(recipe);
        let seed = b.function_ref(&seed_identity).unwrap();
        let seed_body = b.image.body_index(seed).unwrap();
        let old_seed = Arc::downgrade(b.image.code.select(seed_body));
        let dispatch = Arc::downgrade(&b.image.code);
        let old_view = Arc::downgrade(&b.image);
        let old_reload = b.reload_watch();
        let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
        shared.publish(b).unwrap();
        for value in ["15", "20", replacement] {
            let source = RELOAD.replacen("    10", &format!("    {value}"), 1);
            let next = shared
                .prepare(&cancel, |_| Ok(compile_draft(RELOAD_URI, &source, &cancel)))
                .unwrap();
            shared.publish(next).unwrap();
        }
        let current = shared.snapshot();
        let read_slot = current
            .body_index(current.resolve_named(&read).unwrap())
            .unwrap();
        let seed_slot = current.body_index(seed).unwrap();
        assert!(old.ptr_eq(&Arc::downgrade(current.static_recipe(0).target().0)));
        assert!(old_view.upgrade().is_none());
        assert!(dispatch.upgrade().is_none());
        assert!(old_seed.upgrade().is_none());
        assert!(old_reload.upgrade().is_none());
        let owners = old.strong_count();
        let mut late = Vm::actor(shared.clone(), RuntimeLimits::default());
        for actor in [&mut vm, &mut late] {
            actor.adopt().unwrap();
            assert!(Arc::ptr_eq(&actor.active, &current));
            assert_eq!(old.strong_count(), owners, "a cold actor keeps state only");
            let mut reads = 0;
            let mut additions = 0;
            let mut helpers = 0;
            let result = observed(actor, &read, &cancel, |_heap, scratch, frame, op| {
                if frame.body == seed_slot && op == Opcode::ReturnScalar {
                    assert_eq!(frame.image, 0, "ordinary helper selects the current body");
                    helpers += 1;
                }
                if matches!(frame.destination(), ReturnTo::Static(0))
                    && matches!(op, Opcode::AddI32 | Opcode::AddI32Imm)
                {
                    assert_eq!(frame.body, initializer);
                    assert_ne!(frame.image, 0);
                    assert_eq!(scratch.images[frame.image as usize - 1].image_id(), b_id);
                    additions += 1;
                }
                if frame.body == read_slot && op == Opcode::LoadStaticRef {
                    reads += 1;
                }
            });
            assert_eq!(
                (helpers, additions, reads),
                (1, 1, if succeeds { 2 } else { 1 })
            );
            if succeeds {
                assert!(matches!(result, Ok(Value::Scalar(31))));
                assert!(!actor.heap.static_root(0).is_null());
            } else {
                let Err(error) = result else {
                    panic!("initializer must overflow")
                };
                assert!(matches!(error.fault, Fault::Overflow));
                let location = error.location.unwrap();
                assert_eq!((location.image_id, location.body), (b_id, initializer));
                let source = location.source.as_ref().unwrap();
                assert_eq!(
                    &RELOAD[source.span.start as usize..source.span.end as usize],
                    "seed() + 1"
                );
                assert!(actor.heap.static_root(0).is_null());
            }
            assert_eq!(old.strong_count(), owners);
        }

        // Another append must preserve the settled state and its root. A
        // second evaluation would now return 51 for both cases.
        let next = format!(
            "{}\nstatic val EXTRA: i32 = 7;\npub fn extra() -> i32 {{ EXTRA }}\n",
            RELOAD.replace("    10", "    50")
        );
        let next = shared
            .prepare(&cancel, |_| Ok(compile_draft(RELOAD_URI, &next, &cancel)))
            .unwrap();
        shared.publish(next).unwrap();
        for actor in [&mut vm, &mut late] {
            actor.adopt().unwrap();
            assert_eq!(actor.statics.len(), 2);
            assert!(actor.heap.static_root(1).is_null());
            // SAFETY: the VM is idle and all settled references use the static root bank.
            unsafe { actor.heap.collect(&[]) }.unwrap();
            if succeeds {
                assert!(!actor.heap.static_root(0).is_null());
                assert_eq!(scalar(actor, &read), 31);
            } else {
                assert!(actor.heap.static_root(0).is_null());
                assert!(matches!(actor.run_named(&read, &[], &cancel),
                    Err(ExecutionError { fault: Fault::StaticFailed { failure, .. }, .. })
                    if failure.location.as_ref().unwrap().image_id == b_id));
            }
        }
        drop((vm, late, current));
        assert!(
            old.upgrade().is_some(),
            "a future actor still needs B's recipe"
        );
        drop(shared);
        assert!(
            old.upgrade().is_none(),
            "the last directory owner released B"
        );
    }
}

#[test]
fn reload_rejects_direct_initializer_or_storage_contract_changes() {
    let cancel = CancellationToken::default();
    let b = StagedProgram::link(compile_as(RELOAD_URI, RELOAD), &cancel).unwrap();
    let changed_recipe = RELOAD.replace("seed() + 1", "seed() + 2");
    assert!(
        matches!(b.prepare_successor(&cancel, |_| Ok(compile_draft(RELOAD_URI, &changed_recipe, &cancel))),
        Err(LinkError::InitializerEvidence(UpdateError::InitializerChange { declaration }))
        if declaration.name() == Some("COUNT"))
    );
    let mut scoped = compile_draft(RELOAD_URI, RELOAD, &cancel);
    let cell = &mut scoped.modules[scoped.root.index()].statics[0];
    let reader = scoped
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some("read_count"))
        .unwrap();
    cell.permitted = Some(vec![cell.initializer, FunctionRef::new(reader)]);
    let local = StagedProgram::link(
        VerifiedCompactProgram::new(scoped.clone(), &cancel).unwrap(),
        &cancel,
    )
    .unwrap();
    assert!(
        matches!(b.prepare_successor(&cancel, |_| Ok(scoped.clone())),
        Err(LinkError::IncompatibleStatic(declaration)) if declaration.name() == Some("COUNT"))
    );
    let allowed = scoped.modules[scoped.root.index()].statics[0]
        .permitted
        .as_mut()
        .unwrap();
    allowed.reverse();
    local
        .prepare_successor(&cancel, |_| Ok(scoped.clone()))
        .unwrap();
    let other = scoped
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some("seed"))
        .unwrap();
    scoped.modules[scoped.root.index()].statics[0]
        .permitted
        .as_mut()
        .unwrap()
        .push(FunctionRef::new(other));
    assert!(matches!(local.prepare_successor(&cancel, |_| Ok(scoped)),
        Err(LinkError::IncompatibleStatic(declaration)) if declaration.name() == Some("COUNT")));
    let changed_contract = RELOAD.replace("static val COUNT", "static var COUNT");
    assert!(
        matches!(b.prepare_successor(&cancel, |_| Ok(compile_draft(RELOAD_URI, &changed_contract, &cancel))),
        Err(LinkError::IncompatibleStatic(declaration)) if declaration.name() == Some("COUNT"))
    );
}

#[test]
fn admission_failure_leaves_a_cold_cell_but_cancellation_inside_poisons_it() {
    let cancel = CancellationToken::default();
    let product = compile_as(RELOAD_URI, RELOAD);
    let (wire, read) = super::function(&product, "read_count");
    let image = StagedProgram::link(product, &cancel).unwrap();
    let slot = image.function_ref(&read).unwrap();
    let read = image.bind_named(&read).unwrap();
    let mut vm = Vm::dedicated(
        image.image.clone(),
        RuntimeLimits {
            max_stack_bytes: super::entry_bytes(&image.image, slot),
            ..RuntimeLimits::default()
        },
    );
    let Err(error) = vm.run_named(&read, &[], &cancel) else {
        panic!("initializer storage must exceed the reader's budget");
    };
    assert!(matches!(error.fault, Fault::StackOverflow));
    let location = error.location.unwrap();
    assert_eq!(location.body_index() as usize, wire.index());
    assert_eq!(
        image
            .image
            .function(slot)
            .unwrap()
            .instruction(location.pc)
            .opcode(),
        Opcode::LoadStaticRef
    );
    assert_idle(vm.dedicated.as_ref().unwrap());
    assert!(vm.heap.static_root(0).is_null());
    vm.limits = RuntimeLimits::default();
    let result = observed(&mut vm, &read, &cancel, |_, _, _, op| {
        if op == Opcode::LoadStaticRef {
            cancel.cancel();
        }
    });
    if !EXECUTION_CANCELLATION {
        assert!(matches!(result, Ok(Value::Scalar(11))));
        assert!(cancel.check().is_err());
        assert_eq!(scalar(&mut vm, &read), 11);
        return;
    }
    assert!(matches!(result, Err(error) if matches!(error.fault, Fault::Cancelled)));
    // Either earlier failure becoming sticky would prevent the admitted return
    // from reaching this observer at all.
    let cancel = CancellationToken::default();
    let mut cancelled_inside = false;
    let (recipe, initializer) = image.image.static_recipe(0).target();
    let inside = observed(&mut vm, &read, &cancel, |_, scratch, frame, op| {
        if matches!(frame.destination(), ReturnTo::Static(_)) && op == Opcode::CallDirect {
            assert_eq!(frame.body, initializer);
            assert_ne!(frame.image, 0);
            assert!(Arc::ptr_eq(
                &scratch.images[frame.image as usize - 1],
                recipe
            ));
            cancelled_inside = true;
            cancel.cancel();
        }
    });
    assert!(matches!(inside, Err(error) if matches!(error.fault, Fault::Cancelled)));
    assert!(cancelled_inside);
    assert!(
        matches!(vm.run_named(&read, &[], &CancellationToken::default()),
        Err(ExecutionError { fault: Fault::StaticFailed { failure, .. }, .. })
        if failure.to_string() == "compact execution cancelled")
    );
}

#[test]
fn static_stores_preserve_evaluated_effects_and_reference_roots_and_cycles_stay_failed() {
    let cancel = CancellationToken::default();
    let product = compile_as("compact-kernel-static-state.kgr", STATE);
    let functions = ["update", "effects", "increment_saved", "read_saved", "left"]
        .map(|name| identity(product.program(), name));
    let image = StagedProgram::link(product, &cancel).unwrap();
    let [update, effects, increment, saved, cycle] =
        functions.map(|id| image.bind_named(&id).unwrap());
    let mut vm = Vm::dedicated(image.image, RuntimeLimits::default());
    assert_eq!(scalar(&mut vm, &update), 7);
    assert_eq!(scalar(&mut vm, &effects), 11);
    assert_eq!(scalar(&mut vm, &update), 9);
    assert_eq!(scalar(&mut vm, &effects), 21);
    assert_eq!(scalar(&mut vm, &increment), 20);
    // SAFETY: idle VM; all stored refs are in the heap's permanent root bank.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_eq!(scalar(&mut vm, &saved), 21);
    assert!(
        matches!(vm.run_named(&cycle, &[], &cancel), Err(error) if matches!(error.fault, Fault::StaticCycle(_)))
    );
    assert!(
        matches!(vm.run_named(&cycle, &[], &cancel), Err(error) if matches!(error.fault, Fault::StaticFailed { .. }))
    );
    assert_eq!(scalar(&mut vm, &effects), 21);
}
