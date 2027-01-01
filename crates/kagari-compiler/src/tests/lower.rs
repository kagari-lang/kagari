use crate::tests::common::{compilation, lower_root};
mod demand;
mod struct_updates;

use crate::{
    bytecode::compact_emit,
    source::{
        lower::{
            MirLoweringError, ModuleLowering, ModuleLoweringInputs, instances::MirLoweringOptions,
            optimize_module,
        },
        program::{SourceProgramError, lower_program, prepare_program},
        reuse::{self, Previous, Record},
    },
    tests::{common, standard},
};
use kagari_base::identity::ModuleIdentity;
use kagari_bytecode::{
    artifact::{ArtifactKind, CompactArtifact},
    verify::VerifiedCompactProgram,
};
use kagari_exec::{abi::representation::ValueType, operations::BinaryOp};
use kagari_mir::instruction::ConstructionTarget as MirConstruction;
use kagari_mir::{
    function::MirFunction,
    instruction::{CallTarget, Constant, Instruction, MirValue, Terminator},
    passes::OptLevel,
    verify::{MirVerificationErrorKind, VerifiedMirModule, verify_mir},
};
use kagari_sema::{
    aggregates::implementations::ImplementationSearchError, program::CheckedProgram,
};
use kagari_source::diagnostic::DiagnosticKind;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use std::num::NonZeroUsize;

const STANDARD_VEC_EFFECTS: &str = include_str!("../../tests/fixtures/standard-vec-effects.kgr");

/// Lower just the local product so tests can inspect its bodies and layouts.
fn lower_local_root(
    program: &CheckedProgram,
    options: &MirLoweringOptions,
) -> Result<VerifiedMirModule, MirLoweringError> {
    options
        .cancel
        .check()
        .map_err(|_| MirLoweringError::Cancelled)?;
    let input = compilation(program);
    let inputs = ModuleLoweringInputs::new(&input, &options.cancel)?;
    let mut state =
        ModuleLowering::initialize(input.module(input.root()).unwrap(), &inputs, options)?;
    state.process(&Default::default(), &inputs, options)?;
    let module = state.finish(&inputs, options)?.module;
    optimize_module(verify_mir(module, &options.cancel)?, options)
}

