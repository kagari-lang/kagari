use crate::tests::common::compilation;
use crate::{source::program::lower_program_with_demands, tests::common};
use kagari_base::identity::DefinitionKind;
use kagari_bytecode::{
    verify::VerifiedCompactProgram,
    word::{
        Operands, encode,
        numeric::{NumericBinaryOp, NumericOp},
    },
};
use kagari_exec::exec_types::{PublicItem, proofs::ProofCatalog};
use kagari_exec::ids::FunctionRef;
use kagari_mir::instruction::Instruction;
use kagari_types::{
    integer::IntegerOp,
    language::{Protocol, adapter::adapter_contract},
    scalar::BuiltinType,
    ty::Ty,
};

#[test]
fn specialized_associated_output_preserves_primitive_and_distinct_custom_results() {
    let mut failures = vec![];
    for (name, source) in [
        (
            "primitive Neg",
            r#"use std::ops::Neg;
            trait Runner { fn run<T: Neg>(self, value: T) -> T::Output { -value } }
            impl Runner for i32 {}
            fn main() -> i8 { val runner = 0; runner.run(-42i8) }"#,
        ),
        (
            "bound and unbound primitive Neg in one program",
            r#"use std::ops::Neg;
            trait Runner {
                fn inferred<T: Neg>(self, value: T) -> T::Output { -value }
                fn fixed<T: Neg<Output = T>>(self, value: T) -> T { -value }
            }
            impl Runner for i32 {}
            fn main() -> i8 {
                val runner = 0;
                runner.inferred(-21i8) + runner.fixed(-21i8)
            }"#,
        ),
        (
            "custom Neg",
            r#"use std::ops::Neg;
            struct Number { val value: i32 }
            impl Neg for Number {
                type Output = i32;
                fn neg(self) -> i32 { -self.value }
            }
            trait Runner { fn run<T: Neg>(self, value: T) -> T::Output { -value } }
            impl Runner for i32 {}
            fn main() -> i32 {
                val runner = 0;
                runner.run(Number { value: -42 })
            }"#,
        ),
        (
            "ordinary associated trait",
            r#"trait Project { type Output; fn project(self) -> Self::Output; }
            struct Number { val value: i32 }
            impl Project for Number {
                type Output = i32;
                fn project(self) -> i32 { self.value }
            }
            trait Runner {
                fn run<T: Project>(self, value: T) -> T::Output { value.project() }
            }
            impl Runner for i32 {}
            fn main() -> i32 {
                val runner = 0;
                runner.run(Number { value: 42 })
            }"#,
        ),
    ] {
        let checked = common::program_ok(source);
        match lower_program_with_demands(&compilation(&checked), &Default::default(), None) {
            Ok(mir) => {
                common::source_free_compact(&mir, &Default::default());
            }
            Err(error) => failures.push(format!("{name}: {error:?}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn generic_associated_family_is_normalized_in_both_concrete_mir_bodies() {
    let source = include_str!(
        "../../tests/fixtures/lowering/identity_type_family_specializes_static_generic_calls.kgr"
    );
    let checked = common::bare_program(source);
    let mir = lower_program_with_demands(
        &common::bare_compilation(&checked),
        &Default::default(),
        None,
    )
    .unwrap();
    let root = mir
        .modules()
        .iter()
        .find(|module| &module.identity == mir.root())
        .unwrap();
    let mut implementations = root.functions.iter().filter(|function| {
        function.instance.declaration.name() == Some("make")
            && function.instance.declaration.kind() == Some(DefinitionKind::Method)
    });
    let implementation = implementations.next().expect("concrete family method");
    assert!(implementations.next().is_none());
    let i32_ty = Ty::builtin(BuiltinType::I32);
    assert_eq!(
        implementation.instance.arguments,
        std::slice::from_ref(&i32_ty)
    );
    assert_eq!(implementation.semantic.result.as_ref(), Some(&i32_ty));
    let caller = root
        .functions
        .iter()
        .find(|function| {
            function.instance.declaration.name() == Some("make")
                && function.instance.declaration.kind() == Some(DefinitionKind::Function)
        })
        .expect("concrete generic caller");
    assert_eq!(caller.semantic.result, Some(i32_ty));
}

#[test]
fn fixed_slot_arithmetic_preserves_source_width_and_checks_callable_evidence() {
    for (protocol, operator, operation) in [
        (Protocol::Neg, "-", IntegerOp::Sub),
        (Protocol::Add, "+", IntegerOp::Add),
        (Protocol::Sub, "-", IntegerOp::Sub),
        (Protocol::Mul, "*", IntegerOp::Mul),
        (Protocol::Div, "/", IntegerOp::Div),
        (Protocol::Rem, "%", IntegerOp::Rem),
    ] {
        let (bound, parameters, expression, arguments) = if protocol == Protocol::Neg {
            ("Neg<Output = T>".into(), "a: T", "-a".into(), "6i8")
        } else {
            (
                format!("{}<T, Output = T>", protocol.name()),
                "a: T, b: T",
                format!("a {operator} b"),
                "6i8, 3i8",
            )
        };

        let inferred_bound = if protocol == Protocol::Neg {
            "Neg".into()
        } else {
            format!("{}<T>", protocol.name())
        };
        let source = format!(
            "use std::ops::{};
             trait Runner<T: {bound}> {{
                 fn run(self, {parameters}) -> T {{ {expression} }}
             }}
             impl<T: {bound}> Runner<T> for i32 {{}}
             fn inferred<T: {inferred_bound}>({parameters}) -> T::Output {{ {expression} }}
             fn main() -> i8 {{
                 val runner: Runner<i8> = 0;
                 runner.run({arguments}) + inferred({arguments})
             }}",
            protocol.name(),
        );
        let program = common::mir_ok(&source);
        let adapter = program
            .modules()
            .iter()
            .flat_map(|module| &module.functions)
            .find(|function| {
                function
                    .semantic
                    .protocol_adapter
                    .as_ref()
                    .is_some_and(|required| !required.interface.associated_types.is_empty())
            })
            .expect("primitive arithmetic adapter");
        assert!(
            adapter
                .blocks
                .iter()
                .flat_map(|block| &block.instructions)
                .any(|instruction| matches!(
                    instruction,
                    Instruction::Numeric { operation: numeric, .. }
                        if numeric.op == operation
                            && numeric.input == BuiltinType::I8
                            && numeric.rhs == Some(BuiltinType::I8)
                ))
        );
        let required = adapter.semantic.protocol_adapter.as_ref().unwrap();
        let contract = program
            .modules()
            .iter()
            .filter(|module| module.identity == protocol.module())
            .flat_map(|module| &module.abi.public_items)
            .find_map(|item| match item {
                PublicItem::Trait(contract) if contract.name == protocol.name() => Some(contract),
                _ => None,
            })
            .unwrap();
        let proof = ProofCatalog::new(
            vec![],
            [],
            [(required.interface.declaration.clone(), contract)],
            [],
            &Default::default(),
        )
        .unwrap();
        let expected = adapter_contract(required).unwrap().1;
        assert_eq!(
            proof
                .implicit_callable_signature(required, &[], &Default::default())
                .unwrap(),
            Some(expected.clone()),
        );
        let mut inferred_output = required.clone();
        inferred_output.interface.associated_types.clear();
        assert_eq!(
            proof
                .implicit_callable_signature(&inferred_output, &[], &Default::default())
                .unwrap(),
            Some(expected),
        );
        for mutation in 0..8 {
            let mut forged = required.clone();
            match mutation {
                0 => {
                    let output = forged
                        .interface
                        .associated_types
                        .values_mut()
                        .next()
                        .unwrap();
                    *output = Ty::builtin(BuiltinType::I32);
                }
                1 => {
                    forged.interface.associated_types.clear();
                    forged
                        .interface
                        .associated_types
                        .insert(forged.member.clone(), forged.receiver.clone());
                }
                2 => forged.interface.arguments.push(forged.receiver.clone()),
                3 => {
                    if protocol == Protocol::Neg {
                        forged.interface.arguments.push(forged.receiver.clone());
                    } else {
                        forged.interface.arguments[0] = Ty::builtin(BuiltinType::I32);
                    }
                }
                4 => forged.arguments.push(forged.receiver.clone()),
                5 => {
                    forged.member = forged
                        .interface
                        .associated_types
                        .keys()
                        .next()
                        .unwrap()
                        .clone()
                }
                6 => {
                    forged.member = forged
                        .interface
                        .declaration
                        .child(DefinitionKind::Method, "forged", 0)
                        .unwrap();
                }
                7 => {
                    // Keep the signature shape consistent: only the existing
                    // primitive proof can reject this nonnumeric receiver.
                    forged.receiver = Ty::builtin(BuiltinType::Bool);
                    forged.interface.arguments.fill(forged.receiver.clone());
                    for output in forged.interface.associated_types.values_mut() {
                        *output = forged.receiver.clone();
                    }
                    assert!(adapter_contract(&forged).is_some());
                }
                _ => unreachable!(),
            }
            assert!(
                proof
                    .implicit_callable_signature(&forged, &[], &Default::default())
                    .unwrap()
                    .is_none(),
                "{protocol:?}: forged requirement {mutation}",
            );
        }
    }
}

#[test]
fn intrinsic_bits_without_operator_declarations_retain_both_widths() {
    let checked = common::bare_program(include_str!("../../tests/fixtures/intrinsic-bits.kgr"));
    let mir = lower_program_with_demands(
        &common::bare_compilation(&checked),
        &Default::default(),
        None,
    )
    .unwrap();
    let product = common::source_free_compact(&mir, &Default::default());
    let ops: Vec<_> = product
        .instructions(FunctionRef::new(0))
        .unwrap()
        .iter()
        .filter_map(|inst| match inst.operands {
            Operands::Numeric { op, .. } => Some(op),
            _ => None,
        })
        .collect();
    assert_eq!(
        ops,
        [
            NumericOp::BitNot(BuiltinType::U16),
            NumericOp::Binary {
                op: NumericBinaryOp::BitXor,
                input: BuiltinType::U16,
                rhs: BuiltinType::U16,
            },
            NumericOp::Binary {
                op: NumericBinaryOp::Shr,
                input: BuiltinType::U16,
                rhs: BuiltinType::I8,
            },
        ]
    );
}

#[test]
fn narrow_arithmetic_retains_source_width_without_assert_expansion() {
    for (name, input) in [
        ("i8", BuiltinType::I8),
        ("i16", BuiltinType::I16),
        ("u8", BuiltinType::U8),
        ("u16", BuiltinType::U16),
        ("u32", BuiltinType::U32),
    ] {
        for (operator, expected) in [
            ("+", IntegerOp::Add),
            ("-", IntegerOp::Sub),
            ("*", IntegerOp::Mul),
            ("/", IntegerOp::Div),
            ("%", IntegerOp::Rem),
        ] {
            let source = format!(
                "fn calc(a: {name}, b: {name}) -> {name} {{ a {operator} b }}
                 fn main() -> {name} {{ calc(6{name}, 3{name}) }}"
            );
            let product =
                common::source_free_compact(&common::mir_ok(&source), &Default::default());
            let id = FunctionRef::new(
                product
                    .program()
                    .functions
                    .iter()
                    .position(|function| function.identity.declaration.name() == Some("calc"))
                    .unwrap(),
            );
            let sites = product
                .instructions(id)
                .unwrap()
                .iter()
                .filter_map(|instruction| match instruction.operands {
                    Operands::Numeric {
                        op: NumericOp::Binary { op, input, rhs },
                        ..
                    } => Some((instruction, op, input, rhs)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let [(site, op, actual, rhs_ty)] = sites.as_slice() else {
                panic!("missing exact narrow operation")
            };
            assert_eq!(Some(*op), NumericBinaryOp::from_integer(expected));
            assert_eq!((*actual, *rhs_ty), (input, input));
            let Operands::Numeric { dst, lhs, rhs, .. } = site.operands else {
                unreachable!()
            };
            let wide = NumericOp::Binary {
                op: *op,
                input: BuiltinType::I64,
                rhs: BuiltinType::I64,
            };
            let mutation = encode(
                site.opcode,
                Operands::Numeric {
                    dst,
                    lhs,
                    rhs,
                    op: wide,
                },
            )
            .unwrap();
            let mut forged = product.program().clone();
            forged.functions[id.index()].words[site.start_pc..site.next_pc]
                .copy_from_slice(mutation.as_words());
            assert!(
                VerifiedCompactProgram::new(forged, &Default::default()).is_err(),
                "{source}"
            );
        }
    }
}

#[test]
fn narrow_negation_uses_the_checked_source_domain() {
    for (name, input) in [("i8", BuiltinType::I8), ("i16", BuiltinType::I16)] {
        let source =
            format!("fn neg(a: {name}) -> {name} {{ -a }} fn main() -> {name} {{ neg(6{name}) }}");
        let product = common::source_free_compact(&common::mir_ok(&source), &Default::default());
        let id = FunctionRef::new(
            product
                .program()
                .functions
                .iter()
                .position(|function| function.identity.declaration.name() == Some("neg"))
                .unwrap(),
        );
        assert!(product.instructions(id).unwrap().iter().any(|instruction| {
            matches!(
                instruction.operands,
                Operands::Numeric {
                    op: NumericOp::Binary { op, input: lhs, rhs },
                    ..
                } if Some(op) == NumericBinaryOp::from_integer(IntegerOp::Sub)
                    && lhs == input && rhs == input
            )
        }));
        assert!(product.instructions(id).unwrap().iter().all(|instruction| {
            !matches!(
                instruction.operands,
                Operands::CallDirect { .. } | Operands::CallNative { .. }
            )
        }));
    }
}
