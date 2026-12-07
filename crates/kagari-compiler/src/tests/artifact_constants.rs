use crate::{source::program::lower_program_with_demands, tests::common};
use kagari_bytecode::instruction::ConstantOperand;
use kagari_mir::{
    instruction::{Constant, Instruction},
    program::{updates, verify_program},
};

#[test]
fn kbc_preserves_float_bits_and_constant_pool_identity() {
    let cancel = Default::default();
    for (ty, nan, negative_zero) in [
        ("f32", 0x7fc0_4242, 0x8000_0000),
        ("f64", 0x7ff8_0000_0000_4242, 0x8000_0000_0000_0000),
    ] {
        let checked = common::bare_program(&format!(
            "fn main() -> {ty} {{ val a: {ty} = 0.0; val b: {ty} = 1.0; a + b }}"
        ));
        let original = lower_program_with_demands(
            &common::bare_compilation(&checked),
            &Default::default(),
            None,
        )
        .unwrap()
        .into_unverified();
        for (first, second) in [(nan, nan + 1), (0, negative_zero), (nan, nan)] {
            let mut mir = original.clone();
            let module = mir
                .modules
                .iter_mut()
                .find(|module| module.identity == mir.root)
                .unwrap();
            let mut bits = [first, second].into_iter();
            for instruction in &mut module.functions[0].blocks[0].instructions {
                match instruction {
                    Instruction::LoadConst {
                        constant: Constant::F32(value),
                        ..
                    } => {
                        *value = f32::from_bits(bits.next().unwrap() as u32);
                    }
                    Instruction::LoadConst {
                        constant: Constant::F64(value),
                        ..
                    } => {
                        *value = f64::from_bits(bits.next().unwrap());
                    }
                    _ => {}
                }
            }
            assert!(bits.next().is_none());
            mir.update_evidence =
                updates::refresh(&mir.modules, &mir.update_evidence, &cancel).unwrap();
            let verified = verify_program(mir, &cancel).unwrap();
            let decoded = common::source_free_bytecode(&verified, &cancel);
            let program = decoded.program();
            let constants = &program.modules[program.root.index()].constants;
            let mut actual: Vec<_> = constants
                .iter()
                .map(|operand| match (ty, operand) {
                    ("f32", ConstantOperand::F32(value)) => u64::from(value.to_bits()),
                    ("f64", ConstantOperand::F64(value)) => value.to_bits(),
                    _ => panic!("expected {ty} constant, got {operand:?}"),
                })
                .collect();
            let mut expected = vec![first, second];
            expected.sort_unstable();
            expected.dedup();
            actual.sort_unstable();
            assert_eq!(actual, expected);
        }
    }
}
