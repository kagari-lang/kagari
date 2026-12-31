use crate::code::tests::{patch, projection::link_projected, rejected, with_operands};
use std::assert_matches;
mod native;
mod native_impl;

use std::sync::Arc;

use crate::heap::InterfaceReceiver;
use kagari_bytecode::{
    patch::{Part, Patch},
    program::{CompactTarget, CompactVTable, Origin},
    verify::{Rule, VerifiedCompactProgram, VerifyError},
    word::{decode_at, encode},
};
use kagari_types::{scalar::BuiltinType, ty::TyKind, visibility::Visibility};

use super::{
    Argument, CancellationToken, CompactProgram, Fault, Opcode, Operands, Published, RuntimeLimits,
    SharedProgram, TypedRoot, Value, Vm, compile_as, compile_draft, function, wire_draft,
};

const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-interfaces.kgr");
const URI: &str = "compact-kernel-interfaces.kgr";
const ANCESTRY: &str =
    include_str!("../../../tests/fixtures/compact-kernel-interface-ancestry.kgr");
const ANCESTRY_URI: &str = "compact-kernel-interface-ancestry.kgr";
const PROOFS: &str = include_str!("../../../tests/fixtures/compact-kernel-interface-proofs.kgr");
const PROOFS_URI: &str = "compact-kernel-interface-proofs.kgr";
const DEFAULTS: &str =
    include_str!("../../../tests/fixtures/compact-kernel-interface-defaults.kgr");
const DEFAULTS_URI: &str = "compact-kernel-interface-defaults.kgr";
const GENERIC: &str = include_str!("../../../tests/fixtures/compact-kernel-generic-interface.kgr");
const GENERIC_URI: &str = "compact-kernel-generic-interface.kgr";

#[test]
fn closed_bounds_and_proof_only_static_calls_use_distinct_routes() {
    let cancel = CancellationToken::default();
    let product = compile_as(PROOFS_URI, PROOFS);
    let program = product.program();
    let module = &program.modules[program.root.index()];
    let (_, application) = function(&product, "read");
    assert_eq!(application.arguments.len(), 1);
    let [CompactVTable::Definition(count)] = &module.vtables[..] else {
        panic!("only the erased Count needs a row")
    };
    assert_eq!(count.view.declaration.name(), Some("Count"));
    // A static call with no receiver cannot fill that dynamic slot.
    let (fixed, _) = function(&product, "fixed");
    let mut forged = program.clone();
    let CompactVTable::Definition(table) = &mut forged.modules[program.root.index()].vtables[0]
    else {
        unreachable!()
    };
    table.targets[0] = CompactTarget::Function(fixed);
    assert_matches!(
        VerifiedCompactProgram::new(forged, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "interface implementation signature",
            ..
        }
    );
    let (_, run) = function(&product, "run");
    let staged = Published::link(product, &cancel).unwrap();
    let run = staged.bind_named(&run).unwrap();
    let mut vm = Vm::actor(
        Arc::new(SharedProgram::new(staged)),
        RuntimeLimits::default(),
    );
    assert!(matches!(
        vm.run_named(&run, &[Argument::Scalar(14)], &cancel)
            .unwrap(),
        Value::Scalar(49)
    ));
}

