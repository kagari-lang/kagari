#[cfg(all(feature = "debugger", not(target_family = "wasm")))]
mod debugger;

use crate::{code::tests::patch, compact::patch::Error};
use kagari_bytecode::{
    edit::rewrite,
    patch::Error as PatchError,
    program::{
        contract::{BodyRole, Row, Static},
        sections::Recipe,
    },
    verify::{Rule, VerifyError},
};
use std::sync::Arc;

use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION, exec_types::ConcreteFunctionIdentity,
    statics::StaticContract,
};

use crate::{
    code::{LinkError, NamedEntry},
    vm::ReturnTo,
};

use super::{
    CallFrame, CancellationToken, CompactProgram, DefinitionKind, Execution, ExecutionError, Fault,
    FunctionRef, GcHeap, Opcode, Published, RuntimeLimits, Scratch, SharedProgram, Ty, Value,
    VerifiedCompactProgram, Visibility, Vm, add_body, assert_idle, compile_as, compile_draft,
    verify,
};

const RELOAD: &str = include_str!("../../../tests/fixtures/compact-kernel-static-reload.kgr");
const STATE: &str = include_str!("../../../tests/fixtures/compact-kernel-static-state.kgr");
const RELOAD_URI: &str = "compact-kernel-static-reload.kgr";

