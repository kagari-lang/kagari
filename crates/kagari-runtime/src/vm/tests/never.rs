use super::{
    Argument, CancellationToken, Fault, Opcode, Operands, OptLevel, ResultSlot, RuntimeLimits,
    StagedProgram, Value, Vm, compile_with_level, function,
};
use kagari_bytecode::word::numeric::{NumericBinaryOp, NumericOp};
use kagari_types::{arithmetic::ArithmeticError, scalar::error::ScalarError};

const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-never.kgr");

#[test]
fn ordinary_never_calls_preserve_the_callee_trap_and_completed_effects() {
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Release] {
        let product = compile_with_level("compact-kernel-never.kgr", SOURCE, level);
        let (stop, stop_id) = function(&product, "stop");
        let (forward, _) = function(&product, "forward");
        let (main, main_id) = function(&product, "main");
        let (_, marker_id) = function(&product, "get_marker");
        for (caller, callee) in [(main, forward), (forward, stop)] {
            let code = product.instructions(caller).unwrap();
            let [call, guard] = code
                .windows(2)
                .find(|pair| pair[0].opcode == Opcode::CallDirect)
                .unwrap()
            else {
                unreachable!()
            };
            assert!(matches!(call.operands,
                Operands::CallDirect { target, result: ResultSlot::Unit, .. }
                if target as usize == callee.index()
            ));
            assert_eq!(guard.opcode, Opcode::Trap);
            assert_eq!(call.next_pc, guard.start_pc);
            assert!(
                product
                    .function(callee)
                    .unwrap()
                    .signature
                    .result
                    .is_never()
            );
        }
        let divide_pc = product
            .instructions(stop)
            .unwrap()
            .iter()
            .find_map(|op| {
                matches!(
                    op.operands,
                    Operands::Numeric {
                        op: NumericOp::Binary {
                            op: NumericBinaryOp::Div,
                            ..
                        },
                        ..
                    }
                )
                .then_some(op.start_pc)
            })
            .unwrap();
        let image = StagedProgram::link(product, &cancel).unwrap();
        let entry = image.function_ref(&main_id).unwrap();
        let stop = image.function_ref(&stop_id).unwrap();
        let marker = image.function_ref(&marker_id).unwrap();
        let mut vm = Vm::dedicated(image.image.clone(), RuntimeLimits::default());
        let args = |fail| [Argument::Scalar(fail), Argument::Scalar(0)];
        assert!(matches!(
            vm.run(entry, &args(0), &cancel),
            Ok(Value::Scalar(42))
        ));
        assert!(matches!(vm.run(marker, &[], &cancel), Ok(Value::Scalar(0))));
        let Err(error) = vm.run(entry, &args(1), &cancel) else {
            panic!("Never call must propagate the original trap");
        };
        assert!(matches!(
            error.fault,
            Fault::Numeric(ScalarError::Arithmetic(ArithmeticError::DivisionByZero))
        ));
        let location = error.location.unwrap();
        assert_eq!(location.body, image.image.body_index(stop).unwrap());
        assert_eq!(location.pc, divide_pc);
        let span = location.source.unwrap().span;
        assert_eq!(
            &SOURCE[span.start as usize..span.end as usize],
            "1 / divisor"
        );
        assert!(matches!(
            vm.run(marker, &[], &cancel),
            Ok(Value::Scalar(20))
        ));
    }
}
