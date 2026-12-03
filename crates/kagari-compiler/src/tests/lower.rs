use crate::tests::common::{compilation, lower_root};
mod struct_updates;

use crate::{
    source::{
        lower::{
            MirLoweringError, ModuleLowering, ModuleLoweringInputs,
            instances::{MirLoweringOptions, bridge_identities::BridgeIdentities},
            optimize_module,
        },
        program::lower_program_to_mir,
    },
    tests::common,
};
use kagari_abi::representation::ValueType;
use kagari_bytecode::instruction::BytecodeInstruction;
use kagari_bytecode::instruction::ConstructionTarget as BytecodeConstruction;
use kagari_common::identity::map::DefinitionContext;
use kagari_contract::operations::BinaryOp;
use kagari_hir::{aggregates::implementations::ImplementationSearchError, program::CheckedProgram};
use kagari_mir::instruction::ConstructionTarget as MirConstruction;
use kagari_mir::{
    function::MirFunction,
    instruction::{Constant, Instruction, MirValue, Terminator},
    verify::{MirVerificationErrorKind, VerifiedMirModule},
};
use kagari_source::diagnostic::DiagnosticKind;

/// Exercise module-local admissions without debiting the provider closure's products.
/// The planner still receives the admitted complete semantic environment.
fn lower_budgeted_root(
    program: &CheckedProgram,
    options: &MirLoweringOptions,
) -> Result<VerifiedMirModule, MirLoweringError> {
    options
        .cancel
        .check()
        .map_err(|_| MirLoweringError::Cancelled)?;
    let input = compilation(program);
    let context = input.definition_context();
    let inputs = ModuleLoweringInputs::new(&input, &context);
    let mut bridges = BridgeIdentities::default();
    let mut state = ModuleLowering::initialize(
        input.module(input.root()).unwrap(),
        &inputs,
        options,
        &mut bridges,
    )?;
    state.process(&Default::default(), &inputs, options, &mut bridges)?;
    optimize_module(state.snapshot(&inputs, options)?.module, options)
}

#[test]
fn inherent_constant_lowers_the_selected_initializer_not_the_trait_default() {
    let program = common::program_ok(include_str!("../../tests/fixtures/inherent-constant.kgr"));
    let module = lower_root(
        &program,
        &MirLoweringOptions {
            optimization: None,
            ..Default::default()
        },
    )
    .unwrap();
    let main = module.functions.iter().find(|f| f.name == "main").unwrap();
    let values: Vec<_> = main
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter_map(|i| match i {
            Instruction::LoadConst {
                constant: Constant::I32(n),
                ..
            } => Some(*n),
            _ => None,
        })
        .collect();
    assert_eq!(values, [40, 1, 4]);
}

#[test]
fn generic_interface_instances_share_the_instantiation_budget() {
    let context = DefinitionContext::new().unwrap();
    let checked = common::program_ok(
        "trait Read {} struct Holder<T> { val value: T } impl<T> Read for Holder<T> {} fn main() -> i32 { val first: Read = Holder { value: 20 }; val second: Read = Holder { value: 22 }; 42 }",
    );
    let ir = lower_budgeted_root(
        &checked,
        &MirLoweringOptions {
            max_generic_instances: 2,
            ..Default::default()
        },
    )
    .unwrap();
    let bytecode =
        common::adopt_bytecode(&context, common::bytecode_with_edited_root(&checked, &ir));
    assert_eq!(
        bytecode.modules[bytecode.root.index()]
            .interface_tables
            .iter()
            .filter(|table| !table.arguments.is_empty())
            .count(),
        1
    );
    let Err(MirLoweringError::Diagnostic(d)) = lower_budgeted_root(
        &checked,
        &MirLoweringOptions {
            max_generic_instances: 1,
            ..Default::default()
        },
    ) else {
        panic!("layout and interface share the budget")
    };
    assert!(matches!(
        d.kind,
        DiagnosticKind::CompileLimitExceeded {
            resource: "generic instances",
            limit: 1
        }
    ));
}