#[test]
fn inherited_defaults_keep_current_impl_selection_and_the_authored_source() {
    let cancel = CancellationToken::default();
    let product = compile_as(DEFAULTS_URI, DEFAULTS);
    let program = product.program();
    let (adjust, placement) = function(&product, "adjust");
    assert!(placement.module().path_eq(&["consumer"]));
    let body = &program.functions[adjust.index()];
    assert!(
        body.debug
            .origins
            .iter()
            .any(|item| matches!(&item.origin, Origin::Source{span,..}
        if DEFAULTS[span.start as usize..span.end as usize].contains("twice")))
    );
    let [make, direct, bind, invoke] =
        ["make", "direct", "bind", "invoke"].map(|name| function(&product, name).1);
    let staged = Published::link(product, &cancel).unwrap();
    let [make, direct, bind, invoke] =
        [make, direct, bind, invoke].map(|id| staged.bind_named(&id).unwrap());
    let shared = Arc::new(SharedProgram::new(staged));
    let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
    let boxed = rooted(
        vm.run_named(&make, &[Argument::Scalar(3)], &cancel)
            .unwrap(),
    );
    let bound = rooted(
        vm.run_named(&bind, &[Argument::Ref(&boxed)], &cancel)
            .unwrap(),
    );
    let direct_args = [Argument::Scalar(3), Argument::Scalar(5)];
    let retained_args = [Argument::Ref(&bound), Argument::Scalar(5)];
    assert!(matches!(
        vm.run_named(&direct, &direct_args, &cancel).unwrap(),
        Value::Scalar(40)
    ));
    assert!(matches!(
        vm.run_named(&invoke, &retained_args, &cancel).unwrap(),
        Value::Scalar(40)
    ));

    // Replacing an inherited body at the same placement preserves the slot.
    let base = shared.committed();
    let draft = compile_draft(
        DEFAULTS_URI,
        &DEFAULTS.replace(
            "impl Child for Counter {}",
            "impl Child for Counter { fn total(self, amount: i32) -> i32 { amount } }",
        ),
        &cancel,
    );
    let overridden = patch::prepare(&base, &with_operands(&base, draft), &cancel).unwrap();
    let mut sibling = Vm::dedicated(overridden.next.revision.clone(), RuntimeLimits::default());
    assert!(matches!(
        sibling.run_named(&direct, &direct_args, &cancel),
        Ok(Value::Scalar(5))
    ));

    let current = patch::edit(
        &shared.committed(),
        DEFAULTS_URI,
        DEFAULTS,
        &DEFAULTS.replace("self.read() * 10", "self.read() * 100"),
        &cancel,
    );
    shared.publish(current).unwrap();
    assert!(matches!(
        vm.run_named(&direct, &direct_args, &cancel).unwrap(),
        Value::Scalar(310)
    ));
    assert!(matches!(
        vm.run_named(&invoke, &retained_args, &cancel).unwrap(),
        Value::Scalar(310)
    ));
}

#[test]
fn inherited_body_uses_the_executable_callers_scope() {
    let cancel = CancellationToken::default();
    let verified = compile_as(DEFAULTS_URI, DEFAULTS);
    let (adjust, _) = function(&verified, "adjust");
    let mut alternate_body = verified.program().clone();
    let (alternate, _) = function(&verified, "alternate");
    let op = verified
        .instructions(adjust)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::CallDirect)
        .unwrap();
    let Operands::CallDirect {
        ref_base,
        scalar_base,
        result,
        ..
    } = op.operands
    else {
        unreachable!()
    };
    let body = &mut alternate_body.functions[adjust.index()];
    body.words[op.start_pc..op.next_pc].copy_from_slice(
        encode(
            Opcode::CallDirect,
            Operands::CallDirect {
                ref_base,
                scalar_base,
                result,
                target: alternate.index() as u32,
            },
        )
        .unwrap()
        .as_words(),
    );
    VerifiedCompactProgram::new(alternate_body, &cancel).unwrap();
    let mut denied = verified.program().clone();
    let Operands::CallDirect { target, .. } = op.operands else {
        unreachable!()
    };
    denied.functions[target as usize].access = Visibility::Private;
    assert_matches!(
        VerifiedCompactProgram::new(denied, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "direct call target visibility",
            ..
        }
    );
}

