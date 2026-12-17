use crate::code::tests::projection::link_projected;
mod native;
mod native_impl;

use std::sync::Arc;

use crate::heap::InterfaceReceiver;
use kagari_base::identity::DefinitionKind;
use kagari_bytecode::{
    program::{CompactTarget, CompactVTable},
    verify::{VerifiedCompactProgram, VerifyError},
    word::{decode_at, encode},
};
use kagari_exec::{
    call_contracts::construction::evidence::ConstructionSelection,
    exec_types::{InterfaceTableApplication, PublicItem},
    updates::CallRequirement,
};
use kagari_types::{scalar::BuiltinType, ty::TyKind};

use super::{
    Argument, CancellationToken, CompactProgram, Fault, LinkError, Opcode, Operands, RuntimeLimits,
    SharedProgram, StagedProgram, TypedRoot, Value, Vm, compile_as, compile_draft, function,
    wire_draft,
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
    let proof = |name| {
        module.contract.public_items.iter().find_map(|item| match item {
            PublicItem::InterfaceTable(table)
                if matches!(table.trait_type.kind(), TyKind::Trait(view) if view.declaration.name() == Some(name)) => Some(table),
            _ => None,
        }).unwrap()
    };
    let read = proof("Read");
    let factory = proof("Factory");
    let count = proof("Count");
    let permission = proof("Permission");
    let authorized = proof("Authorized");
    let (_, application) = function(&product, "read");
    assert_eq!(application.declaration.parent(), read.key.authored());
    assert_eq!(application.arguments.len(), 1);
    assert_eq!(read.bounds.len(), 1);
    assert_eq!(count.bounds.len(), 1);
    assert!(
        module
            .vtables
            .iter()
            .any(|table| table.application.key == count.key)
    );
    assert!(module.vtables.iter().all(|table| {
        ![&read.key, &factory.key, &permission.key, &authorized.key]
            .contains(&&table.application.key)
    }));

    // Even with the real authored script target, a receiver-less proof cannot
    // masquerade as an executable table.
    let (fixed, _) = function(&product, "fixed");
    let mut forged = program.clone();
    forged.modules[program.root.index()]
        .vtables
        .push(CompactVTable {
            application: InterfaceTableApplication {
                key: factory.key.clone(),
                arguments: Vec::new(),
            },
            targets: vec![CompactTarget::Function(fixed)],
        });
    assert_eq!(
        VerifiedCompactProgram::new(forged, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact interface construction witness")
    );

    let mut no_proof = program.clone();
    no_proof.modules[program.root.index()].contract.public_items.retain(|item| {
        !matches!(item, PublicItem::InterfaceTable(table) if table.key == authorized.key)
    });
    assert_eq!(
        VerifiedCompactProgram::new(no_proof, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact interface construction witness")
    );

    let (_, run) = function(&product, "run");
    let staged = StagedProgram::link(product, &cancel).unwrap();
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
    let (_, placement) = function(&product, "adjust");
    let source = program
        .update_evidence
        .sources
        .iter()
        .find(|source| source.bodies.contains(&placement))
        .unwrap();
    assert_ne!(source.declaration.module(), placement.module());
    assert_eq!(source.declaration.parent().unwrap().name(), Some("Read"));
    assert_eq!(source.declaration.name(), Some("adjust"));

    let [make, direct, bind, invoke] =
        ["make", "direct", "bind", "invoke"].map(|name| function(&product, name).1);
    let staged = StagedProgram::link(product, &cancel).unwrap();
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

    let override_default = shared.prepare(&cancel, |_| {
        Ok(compile_draft(
            DEFAULTS_URI,
            &DEFAULTS.replace(
                "impl Child for Counter {}",
                "impl Child for Counter { fn total(self, amount: i32) -> i32 { amount } }",
            ),
            &cancel,
        ))
    });
    assert!(
        matches!(override_default, Err(LinkError::IncompatiblePublicContract(owner))
        if owner.path_eq(&["consumer"]))
    );

    let current = shared
        .prepare(&cancel, |_| {
            Ok(compile_draft(
                DEFAULTS_URI,
                &DEFAULTS.replace("self.read() * 10", "self.read() * 100"),
                &cancel,
            ))
        })
        .unwrap();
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
fn inherited_body_proof_rejects_wrong_source_and_placement_scope_calls() {
    let cancel = CancellationToken::default();
    let verified = compile_as(DEFAULTS_URI, DEFAULTS);
    let (adjust, placement) = function(&verified, "adjust");
    let program = verified.program();
    let mut wrong_default = program.clone();
    let owner = verified.owner_module(adjust).unwrap().index();
    let tables = &mut wrong_default.modules[owner].contract.public_items;
    let origin = tables
        .iter_mut()
        .filter_map(|item| match item {
            PublicItem::InterfaceTable(table) => Some(&mut table.method_origins),
            _ => None,
        })
        .flatten()
        .find(|origin| origin.placement == placement.declaration)
        .unwrap();
    origin.authored = origin
        .authored
        .parent()
        .unwrap()
        .child(DefinitionKind::Method, "raw", 0)
        .unwrap();
    assert_eq!(
        VerifiedCompactProgram::new(wrong_default, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("interface implementation ABI")
    );

    let mut wrong_origin = program.clone();
    let sources = &mut wrong_origin.update_evidence.sources;
    let source = sources
        .iter_mut()
        .find(|source| source.bodies.contains(&placement))
        .unwrap();
    source.bodies.retain(|body| body != &placement);
    sources
        .iter_mut()
        .find(|source| source.declaration.name() == Some("read"))
        .unwrap()
        .bodies
        .push(placement);
    assert_eq!(
        VerifiedCompactProgram::new(wrong_origin, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact source owns a different body")
    );

    let mut wrong_helper = program.clone();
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
    let body = &mut wrong_helper.functions[adjust.index()];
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
    assert_eq!(
        VerifiedCompactProgram::new(wrong_helper, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("direct call target visibility")
    );
}

#[test]
fn bounded_generic_boxes_require_the_original_proof_and_exact_specialization() {
    let cancel = CancellationToken::default();
    let product = compile_as(GENERIC_URI, GENERIC);
    let program = product.program();
    let owner = program.root.index();
    let tables = &program.modules[owner].vtables;
    let specializations = tables
        .iter()
        .enumerate()
        .filter(|(_, table)| {
            !table.application.arguments.is_empty()
                && matches!(table.targets.as_slice(), [CompactTarget::Function(target)]
                if product.function(*target).unwrap().identity.declaration.name() == Some("read"))
        })
        .collect::<Vec<_>>();
    let [(first_index, first), (second_index, second)] = specializations.as_slice() else {
        panic!("expected two applied tables of the generic Read implementation");
    };
    assert_eq!(first.application.key, second.application.key);
    assert_ne!(first.application.arguments, second.application.arguments);
    let mut wrong_target = program.clone();
    wrong_target.modules[owner].vtables[*first_index]
        .targets
        .clone_from(&tables[*second_index].targets);
    assert_eq!(
        VerifiedCompactProgram::new(wrong_target, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact interface target identity or role")
    );

    let mut no_bound_proof = program.clone();
    let evidence = &mut no_bound_proof.update_evidence;
    let mut changed = false;
    for call in evidence
        .bodies
        .iter_mut()
        .flat_map(|body| &mut body.requirement.calls)
        .chain(
            evidence
                .sources
                .iter_mut()
                .flat_map(|source| &mut source.calls),
        )
        .chain(&mut evidence.selections)
    {
        if let CallRequirement::Construction(witness) = call
            && let ConstructionSelection::Declared {
                implementation,
                constructions,
                ..
            } = &mut witness.selection
            && implementation == &first.application
        {
            changed |= !constructions.is_empty();
            constructions.clear();
        }
    }
    assert!(
        changed,
        "the original box must carry a proved Marker construction"
    );
    assert_eq!(
        VerifiedCompactProgram::new(no_bound_proof, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact interface construction witness")
    );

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
    let staged = StagedProgram::link(product, &cancel).unwrap();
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
    let current = shared
        .prepare(&cancel, |_| {
            Ok(compile_draft(
                GENERIC_URI,
                &GENERIC.replace("self.payload * 2", "self.payload * 3"),
                &cancel,
            ))
        })
        .unwrap();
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
    let original_wire_zero = product.program().modules[0].vtables[0].application.clone();
    let entries = [
        "make",
        "counter",
        "invoke",
        "bind",
        "invoke_bound",
        "make_other",
    ]
    .map(|name| function(&product, name).1);
    let before = StagedProgram::link(product, &cancel).unwrap();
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

    let incompatible = shared.prepare(&cancel, |_| {
        let source = SOURCE.replace("snapshot", "inspect");
        Ok(compile_draft(URI, &source, &cancel))
    });
    let Err(error) = incompatible else {
        panic!("replaced second method was accepted");
    };
    assert!(
        matches!(&error, LinkError::IncompatibleDeclaration(id) if id.name() == Some("snapshot")),
        "{error:?}"
    );

    let current = shared
        .prepare(&cancel, |_| {
            let draft = compile_draft(
                URI,
                &SOURCE
                    .replace("self.value * 10", "self.value * 100")
                    .replace("self.value * 2", "self.value * 3"),
                &cancel,
            );
            let draft = reverse_wire_tables(draft);
            assert_ne!(draft.modules[0].vtables[0].application, original_wire_zero);
            Ok(draft)
        })
        .unwrap();
    shared.publish(current).unwrap();
    let old = Arc::downgrade(&before.image.code);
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
    drop(closure);
    // SAFETY: still idle, and roots hold both boxes independently of the closure.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert!(
        old.upgrade().is_none(),
        "interface boxes must not pin an image"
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
    assert_eq!(
        error.location.unwrap().body,
        vm.active
            .body_index(vm.active.resolve_named(&invoke).unwrap())
            .unwrap()
    );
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
    let check_views = |program: &StagedProgram| {
        let [ancestor, direct] = instances.each_ref().map(|id| {
            let slot = program.function_ref(id).unwrap();
            program.image.function(slot).unwrap().native_result()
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

    let current = shared
        .prepare(&cancel, |_| {
            Ok(compile_draft(
                ANCESTRY_URI,
                &ANCESTRY.replace("self.value * 10", "self.value * 100"),
                &cancel,
            ))
        })
        .unwrap();
    check_views(&current);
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
    assert_eq!(
        VerifiedCompactProgram::new(wrong_source, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact interface upcast ancestry"),
    );

    let mut missing_parent = verified.program().clone();
    let owner = missing_parent.root.index();
    let tables = &mut missing_parent.modules[owner].vtables;
    tables.retain(|table| {
        // Remove only the i32 target. The sibling bool application has the same declaration.
        let Some(CompactTarget::Function(target)) = table.targets.first() else {
            return true;
        };
        !matches!(
            verified.function(*target).unwrap().signature.params[1].kind(),
            TyKind::Builtin(BuiltinType::I32)
        )
    });
    assert_eq!(
        VerifiedCompactProgram::new(missing_parent, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact interface parent lacks an exact local table"),
    );
}
