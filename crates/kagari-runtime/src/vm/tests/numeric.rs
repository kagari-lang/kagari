use super::{
    Argument, CallFrame, CancellationToken, CheckedCompilation, Execution, Fault, GcHeap,
    MirLoweringOptions, Opcode, Origin, RuntimeLimits, Scratch, SemanticDb, SourceFile,
    SourceSnapshot, StaticCells, Value, VerifiedCompactProgram, Vm, assert_idle, compact_emit,
    function, link_core_fixture, lower_program, verify, wire,
};
use crate::api::compact_fixture::foundation;
use kagari_core_source::include_foundation;
use kagari_mir::passes::OptLevel;
use kagari_types::{
    arithmetic::{ArithmeticError, OverflowPolicy},
    scalar::error::ScalarError,
};
use std::{collections::HashMap, sync::Arc};

const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-numeric.kgr");

fn compile(level: OptLevel, cancel: &CancellationToken) -> VerifiedCompactProgram {
    let file = Arc::new(SourceFile::new("compact-numeric.kgr", SOURCE));
    let root = file.id();
    let sources = include_foundation(SourceSnapshot::single_file(file), cancel).unwrap();
    let sources = sources
        .project_modules(
            |file| {
                let module = file.module_identity();
                (file.id() == root || foundation(module, &[])).then(|| module.clone())
            },
            sources.packages().clone(),
            cancel,
        )
        .unwrap();
    let snapshot = SemanticDb::default().snapshot(sources, cancel).unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_program(&checked, cancel).unwrap();
    let mut options = MirLoweringOptions::default();
    options.optimization.level = level;
    let mir = lower_program(&input, &options).unwrap();
    let product = compact_emit::emit_with_level(&mir, level, cancel).unwrap();
    let bytes = wire::encode(&product, cancel).unwrap();
    VerifiedCompactProgram::new(wire::decode(&bytes, cancel).unwrap(), cancel).unwrap()
}