pub(super) fn add_initializer(program: &mut CompactProgram, name: &str, ty: Ty) -> (usize, u32) {
    let index = add_body(program, name, ty.clone());
    let module = &mut program.modules[0];
    let declaration = program.functions[index]
        .identity
        .declaration
        .parent()
        .unwrap()
        .child(DefinitionKind::Static, name, 0)
        .unwrap();
    let slot = module.statics.len() as u32;
    module.statics.push(Static {
        arguments: vec![],
        permitted: None,
        contract: StaticContract {
            supplier: module.identity.clone(),
            declaration,
            name: name.into(),
            ty,
            mutable: false,
            visibility: Visibility::Private,
        },
        initializer: FunctionRef::new(index),
    });
    program.functions[index].role = BodyRole::Initializer;
    program.reload.as_mut().unwrap().recipes.push(Recipe {
        cell: Row::new(program.root, slot as usize),
        direct: name.as_bytes().to_vec(),
        bindings: vec![],
    });
    (index, slot)
}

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
    let function = vm.view.revision.resolve_named(entry).unwrap();
    let mut scratch = Scratch::default();
    let result = Execution {
        actor_data: &mut Default::default(),
        conversion_limits: Default::default(),
        native: None,
        observation: None,
        tasks: None,
        image: &vm.view.revision,
        scratch: &mut scratch,
        heap: &mut vm.heap,
        statics: &mut vm.statics,
        limits: vm.limits,
        cancel,
        host: None,
        #[cfg(feature = "debugger")]
        debugger: None,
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
    let mut uncommitted = compile_draft(RELOAD_URI, RELOAD, &cancel);
    uncommitted.reload = None;
    let fresh = VerifiedCompactProgram::new(uncommitted.clone(), &cancel).unwrap();
    let fixed = Published::link(fresh, &cancel).unwrap();
    assert!(matches!(
        fixed.directory(),
        Err(LinkError::MissingReloadContract)
    ));
    let read_identity = identity(&uncommitted, "read_count");
    let seed_identity = identity(&uncommitted, "seed");
    for (replacement, succeeds) in [("30", true), ("2147483647", false)] {
        let a = Published::link(compile_as(RELOAD_URI, initial), &cancel).unwrap();
        let shared = Arc::new(SharedProgram::new(a));
        let b = patch::edit(&shared.committed(), RELOAD_URI, initial, RELOAD, &cancel);
        let read = b.next.bind_named(&read_identity).unwrap();
        let b_id = b.next.revision.image_id();
        let recipe = b.next.revision.static_recipe(0);
        let initializer = recipe.body.local();
        let old = Arc::downgrade(&recipe.body.unit);
        let seed = b.next.function_ref(&seed_identity).unwrap();
        let seed_body = b.next.revision.body_index(seed).unwrap();
        let old_seed = Arc::downgrade(b.next.revision.code.select(seed_body));
        let descriptors = Arc::downgrade(&b.next.revision.code.descriptors);
        let old_view = Arc::downgrade(&b.next.revision);
        let old_reload = b.next.reload_watch();
        let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
        shared.publish(b).unwrap();
        let mut previous = RELOAD.to_owned();
        for value in ["15", "20", replacement] {
            let source = RELOAD.replacen("    10", &format!("    {value}"), 1);
            let next = patch::edit(&shared.committed(), RELOAD_URI, &previous, &source, &cancel);
            previous = source;
            shared.publish(next).unwrap();
        }
        let current = shared.snapshot();
        let read_slot = current
            .body_index(current.resolve_named(&read).unwrap())
            .unwrap();
        let seed_slot = current.body_index(seed).unwrap();
        assert!(old.ptr_eq(&Arc::downgrade(&current.static_recipe(0).body.unit)));
        assert!(old_view.upgrade().is_none());
        assert!(
            descriptors.upgrade().is_some(),
            "the exact selection keeps its execution layouts"
        );
        assert!(
            old_seed.upgrade().is_some(),
            "the dormant actor still owns A"
        );
        assert!(old_reload.upgrade().is_none());
        let before = Arc::downgrade(&vm.view.revision);
        vm.statics.fail_root_reserve = true;
        assert!(matches!(vm.adopt(), Err(Fault::AllocationFailure)));
        vm.statics.fail_root_reserve = false;
        assert!(before.ptr_eq(&Arc::downgrade(&vm.view.revision)));
        assert_eq!(vm.statics.len(), 0);
        vm.heap.reserve_static_roots(0).unwrap();
        let owners = old.strong_count();
        let mut late = Vm::actor(shared.clone(), RuntimeLimits::default());
        for actor in [&mut vm, &mut late] {
            actor.adopt().unwrap();
            assert!(Arc::ptr_eq(&actor.view.revision, &current));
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

        assert!(
            old_seed.upgrade().is_none(),
            "both actors adopted the replacement"
        );

        // Another append must preserve the settled state and its root. A
        // second evaluation would now return 51 for both cases.
        let next = format!(
            "{}\nstatic val EXTRA: i32 = 7;\npub fn extra() -> i32 {{ EXTRA }}\n",
            RELOAD.replace("    10", "    50")
        );
        let next = patch::edit(&shared.committed(), RELOAD_URI, &previous, &next, &cancel);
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
fn independent_patch_cannot_replace_a_recipe_or_storage_contract() {
    let cancel = CancellationToken::default();
    let base = Published::link(compile_as(RELOAD_URI, RELOAD), &cancel).unwrap();
    for source in [
        RELOAD.replace("seed() + 1", "seed() + 2"),
        RELOAD.replace("static val COUNT", "static var COUNT"),
    ] {
        let mut draft = compile_draft(RELOAD_URI, &source, &cancel);
        let mut change = patch::bodies(&base, draft.clone());
        change.modules[0].module.statics = std::mem::take(&mut draft.modules[0].statics);
        change.recipes = draft.reload.unwrap().recipes;
        let error = patch::prepare(&base, &change, &cancel).unwrap_err();
        assert!(
            matches!(
                error,
                Error::Patch(PatchError::Verify(VerifyError::InvalidProduct {
                    rule: Rule::Update,
                    reason: "new static collision or owner",
                    ..
                }))
            ),
            "{error:?}"
        );
    }
}

#[test]
fn admission_failure_leaves_a_cold_cell_but_cancellation_inside_poisons_it() {
    let cancel = CancellationToken::default();
    let product = compile_as(RELOAD_URI, RELOAD);
    let (wire, read) = super::function(&product, "read_count");
    let image = Published::link(product, &cancel).unwrap();
    let slot = image.function_ref(&read).unwrap();
    let read = image.bind_named(&read).unwrap();
    let mut vm = Vm::dedicated(
        image.revision.clone(),
        RuntimeLimits {
            max_stack_bytes: super::entry_bytes(&image.revision, slot),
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
            .revision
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
    let recipe = image.revision.static_recipe(0);
    let initializer = recipe.body.local();
    let inside = observed(&mut vm, &read, &cancel, |_, scratch, frame, op| {
        if matches!(frame.destination(), ReturnTo::Static(_)) && op == Opcode::CallDirect {
            assert_eq!(frame.body, initializer);
            assert_ne!(frame.image, 0);
            assert!(Arc::ptr_eq(
                &scratch.images[frame.image as usize - 1].body.unit,
                &recipe.body.unit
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
fn cold_static_store_materializes_the_evaluated_product_only_at_commit() {
    let cancel = CancellationToken::default();
    let mut draft = compile_draft(
        "compact-static-product.kgr",
        include_str!("../../../tests/fixtures/compact-static-product.kgr"),
        &cancel,
    );
    let entry = identity(&draft, "replace");
    let reader = identity(&draft, "read");
    let body = draft
        .functions
        .iter_mut()
        .find(|body| body.identity == entry)
        .unwrap();
    // Source assignment forces initialization before the RHS. Independent
    // Compact can instead make the store itself the first access.
    rewrite(body, &cancel, |op| {
        if op.opcode == Opcode::LoadStaticRef {
            vec![]
        } else {
            vec![(op.opcode, op.operands)]
        }
    })
    .unwrap();
    let image = Published::link(verify(draft), &cancel).unwrap();
    let replace = image.bind_named(&entry).unwrap();
    let read = image.bind_named(&reader).unwrap();
    let mut cold = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
    let mut loads = Vec::new();
    let value = observed(&mut cold, &read, &cancel, |_, _, frame, op| {
        if op == Opcode::LoadStaticRef {
            loads.push(frame.pc);
        }
    })
    .unwrap();
    assert!(matches!(value, Value::Scalar(12)));
    assert_eq!(loads.len(), 2);
    assert_eq!(loads[0], loads[1]);

    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    let mut constructions = 0;
    let mut stores = 0;
    let mut before_init = None;
    observed(&mut vm, &replace, &cancel, |heap, _, frame, op| {
        if matches!(frame.destination(), ReturnTo::Static(_)) {
            before_init.get_or_insert(heap.live_bytes());
        } else if op == Opcode::MakeStruct {
            constructions += 1;
        } else if op == Opcode::StoreStaticRef {
            stores += 1;
        }
    })
    .unwrap();
    assert_eq!((constructions, stores), (1, 2));
    assert_eq!(before_init, Some(0), "the parked input stays in its frame");
    // SAFETY: the VM is idle and the static bank roots the committed pair.
    unsafe {
        vm.heap.collect(&[]).unwrap();
        assert_eq!(vm.heap.scalars(vm.heap.static_root(0)).unwrap(), [3, 4]);
    }
}

#[test]
fn static_stores_preserve_evaluated_effects_and_reference_roots_and_cycles_stay_failed() {
    let cancel = CancellationToken::default();
    let product = compile_as("compact-kernel-static-state.kgr", STATE);
    let functions = ["update", "effects", "increment_saved", "read_saved", "left"]
        .map(|name| identity(product.program(), name));
    let image = Published::link(product, &cancel).unwrap();
    let [update, effects, increment, saved, cycle] =
        functions.map(|id| image.bind_named(&id).unwrap());
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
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