#[test]
fn aggregate_instances_are_concrete_deduplicated_and_budgeted_with_functions() {
    let context = DefinitionContext::new().unwrap();
    let checked = common::program_ok(
        "struct Cell<T> { var value: T } enum Packet<T> { Data(T) } fn get<T>(x: Cell<T>) -> T { Cell { ..x }.value } fn main() -> (i32, bool) { val a = Cell { value: 1 }; val b = Cell { value: 2 }; val c = Cell { value: true }; val p = Packet::Data(a); (get(b), c.value) }",
    );
    let ir = lower_budgeted_root(
        &checked,
        &MirLoweringOptions {
            // Two Cell applications, the Packet template and application, and get<i32>.
            max_generic_instances: 5,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(ir.structures.len(), 2);
    let local_enums = ir.enumerations.iter().filter(|layout| {
        ir.definitions()
            .resolve(layout.declaration)
            .unwrap()
            .module()
            == &ir.identity
    });
    let (instances, templates): (Vec<_>, Vec<_>) =
        local_enums.partition(|layout| layout.arguments.iter().all(|ty| ty.is_concrete()));
    assert_eq!(instances.len(), 1);
    assert_eq!(templates.len(), 1);
    assert_eq!(instances[0].declaration, templates[0].declaration);
    assert_eq!(ir.functions.len(), 2);
    common::adopt_bytecode(&context, common::bytecode_with_edited_root(&checked, &ir));
    let Err(MirLoweringError::Diagnostic(d)) = lower_budgeted_root(
        &checked,
        &MirLoweringOptions {
            max_generic_instances: 4,
            ..Default::default()
        },
    ) else {
        panic!("function and layouts share the budget")
    };
    assert!(matches!(
        d.kind,
        DiagnosticKind::CompileLimitExceeded {
            resource: "generic instances",
            limit: 4
        }
    ));
}

#[test]
fn growing_recursive_aggregate_layouts_are_bounded() {
    let checked = common::program_ok(
        "struct Grow<T> { val next: [Grow<[T]>] } fn accept(x: Grow<i32>) {} fn main() {}",
    );
    let Err(MirLoweringError::Diagnostic(d)) = lower_budgeted_root(
        &checked,
        &MirLoweringOptions {
            max_generic_instances: 3,
            ..Default::default()
        },
    ) else {
        panic!("growing layout graph must stop")
    };
    assert!(matches!(
        d.kind,
        DiagnosticKind::CompileLimitExceeded {
            resource: "generic instances",
            limit: 3
        }
    ));
}

#[test]
fn unreachable_aggregate_constructors_do_not_consume_instance_budget() {
    let checked = common::program_ok(
        "struct Cell<T> { val value: T } fn main() { return; val c = Cell { value: 1 }; }",
    );
    let ir = lower_budgeted_root(
        &checked,
        &MirLoweringOptions {
            max_generic_instances: 0,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(ir.structures.is_empty());
}

#[test]
fn checked_enum_constructors_lower_to_nominal_layout_operands() {
    for expression in ["Event::Empty", "Event::Data(7)"] {
        let source =
            format!("enum Event {{ Empty, Data(i32) }} fn main() -> Event {{ {expression} }}");
        let checked = common::program_ok(&source);
        let ir = lower_root(&checked, &Default::default()).unwrap();
        assert_eq!(
            ir.enumerations
                .iter()
                .filter(|layout| ir
                    .definitions()
                    .resolve(layout.declaration)
                    .unwrap()
                    .module()
                    == &ir.identity)
                .count(),
            1
        );
        let layout = ir
            .enumerations
            .iter()
            .find(|layout| {
                ir.definitions()
                    .resolve(layout.declaration)
                    .unwrap()
                    .module()
                    == &ir.identity
            })
            .unwrap();
        let instruction = ir.functions[0]
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .find(|instruction| matches!(instruction, Instruction::MakeEnum { .. }))
            .unwrap();
        let Instruction::MakeEnum {
            enumeration,
            variant,
            fields,
            ..
        } = instruction
        else {
            unreachable!()
        };
        assert_eq!(enumeration.declaration, layout.declaration);
        assert_eq!(enumeration.arguments, layout.arguments);
        assert_eq!(fields.len(), layout.variants[*variant].payload.len());
    }
}

#[test]
fn native_and_script_enum_aliases_keep_distinct_layouts_and_refutable_unit_patterns() {
    let checked = common::program_ok(
        r#"
use core::option::Option::{Some as Present, None as Absent};
enum Local<T> { Some(T), None }
use self::Local::{Some, None};
fn make<T>(value: T) -> Option<T> { Present(value) }
fn main() -> i32 {
    val provided = make(41);
    val local = Some(1);
    val base = match provided { Absent => 0, Present(value) => value };
    match local { None => 0, Some(value) => base + value }
}
"#,
    );
    let ir = lower_root(&checked, &Default::default()).unwrap();
    let instructions = ir
        .functions
        .iter()
        .flat_map(|function| function.blocks.iter().flat_map(|block| &block.instructions))
        .collect::<Vec<_>>();
    let option = ir
        .enumerations
        .iter()
        .find(|layout| {
            ir.definitions()
                .resolve(layout.declaration)
                .unwrap()
                .to_name()
                == kagari_types::language::binding::option_declaration()
        })
        .unwrap();
    assert!(instructions.iter().any(|instruction| matches!(instruction, Instruction::MakeEnum {enumeration, variant: 0, ..} if enumeration.declaration == option.declaration)));
    for expected in [0, 1] {
        assert!(instructions.iter().any(|instruction| matches!(instruction, Instruction::TestEnumVariant {enumeration, variant, ..} if enumeration.declaration == option.declaration && *variant == expected)));
    }
    assert!(instructions.iter().any(|instruction| matches!(instruction, Instruction::ReadEnumPayload {enumeration, variant: 0, index: 0, ..} if enumeration.declaration == option.declaration)));
    let local = ir
        .enumerations
        .iter()
        .find(|enumeration| {
            ir.definitions()
                .resolve(enumeration.declaration)
                .unwrap()
                .segments()
                .last()
                .is_some_and(|segment| segment.name == "Local")
        })
        .unwrap();
    for slot in [0, 1] {
        assert!(instructions.iter().any(|instruction| {
            matches!(instruction, Instruction::TestEnumVariant { enumeration, variant, .. }
                if enumeration.declaration == local.declaration && *variant == slot)
        }));
    }
    assert!(instructions.iter().any(|instruction| {
        matches!(instruction, Instruction::MakeEnum { enumeration, variant: 0, fields, .. }
            if enumeration.declaration == local.declaration && fields.len() == 1)
    }));
    assert!(instructions.iter().any(|instruction| {
        matches!(instruction, Instruction::ReadEnumPayload { enumeration, variant: 0, index: 0, .. }
            if enumeration.declaration == local.declaration)
    }));
}

#[test]
fn monomorphizes_reachable_arguments_and_deduplicates_instances() {
    let context = DefinitionContext::new().unwrap();
    let analyzed = common::program_ok(
        "fn unused<T>(x: T) -> T { x } fn echo<T>(x: T) -> T { x } fn wrap<U>(x: U) -> U { echo(x) } fn main() -> (i32, i32, String) { (wrap(7), echo(8), echo(\"ok\")) }",
    );
    let ir = lower_root(&analyzed, &Default::default()).unwrap();
    assert_eq!(ir.functions.len(), 4);
    assert!(!ir.functions.iter().any(|function| {
        ir.definitions()
            .resolve(function.instance.declaration)
            .unwrap()
            .segments()
            .last()
            .unwrap()
            .name
            == "unused"
    }));
    let echo = ir
        .functions
        .iter()
        .filter(|function| {
            ir.definitions()
                .resolve(function.instance.declaration)
                .unwrap()
                .segments()
                .last()
                .unwrap()
                .name
                == "echo"
        })
        .collect::<Vec<_>>();
    assert_eq!(echo.len(), 2);
    assert_eq!(echo[0].instance.declaration, echo[1].instance.declaration);
    assert_ne!(echo[0].instance.arguments, echo[1].instance.arguments);
    assert_ne!(echo[0].id, echo[1].id);
    let representations = echo
        .iter()
        .map(|function| function.params[0].ty)
        .collect::<Vec<_>>();
    assert!(representations.contains(&ValueType::I32));
    assert!(representations.contains(&ValueType::Str));
    common::adopt_bytecode(&context, common::bytecode_with_edited_root(&analyzed, &ir));
}

#[test]
fn unreachable_calls_after_return_do_not_create_instances() {
    let context = DefinitionContext::new().unwrap();
    let analyzed =
        common::program_ok("fn grow<T>(x: T) { grow((x, x)); } fn main() { return; grow(1); }");
    let ir = lower_budgeted_root(
        &analyzed,
        &MirLoweringOptions {
            max_generic_instances: 0,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(ir.functions.len(), 1);
    common::adopt_bytecode(&context, common::bytecode_with_edited_root(&analyzed, &ir));
}

#[test]
fn irrefutable_match_arms_stop_unreachable_instantiation() {
    let context = DefinitionContext::new().unwrap();
    for (first_arm, later_reachable) in [
        ("_ => 42", false),
        ("value => 42", false),
        ("_ if { return 42; } => 0", false),
        ("_ if loop {} => 0", false),
        ("0 if { return 42; } => 0", true),
        ("_ if false => 0", true),
    ] {
        let analyzed = common::program_ok(&format!(
            "fn grow<T>(x: T) -> i32 {{ grow((x, x)) }} fn main() -> i32 {{ match 42 {{ {first_arm}, _ => grow(1) }} }}"
        ));

        let result = lower_budgeted_root(
            &analyzed,
            &MirLoweringOptions {
                max_generic_instances: 0,
                ..Default::default()
            },
        );
        if later_reachable {
            assert!(
                matches!(
                    &result,
                    Err(MirLoweringError::Diagnostic(diagnostic))
                        if matches!(diagnostic.kind, DiagnosticKind::CompileLimitExceeded {
                            resource: "generic instances",
                            limit: 0,
                        })
                ),
                "{first_arm}: {result:?}"
            );
            continue;
        }
        let ir = result.unwrap_or_else(|error| panic!("{first_arm}: {error:?}"));
        assert_eq!(ir.functions.len(), 1);
        common::adopt_bytecode(&context, common::bytecode_with_edited_root(&analyzed, &ir));
    }
}

#[test]
fn returning_call_argument_stops_later_arguments_and_instantiation() {
    let context = DefinitionContext::new().unwrap();
    let analyzed = common::program_ok(
        "fn grow<T>(x: T) { grow((x, x)); } fn take<T>(first: (), second: T) {} fn main() -> i32 { take(if true { return 42; } else { return 7; }, grow(1)); }",
    );
    let ir = lower_budgeted_root(
        &analyzed,
        &MirLoweringOptions {
            max_generic_instances: 0,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(ir.functions.len(), 1);
    common::adopt_bytecode(&context, common::bytecode_with_edited_root(&analyzed, &ir));
}

#[test]
fn returning_aggregate_member_stops_later_members() {
    let context = DefinitionContext::new().unwrap();
    for expression in [
        "(if true { return 42; } else { return 7; }, grow(1))",
        "[if true { return 42; } else { return 7; }, grow(1)]",
        "Pair::Data(if true { return 42; } else { return 7; }, grow(1))",
        "PairStruct { first: if true { return 42; } else { return 7; }, second: grow(1) }",
        "PairStruct { first: if true { return 42; } else { return 7; }, second: grow(1), ..make(1) }",
        "PairStruct { first: (), ..if true { return 42; } else { return 7; } }",
        "PairStruct { first: (), second: (), ..if true { return 42; } else { return 7; } }",
    ] {
        let analyzed = common::program_ok(&format!(
            "enum Pair {{ Data((), ()) }} struct PairStruct {{ val first: (), val second: () }} fn grow<T>(x: T) {{ grow((x, x)); }} fn make<T>(x: T) -> PairStruct {{ grow(x); PairStruct {{ first: (), second: () }} }} fn main() -> i32 {{ val unused = {expression}; }}"
        ));

        let ir = lower_budgeted_root(
            &analyzed,
            &MirLoweringOptions {
                max_generic_instances: 2,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(ir.functions.len(), 1, "{expression}");
        assert!(
            ir.functions[0]
                .blocks
                .iter()
                .flat_map(|block| &block.instructions)
                .all(|instruction| !matches!(
                    instruction,
                    Instruction::MakeStruct { .. } | Instruction::ReadAggregateField { .. }
                )),
            "{expression}"
        );
        assert!(
            ir.functions[0]
                .blocks
                .iter()
                .filter(|block| matches!(block.terminator, Some(Terminator::Unreachable)))
                .all(|block| block.instructions.is_empty()),
            "{expression}"
        );
        common::adopt_bytecode(&context, common::bytecode_with_edited_root(&analyzed, &ir));
    }
}

#[test]
fn terminating_equality_operand_prevents_later_calls() {
    let context = DefinitionContext::new().unwrap();
    let analyzed = common::program_ok(include_str!(
        "../../tests/fixtures/terminating-equality-operand.kgr"
    ));
    let ir = lower_budgeted_root(
        &analyzed,
        &MirLoweringOptions {
            max_generic_instances: 0,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(ir.functions.len(), 1);
    assert!(
        ir.functions[0]
            .blocks
            .iter()
            .filter(|block| matches!(block.terminator, Some(Terminator::Unreachable)))
            .all(|block| block.instructions.is_empty())
    );
    common::adopt_bytecode(&context, common::bytecode_with_edited_root(&analyzed, &ir));
}

#[test]
fn terminating_place_components_stop_remaining_indexes_and_rhs() {
    let context = DefinitionContext::new().unwrap();
    for target in [
        "grid[index(if true { return 42; } else { return 7; })][grow(1)]",
        "matrix(if true { return 42; } else { return 7; })[grow(1)][0]",
    ] {
        let analyzed = common::program_ok(&format!(
            "fn grow<T>(x: T) -> i32 {{ grow((x, x)) }} fn index(value: ()) -> i32 {{ 0 }} fn matrix(value: ()) -> [[i32]] {{ [[0]] }} fn main() -> i32 {{ val grid = [[0]]; {target} = grow(2); 9 }}"
        ));

        let ir = lower_budgeted_root(
            &analyzed,
            &MirLoweringOptions {
                max_generic_instances: 0,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            ir.functions.len(),
            3,
            "only concrete entry functions: {target}"
        );
        let main = ir
            .functions
            .iter()
            .find(|function| {
                ir.definitions()
                    .resolve(function.instance.declaration)
                    .unwrap()
                    .segments()
                    .last()
                    .unwrap()
                    .name
                    == "main"
            })
            .unwrap();
        assert!(
            main.blocks
                .iter()
                .filter(|block| matches!(block.terminator, Some(Terminator::Unreachable)))
                .all(|block| block.instructions.is_empty()),
            "{target}"
        );
        common::adopt_bytecode(&context, common::bytecode_with_edited_root(&analyzed, &ir));
    }
}

#[test]
fn recursive_instantiation_reuses_the_current_instance() {
    let context = DefinitionContext::new().unwrap();
    let analyzed = common::program_ok(
        "fn repeat<T>(x: T, n: i32) -> T { if n == 0 { x } else { repeat(x, n - 1) } } fn main() -> i32 { repeat(7, 3) }",
    );
    let ir = lower_budgeted_root(
        &analyzed,
        &MirLoweringOptions {
            max_generic_instances: 1,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(ir.functions.len(), 2);
    common::adopt_bytecode(&context, common::bytecode_with_edited_root(&analyzed, &ir));
}

#[test]
fn recursive_type_growth_is_bounded_before_execution() {
    let analyzed = common::program_ok("fn grow<T>(x: T) { grow((x, x)); } fn main() { grow(1); }");
    for (options, resource, limit) in [
        (
            MirLoweringOptions {
                max_generic_instances: 2,
                ..Default::default()
            },
            "generic instances",
            2,
        ),
        (
            MirLoweringOptions {
                max_type_nodes: 31,
                ..Default::default()
            },
            "instantiated type nodes",
            31,
        ),
        (
            MirLoweringOptions {
                max_type_depth: 2,
                ..Default::default()
            },
            "instantiated type depth",
            2,
        ),
    ] {
        let Err(MirLoweringError::Diagnostic(diagnostic)) =
            lower_budgeted_root(&analyzed, &options)
        else {
            panic!("growth must be rejected");
        };
        assert_eq!(
            diagnostic.kind,
            DiagnosticKind::CompileLimitExceeded { resource, limit }
        );
        assert!(diagnostic.span.is_some());
    }
}

#[test]
fn lowering_honors_instruction_limits_and_cancellation() {
    assert!(matches!(
        MirLoweringError::from(ImplementationSearchError::Cancelled),
        MirLoweringError::Cancelled
    ));
    assert!(matches!(
        MirLoweringError::from(ImplementationSearchError::LimitExceeded),
        MirLoweringError::ImplementationSearchLimitExceeded
    ));
    let analyzed = common::program_ok("fn main() -> i32 { 7 }");
    assert!(matches!(
        lower_budgeted_root(
            &analyzed,
            &MirLoweringOptions {
                max_instructions: 1,
                ..Default::default()
            }
        ),
        Err(MirLoweringError::Diagnostic(_))
    ));
    lower_budgeted_root(
        &analyzed,
        &MirLoweringOptions {
            max_instructions: 2,
            max_generic_instances: 0,
            ..Default::default()
        },
    )
    .unwrap();
    let options = MirLoweringOptions::default();
    options.cancel.cancel();
    assert!(matches!(
        lower_budgeted_root(&analyzed, &options),
        Err(MirLoweringError::Cancelled)
    ));
    let empty = common::program_ok("");
    assert!(matches!(
        lower_budgeted_root(&empty, &options),
        Err(MirLoweringError::Cancelled)
    ));
}

#[test]
fn lowers_function_into_cfg_shaped_ir() {
    let analyzed = common::program_ok("fn main() -> i32 { 0 }");
    let ir = lower_root(&analyzed, &Default::default()).expect("ir lowering should succeed");

    assert_eq!(ir.functions.len(), 1);
    let function = &ir.functions[0];
    assert_eq!(function.blocks.len(), 1);
    assert_eq!(function.entry.index(), 0);
    assert!(matches!(
        function.blocks[0].terminator,
        Some(Terminator::Return(Some(_)))
    ));
}

#[test]
fn normalizes_ir_operands_as_typed_values() {
    let analyzed = common::program_ok("fn main(value: i32) -> i32 { val next = value + 1; next }");
    let ir = lower_root(&analyzed, &Default::default()).expect("ir lowering should succeed");
    let function = &ir.functions[0];

    assert_eq!(
        function.params[0].ty,
        function.locals[function.params[0].local.index()].ty
    );
    for block in &function.blocks {
        for instruction in &block.instructions {
            for value in instruction_values(instruction) {
                assert_value_matches_temp_layout(function, value);
            }
        }
        if let Some(terminator) = &block.terminator {
            for value in terminator_values(terminator) {
                assert_value_matches_temp_layout(function, value);
            }
        }
    }
}

#[test]
fn integer_operations_expose_traps_to_downstream_backends() {
    let context = DefinitionContext::new().unwrap();
    for expression in ["value + 1", "value - 1", "value * 2", "value / 2", "-value"] {
        let analyzed =
            common::program_ok(&format!("fn main(value: i32) -> i32 {{ {expression} }}"));
        let ir = lower_root(&analyzed, &Default::default()).unwrap();
        assert!(ir.functions[0].effects.may_trap, "{expression}");
        let bytecode =
            common::adopt_bytecode(&context, common::bytecode_with_edited_root(&analyzed, &ir));
        assert!(
            bytecode.modules[bytecode.root.index()].functions[0]
                .metadata
                .effects
                .may_trap,
            "{expression}"
        );
    }
}

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn records_ir_function_effect_summary() {
    let analyzed = common::program_ok_with_io(
        r#"
use std::io::print;

fn main() -> u64 {
    val values = Vec::from([1, 2]);
    values.push(3);
    print("ok");
    values.len()
}
"#,
    );
    let ir = lower_root(&analyzed, &Default::default()).expect("ir lowering should succeed");
    let effects = ir.functions[0].effects;

    assert!(effects.reads_local);
    assert!(effects.writes_local);
    assert!(effects.reads_aggregate);
    assert!(effects.writes_aggregate);
    assert!(effects.allocates);
    assert!(effects.calls);
    assert!(effects.touches_runtime);
    assert!(effects.may_trap);
}
*/

#[test]
fn records_ir_source_span_and_local_debug_metadata() {
    let analyzed = common::program_ok(
        r#"
fn main(value: i32) -> i32 {
    val next = value + 1;
    next
}
"#,
    );
    let ir = lower_root(&analyzed, &Default::default()).expect("ir lowering should succeed");
    let function = &ir.functions[0];

    assert!(function.debug.source_span.end > function.debug.source_span.start);
    assert!(
        function
            .debug
            .locals
            .iter()
            .any(|local| local.name == "value" && local.is_parameter)
    );
    assert!(
        function
            .debug
            .locals
            .iter()
            .any(|local| local.name == "next" && !local.is_parameter)
    );
    for block in &function.blocks {
        assert_eq!(block.instructions.len(), block.instruction_spans.len());
    }
    assert!(
        function
            .blocks
            .iter()
            .flat_map(|block| block.instruction_spans.iter())
            .any(|span| span.end > span.start)
    );
}

#[test]
fn lowers_if_expression_into_branching_blocks() {
    let analyzed = common::program_ok("fn main() -> i32 { if true { 1 } else { 2 } }");
    let ir = lower_root(&analyzed, &Default::default()).expect("ir lowering should succeed");
    let function = &ir.functions[0];

    assert!(function.blocks.len() >= 4);
    assert!(matches!(
        function.blocks[0].terminator,
        Some(Terminator::Branch { .. })
    ));
    assert!(
        function
            .blocks
            .iter()
            .flat_map(|block| block.instructions.iter())
            .any(|instruction| matches!(instruction, Instruction::Move { .. }))
    );
}

#[test]
fn lowers_short_circuit_boolean_operators_into_branches() {
    let analyzed = common::program_ok("fn main() -> bool { true && false || true }");
    let ir = lower_root(&analyzed, &Default::default()).expect("ir lowering should succeed");
    let function = &ir.functions[0];

    let branch_count = function
        .blocks
        .iter()
        .filter(|block| matches!(block.terminator, Some(Terminator::Branch { .. })))
        .count();
    assert!(branch_count >= 2);

    assert!(
        !function
            .blocks
            .iter()
            .flat_map(|block| block.instructions.iter())
            .any(|instruction| {
                matches!(
                    instruction,
                    Instruction::Binary {
                        op: BinaryOp::AndAnd | BinaryOp::OrOr,
                        ..
                    }
                )
            })
    );
}

#[test]
fn lowers_match_expression_into_decision_chain() {
    let analyzed = common::program_ok("fn main() -> i32 { match 1 { 0 => 10, _ => 20 } }");
    let ir = lower_root(&analyzed, &Default::default()).expect("ir lowering should succeed");
    let function = &ir.functions[0];

    assert!(function.blocks.len() >= 5);
    assert!(
        function
            .blocks
            .iter()
            .any(|block| matches!(block.terminator, Some(Terminator::Unreachable)))
    );
    assert!(
        function
            .blocks
            .iter()
            .flat_map(|block| block.instructions.iter())
            .any(|instruction| matches!(instruction, Instruction::Binary { .. }))
    );
}

#[test]
fn lowers_named_match_pattern_binding() {
    let analyzed =
        common::program_ok("fn main(value: i32) -> i32 { match value { bound => bound } }");
    let ir = lower_root(&analyzed, &Default::default()).expect("ir lowering should succeed");
    let function = &ir.functions[0];

    assert!(
        function
            .blocks
            .iter()
            .flat_map(|block| block.instructions.iter())
            .any(|instruction| matches!(instruction, Instruction::StoreLocal { .. }))
    );
    assert!(
        function
            .blocks
            .iter()
            .flat_map(|block| block.instructions.iter())
            .any(|instruction| matches!(instruction, Instruction::LoadLocal { .. }))
    );
}

#[test]
fn lowers_const_references_as_plain_constants_without_module_slots() {
    let analyzed = common::program_ok(
        r#"
const BASE: i32 = 1;
const VALUE: i32 = BASE + 2;

fn main() -> i32 { VALUE }
"#,
    );
    let ir = lower_root(&analyzed, &Default::default()).expect("ir lowering should succeed");
    let function = ir
        .functions
        .iter()
        .find(|function| function.name == "main")
        .expect("expected main function");

    assert!(ir.module_slots.is_empty());
    assert!(
        function
            .blocks
            .iter()
            .flat_map(|block| block.instructions.iter())
            .any(|instruction| matches!(instruction, Instruction::LoadConst { .. }))
    );
    assert!(
        !function
            .blocks
            .iter()
            .flat_map(|block| block.instructions.iter())
            .any(|instruction| matches!(instruction, Instruction::LoadModule { .. }))
    );
}

#[test]
fn lowers_field_and_index_assignments_to_aggregate_writes() {
    let analyzed = common::program_ok(
        r#"
struct Point { var x: i32 }
struct Holder { var inner: Point }

fn main() -> i32 {
    var holder = Holder { inner: Point { x: 1 } };
    holder.inner.x = 7;
    var values = [1, 2];
    values[0] = 5;
    holder.inner.x + values[0]
}
"#,
    );
    let ir = lower_root(&analyzed, &Default::default()).expect("ir lowering should succeed");
    let function = &ir.functions[0];

    let instructions = function
        .blocks
        .iter()
        .flat_map(|block| block.instructions.iter())
        .collect::<Vec<_>>();

    assert!(instructions.iter().any(|instruction| matches!(
        instruction,
        Instruction::WriteAggregateField { field, .. } if ir.structure(&field.owner).unwrap().fields[field.slot].name == "x"
    )));
    assert!(
        instructions
            .iter()
            .any(|instruction| matches!(instruction, Instruction::WriteAggregateIndex { .. }))
    );
}

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn foundation_calls_lower_to_checked_native_imports() {
    let analyzed = common::program_ok(
        r#"
fn main() -> u64 {
    val values = Vec::from([1, 2]);
    values.push(3);
    values.pop();
    values.len()
}
"#,
    );
    let program = lower_program_to_mir(&compilation(&analyzed), &Default::default()).unwrap();
    let ir = program
        .modules()
        .iter()
        .find(|module| &module.identity == program.root())
        .unwrap();
    let function = &ir.functions[0];

    for member in ["push", "pop", "len"] {
        let expected = common::standard_vec_binding(member);
        let calls = function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .filter_map(|instruction| {
                let Instruction::Call {
                    callee: CallTarget::Native(import),
                    ..
                } = instruction
                else {
                    return None;
                };
                (ir.definitions().resolve(import.binding).unwrap().to_name() == expected)
                    .then_some(import)
            })
            .collect::<Vec<_>>();
        assert_eq!(calls.len(), 1, "{expected:?}");
        if member == "push" {
            assert_eq!(
                calls[0].signature.result, calls[0].signature.params[0],
                "Vec::push must return its receiver, not Unit"
            );
        }
    }
}
*/

#[test]
fn lowers_tuple_array_struct_and_access_expressions() {
    let analyzed = common::program_ok(
        r#"
struct Point { var x: i32 }

fn main() -> () {
    val tuple = (1, 2);
    tuple;
    val array = [1, 2];
    array[0];
    val point = Point { x: 1 };
    point.x;
}
"#,
    );
    let program = lower_program_to_mir(&compilation(&analyzed), &Default::default()).unwrap();
    let ir = program
        .modules()
        .iter()
        .find(|module| &module.identity == program.root())
        .unwrap();
    let function = &ir.functions[0];

    assert!(
        function
            .blocks
            .iter()
            .flat_map(|block| block.instructions.iter())
            .any(|instruction| matches!(instruction, Instruction::MakeTuple { .. }))
    );
    assert!(
        function
            .blocks
            .iter()
            .flat_map(|block| block.instructions.iter())
            .any(|instruction| matches!(instruction, Instruction::MakeArray { .. }))
    );
    assert!(
        function
            .blocks
            .iter()
            .flat_map(|block| block.instructions.iter())
            .any(|instruction| matches!(instruction, Instruction::MakeStruct { .. }))
    );
    assert!(
        function
            .blocks
            .iter()
            .flat_map(|block| block.instructions.iter())
            .any(|instruction| matches!(instruction, Instruction::ReadAggregateIndex { dst, base, index }
                if dst.ty == ValueType::I32 && base.ty == ValueType::HeapObject && index.ty == ValueType::I32))
    );
    assert!(!function.effects.calls);
    assert!(
        function
            .blocks
            .iter()
            .flat_map(|block| block.instructions.iter())
            .any(|instruction| matches!(instruction, Instruction::ReadAggregateField { .. }))
    );
}

fn assert_value_matches_temp_layout(function: &MirFunction, value: MirValue) {
    assert_eq!(function.temps[value.temp.index()].ty, value.ty);
}

fn instruction_values(instruction: &Instruction) -> Vec<MirValue> {
    instruction
        .output()
        .into_iter()
        .chain(instruction.inputs())
        .collect()
}

fn terminator_values(terminator: &Terminator) -> Vec<MirValue> {
    match terminator {
        Terminator::Return(value) => value.iter().copied().collect(),
        Terminator::Branch { cond, .. } => vec![*cond],
        Terminator::Jump(_) | Terminator::Unreachable => Vec::new(),
    }
}

#[test]
fn verified_interface_instruction_lowers_to_a_linked_table_slot() {
    let context = DefinitionContext::new().unwrap();

    let checked = common::program_ok("trait Tag {} impl Tag for i32 {} fn main() -> Tag { 7 }");
    let original = lower_root(&checked, &Default::default()).unwrap();
    let mut module = common::adopt(&context, original.into_unverified());
    let verified = common::verify_edited(&context, module.clone()).unwrap();
    let bytecode = common::adopt_bytecode(
        &context,
        common::bytecode_with_edited_root(&checked, &verified),
    );
    assert!(
        bytecode.modules[bytecode.root.index()]
            .functions
            .iter()
            .flat_map(|function| &function.instructions)
            .any(
                |instruction| matches!(instruction, BytecodeInstruction::MakeInterface {
        target: BytecodeConstruction::Declared { implementation, .. },
        ..
} if implementation.index() == 0)
            )
    );

    let function = module
        .functions
        .iter_mut()
        .find(|function| function.name == "main")
        .unwrap();
    let instruction = function
        .blocks
        .iter_mut()
        .flat_map(|block| &mut block.instructions)
        .find(|instruction| matches!(instruction, Instruction::MakeInterface { .. }))
        .unwrap();
    let Instruction::MakeInterface {
        target: MirConstruction::Declared { implementation, .. },
        ..
    } = instruction
    else {
        unreachable!()
    };
    common::edit_definition(&context, implementation, |_, segments| {
        segments.last_mut().unwrap().name = "missing"
    });
    assert!(
        matches!(common::verify_edited(&context, module), Err(error) if error.kind == MirVerificationErrorKind::InvalidInterfaceTable)
    );
}
