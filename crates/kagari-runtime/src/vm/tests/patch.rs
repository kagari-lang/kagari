use std::{collections::HashSet, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    patch::{Directory, Function, Part, Patch},
    word::{Opcode, Operands, ResultSlot},
};

use crate::{
    code::{
        BodyIndex, StagedProgram,
        patch::Binary,
        tests::{calling_product, emit, i32_constant, source_free_product},
    },
    vm::{FaultOrigin, RuntimeLimits, Value, Vm},
};

#[test]
fn a_source_free_patch_links_only_the_supplied_caller_and_uses_the_installed_slot() {
    let cancel = CancellationToken::default();
    let input = source_free_product(calling_product(i32_constant(42), false), &cancel);
    let mut directory = Directory::new(&input, &cancel).unwrap().unwrap();
    let mut caller = input.program().functions[1].clone();
    let callee = caller.identity.clone();
    let module = callee.module().clone();
    let staged = StagedProgram::link(input, &cancel).unwrap();
    let mut renamed = calling_product(i32_constant(0), true);
    caller.identity = renamed.functions.remove(1).identity;
    caller.words.clear();
    caller.debug = Default::default();
    emit(
        &mut caller,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 0,
            target: 0,
            result: ResultSlot::Scalar(0),
        },
    );
    emit(&mut caller, Opcode::ReturnScalar, Operands::A { a: 0 });
    let patch = Patch {
        modules: vec![Part::new(module.clone())],
        functions: vec![Function::Reference(callee), Function::Add(caller)],
        ..Patch::default()
    };
    let bytes = patch.encode(directory.predecessor(), &cancel).unwrap();
    let binary = Binary {
        base: &staged,
        owners: &HashSet::from([module]),
    };
    let linked = binary.prepare(&directory, &bytes, &cancel).unwrap();
    let [unit] = &*linked.units else {
        panic!("only the caller needs preparation")
    };
    directory.commit(linked.extension, &cancel).unwrap();
    // Before H3 connects shared pages, admit the supplied unit explicitly
    // against the unchanged ordinary bindings.
    let mut vm = Vm::dedicated(staged.image, RuntimeLimits::default());
    vm.with_execution([0, 1], &cancel, |execution| {
        execution
            .enter_body(BodyIndex::new(0), Some(Arc::clone(unit)), None, &[])
            .unwrap();
        assert!(matches!(
            execution.run_loop(&mut FaultOrigin::Instruction),
            Ok(Value::Scalar(42))
        ));
    });
}
