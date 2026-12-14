use std::{f32::consts as c32, f64::consts as c64};

use crate::{authored_standard, portable};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_runtime::{
    compact::{Program, Runtime},
    error::RuntimeErrorKind,
};
use kagari_sema::db::SemanticDb;

#[test]
fn numerical_contracts() {
    let cancel = CancellationToken::default();
    let program = numerical_program(&cancel);
    let mut actor = program.runtime(Default::default());
    for name in ["signed_powers", "unsigned_powers", "float_host_methods"] {
        let test = program.bind::<(), bool>(name).unwrap();
        assert!(actor.call_with_cancel(test, (), &cancel).unwrap(), "{name}");
    }
    integer_properties(&program, &mut actor, &cancel);
    float_guards(&program, &mut actor, &cancel);
    constant_bits(&program, &mut actor, &cancel);
}

fn numerical_program(cancel: &CancellationToken) -> Program {
    let (source, root) = authored_standard::capture(
        "numerical-contracts.kgr",
        include_str!("../../tests/fixtures/math/numerical-contracts.kgr"),
        false,
    );
    let snapshot = SemanticDb::default().snapshot(source, cancel).unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let evidence: Vec<_> = portable::evidence(cancel)
        .unwrap()
        .iter()
        .filter(|module| checked.dependencies(&module.identity).is_some())
        .map(|module| (&module.identity, module))
        .collect();
    let input =
        CheckedCompilation::from_program_with_provider_evidence(&checked, &evidence, cancel)
            .unwrap();
    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    let program =
        VerifiedCompactProgram::new(compact_emit::emit(&mir, cancel).unwrap(), cancel).unwrap();
    portable::installation(Default::default(), cancel)
        .unwrap()
        .into_engine()
        .link(program, cancel)
        .unwrap()
}

fn integer_properties(program: &Program, actor: &mut Runtime, cancel: &CancellationToken) {
    let gcd = program.bind::<(i64, i64), u64>("common_divisor").unwrap();
    let lcm = program.bind::<(i64, i64), u64>("common_multiple").unwrap();
    for left in -12i64..=12 {
        for right in -12i64..=12 {
            let (a, b) = (left.unsigned_abs(), right.unsigned_abs());
            let expected_gcd = (1..=a.max(b))
                .rev()
                .find(|&divisor| a % divisor == 0 && b % divisor == 0)
                .unwrap_or(0);
            let expected_lcm = (a.max(b)..=a * b)
                .find(|&multiple| a != 0 && b != 0 && multiple % a == 0 && multiple % b == 0)
                .unwrap_or(0);
            assert_eq!(
                actor.call_with_cancel(gcd, (left, right), cancel).unwrap(),
                expected_gcd,
                "gcd({left}, {right})"
            );
            assert_eq!(
                actor.call_with_cancel(lcm, (left, right), cancel).unwrap(),
                expected_lcm,
                "lcm({left}, {right})"
            );
        }
    }

    assert_eq!(
        actor
            .call_with_cancel(lcm, (i64::MAX, -i64::MAX), cancel)
            .unwrap(),
        i64::MAX as u64
    );
    assert_eq!(
        actor.call_with_cancel(lcm, (i64::MAX, 2), cancel).unwrap(),
        u64::MAX - 1
    );
    for call in [gcd, lcm] {
        for args in [(i64::MIN, 0), (0, i64::MIN)] {
            let failure = actor.call_with_cancel(call, args, cancel).unwrap_err();
            assert_eq!(failure.kind(), RuntimeErrorKind::HostCallFailure);
            assert!(
                failure
                    .to_string()
                    .contains("i64::MIN has no representable i64 magnitude"),
                "{failure}"
            );
        }
    }
    let failure = actor
        .call_with_cancel(lcm, (i64::MAX, 3), cancel)
        .unwrap_err();
    assert_eq!(failure.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(
        failure
            .to_string()
            .contains("least common multiple exceeds u64"),
        "{failure}"
    );
}

fn float_guards(program: &Program, actor: &mut Runtime, cancel: &CancellationToken) {
    macro_rules! check {
        ($float:ident, $log:literal, $lerp:literal, $tolerance:literal) => {{
            let log = program.bind::<($float, $float), $float>($log).unwrap();
            let lerp = program
                .bind::<($float, $float, $float), $float>($lerp)
                .unwrap();
            let inf = $float::INFINITY;
            let nan = $float::NAN;
            let mut log = |x, base| actor.call_with_cancel(log, (x, base), cancel).unwrap();
            for (x, base) in [
                (0.0, 1.0),
                (2.0, -2.0),
                (2.0, -0.0),
                (-2.0, 2.0),
                (nan, 2.0),
                (2.0, nan),
            ] {
                assert!(log(x, base).is_nan(), "{}({x}, {base})", $log);
            }
            assert_eq!(log(-0.0, 2.0), -inf);
            assert_eq!(log(0.0, 0.5), inf);
            assert!(log(0.0, inf).is_nan());
            assert!((log(27.0, 3.0) - 3.0).abs() < $tolerance);

            let mut lerp = |x, target, t| {
                actor
                    .call_with_cancel(lerp, (x, target, t), cancel)
                    .unwrap()
            };
            let negative_zero: $float = -0.0;
            assert_eq!(
                lerp(negative_zero, nan, -0.0).to_bits(),
                negative_zero.to_bits()
            );
            assert_eq!(
                lerp(inf, negative_zero, 1.0).to_bits(),
                negative_zero.to_bits()
            );
            assert_eq!(lerp(1.0, inf, 1.0), inf);
            assert_eq!(lerp(2.0, 6.0, 1.5), 8.0);
            assert_eq!(lerp($float::MAX, -$float::MAX, 0.5), -inf);
            assert!(lerp(1.0, 2.0, nan).is_nan());
        }};
    }
    check!(f32, "log32", "lerp32", 1e-6);
    check!(f64, "log64", "lerp64", 1e-12);
}

fn constant_bits(program: &Program, actor: &mut Runtime, cancel: &CancellationToken) {
    let constants32 = program.bind::<(u64,), u32>("constants32").unwrap();
    let constants64 = program.bind::<(u64,), u64>("constants64").unwrap();
    let expected32 = [
        c32::PI,
        c32::TAU,
        c32::E,
        c32::FRAC_PI_2,
        c32::FRAC_PI_4,
        c32::SQRT_2,
        c32::LN_2,
        c32::LN_10,
    ];
    let expected64 = [
        c64::PI,
        c64::TAU,
        c64::E,
        c64::FRAC_PI_2,
        c64::FRAC_PI_4,
        c64::SQRT_2,
        c64::LN_2,
        c64::LN_10,
    ];
    for (index, (expected32, expected64)) in expected32.into_iter().zip(expected64).enumerate() {
        let args = (index as u64,);
        assert_eq!(
            actor.call_with_cancel(constants32, args, cancel).unwrap(),
            expected32.to_bits(),
            "f32 constant {index}"
        );
        assert_eq!(
            actor.call_with_cancel(constants64, args, cancel).unwrap(),
            expected64.to_bits(),
            "f64 constant {index}"
        );
    }
}