#[test]
fn inherent_constant_lowers_the_selected_initializer_not_the_trait_default() {
    let program = common::program_ok(include_str!("../../tests/fixtures/inherent-constant.kgr"));
    let module = lower_root(&program, &MirLoweringOptions::default()).unwrap();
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
fn generic_interface_instances_deduplicate_repeated_conversions() {
    let checked = common::bare_program(
        "trait Read {} struct Holder<T> { val value: T } impl<T> Read for Holder<T> {} fn main() -> i32 { val first: Read = Holder { value: 20 }; val second: Read = Holder { value: 22 }; 42 }",
    );
    let ir = lower_local_root(&checked, &Default::default()).unwrap();
    let bytecode = common::compact_with_edited_root(&checked, &ir);
    assert_eq!(
        bytecode.modules[bytecode.root.index()]
            .vtables
            .iter()
            .filter_map(|table| table.definition())
            .filter(
                |table| matches!(table.receiver.kind(),TyKind::Struct(n) if !n.arguments.is_empty())
            )
            .count(),
        1
    );
}

#[test]
fn aggregate_and_function_instances_are_concrete_and_deduplicated() {
    let checked = common::bare_program(
        "struct Cell<T> { var value: T } enum Packet<T> { Data(T) } fn get<T>(x: Cell<T>) -> T { Cell { ..x }.value } fn main() -> (i32, bool) { val a = Cell { value: 1 }; val b = Cell { value: 2 }; val c = Cell { value: true }; val p = Packet::Data(a); (get(b), c.value) }",
    );
    let ir = lower_local_root(&checked, &Default::default()).unwrap();
    assert_eq!(ir.structures.len(), 2);
    let local_enums = ir
        .enumerations
        .iter()
        .filter(|layout| layout.declaration.module() == &ir.identity);
    let (instances, templates): (Vec<_>, Vec<_>) =
        local_enums.partition(|layout| layout.arguments.iter().all(|ty| ty.is_concrete()));
    assert_eq!(instances.len(), 1);
    assert_eq!(templates.len(), 1);
    assert_eq!(instances[0].declaration, templates[0].declaration);
    assert_eq!(ir.functions.len(), 2);
    common::compact_with_edited_root(&checked, &ir);
}

#[test]
fn growing_recursive_aggregate_layouts_are_bounded() {
    for source in [
        "struct Grow<T> { val next: [Grow<[T]>] } fn accept(x: Grow<i32>) {} fn main() {}",
        "value struct Phantom<T> {} value struct Grow<T> { val next: Phantom<Grow<[T]>> } fn accept(x: Grow<i32>) {} fn main() {}",
    ] {
        let checked = common::bare_program(source);
        let Err(MirLoweringError::Diagnostic(d)) = lower_local_root(
            &checked,
            &MirLoweringOptions {
                max_type_depth: 16,
                ..Default::default()
            },
        ) else {
            panic!("growing layout graph must stop")
        };
        assert!(matches!(
            d.kind,
            DiagnosticKind::CompileLimitExceeded {
                resource: "instantiated type depth",
                limit: 16
            }
        ));
    }
}

#[test]
fn value_projection_closes_at_layout_use() {
    let invalid = include_str!("../../tests/fixtures/value-projection-cycle.kgr");
    let checked = common::bare_program(invalid);
    let Err(MirLoweringError::Diagnostic(error)) = lower_local_root(&checked, &Default::default())
    else {
        panic!("an open output became a mandatory value cycle")
    };
    assert!(
        matches!(&error.kind, DiagnosticKind::InvalidValueStruct { name, reason: "required fields form a value containment cycle" } if name == "Projected")
    );
    let site = error.span.unwrap();
    assert!(invalid[site.start..site.end].contains("Node"));

    let checked = common::bare_program(include_str!("../../tests/fixtures/value-projection.kgr"));
    let ir = lower_root(&checked, &Default::default()).unwrap();
    let layout = |name| {
        ir.structures
            .iter()
            .find(|row| row.name() == Some(name))
            .unwrap()
    };
    let node = layout("Node");
    let projected = layout("Projected");
    assert!(node.is_value && projected.is_value && !layout("Supply").is_value);
    assert_eq!(node.fields[0].ty, projected.application());
    assert_eq!(
        projected.fields[0].ty,
        Ty::array(Box::new(node.application()))
    );
    assert!(
        ir.dependencies
            .iter()
            .any(|owner| owner.last_segment() == Some("supplier")),
        "{:?}",
        ir.dependencies
    );
}

#[test]
fn unreachable_aggregate_constructors_do_not_create_layouts() {
    let checked = common::bare_program(
        "struct Cell<T> { val value: T } fn main() { return; val c = Cell { value: 1 }; }",
    );
    let ir = lower_local_root(&checked, &Default::default()).unwrap();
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
                .filter(|layout| layout.declaration.module() == &ir.identity)
                .count(),
            1
        );
        let layout = ir
            .enumerations
            .iter()
            .find(|layout| layout.declaration.module() == &ir.identity)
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
            layout.declaration.clone() == kagari_types::language::binding::option_declaration()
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
            enumeration
                .declaration
                .name()
                .is_some_and(|name| name == "Local")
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
    let analyzed = common::program_ok(
        "fn unused<T>(x: T) -> T { x } fn echo<T>(x: T) -> T { x } fn wrap<U>(x: U) -> U { echo(x) } fn main() -> (i32, i32, String) { (wrap(7), echo(8), echo(\"ok\")) }",
    );
    let ir = lower_root(&analyzed, &Default::default()).unwrap();
    assert_eq!(ir.functions.len(), 4);
    assert!(
        !ir.functions
            .iter()
            .any(|function| { function.instance.declaration.name().unwrap() == "unused" })
    );
    let echo = ir
        .functions
        .iter()
        .filter(|function| function.instance.declaration.name().unwrap() == "echo")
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
    common::compact_with_edited_root(&analyzed, &ir);
}

#[test]
fn unreachable_calls_after_return_do_not_create_instances() {
    let analyzed =
        common::bare_program("fn grow<T>(x: T) { grow((x, x)); } fn main() { return; grow(1); }");
    let ir = lower_local_root(&analyzed, &Default::default()).unwrap();
    assert_eq!(ir.functions.len(), 1);
    common::compact_with_edited_root(&analyzed, &ir);
}

