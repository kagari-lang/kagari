use crate::tests::{common, standard};
use kagari_bytecode::word::{Opcode, Operands};
use kagari_exec::{abi::representation::ValueType, exec_types::GeneratedEntry, ids::FunctionRef};
use kagari_mir::{
    instruction::{Instruction, OperationResult, Terminator},
    verify::MirVerificationErrorKind,
};
use kagari_types::scalar::BuiltinType;

#[test]
fn unit_callable_bridge_forwards_completion_not_an_unrelated_unit() {
    let mir = common::mir_ok(
        "fn run(callback: fn() -> ()) { val boxed: Fn<(), Output = ()> = callback; boxed.call(()) }",
    );
    let mut module = mir
        .modules()
        .iter()
        .find(|m| &m.identity == mir.root())
        .unwrap()
        .clone()
        .into_unverified();
    let wrapper = module
        .functions
        .iter_mut()
        .find(|f| {
            matches!(
                f.instance.generated.as_deref(),
                Some(GeneratedEntry::BridgeWrapper(_))
            )
        })
        .unwrap();
    let entry = &mut wrapper.blocks[wrapper.entry.index()];
    let Some(Instruction::Call {
        dst: OperationResult::DiscardUnit,
        args,
        ..
    }) = entry.instructions.last()
    else {
        panic!("Unit bridge must discard the adapter's payload");
    };
    assert!(matches!(entry.terminator, Some(Terminator::Return(None))));

    // The argument tuple is also Unit. Returning it type-checks, but does not forward the call.
    assert_eq!(args[1].ty, ValueType::Unit);
    entry.terminator = Some(Terminator::Return(Some(args[1])));
    assert!(
        matches!(common::verify_edited(module), Err(error) if error.kind == MirVerificationErrorKind::InvalidInterfaceTable)
    );
}

#[test]
fn conditions_and_discarded_results_keep_effects_without_payloads() {
    let source = include_str!("../../../tests/fixtures/lowering/consumer-demand.kgr");
    let mir = common::mir_ok(source);
    let root = mir
        .modules()
        .iter()
        .find(|m| &m.identity == mir.root())
        .unwrap();
    let function = |name: &str| root.functions.iter().find(|f| f.name == name).unwrap();
    let guarded = function("guarded");
    assert!(
        guarded
            .blocks
            .iter()
            .all(|block| block.parameters.is_empty())
    );
    assert!(!guarded.temps.iter().any(|temp| temp.ty == ValueType::Unit));
    assert_eq!(
        guarded
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .filter(|inst| matches!(
                inst,
                Instruction::Call {
                    dst: OperationResult::DiscardUnit,
                    ..
                }
            ))
            .count(),
        3
    );
    let partial = function("partial");
    let calls: Vec<_> = partial
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|inst| match inst {
            Instruction::Call { dst, .. } => Some(*dst),
            _ => None,
        })
        .collect();
    assert!(matches!(calls.as_slice(), [OperationResult::Diverges]));
    assert!(
        partial
            .blocks
            .iter()
            .any(|block| matches!(block.terminator, Some(Terminator::Return(None))))
    );

    let used = function("used");
    let saved = used
        .debug
        .locals
        .iter()
        .find(|binding| binding.name == "saved")
        .unwrap();
    assert_eq!(saved.ty, ValueType::Unit);
    let mut instructions = used.blocks.iter().flat_map(|block| &block.instructions);
    let result = instructions
        .clone()
        .find_map(|inst| match inst {
            Instruction::Call {
                dst: OperationResult::Value(value),
                ..
            } if value.ty == ValueType::Unit => Some(*value),
            _ => None,
        })
        .unwrap();
    assert!(instructions.any(|inst| matches!(inst, Instruction::StoreLocal { local, src } if *local == saved.local && *src == result)));
    let awaits: Vec<_> = function("resume$resume")
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|inst| match inst {
            Instruction::Await { dst, .. } => Some(*dst),
            _ => None,
        })
        .collect();
    assert!(
        matches!(awaits.as_slice(), [OperationResult::DiscardUnit, OperationResult::Value(value)] if value.ty == ValueType::Unit)
    );

    let cancel = Default::default();
    let verified = common::source_free_compact(&mir, &cancel);
    let program = verified.program();
    let constants = &program.modules[program.root.index()].constants;
    for name in ["effect", "guarded", "trace", "used"] {
        let index = program
            .functions
            .iter()
            .position(|body| body.identity.declaration.name() == Some(name))
            .unwrap();
        let code = verified.instructions(FunctionRef::new(index)).unwrap();
        let loads_unit = code.iter().any(|inst| {
            matches!(
                (inst.opcode, &inst.operands),
                (Opcode::LoadConst | Opcode::LoadConstWide, Operands::Index { index, .. })
                    if constants[*index as usize].ty == BuiltinType::Unit
            )
        });
        assert_eq!(loads_unit, name == "used", "{name}");
        if matches!(name, "effect" | "guarded") {
            assert!(code.iter().any(|inst| inst.opcode == Opcode::ReturnUnit));
        }
    }
    let linked = standard::engine(&cancel).link(verified, &cancel).unwrap();
    let trace = linked.bind::<(bool, i32), i32>("trace").unwrap();
    let mut actor = linked.runtime(Default::default());
    for (ready, count, expected) in [
        (false, 1, 6),
        (true, 50, 6),
        (true, 2, 136),
        (true, 1, 1245),
    ] {
        assert_eq!(
            actor
                .call_with_cancel(trace, (ready, count), &cancel)
                .unwrap(),
            expected
        );
    }
}