#[test]
fn compiled_numeric_escapes_preserve_exact_carriers_and_failure_origins() {
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Release] {
        let product = compile(level, &cancel);
        let root = &product.program().modules[product.program().root.index()].identity;
        let identities: HashMap<_, _> = product
            .program()
            .functions
            .iter()
            .filter_map(|body| {
                let identity = &body.identity;
                (identity.module() == root && identity.generated.is_none()).then(|| {
                    (
                        identity.declaration.name().unwrap().to_owned(),
                        identity.clone(),
                    )
                })
            })
            .collect();
        let (wire_float, _) = function(&product, "float64_mul_add");
        let expected: Vec<_> = product
            .instructions(wire_float)
            .unwrap()
            .iter()
            .map(|op| (op.start_pc, op.opcode))
            .collect();
        let image = link_core_fixture(product, &cancel);
        let entry = |name| image.function_ref(&identities[name]).unwrap();
        let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
        let mask = image.revision.function(entry("mask")).unwrap();
        assert_eq!(
            mask.packed_instructions()
                .any(|instruction| instruction.opcode() == Opcode::NumericConvert),
            level == OptLevel::None
        );
        let float = entry("float64_mul_add");
        let args = [f64::INFINITY, 0.0, 1.0].map(|value| Argument::Scalar(value.to_bits()));
        // The straight-line trace must expose both original binary sites
        // even when the linked interpreter selects them at primary dispatch.
        let body = image.revision.function(float).unwrap();
        let mut observed = Vec::new();
        let mut observe = |_: &mut GcHeap, _: &mut Scratch, frame: CallFrame, opcode| {
            observed.push((body.word_pc(frame.pc), opcode));
        };
        let mut scratch = Scratch::default();
        let nan = Execution {
            actor_data: &mut Default::default(),
            conversion_limits: Default::default(),
            image: &image.revision,
            heap: &mut GcHeap::new(),
            statics: &mut StaticCells::default(),
            scratch: &mut scratch,
            limits: RuntimeLimits::default(),
            cancel: &cancel,
            host: None,
            tasks: None,
            native: None,
            observation: None,
            #[cfg(feature = "debugger")]
            debugger: None,
            before_instruction: Some(&mut observe),
        }
        .run(float, &args)
        .unwrap();
        assert_eq!(observed, expected);
        assert_idle(&scratch);
        assert!(matches!(nan, Value::Scalar(bits) if f64::from_bits(bits).is_nan()));
        let f32_bits = |n: f32| u64::from(n.to_bits());
        let cases: [(&str, &[u64], u64); _] = [
            ("divide", &[(-43i32) as u64, 2], (-21i32) as u64),
            ("remainder", &[u64::MAX, 2], 1),
            ("remainder_imm", &[(-65524_i32) as u64], (-3_i32) as u64),
            ("narrow_add", &[(-2i8) as u64, 3], 1),
            ("narrow_negate", &[(-127i8) as u64], 127),
            ("negate", &[(-511i64) as u64], 511),
            ("shift_mix", &[(-128i8) as u64, 3], 15),
            ("shift_mix", &[1, 8], (-2i8) as u64),
            ("shift_right", &[128, 8], 128),
            ("shift_sum", &[1, 0, 32], 0),
            ("shift_left", &[128, 1], 0),
            ("shift_right", &[128, 7], 1),
            ("shift_sum", &[0x4000_0000, 1, 1], i32::MIN as u64),
            ("mask", &[0b1000, 0b0110, 0b0111], 0b1001),
            ("float32", &[f32_bits(5.0), f32_bits(2.0)], f32_bits(-4.0)),
            ("float32", &[f32_bits(2.0), f32_bits(2.0)], f32_bits(-0.0)),
            (
                "float64",
                &[8.0f64.to_bits(), 2.0f64.to_bits()],
                3.0f64.to_bits(),
            ),
            (
                "float64",
                &[1.0f64.to_bits(), 0.0f64.to_bits()],
                f64::INFINITY.to_bits(),
            ),
            (
                "float64_mul_add",
                &[
                    (-0.0_f64).to_bits(),
                    1.0_f64.to_bits(),
                    (-0.0_f64).to_bits(),
                ],
                (-0.0_f64).to_bits(),
            ),
            (
                "float64_mul_add",
                &[
                    (1.0 + 2.0_f64.powi(-27)).to_bits(),
                    (1.0 - 2.0_f64.powi(-27)).to_bits(),
                    (-1.0_f64).to_bits(),
                ],
                0.0_f64.to_bits(),
            ),
            ("ordered", &[f64::NAN.to_bits(), 0.0f64.to_bits()], 0),
            ("unequal", &[f64::NAN.to_bits(), f64::NAN.to_bits()], 1),
            ("unequal", &[0.0f64.to_bits(), (-0.0f64).to_bits()], 0),
            ("narrow_order", &[u64::from(u32::MAX), 1], 1),
            ("cast_mix", &[511], (-1i16) as u64),
            ("cast_hot_signed", &[(-2i32) as u64], 4_294_967_548),
            ("wide_equal", &[0x1_0000_0001, 1], 0),
            ("wide_equal", &[u64::MAX, u64::MAX], 1),
            ("byte_offset", &[2, 255], 1),
            ("next_index", &[(-2i32) as u64], u64::MAX),
            ("cast_hot_unsigned", &[0x8000_0180], 128),
            ("saturate", &[f64::NAN.to_bits()], 0),
            ("saturate", &[999.75f64.to_bits()], 255),
            ("round", &[16_777_217], f32_bits(16_777_216.0)),
            ("invert", &[0], 1),
            ("invert", &[1], 0),
        ];
        for (name, args, expected) in cases {
            let entry = entry(name);
            let args: Vec<_> = args.iter().copied().map(Argument::Scalar).collect();
            let value = vm.run(entry, &args, &cancel).unwrap();
            assert!(
                matches!(value, Value::Scalar(bits) if bits == expected),
                "{level:?} {name} {expected:#x}"
            );
        }

        let remainder_imm = if level == OptLevel::Release {
            Opcode::RemI32Imm
        } else {
            Opcode::NumericBinary
        };
        let failures: [(&str, &[u64], ScalarError, &str, Opcode); _] = [
            (
                "divide",
                &[1, 0],
                ArithmeticError::DivisionByZero.into(),
                "value / rhs",
                Opcode::NumericBinary,
            ),
            (
                "byte_offset",
                &[u64::MAX, 1],
                ArithmeticError::Overflow.into(),
                "value + (offset as u64)",
                Opcode::NumericBinary,
            ),
            (
                "next_index",
                &[(-1i32) as u64],
                ArithmeticError::Overflow.into(),
                "(value as u64) + 1u64",
                if level == OptLevel::Release {
                    Opcode::NumericBinaryImm
                } else {
                    Opcode::NumericBinary
                },
            ),
            (
                "remainder_imm_zero",
                &[1],
                ArithmeticError::RemainderByZero.into(),
                "value % 0",
                remainder_imm,
            ),
            (
                "remainder_imm_overflow",
                &[i32::MIN as u64],
                ArithmeticError::Overflow.into(),
                "value % -1",
                remainder_imm,
            ),
            (
                "divide",
                &[i32::MIN as u64, (-1i32) as u64],
                ArithmeticError::Overflow.into(),
                "value / rhs",
                Opcode::NumericBinary,
            ),
            (
                "remainder",
                &[1, 0],
                ArithmeticError::RemainderByZero.into(),
                "value % rhs",
                Opcode::NumericBinary,
            ),
            (
                "narrow_add",
                &[127, 1],
                ArithmeticError::Overflow.into(),
                "value + rhs",
                Opcode::NumericBinary,
            ),
            (
                "narrow_negate",
                &[i8::MIN as u64],
                ArithmeticError::Overflow.into(),
                "-value",
                Opcode::NumericBinary,
            ),
            (
                "negate",
                &[i64::MIN as u64],
                ArithmeticError::Overflow.into(),
                "-value",
                Opcode::NumericUnary,
            ),
            (
                "shift_sum",
                &[u64::from(u32::MAX), 1, 32],
                ArithmeticError::Overflow.into(),
                "value + addend",
                Opcode::NumericBinary,
            ),
            (
                "shift_left",
                &[1, (-1i32) as u64],
                ScalarError::ShiftOutOfRange,
                "value << count",
                Opcode::NumericBinary,
            ),
        ];
        for (name, args, expected, origin, opcode) in failures {
            let entry = entry(name);
            let args: Vec<_> = args.iter().copied().map(Argument::Scalar).collect();
            let Err(error) = vm.run(entry, &args, &cancel) else {
                panic!("expected {name} to fail")
            };
            let actual = match error.fault {
                Fault::Overflow => ArithmeticError::Overflow.into(),
                Fault::Numeric(reason) => reason,
                other => panic!("unexpected {name} fault: {other:?}"),
            };
            assert_eq!(actual, expected, "{level:?} {name}");
            let location = error.location.unwrap();
            let instruction = image
                .revision
                .function(entry)
                .unwrap()
                .instruction(location.pc);
            assert_eq!(instruction.opcode(), opcode, "{level:?} {name}");
            let Some(Origin::Source { span, .. }) = location.origin else {
                panic!("missing {name} origin")
            };
            assert_eq!(&SOURCE[span.start as usize..span.end as usize], origin);
            assert_idle(vm.dedicated.as_ref().unwrap());
        }
    }
}