#[test]
fn bounded_generic_boxes_require_the_exact_specialization() {
    let cancel = CancellationToken::default();
    let product = compile_as(GENERIC_URI, GENERIC);
    let program = product.program();
    let owner = program.root.index();
    let tables = &program.modules[owner].vtables;
    let specializations = tables
        .iter()
        .enumerate()
        .filter_map(|(index,t)|Some((index,t.definition()?)))
        .filter(|(_, table)| {
            matches!(table.targets.as_slice(), [CompactTarget::Function(target)]
                if product.function(*target).unwrap().identity.declaration.name() == Some("read") && matches!(table.receiver.kind(),TyKind::Struct(n) if !n.arguments.is_empty()))
        })
        .collect::<Vec<_>>();
    let [(first_index, first), (_, second)] = specializations.as_slice() else {
        panic!("expected two applied tables of the generic Read implementation");
    };
    assert_eq!(first.view.declaration, second.view.declaration);
    assert_ne!(first.receiver, second.receiver);
    let mut wrong_target = program.clone();
    let CompactVTable::Definition(row) = &mut wrong_target.modules[owner].vtables[*first_index]
    else {
        unreachable!()
    };
    row.targets.clone_from(&second.targets);
    assert_matches!(
        VerifiedCompactProgram::new(wrong_target, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "interface implementation signature",
            ..
        }
    );

    let mut stripped = program.clone();
    stripped.reload = None;
    VerifiedCompactProgram::new(stripped, &cancel).unwrap();

    let (wire, route) = function(&product, "routed");
    let code = product.instructions(wire).unwrap();
    let sources = product
        .known_receivers()
        .iter()
        .filter(|site| site.function == wire);
    // The second receiver changes on a loop edge. Its call shares the
    // first call's method signature but cannot inherit its witness.
    let sites: Vec<_> = code
        .iter()
        .enumerate()
        .filter(|(_, op)| matches!(op.opcode, Opcode::CallClosure | Opcode::CallInterface))
        .map(|(index, op)| {
            let maker = sources
                .clone()
                .find(|site| site.call as usize == index)
                .map(|site| code[site.constructor as usize].opcode);
            (op.opcode, maker)
        })
        .collect();
    assert_eq!(
        sites,
        [
            (Opcode::CallInterface, Some(Opcode::MakeInterface)),
            (Opcode::CallInterface, None),
            (Opcode::CallClosure, Some(Opcode::MakeClosure)),
        ]
    );
    let [make_first, make_second, invoke] =
        ["make_first", "make_second", "invoke"].map(|name| function(&product, name).1);
    let staged = Published::link(product, &cancel).unwrap();
    let route = staged.bind_named(&route).unwrap();
    let [make_first, make_second, invoke] =
        [make_first, make_second, invoke].map(|id| staged.bind_named(&id).unwrap());
    let shared = Arc::new(SharedProgram::new(staged));
    let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
    assert!(matches!(
        vm.run_named(&route, &[Argument::Scalar(1)], &cancel)
            .unwrap(),
        Value::Scalar(77)
    ));
    let first = rooted(
        vm.run_named(&make_first, &[Argument::Scalar(6)], &cancel)
            .unwrap(),
    );
    let second = rooted(
        vm.run_named(&make_second, &[Argument::Scalar(7)], &cancel)
            .unwrap(),
    );
    assert!(matches!(
        vm.run_named(&invoke, &[Argument::Ref(&first)], &cancel)
            .unwrap(),
        Value::Scalar(13)
    ));
    assert!(matches!(
        vm.run_named(&invoke, &[Argument::Ref(&second)], &cancel)
            .unwrap(),
        Value::Scalar(15)
    ));
    let current = patch::edit(
        &shared.committed(),
        GENERIC_URI,
        GENERIC,
        &GENERIC.replace("self.payload * 2", "self.payload * 3"),
        &cancel,
    );
    shared.publish(current).unwrap();
    assert!(matches!(
        vm.run_named(&route, &[Argument::Scalar(1)], &cancel)
            .unwrap(),
        Value::Scalar(107)
    ));
    assert!(matches!(
        vm.run_named(&invoke, &[Argument::Ref(&first)], &cancel)
            .unwrap(),
        Value::Scalar(19)
    ));
    assert!(matches!(
        vm.run_named(&invoke, &[Argument::Ref(&second)], &cancel)
            .unwrap(),
        Value::Scalar(22)
    ));
}

fn rooted(value: Value) -> TypedRoot {
    let Value::Ref(value) = value else {
        panic!("expected a reference")
    };
    value
}

fn args<'a>(value: &'a TypedRoot, other: &'a TypedRoot) -> [Argument<'a>; 3] {
    [
        Argument::Ref(value),
        Argument::Scalar(2),
        Argument::Ref(other),
    ]
}

