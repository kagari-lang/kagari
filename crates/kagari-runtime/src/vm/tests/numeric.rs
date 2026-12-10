use super::{
    Argument, CancellationToken, CheckedCompilation, Fault, Limits, MirLoweringOptions, Opcode,
    Origin, SemanticDb, SourceFile, SourceSnapshot, StagedProgram, Value, VerifiedCompactProgram,
    Vm, assert_idle, compact_emit, lower_program_with_demands, wire,
};
use crate::vm::numeric::{F64_ADD_SITE, F64_MUL_SITE};
use kagari_core_source::include_foundation;
use kagari_mir::passes::OptLevel;
use kagari_types::{arithmetic::ArithmeticError, scalar::error::ScalarError};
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
                (file.id() == root
                    || module.package().as_str() == "kagari-core"
                        && matches!(
                            module.segment(0),
                            Some("cmp" | "option" | "default" | "ops" | "iter")
                        ))
                .then(|| module.clone())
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
    let mir = lower_program_with_demands(&input, &options, None).unwrap();
    let product = compact_emit::emit_with_level(&mir, level, cancel).unwrap();
    let bytes = wire::encode(&product, cancel).unwrap();
    VerifiedCompactProgram::new(wire::decode(&bytes, cancel).unwrap(), cancel).unwrap()
}

/// Fixed arithmetic sequence, so a failure reproduces without a random crate.
struct Sequence(u64);

impl Sequence {
    fn next_i32(&mut self) -> i32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as i32
    }
}

#[test]
fn reduced_constant_remainders_equal_the_checked_remainder() {
    use crate::vm::numeric::{i32_remainder, reduced_remainder, remainder_multiplier};

    // Every small magnitude, the neighbours of each power of two, the
    // extremes and a fixed pseudo-random tail, each with both signs.
    let mut divisors = Vec::new();
    for magnitude in 2..=2048i32 {
        divisors.extend([magnitude, -magnitude]);
    }
    for shift in 2..31 {
        for delta in [-1i64, 0, 1] {
            let magnitude = (1i64 << shift) + delta;
            if (2..=1 << 31).contains(&magnitude) {
                divisors.push(magnitude as i32);
                divisors.push(-magnitude as i32);
            }
        }
    }
    divisors.extend([i32::MAX, i32::MIN]);
    let mut sequence = Sequence(0x9e37_79b9_7f4a_7c15);
    divisors.extend((0..512).map(|_| sequence.next_i32()));

    let mut dividends = vec![
        i32::MIN,
        i32::MIN + 1,
        i32::MAX,
        0,
        -1,
        1,
        1 << 30,
        -(1 << 30),
    ];
    dividends.extend((0..256).map(|_| sequence.next_i32()));

    let mut reduced = 0;
    for divisor in divisors {
        let Some(multiplier) = remainder_multiplier(divisor) else {
            assert!((-1..=1).contains(&divisor), "{divisor}");
            continue;
        };
        reduced += 1;
        // Multiples and neighbours exercise where the quotient rounds.
        let mut near = Vec::new();
        for k in [1i64, 2, 3, 12_345, 1 << 20] {
            for delta in [-1i64, 0, 1] {
                if let Ok(lhs) = i32::try_from(k * i64::from(divisor) + delta) {
                    near.push(lhs);
                }
            }
        }
        for lhs in dividends.iter().copied().chain(near) {
            let expected = i32_remainder(lhs, divisor).unwrap() as u32 as i32;
            assert_eq!(
                reduced_remainder(lhs, divisor, multiplier),
                expected,
                "{lhs} % {divisor}"
            );
        }
    }
    assert!(reduced > 4_000);
    // The unreducible divisors keep the checked path for their exact faults.
    for divisor in [-1, 0, 1] {
        assert_eq!(remainder_multiplier(divisor), None);
    }
    assert!(i32_remainder(i32::MIN, -1).is_err());
    assert!(i32_remainder(5, 0).is_err());
    assert_eq!(i32_remainder(i32::MIN, 1).unwrap(), 0);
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
        let image = StagedProgram::link(product, &cancel).unwrap();
        let entry = |name| image.function_ref(&identities[name]).unwrap();
        let mut vm = Vm::dedicated(image.image.clone(), Limits::default());
        let float = entry("float64_mul_add");
        let sites: Vec<_> = image
            .image
            .function(float)
            .unwrap()
            .packed_instructions()
            .filter(|instruction| instruction.opcode == Opcode::NumericBinary)
            .map(|instruction| instruction.extension().bits())
            .collect();
        assert_eq!(sites, [F64_MUL_SITE, F64_ADD_SITE]);
        let args = [f64::INFINITY, 0.0, 1.0].map(|value| Argument::Scalar(value.to_bits()));
        let nan = vm.run(float, &args, &cancel).unwrap();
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
            ("shift_left", &[128, 1], 0),
            ("shift_right", &[128, 7], 1),
            ("mask", &[0b1000, 0b0110, 0b0111], 0b1001),
            ("float32", &[f32_bits(5.0), f32_bits(2.0)], f32_bits(-4.0)),
            ("float32", &[f32_bits(2.0), f32_bits(2.0)], f32_bits(-0.0)),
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
                "shift_mix",
                &[1, 8],
                ScalarError::ShiftOutOfRange,
                "value >> count",
                Opcode::NumericBinary,
            ),
            (
                "shift_right",
                &[128, 8],
                ScalarError::ShiftOutOfRange,
                "value >> count",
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
                .image
                .function(entry)
                .unwrap()
                .instruction(location.pc);
            assert_eq!(instruction.opcode, opcode, "{level:?} {name}");
            let Some(Origin::Source { span, .. }) = location.origin else {
                panic!("missing {name} origin")
            };
            assert_eq!(&SOURCE[span.start as usize..span.end as usize], origin);
            assert_idle(vm.dedicated.as_ref().unwrap());
        }
    }
}
