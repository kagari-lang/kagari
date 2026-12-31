use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_source::source::SourceFile;
use kagari_types::arithmetic::OverflowPolicy;

use super::*;
use crate::{
    api::compact_fixture::compile_fixture,
    code::{
        Published,
        tests::{calling_product, i32_constant, verify},
    },
    vm::{
        Argument, RuntimeLimits, Value, Vm,
        tests::{function, link_core_fixture},
    },
};

fn execution<'a>(
    vm: &'a mut Vm,
    image: &'a Published,
    cancel: &'a CancellationToken,
) -> Execution<'a> {
    Execution {
        actor_data: &mut vm.actor_data,
        image: &image.revision,
        scratch: vm.dedicated.as_deref_mut().unwrap(),
        heap: &mut vm.heap,
        statics: &mut vm.statics,
        limits: vm.limits,
        conversion_limits: vm.conversion_limits,
        cancel,
        host: None,
        tasks: None,
        native: None,
        observation: None,
        debugger: None,
        before_instruction: None,
    }
}

fn with_frame(policy: OverflowPolicy, test: impl FnOnce(&Execution<'_>)) {
    let mut draft = calling_product(i32_constant(42), false);
    draft.overflow = policy;
    let cancel = CancellationToken::default();
    let image = Published::link(verify(draft), &cancel).unwrap();
    let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
    let mut exec = execution(&mut vm, &image, &cancel);
    exec.enter(image.revision.entry().unwrap(), &[]).unwrap();
    test(&exec);
}

fn evaluate(exec: &Execution<'_>, text: &str) -> Result<String, String> {
    Expression::parse(text)?.evaluate(exec, 0, InspectPolicy::default())
}

#[test]
fn reject_effects_and_malformed_literals_before_installation() {
    for text in [
        "",
        "x = 1",
        "x += 2",
        "a[0] = 3",
        "x.run()",
        "x.len(1)",
        "f()",
        "module::STATE",
        "false && side_effect()",
        "1;2",
        "a[]",
        "(x",
        "a[1",
        "x.💥",
        "1e+",
        "1__2",
        "0b2",
        "0xff_",
        "256u8",
        "-129i8",
        "-1u8",
        "0.1i64",
        "1e40f32",
        "'ab'",
        r"'\xFF'",
        r"'\u{D800}'",
    ] {
        assert!(Expression::parse(text).is_err(), "{text}");
    }
    for text in ["{", "}", "{}", "{x", "{x = 2}", "ok {1} {x.run()}", "{x} }"] {
        assert!(Template::parse(text).is_err(), "{text}");
    }
}

#[test]
fn limit_recursion_flat_chains_and_whole_template() {
    for text in [
        format!("{}true", "!".repeat(MAX_DEPTH)),
        format!("{}1{}", "(".repeat(MAX_DEPTH), ")".repeat(MAX_DEPTH)),
        format!("x{}", ".x".repeat(MAX_DEPTH)),
        format!("1{}", "+1".repeat(MAX_DEPTH)),
        "x".repeat(MAX_TEXT + 1),
    ] {
        assert_eq!(Expression::parse(&text).unwrap_err(), BUDGET);
    }
    assert_eq!(
        Template::parse(&"{1}".repeat(MAX_NODES + 1)).unwrap_err(),
        BUDGET
    );
    assert_eq!(
        Template::parse(&"你".repeat(MAX_TEXT / 3 + 1)).unwrap_err(),
        BUDGET
    );
}

#[test]
fn intrinsic_domains_use_the_selected_width_and_ieee_precision() {
    with_frame(OverflowPolicy::Checked, |exec| {
        for (text, expected) in [
            ("1 + 2 * 3 << 1 & 15", "14"),
            ("-128i8", "-128"),
            ("-9223372036854775808i64", "-9223372036854775808"),
            ("0xffff_ffff_ffff_ffffu64 - 1", "18446744073709551614"),
            ("0xff_u8 >> 9u64", "127"),
            ("!0u16", "65535"),
            ("0b100 + 0o7 == 11u8", "true"),
            ("-1i16 < 0", "true"),
            ("4294967295u32 > 2147483648", "true"),
            ("(16777216f32 + 1.0) - 16777216.0", "0"),
            ("(16777216f64 + 1.0) - 16777216.0", "1"),
            ("0.0 / 0.0 != 0.0 / 0.0", "true"),
            ("0.0 / 0.0 >= 0.0", "false"),
            ("'🙂' > 'a' && () == ()", "true"),
            (r#""a\u{1F_642}".len()"#, "5"),
            (r#""ab" == "a\x62""#, "true"),
        ] {
            assert_eq!(evaluate(exec, text).unwrap(), expected, "{text}");
        }
        for text in [
            "1u8 + 1i8",
            "0.5f32 == 0.5f64",
            "true < false",
            "1 + 1.0",
            "1 && true",
            "1.len()",
            "1 << -1",
            "2147483648",
        ] {
            assert!(evaluate(exec, text).is_err(), "{text}");
        }
    });
}

#[test]
fn overflow_policy_does_not_turn_division_or_remainder_faults_into_values() {
    for policy in [OverflowPolicy::Checked, OverflowPolicy::Wrapping] {
        with_frame(policy, |exec| {
            for (text, wrapped) in [
                ("127i8 + 1", "-128"),
                ("0u8 - 1", "255"),
                ("-(-128i8)", "-128"),
            ] {
                let result = evaluate(exec, text);
                match policy {
                    OverflowPolicy::Checked => assert_eq!(result.unwrap_err(), "integer overflow"),
                    OverflowPolicy::Wrapping => assert_eq!(result.unwrap(), wrapped),
                }
            }
            for text in ["-128i8 / -1", "-128i8 % -1"] {
                assert_eq!(evaluate(exec, text).unwrap_err(), "integer overflow");
            }
            assert_eq!(
                evaluate(exec, "1 / 0").unwrap_err(),
                "integer division by zero"
            );
            assert_eq!(
                evaluate(exec, "1 % 0").unwrap_err(),
                "integer remainder by zero"
            );
        });
    }
}

#[test]
fn skip_only_unselected_operands_and_discard_failed_log_output() {
    with_frame(OverflowPolicy::Checked, |exec| {
        let policy = InspectPolicy::default();
        let condition = |s| Expression::parse(s).unwrap().condition(exec, 0, policy);
        assert!(condition("true || missing && 1 / 0 == 1").unwrap());
        assert!(!condition("false && missing").unwrap());
        assert_eq!(
            condition("true && missing").unwrap_err(),
            "unknown or unavailable local"
        );
        assert_eq!(condition("1").unwrap_err(), "expected a boolean condition");
        assert_eq!(
            evaluate(exec, "1 / 0 + missing").unwrap_err(),
            "integer division by zero"
        );
        let log = |s| Template::parse(s).unwrap().evaluate(exec, 0, policy);
        assert_eq!(
            log(r#"{{hit}} {1 + 2} {'}'} {"ok"}"#).unwrap(),
            "{hit} 3 } ok"
        );
        assert_eq!(
            log("first={1} next={1/0}").unwrap_err(),
            "integer division by zero"
        );
        let text = format!("{}{{1e100}}", "x".repeat(MAX_TEXT - 8));
        assert_eq!(log(&text).unwrap_err(), BUDGET);
        assert!(
            Expression::parse("true")
                .unwrap()
                .condition(exec, 1, policy)
                .is_err()
        );
    });
}

#[test]
fn evaluate_verified_array_paths_and_private_fields_in_the_selected_frame() {
    let cancel = CancellationToken::default();
    let source = include_str!("../../../../tests/fixtures/compact-kernel-arrays.kgr");
    let draft = compile_fixture(
        SourceFile::new("compact-kernel-arrays.kgr", source),
        None,
        &[],
        &cancel,
    );
    let product = VerifiedCompactProgram::new(draft, &cancel).unwrap();
    let [make, read] = ["make_labels", "read_label"].map(|name| function(&product, name).1);
    let image = link_core_fixture(product, &cancel);
    let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
    let mut exec = execution(&mut vm, &image, &cancel);
    let Value::Ref(labels) = exec.run(image.function_ref(&make).unwrap(), &[]).unwrap() else {
        panic!("expected labels");
    };
    exec.enter(
        image.function_ref(&read).unwrap(),
        &[Argument::Ref(&labels), Argument::Scalar(1)],
    )
    .unwrap();
    let private = InspectPolicy {
        private_script_fields: true,
        host_getters: true,
    };
    assert_eq!(evaluate(&exec, "items.len()").unwrap(), "2");
    assert_eq!(
        evaluate(&exec, "items[index].code").unwrap_err(),
        "field unavailable"
    );
    assert_eq!(
        evaluate(&exec, "items[2]").unwrap_err(),
        "index out of bounds"
    );
    assert_eq!(
        evaluate(&exec, "items[1i32]").unwrap_err(),
        "expected a u64 array index"
    );
    let condition = Expression::parse("0 < index && items[index].code == 6").unwrap();
    assert!(condition.condition(&exec, 0, private).unwrap());
    let log = Template::parse("{items[0].code} -> {items[items.len() - 1].code}").unwrap();
    assert_eq!(log.evaluate(&exec, 0, private).unwrap(), "4 -> 6");
    assert!(condition.condition(&exec, 0, private).unwrap());
}