fn reverse_wire_tables(mut product: CompactProgram) -> CompactProgram {
    let tables = &mut product.modules[0].vtables;
    assert_eq!(tables.len(), 2);
    tables.reverse();
    for body in &mut product.functions {
        let mut pc = 0;
        while pc < body.words.len() {
            let op = decode_at(&body.words, pc).unwrap();
            pc = op.next_pc;
            if let Operands::MakeInterface {
                dst,
                receiver,
                bank,
                table,
            } = op.operands
            {
                let flipped = encode(
                    Opcode::MakeInterface,
                    Operands::MakeInterface {
                        dst,
                        receiver,
                        bank,
                        table: 1 - table,
                    },
                )
                .unwrap();
                body.words[op.start_pc..op.next_pc].copy_from_slice(flipped.as_words());
            }
        }
    }
    wire_draft(product)
}

#[test]
fn old_box_and_retained_call_sites_select_current_methods_after_table_renumbering() {
    let cancel = CancellationToken::default();
    let product = compile_as(URI, SOURCE);
    let original_wire_zero = product.program().modules[0].vtables[0].clone();
    let snapshot = function(&product, "snapshot").1;
    let entries = [
        "make",
        "counter",
        "invoke",
        "bind",
        "invoke_bound",
        "make_other",
    ]
    .map(|name| function(&product, name).1);
    let before = Published::link(product, &cancel).unwrap();
    let [make, counter, invoke, bind, invoke_bound, make_other] =
        entries.map(|id| before.bind_named(&id).unwrap());
    let shared = Arc::new(SharedProgram::new(before.clone()));
    let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
    let old_box = rooted(
        vm.run_named(&make, &[Argument::Scalar(3)], &cancel)
            .unwrap(),
    );
    let arg = rooted(
        vm.run_named(&counter, &[Argument::Scalar(7)], &cancel)
            .unwrap(),
    );
    let closure = rooted(
        vm.run_named(&bind, &[Argument::Ref(&old_box)], &cancel)
            .unwrap(),
    );

    assert!(matches!(
        vm.run_named(&invoke, &args(&old_box, &arg), &cancel)
            .unwrap(),
        Value::Scalar(52)
    ));

    let candidate = compile_draft(URI, &SOURCE.replace("snapshot", "inspect"), &cancel);
    let owner = &candidate.modules[candidate.root.index()];
    let mut part = Part::new(owner.identity.clone());
    let view = owner
        .interfaces
        .iter()
        .find(|view| view.interface.declaration.name() == Some("Read"))
        .unwrap();
    assert!(view.methods.iter().any(|method| method.symbol == "inspect"));
    part.module.interfaces.push(view.clone());
    let incompatible = Patch {
        modules: vec![part],
        ..Patch::default()
    };
    rejected(
        &before,
        &incompatible,
        Rule::Update,
        "installed view or new interface",
    );

    let draft = compile_draft(
        URI,
        &SOURCE
            .replace("self.value * 10", "self.value * 100")
            .replace("self.value * 2", "self.value * 3"),
        &cancel,
    );
    let draft = reverse_wire_tables(draft);
    // A diagnostic names the definition in the patch, even when a
    // recycled active address differs from its position in the batch.
    let invoke_ordinal = draft
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some("invoke"))
        .unwrap();
    assert_ne!(draft.modules[0].vtables[0], original_wire_zero);
    let current = patch::prepare(&before, &with_operands(&before, draft), &cancel).unwrap();
    shared.publish(current).unwrap();
    let dispatch = Arc::downgrade(&before.revision);
    let method = before.function_ref(&snapshot).unwrap();
    let method_body = before.revision.body_index(method).unwrap();
    let old_method = Arc::downgrade(before.revision.code.select(method_body));
    let callable = vm.heap.root_slot(closure.root()).unwrap();
    // SAFETY: the typed root keeps the generated callable from bind alive.
    let target = unsafe {
        vm.heap
            .generated_target(callable, before.revision.image_id())
    }
    .unwrap()
    .body
    .local();
    let factory = before
        .revision
        .body_index(before.revision.resolve_named(&bind).unwrap())
        .unwrap();
    let old = Arc::downgrade(
        &before
            .revision
            .code
            .resolved(factory)
            .child(target)
            .body
            .unit,
    );
    drop(before);
    // SAFETY: the rooted box is live, so its receiver is allocated before marking.
    let receiver = unsafe {
        let boxed = vm.heap.root_slot(&old_box.root).unwrap();
        let (_, InterfaceReceiver::Ref(receiver)) = vm.heap.interface(boxed).unwrap() else {
            panic!("the retained struct receiver must be a reference");
        };
        receiver
    };
    // SAFETY: execution is idle and the callback queries the receiver before sweep.
    unsafe {
        vm.heap
            .collect_with_weak(&[], |marked| assert!(marked.is_marked(receiver)))
    }
    .unwrap();
    assert!(matches!(
        vm.run_named(&invoke, &args(&old_box, &arg), &cancel)
            .unwrap(),
        Value::Scalar(325)
    ));
    assert!(matches!(
        vm.run_named(&invoke_bound, &args(&closure, &arg), &cancel)
            .unwrap(),
        Value::Scalar(325)
    ));
    let new_box = rooted(
        vm.run_named(&make, &[Argument::Scalar(4)], &cancel)
            .unwrap(),
    );
    assert!(matches!(
        vm.run_named(&invoke, &args(&new_box, &arg), &cancel)
            .unwrap(),
        Value::Scalar(428)
    ));
    assert!(old.upgrade().is_some());
    assert!(dispatch.upgrade().is_none());
    assert!(
        old_method.upgrade().is_none(),
        "the old box must not pin the replaced method"
    );
    drop(closure);
    // SAFETY: still idle, and roots hold both boxes independently of the closure.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert!(
        old.upgrade().is_none(),
        "interface boxes must not pin the generated unit"
    );

    // Deliberately mislabel a live box at private ingress to reach the runtime
    // guard. Its other trait has the same ABI and concrete receiver type.
    let wrong = rooted(
        vm.run_named(&make_other, &[Argument::Scalar(3)], &cancel)
            .unwrap(),
    );
    let mislabeled = TypedRoot {
        ty: old_box.ty.clone(),
        root: wrong.root,
    };
    let Err(error) = vm.run_named(&invoke, &args(&mislabeled, &arg), &cancel) else {
        panic!("wrong interface witness was accepted")
    };
    assert!(matches!(error.fault, Fault::InvalidInterface));
    let location = error.location.unwrap();
    assert_eq!(location.image_id, vm.view.revision.image_id());
    assert_eq!(location.body.index() as usize, invoke_ordinal);
}