#[test]
fn irrefutable_match_arms_stop_unreachable_instantiation() {
    for (first_arm, later_reachable) in [
        ("_ => 42", false),
        ("value => 42", false),
        ("_ if { return 42; } => 0", false),
        ("_ if loop {} => 0", false),
        ("0 if { return 42; } => 0", true),
        ("_ if false => 0", true),
    ] {
        let analyzed = common::bare_program(&format!(
            "fn grow<T>(x: T) -> i32 {{ grow((x, x)) }} fn main() -> i32 {{ match 42 {{ {first_arm}, _ => grow(1) }} }}"
        ));

        let result = lower_local_root(
            &analyzed,
            &MirLoweringOptions {
                max_type_nodes: 31,
                ..Default::default()
            },
        );
        if later_reachable {
            assert!(
                matches!(
                    &result,
                    Err(MirLoweringError::Diagnostic(diagnostic))
                        if matches!(diagnostic.kind, DiagnosticKind::CompileLimitExceeded {
                            resource: "instantiated type nodes",
                            limit: 31,
                        })
                ),
                "{first_arm}: {result:?}"
            );
            continue;
        }
        let ir = result.unwrap_or_else(|error| panic!("{first_arm}: {error:?}"));
        assert_eq!(ir.functions.len(), 1);
        common::compact_with_edited_root(&analyzed, &ir);
    }
}

#[test]
fn returning_call_argument_stops_later_arguments_and_instantiation() {
    let analyzed = common::bare_program(
        "fn grow<T>(x: T) { grow((x, x)); } fn take<T>(first: (), second: T) {} fn main() -> i32 { take(if true { return 42; } else { return 7; }, grow(1)); }",
    );
    let ir = lower_local_root(&analyzed, &Default::default()).unwrap();
    assert_eq!(ir.functions.len(), 1);
    common::compact_with_edited_root(&analyzed, &ir);
}

#[test]
fn returning_aggregate_member_stops_later_members() {
    for expression in [
        "(if true { return 42; } else { return 7; }, grow(1))",
        "[if true { return 42; } else { return 7; }, grow(1)]",
        "Pair::Data(if true { return 42; } else { return 7; }, grow(1))",
        "PairStruct { first: if true { return 42; } else { return 7; }, second: grow(1) }",
        "PairStruct { first: if true { return 42; } else { return 7; }, second: grow(1), ..make(1) }",
        "PairStruct { first: (), ..if true { return 42; } else { return 7; } }",
        "PairStruct { first: (), second: (), ..if true { return 42; } else { return 7; } }",
    ] {
        let analyzed = common::bare_program(&format!(
            "enum Pair {{ Data((), ()) }} struct PairStruct {{ val first: (), val second: () }} fn grow<T>(x: T) {{ grow((x, x)); }} fn make<T>(x: T) -> PairStruct {{ grow(x); PairStruct {{ first: (), second: () }} }} fn main() -> i32 {{ val unused = {expression}; }}"
        ));

        let ir = lower_local_root(&analyzed, &Default::default()).unwrap();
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
        common::compact_with_edited_root(&analyzed, &ir);
    }
}

#[test]
fn terminating_equality_operand_prevents_later_calls() {
    let analyzed = common::bare_program(include_str!(
        "../../tests/fixtures/terminating-equality-operand.kgr"
    ));
    let ir = lower_local_root(&analyzed, &Default::default()).unwrap();
    assert_eq!(ir.functions.len(), 1);
    assert!(
        ir.functions[0]
            .blocks
            .iter()
            .filter(|block| matches!(block.terminator, Some(Terminator::Unreachable)))
            .all(|block| block.instructions.is_empty())
    );
    common::compact_with_edited_root(&analyzed, &ir);
}