#[test]
fn wide_operations_preserve_unsigned_limits_and_policy() {
    let cancel = CancellationToken::default();
    let source = compile(OptLevel::Release, &cancel);
    for policy in [OverflowPolicy::Checked, OverflowPolicy::Wrapping] {
        let mut draft = source.program().clone();
        draft.overflow = policy;
        let image = link_core_fixture(verify(draft), &cancel);
        let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
        for (name, x, y, expected) in [
            ("wide_le", u64::MAX, u64::MAX, 1),
            ("wide_le", u64::MAX, 0, 0),
            ("wide_gt", u64::MAX, 0, 1),
            ("wide_ge", u64::MAX, u64::MAX, 1),
            ("wide_ne", u64::MAX, u64::MAX, 0),
            ("wide_ne", u64::MAX, 0, 1),
            ("wide_sub", u64::MAX, 1, u64::MAX - 1),
            ("wide_mul", u64::MAX, 1, u64::MAX),
        ] {
            let entry = image.function_ref(&function(&source, name).1).unwrap();
            let value = vm
                .run(entry, &[x, y].map(Argument::Scalar), &cancel)
                .unwrap();
            assert!(
                matches!(value, Value::Scalar(bits) if bits == expected),
                "{name}"
            );
        }
        for (name, x, y, wrapped) in [
            ("wide_sub", 0, 1, u64::MAX),
            ("wide_mul", u64::MAX, 2, u64::MAX - 1),
        ] {
            let entry = image.function_ref(&function(&source, name).1).unwrap();
            let result = vm.run(entry, &[x, y].map(Argument::Scalar), &cancel);
            if policy.is_checked() {
                let error = result.err().unwrap();
                assert!(matches!(error.fault, Fault::Overflow));
                let body = image.revision.function(entry).unwrap();
                assert_eq!(
                    body.instruction(error.location.unwrap().pc)
                        .original_opcode(),
                    Opcode::NumericBinary
                );
            } else {
                assert!(matches!(result, Ok(Value::Scalar(bits)) if bits == wrapped));
            }
            assert_idle(vm.dedicated.as_ref().unwrap());
        }
    }
}