#[test]
fn exact_transitive_views_dispatch_after_gc_and_reload() {
    let cancel = CancellationToken::default();
    let product = compile_as(ANCESTRY_URI, ANCESTRY);
    // Both receivers use the same generic impl. Only Counter<i32> is
    // reachable through the ancestor table, including from an old box.
    let instances = [BuiltinType::I32, BuiltinType::Bool].map(|ty| {
        product
            .program()
            .functions
            .iter()
            .map(|body| &body.identity)
            .find(|id| {
                id.declaration.name() == Some("measure")
                    && matches!(id.arguments.as_slice(), [arg] if arg.kind() == &TyKind::Builtin(ty))
            })
            .unwrap()
            .clone()
    });
    assert_eq!(instances[0].declaration, instances[1].declaration);
    let check_views = |program: &Published| {
        let [ancestor, direct] = instances.each_ref().map(|id| {
            let slot = program.function_ref(id).unwrap();
            program.revision.function(slot).unwrap().native_result()
        });
        // An ancestor view may also request a complete component result.
        // Both still resolve their exact application on every publication.
        assert_eq!(ancestor, direct);
        assert_eq!(direct.unwrap().width(), 2);
    };
    let [make, make_other, evaluate, bind, invoke_bound] =
        ["make", "make_other", "evaluate", "bind", "invoke_bound"]
            .map(|name| function(&product, name).1);
    let before = link_projected(product, &cancel).unwrap();
    check_views(&before);
    let direct = before.bind_export("direct").unwrap();
    let [make, make_other, evaluate, bind, invoke_bound] =
        [make, make_other, evaluate, bind, invoke_bound].map(|id| before.bind_named(&id).unwrap());
    let shared = Arc::new(SharedProgram::new(before));
    let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
    assert!(matches!(
        vm.run_named(&direct, &[Argument::Scalar(3)], &cancel)
            .unwrap(),
        Value::Scalar(35)
    ));
    let child = rooted(
        vm.run_named(&make, &[Argument::Scalar(3)], &cancel)
            .unwrap(),
    );
    let other = rooted(
        vm.run_named(&make_other, &[Argument::Scalar(4)], &cancel)
            .unwrap(),
    );
    let args = [Argument::Ref(&child), Argument::Ref(&other)];
    let bound = rooted(vm.run_named(&bind, &args[..1], &cancel).unwrap());
    let bound_args = [Argument::Ref(&bound), Argument::Scalar(5)];
    vm.heap.collect_after_next_allocation();
    vm.heap.alloc_leaf(0, &[0; 128]).unwrap();
    let with_ballast = vm.heap.live_bytes();
    assert!(vm.heap.collection_due_for(0));
    assert!(matches!(
        vm.run_named(&evaluate, &args, &cancel).unwrap(),
        Value::Scalar(93)
    ));
    assert!(
        vm.heap.live_bytes() < with_ballast,
        "the upcast must collect"
    );
    assert!(matches!(
        vm.run_named(&invoke_bound, &bound_args, &cancel).unwrap(),
        Value::Scalar(35)
    ));

    let current = patch::edit(
        &shared.committed(),
        ANCESTRY_URI,
        ANCESTRY,
        &ANCESTRY.replace("self.value * 10", "self.value * 100"),
        &cancel,
    );
    check_views(&current.next);
    shared.publish(current).unwrap();
    // SAFETY: the VM is idle and the arguments and retained closure remain rooted.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert!(matches!(
        vm.run_named(&evaluate, &args, &cancel).unwrap(),
        Value::Scalar(633)
    ));
    assert!(matches!(
        vm.run_named(&invoke_bound, &bound_args, &cancel).unwrap(),
        Value::Scalar(305)
    ));
    assert!(matches!(
        vm.run_named(&direct, &[Argument::Scalar(3)], &cancel)
            .unwrap(),
        Value::Scalar(305)
    ));
}

