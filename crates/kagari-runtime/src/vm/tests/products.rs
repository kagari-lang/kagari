//! Root lifetimes and nominal chains after independent bytecode loading.

use super::{
    Argument, CancellationToken, Fault, Opcode, RuntimeLimits, StagedProgram, Value, Vm,
    assert_idle, compile, function,
};
use std::fmt::Write;

#[test]
fn mixed_products_retain_shared_edges_until_last_replacement() {
    let cancel = CancellationToken::default();
    let program = compile(include_str!("../../../tests/fixtures/value-roots.kgr"));
    let [keep, replace] = ["keep", "replace"].map(|name| function(&program, name).0);
    let image = StagedProgram::link(program, &cancel).unwrap().image;
    let mut vm = Vm::dedicated(image, RuntimeLimits::default());
    let Value::Ref(items) = vm.run(keep, &[], &cancel).unwrap() else {
        panic!("missing array")
    };
    let array = vm.heap.root_slot(items.root()).unwrap();
    // SAFETY: both snapshots are reachable through the registered array.
    let [cell, data] = unsafe {
        let first = vm.heap.array_ref(array, 0).unwrap();
        vm.heap.refs(first).unwrap().try_into().unwrap()
    };
    for (index, expected) in [(0, 48), (1, 49)] {
        // SAFETY: at least the second snapshot still retains both edges.
        unsafe {
            vm.heap.collect_with_weak(&[], |marked| {
                assert!(marked.is_marked(cell));
                assert!(marked.is_marked(data));
            })
        }
        .unwrap();
        let result = vm
            .run(
                replace,
                &[Argument::Ref(&items), Argument::Scalar(index)],
                &cancel,
            )
            .unwrap();
        assert!(matches!(result, Value::Scalar(n) if n == expected));
        assert_idle(vm.dedicated.as_deref().unwrap());
    }
    // SAFETY: inspect weak marks before either former edge can be swept.
    unsafe {
        vm.heap.collect_with_weak(&[], |marked| {
            assert!(!marked.is_marked(cell));
            assert!(!marked.is_marked(data));
        })
    }
    .unwrap();
    drop(items);
    // SAFETY: no live roots or frames remain.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_eq!(vm.heap.live_bytes(), 0);
}

#[test]
fn deep_products_round_trip_through_managed_storage_in_either_order() {
    let cancel = CancellationToken::default();
    let mut body = String::from("pub fn main() -> i32 { val v0 = V0 { x: -42 };");
    let mut rows = vec![String::from("value struct V0 { val x: i32 }")];
    for i in 1..=64 {
        rows.push(format!("value struct V{i} {{ val x: V{} }}", i - 1));
        writeln!(body, "val v{i} = V{i} {{ x: v{} }};", i - 1).unwrap();
    }
    body.push_str("val xs = [v64]; val r64 = xs[0];");
    for i in (1..=64).rev() {
        writeln!(body, "val r{} = r{i}.x;", i - 1).unwrap();
    }
    body.push_str("-r0.x }");
    for _ in 0..2 {
        let program = compile(&(rows.join("\n") + &body));
        let image = StagedProgram::link(program, &cancel).unwrap().image;
        let mut vm = Vm::dedicated(image.clone(), RuntimeLimits::default());
        assert!(matches!(
            vm.run(image.entry().unwrap(), &[], &cancel),
            Ok(Value::Scalar(42))
        ));
        rows.reverse();
    }
}

#[test]
fn failed_product_store_preserves_rhs_effects_and_original_row() {
    let cancel = CancellationToken::default();
    let product = compile(include_str!("../../../tests/fixtures/product-store.kgr"));
    let [rows, log, edit, inspect] =
        ["rows", "log", "edit", "inspect"].map(|name| function(&product, name).0);
    let store = product
        .instructions(edit)
        .unwrap()
        .iter()
        .find(|i| i.opcode == Opcode::ArraySetRef)
        .unwrap()
        .start_pc;
    let image = StagedProgram::link(product, &cancel).unwrap().image;
    let mut vm = Vm::dedicated(image, RuntimeLimits::default());
    let Value::Ref(items) = vm.run(rows, &[], &cancel).unwrap() else {
        panic!("missing rows")
    };
    let Value::Ref(effects) = vm.run(log, &[], &cancel).unwrap() else {
        panic!("missing log")
    };
    let args = [
        Argument::Ref(&items),
        Argument::Ref(&effects),
        Argument::Scalar(u64::MAX),
    ];
    let Err(error) = vm.run(edit, &args, &cancel) else {
        panic!("invalid store committed")
    };
    assert!(matches!(error.fault, Fault::ArrayIndexOutOfBounds));
    assert_eq!(error.location.unwrap().pc, store);
    assert_idle(vm.dedicated.as_deref().unwrap());
    assert!(matches!(
        vm.run(inspect, &args[..2], &cancel),
        Ok(Value::Scalar(13456))
    ));
    vm.run(
        edit,
        &[
            Argument::Ref(&items),
            Argument::Ref(&effects),
            Argument::Scalar(0),
        ],
        &cancel,
    )
    .unwrap();
    assert!(matches!(
        vm.run(inspect, &args[..2], &cancel),
        Ok(Value::Scalar(27456))
    ));
}
