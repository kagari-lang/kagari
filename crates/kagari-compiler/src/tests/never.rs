use crate::source::{lower::instances::MirLoweringOptions, program::lower_program_with_demands};
use crate::tests::common::{self, lower_root};
use kagari_exec::{
    abi::representation::ValueType, contracts::ContractError, exec_types::GeneratedEntry,
};
use kagari_mir::{
    ids::TempId,
    instruction::{CallTarget, Instruction, MirValue, OperationResult, Terminator},
    verify::MirVerificationErrorKind,
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

#[test]
fn never_functions_reject_even_never_typed_return_operands() {
    let input = common::program_ok("fn impossible(value: !) -> ! { value }");
    let mir = lower_root(&input, &Default::default()).unwrap();
    let mut raw = mir.into_unverified();
    let function = raw
        .functions
        .iter_mut()
        .find(|f| f.name == "impossible")
        .unwrap();
    assert!(function.temps.is_empty());
    assert!(matches!(
        function.blocks[function.entry.index()].terminator,
        Some(Terminator::Unreachable)
    ));
    function.blocks[function.entry.index()].terminator = Some(Terminator::Return(Some(MirValue {
        temp: TempId::new(0),
        ty: ValueType::Never,
    })));
    assert!(matches!(
        common::verify_edited(raw).unwrap_err().kind,
        MirVerificationErrorKind::Contract(ContractError::InvalidOperation {
            reason: "Never function cannot return"
        })
    ));
}

#[test]
fn never_calls_terminate_without_emitting_following_effects() {
    let input = common::program_ok(
        "fn fail() -> ! { fail() } fn effect() {} fn main() -> i32 { fail(); effect(); 42 }",
    );
    let mir = lower_root(&input, &Default::default()).unwrap();
    let main = mir.functions.iter().find(|f| f.name == "main").unwrap();
    assert!(
        main.blocks
            .iter()
            .all(|block| !matches!(block.terminator, Some(Terminator::Return(_))))
    );
    common::compact_with_edited_root(&input, &mir);
}

#[test]
fn specialized_never_operand_does_not_admit_later_calls_or_layouts() {
    let source = common::bare_program(include_str!(
        "../../tests/fixtures/specialized-call-reachability.kgr"
    ));
    let options = MirLoweringOptions {
        // Only `collect<!>` fits; its callback's result is symbolic before specialization.
        max_generic_instances: 1,
        ..Default::default()
    };
    let program =
        lower_program_with_demands(&common::bare_compilation(&source), &options, None).unwrap();
    let module = program
        .modules()
        .iter()
        .find(|module| &module.identity == program.root())
        .unwrap();
    let collect = module
        .functions
        .iter()
        .find(|function| function.instance.declaration.name() == Some("collect"))
        .unwrap();
    assert_eq!(
        collect.instance.arguments,
        [Ty::builtin(BuiltinType::Never)]
    );
    let entry = &collect.blocks[collect.entry.index()];
    assert!(entry.instructions.iter().any(|instruction| matches!(
        instruction,
        Instruction::Call {
            dst: OperationResult::Diverges,
            callee: CallTarget::Closure {
                return_type: ValueType::Never,
                ..
            },
            ..
        }
    )));
    assert!(matches!(entry.terminator, Some(Terminator::Unreachable)));
    assert!(module.functions.iter().all(|function| !matches!(
        function.instance.declaration.name(),
        Some("late" | "finish")
    )));
    assert!(
        module
            .structures
            .iter()
            .all(|layout| layout.declaration.name() != Some("Payload"))
    );
}

#[test]
fn intrinsic_callable_bridge_forwards_divergence_without_a_return() {
    let mir = common::mir_ok(include_str!("../../tests/fixtures/never-bridge.kgr"));
    let wrapper = mir
        .modules()
        .iter()
        .flat_map(|module| &module.functions)
        .find(|f| {
            matches!(
                f.instance.generated.as_deref(),
                Some(GeneratedEntry::BridgeWrapper(_))
            ) && f.return_type == ValueType::Never
        })
        .expect("concrete Fn wrapper");
    let entry = &wrapper.blocks[wrapper.entry.index()];
    assert!(matches!(
        entry.instructions.last(),
        Some(Instruction::Call {
            dst: OperationResult::Diverges,
            callee: CallTarget::Function(_),
            ..
        })
    ));
    assert!(matches!(entry.terminator, Some(Terminator::Unreachable)));
}