#[test]
fn upcast_admission_requires_the_exact_parent_application() {
    let cancel = CancellationToken::default();
    let verified = compile_as(ANCESTRY_URI, ANCESTRY);
    let (evaluate, _) = function(&verified, "evaluate");
    let op = verified
        .instructions(evaluate)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::UpcastInterface)
        .unwrap();
    let Operands::Ab { a, .. } = op.operands else {
        unreachable!()
    };
    let mut wrong_source = verified.program().clone();
    let body = &mut wrong_source.functions[evaluate.index()];
    // `other` is a live box of the same trait family as the destination, but
    // its exact application takes bool instead of i32, with the same output.
    body.words[op.start_pc..op.next_pc].copy_from_slice(
        encode(Opcode::UpcastInterface, Operands::Ab { a, b: 1 })
            .unwrap()
            .as_words(),
    );
    assert_matches!(
        VerifiedCompactProgram::new(wrong_source, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "compact interface upcast ancestry",
            ..
        },
    );

    let mut missing_parent = verified.program().clone();
    let owner = missing_parent.root.index();
    let tables = &mut missing_parent.modules[owner].vtables;
    let wrong = tables
        .iter()
        .enumerate()
        .find_map(|(i, table)| {
            let table = table.definition()?;
            let Some(CompactTarget::Function(target)) = table.targets.first() else {
                return None;
            };
            matches!(
                verified
                    .function(*target)
                    .unwrap()
                    .signature
                    .params
                    .get(1)?
                    .kind(),
                TyKind::Builtin(BuiltinType::Bool)
            )
            .then_some(i as u32)
        })
        .unwrap();
    let parent = tables
        .iter_mut()
        .find_map(|t| {
            let CompactVTable::Definition(t) = t else {
                return None;
            };
            t.parents.first_mut()
        })
        .unwrap();
    parent.index = wrong;
    assert_matches!(
        VerifiedCompactProgram::new(missing_parent, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "interface parent row mismatch",
            ..
        },
    );
}