#[test]
fn terminating_place_components_stop_remaining_indexes_and_rhs() {
    for target in [
        "grid[index(if true { return 42; } else { return 7; })][grow(1) as u64]",
        "matrix(if true { return 42; } else { return 7; })[grow(1)][0]",
    ] {
        let analyzed = common::bare_program(&format!(
            "fn grow<T>(x: T) -> i32 {{ grow((x, x)) }} fn index(value: ()) -> i32 {{ 0 }} fn matrix(value: ()) -> [[i32]] {{ [[0]] }} fn main() -> i32 {{ val grid = [[0]]; {target} = grow(2); 9 }}"
        ));

        let ir = lower_local_root(&analyzed, &Default::default()).unwrap();
        assert_eq!(
            ir.functions.len(),
            3,
            "only concrete entry functions: {target}"
        );
        let main = ir
            .functions
            .iter()
            .find(|function| function.instance.declaration.name().unwrap() == "main")
            .unwrap();
        assert!(
            main.blocks
                .iter()
                .filter(|block| matches!(block.terminator, Some(Terminator::Unreachable)))
                .all(|block| block.instructions.is_empty()),
            "{target}"
        );
        common::compact_with_edited_root(&analyzed, &ir);
    }
}

#[test]
fn recursive_instantiation_reuses_the_current_instance() {
    let analyzed = common::bare_program(
        "fn repeat<T>(x: T, n: i32) -> T { if n == 0 { x } else { repeat(x, n - 1) } } fn main() -> i32 { repeat(7, 3) }",
    );
    let ir = lower_local_root(&analyzed, &Default::default()).unwrap();
    assert_eq!(ir.functions.len(), 2);
    common::compact_with_edited_root(&analyzed, &ir);
}

#[test]
fn recursive_argument_rebinding_closes_existing_specializations() {
    let analyzed = common::bare_program(include_str!(
        "../../tests/fixtures/recursive-generic-rebinding.kgr"
    ));
    let ir = lower_program(&compilation(&analyzed), &Default::default()).unwrap();
    for (owner, function) in [("first", "swap"), ("second", "pass")] {
        let module = ir
            .modules()
            .iter()
            .find(|module| module.identity.last_segment() == Some(owner))
            .unwrap();
        let arguments: Vec<_> = module
            .functions
            .iter()
            .filter(|body| body.instance.declaration.name() == Some(function))
            .map(|body| body.instance.arguments.as_slice())
            .collect();
        let i32_ty = Ty::builtin(BuiltinType::I32);
        let bool_ty = Ty::builtin(BuiltinType::Bool);
        let forward = [i32_ty.clone(), bool_ty.clone()];
        let reverse = [bool_ty, i32_ty];
        assert_eq!(arguments.len(), 2);
        assert!(arguments.contains(&forward.as_slice()));
        assert!(arguments.contains(&reverse.as_slice()));
    }
    common::source_free_compact(&ir, &Default::default());
}

#[test]
fn recursive_permutations_are_bounded_even_with_shallow_types() {
    let source = include_str!("../../tests/fixtures/recursive-generic-permutations.kgr");
    let analyzed = common::bare_program(source);
    let Err(MirLoweringError::Diagnostic(diagnostic)) =
        lower_local_root(&analyzed, &Default::default())
    else {
        panic!("mutually recursive swaps and rotations reach 5,040 applications per declaration");
    };
    assert_eq!(
        diagnostic.kind,
        DiagnosticKind::CompileLimitExceeded {
            resource: "recursive specialization applications",
            limit: 1_024,
        }
    );
    let span = diagnostic.span.unwrap();
    let call = &source[span.start..span.end];
    assert!(call.starts_with("apply_a(") || call.starts_with("apply_b("));
}

#[test]
fn recursive_specialization_scope_follows_foreign_calls() {
    let source = include_str!("../../tests/fixtures/recursive-generic-cross-module.kgr");
    let analyzed = common::bare_program(source);
    let result = lower_program(&compilation(&analyzed), &Default::default());
    let Err(SourceProgramError::Lowering {
        module,
        error: MirLoweringError::Diagnostic(diagnostic),
    }) = result
    else {
        panic!("cross-module swaps and rotations must reach the recursive specialization guard");
    };
    assert_eq!(
        diagnostic.kind,
        DiagnosticKind::CompileLimitExceeded {
            resource: "recursive specialization applications",
            limit: 1_024,
        }
    );
    let span = diagnostic.span.unwrap();
    let call = &source[span.start..span.end];
    match module.last_segment() {
        Some("a") => assert!(call.starts_with("crate::b::apply_b(") || call.starts_with("route(")),
        Some("b") => assert!(call.starts_with("crate::a::apply_a(")),
        _ => panic!("diagnostic must identify the authored call module"),
    }
}

