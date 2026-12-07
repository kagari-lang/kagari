use std::sync::Arc;

use kagari_bytecode::compact::word::{decode_at, encode};

use super::{
    Argument, CancellationToken, CompactProgram, Fault, Limits, LinkError, Opcode, Operands,
    SharedProgram, StagedProgram, TypedRoot, Value, Vm, compile_as, compile_draft, function,
    wire_draft,
};

const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-interfaces.kgr");
const URI: &str = "compact-kernel-interfaces.kgr";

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
                table,
            } = op.operands
            {
                let flipped = encode(
                    Opcode::MakeInterface,
                    Operands::MakeInterface {
                        dst,
                        receiver,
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
    let mut vm = Vm::actor(shared.clone(), Limits::default());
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
        vm.heap.interface(boxed).unwrap().1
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