#[test]
fn foreign_fork_charges_shared_scope_in_order_after_deduplication() {
    // Two implementations inherit the same authored method. The initial
    // application and both foreign branches share its recursive allowance.
    for split in [17, 1006] {
        let mut source = String::from(
            "pub trait Walk { fn enter<T>(self, x: T) { crate::b::left(0); crate::c::right(0); } }
             struct A {} impl Walk for A {}
             mod b { use crate::Walk; struct B {} impl Walk for B {} pub fn left<T>(x: T) {",
        );
        let append = |s: &mut String, owner: &str, i: usize| {
            s.push_str(owner);
            s.push_str(" {}.enter((");
            for j in 0..10 {
                if j != 0 {
                    s.push(',');
                }
                s.push_str(if i & (1 << j) == 0 { "false" } else { "1" });
            }
            s.push_str("));");
        };
        for i in 0..split {
            append(&mut source, "B", i);
        }
        // An exact repeated key costs no additional admission.
        append(&mut source, "B", 0);
        source.push_str(
            "} } mod c { use crate::Walk; struct C {} impl Walk for C {} pub fn right<T>(x: T) {",
        );
        for i in split..1023 {
            append(&mut source, "C", i);
        }
        let start = source.len();
        let (mut previous, mut image) = (Vec::new(), Vec::new());
        let cancel = Default::default();
        for overflow in [false, true] {
            let mut input = source.clone();
            if overflow {
                append(&mut input, "C", 1023);
            }
            let end = input.len();
            input.push_str("} } fn main() { A {}.enter(0); }");
            input.push_str(if overflow {
                "fn marker(x:i32) -> i32 { 2 }"
            } else {
                "fn marker(x:i32) -> i32 { 1 }"
            });
            let analyzed = common::bare_program(&input);
            let mut program = compilation(&analyzed);
            // Adding a generic demand to the tail invalidates the entire
            // archived prefix before the scheduler charges any ancestry.
            let session = common::body_session(&program, &cancel);
            let (record, output) = reuse::rebuild(
                &mut program,
                &Default::default(),
                &session,
                Previous::new(&previous, &image, &[], None, &cancel),
                || {},
                || {},
            )
            .unwrap();
            assert!(output.is_none());
            let mut record = Some(record);
            for jobs in [1, 4] {
                let result = prepare_program(
                    &program,
                    &Default::default(),
                    NonZeroUsize::new(jobs).unwrap(),
                );
                if !overflow {
                    let mir = result.unwrap().verify(None).unwrap();
                    if jobs == 1 {
                        let compact = compact_emit::emit(&mir, &cancel).unwrap();
                        let verified = VerifiedCompactProgram::new(compact, &cancel).unwrap();
                        let artifact = CompactArtifact::from_verified(verified, &cancel).unwrap();
                        let (mut files, bound) = Record::encode_delivery(
                            &mut record,
                            &artifact,
                            ArtifactKind::Application,
                            false,
                            &cancel,
                        )
                        .unwrap();
                        image = files.remove(0).bytes;
                        previous = bound.unwrap();
                    }
                    continue;
                }
                let Err(SourceProgramError::Lowering {
                    module,
                    error: MirLoweringError::Diagnostic(diagnostic),
                }) = result
                else {
                    panic!("application 1,025 must fail");
                };
                assert_eq!(module.last_segment(), Some("c"));
                assert_eq!(
                    diagnostic.kind,
                    DiagnosticKind::CompileLimitExceeded {
                        resource: "recursive specialization applications",
                        limit: 1024
                    }
                );
                let span = diagnostic.span.unwrap();
                assert_eq!(span.start..span.end, start..end - 1);
            }
        }
    }
}

#[test]
fn independent_lowering_failures_select_the_first_module() {
    // Both non-generic roots start a failing local expansion. The first
    // needs more steps, so accepting the first worker to fail can pick b.
    let source = "mod a { fn grow<T>(x:T){ grow((x, x)); } pub fn run(){ grow(0); } }
                  mod b { fn grow<T>(x:T){ grow((x, x, x, x)); } pub fn run(){ grow(0); } }
                  fn main(){ a::run(); b::run(); }";
    let analyzed = common::bare_program(source);
    let program = compilation(&analyzed);
    let options = MirLoweringOptions {
        max_type_nodes: 31,
        ..Default::default()
    };
    for jobs in [1, 4] {
        let Err(SourceProgramError::Lowering {
            module,
            error: MirLoweringError::Diagnostic(diagnostic),
        }) = prepare_program(&program, &options, NonZeroUsize::new(jobs).unwrap())
        else {
            panic!("both modules exceed the type node limit")
        };
        assert_eq!(module.last_segment(), Some("a"));
        assert_eq!(
            diagnostic.kind,
            DiagnosticKind::CompileLimitExceeded {
                resource: "instantiated type nodes",
                limit: 31
            }
        );
        let span = diagnostic.span.unwrap();
        assert_eq!(&source[span.start..span.end], "(x, x)");
    }
}

#[test]
fn recursive_type_growth_is_bounded_before_execution() {
    let analyzed =
        common::bare_program("fn grow<T>(x: T) { grow((x, x)); } fn main() { grow(1); }");
    for (options, resource, limit) in [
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
        let Err(MirLoweringError::Diagnostic(diagnostic)) = lower_local_root(&analyzed, &options)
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
fn lowering_propagates_cancellation_and_trait_search_errors() {
    assert!(matches!(
        MirLoweringError::from(ImplementationSearchError::Cancelled),
        MirLoweringError::Cancelled
    ));
    assert!(matches!(
        MirLoweringError::from(ImplementationSearchError::LimitExceeded),
        MirLoweringError::ImplementationSearchLimitExceeded
    ));
    let analyzed = common::bare_program("fn main() -> i32 { 7 }");
    let options = MirLoweringOptions::default();
    options.cancel.cancel();
    assert!(matches!(
        lower_local_root(&analyzed, &options),
        Err(MirLoweringError::Cancelled)
    ));
    let empty = common::bare_program("");
    assert!(matches!(
        lower_local_root(&empty, &options),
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
    for expression in ["value + 1", "value - 1", "value * 2", "value / 2", "-value"] {
        let analyzed =
            common::program_ok(&format!("fn main(value: i32) -> i32 {{ {expression} }}"));
        let ir = lower_root(&analyzed, &Default::default()).unwrap();
        assert!(ir.functions[0].effects.may_trap, "{expression}");
    }
}

#[test]
fn records_ir_function_effect_summary() {
    let analyzed = common::program_ok_with_io(STANDARD_VEC_EFFECTS);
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
    let (join, block) = function
        .blocks
        .iter()
        .enumerate()
        .find(|(_, block)| !block.parameters.is_empty())
        .unwrap();
    let [result] = block.parameters.as_slice() else {
        panic!("one result parameter")
    };
    assert!(matches!(block.terminator, Some(Terminator::Return(Some(value))) if value == *result));
    let inputs: Vec<_> = function
        .blocks
        .iter()
        .filter_map(|block| match block.terminator {
            Some(Terminator::Jump(target)) if target.index() == join => {
                Some(&block.edge_arguments[0])
            }
            _ => None,
        })
        .collect();
    assert_eq!(inputs.len(), 2);
    assert!(
        inputs
            .iter()
            .all(|arguments| arguments.len() == 1 && arguments[0] != *result)
    );
    assert_ne!(inputs[0], inputs[1]);
}

#[rstest::rstest]
fn lowers_short_circuit_boolean_operators_into_branches(
    #[values(OptLevel::None, OptLevel::Debug)] level: OptLevel,
) {
    let source = "pub async fn check(flag: bool, other: bool) -> bool { flag && true; flag && other || !flag }";
    let analyzed = common::program_ok(source);
    let mut options = MirLoweringOptions::default();
    options.optimization.level = level;
    let mir = lower_program(&compilation(&analyzed), &options).unwrap();
    let function = mir
        .modules()
        .iter()
        .flat_map(|module| &module.functions)
        .find(|f| f.name == "check$resume")
        .unwrap();

    let branch_count = function
        .blocks
        .iter()
        .filter(|block| matches!(block.terminator, Some(Terminator::Branch { .. })))
        .count();
    assert!(branch_count >= 2);
    let results = function
        .blocks
        .iter()
        .flat_map(|block| &block.parameters)
        .collect::<Vec<_>>();
    let [result] = results.as_slice() else {
        panic!("only the returned boolean needs a join");
    };
    assert!(function.blocks.iter().any(|block| matches!(block.terminator, Some(Terminator::Return(Some(value))) if value == **result)));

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

    // A static origin on the RHS alone would miss the short-circuit path.
    let cancel = &options.cancel;
    let emitted = compact_emit::emit_with_level(&mir, level, cancel).unwrap();
    let verified = VerifiedCompactProgram::new(emitted, cancel).unwrap();
    let linked = standard::engine(cancel).link(verified, cancel).unwrap();
    let check = linked.bind_async::<(bool, bool), bool>("check").unwrap();
    let mut actor = linked.runtime(Default::default());
    for flag in [false, true] {
        let task = actor
            .submit_with_cancel(check, (flag, false), cancel)
            .unwrap();
        let mut stops = Vec::new();
        actor
            .drive_observed(&mut |point| {
                let location = point.location(0).unwrap();
                let span = location.source().unwrap().span();
                if &source[span.start as usize..span.end as usize] == "flag && true" {
                    stops.push(point.watch(0, "flag").unwrap().scalar::<bool>());
                }
            })
            .unwrap();
        assert_eq!(stops, [Some(flag)], "{level:?}: flag={flag}");
        assert_eq!(task.outcome().unwrap().result().unwrap(), !flag);
    }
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

#[test]
fn collection_calls_select_script_bodies_with_exact_item_arguments() {
    let analyzed = common::program_ok_with_io(STANDARD_VEC_EFFECTS);
    let ir = lower_root(&analyzed, &Default::default()).unwrap();
    let owner = ModuleIdentity::new("kagari-std", ["collections", "sequence", "vec"]).unwrap();
    let function = ir
        .functions
        .iter()
        .find(|function| function.name == "main")
        .unwrap();
    let calls = function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|instruction| match instruction {
            Instruction::Call {
                callee: CallTarget::SourceFunction(call),
                ..
            } => Some(call),
            _ => None,
        });
    let mut inherent_impl = None;
    for member in ["push", "pop", "len"] {
        let selected = calls
            .clone()
            .filter(|call| call.declaration.name() == Some(member))
            .collect::<Vec<_>>();
        let [call] = selected.as_slice() else {
            panic!("expected one Script Vec::{member} call, got {selected:?}");
        };
        assert_eq!(call.declaration.module(), &owner);
        let parent = call.declaration.parent().unwrap();
        assert_eq!(*inherent_impl.get_or_insert(parent), parent);
        assert_eq!(call.arguments, [Ty::builtin(BuiltinType::I32)]);
        if member == "push" {
            assert_eq!(call.params, [ValueType::HeapObject, ValueType::I32]);
            assert_eq!(call.return_type, ValueType::Unit);
        }
    }
}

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
    let program = lower_program(&compilation(&analyzed), &Default::default()).unwrap();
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
                if dst.ty == ValueType::I32 && base.ty == ValueType::HeapObject && index.ty == ValueType::U64))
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
    let checked = common::program_ok("trait Tag {} impl Tag for i32 {} fn main() -> Tag { 7 }");
    let original = lower_root(&checked, &Default::default()).unwrap();
    let mut module = original.into_unverified();
    let verified = common::verify_edited(module.clone()).unwrap();
    let product = common::compact_with_edited_root(&checked, &verified);
    assert_eq!(product.modules[product.root.index()].vtables.len(), 1);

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
    let kagari_exec::exec_types::bridges::InterfaceTableKey::Authored(declaration) = implementation
    else {
        unreachable!()
    };
    common::edit_definition(declaration, |_, segments| {
        segments.last_mut().unwrap().name = "missing"
    });
    assert!(
        matches!(common::verify_edited(module), Err(error) if error.kind == MirVerificationErrorKind::InvalidInterfaceTable)
    );
}
