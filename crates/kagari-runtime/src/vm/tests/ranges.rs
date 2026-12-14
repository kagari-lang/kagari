use std::sync::Arc;

use kagari_bytecode::{
    verify::VerifyError,
    word::{DecodedInstruction, encode},
};
use kagari_core_source::include_foundation;
use kagari_exec::{
    native_import::foundation::FoundationNative,
    updates::{CallRequirement, CanonicalOperand, NativeWitness},
};
use kagari_types::{language::binding::bound_declaration, range::RangeKind};

use super::{
    Argument, CancellationToken, CheckedCompilation, CompactProgram, Fault, FunctionRef,
    MirLoweringOptions, Opcode, Operands, OptLevel, RuntimeLimits, SemanticDb, SourceFile,
    SourceSnapshot, StagedProgram, Value, VerifiedCompactProgram, Vm, compact_emit, function,
    lower_program_with_demands, wire,
};

const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-ranges.kgr");

fn compile(level: OptLevel, cancel: &CancellationToken) -> VerifiedCompactProgram {
    let main = Arc::new(SourceFile::new("compact-kernel-ranges.kgr", SOURCE));
    let root = main.id();
    let sources = include_foundation(SourceSnapshot::single_file(main), cancel).unwrap();
    let sources = sources
        .project_modules(
            |file| {
                let module = file.module_identity();
                (file.id() == root
                    || module.package().as_str() == "kagari-core"
                        && matches!(
                            module.segment(0),
                            Some(
                                "result"
                                    | "convert"
                                    | "ops"
                                    | "iter"
                                    | "cmp"
                                    | "option"
                                    | "default"
                            )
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
    options.optimization.level = OptLevel::None;
    let mir = lower_program_with_demands(&input, &options, None).unwrap();
    let draft = compact_emit::emit_with_level(&mir, level, cancel).unwrap();
    let bytes = wire::encode(&draft, cancel).unwrap();
    VerifiedCompactProgram::new(wire::decode(&bytes, cancel).unwrap(), cancel).unwrap()
}

fn range_bound_sites(
    program: &VerifiedCompactProgram,
) -> impl Iterator<Item = (FunctionRef, DecodedInstruction)> {
    program
        .program()
        .functions
        .iter()
        .enumerate()
        .flat_map(|(index, _)| {
            let body = FunctionRef::new(index);
            program
                .instructions(body)
                .unwrap()
                .iter()
                .filter_map(move |op| (op.opcode == Opcode::RangeBound).then_some((body, *op)))
        })
}

#[test]
fn authored_range_bounds_roundtrip_and_execute_without_providers() {
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Release] {
        let product = compile(level, &cancel);
        let mut kinds = Vec::new();
        for (body, site) in range_bound_sites(&product) {
            let Operands::RangeBound { import, layout, .. } = site.operands else {
                unreachable!()
            };
            let native = product.native_import(body, import).unwrap();
            let Some(FoundationNative::RangeBound(kind)) =
                FoundationNative::for_id(&native.binding)
            else {
                panic!("not a fixed Core RangeBound")
            };
            kinds.push(kind);
            let application = &product.function(body).unwrap().identity;
            let bound = product.enum_layout(body, layout).unwrap();
            assert_eq!(application.module(), bound_declaration().module());
            assert_eq!(bound.declaration, bound_declaration());
            let evidence = product
                .program()
                .update_evidence
                .bodies
                .iter()
                .find(|record| &record.requirement.origin == application)
                .unwrap();
            assert!(
                evidence
                    .requirement
                    .calls
                    .contains(&CallRequirement::Native(Box::new(NativeWitness::new(
                        application.module(),
                        native.clone()
                    ))))
            );
            assert!(
                evidence
                    .requirement
                    .calls
                    .contains(&CallRequirement::Layout(native.signature.result.clone()))
            );
            let op = evidence
                .actual_instructions
                .iter()
                .find(|op| op.opcode == Opcode::RangeBound as u32)
                .unwrap();
            assert_eq!(
                op.operands[3..],
                [
                    CanonicalOperand::Application(native.instance.clone()),
                    CanonicalOperand::Declaration(native.binding.clone()),
                    CanonicalOperand::Type(native.signature.result.clone())
                ]
            );
        }
        kinds.sort_unstable();
        kinds.dedup();
        assert_eq!(kinds, RangeKind::ALL);
        let image = StagedProgram::link(product, &cancel).unwrap();
        let mut vm = Vm::dedicated(image.image.clone(), RuntimeLimits::default());
        assert!(matches!(
            vm.run(image.image.entry().unwrap(), &[], &cancel).unwrap(),
            Value::Scalar(1)
        ));
    }
}

#[test]
fn authored_narrow_range_step_traps_at_the_original_checked_add() {
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Release] {
        let product = compile(level, &cancel);
        let (add, add_id) = function(&product, "advance");
        let (_, range) = function(&product, "stepped_end");
        let add_pc = product
            .instructions(add)
            .unwrap()
            .iter()
            .find(|op| op.opcode == Opcode::NumericBinary)
            .unwrap()
            .start_pc;
        let image = StagedProgram::link(product, &cancel).unwrap();
        let range = image.function_ref(&range).unwrap();
        let add = image.function_ref(&add_id).unwrap();
        let mut vm = Vm::dedicated(image.image.clone(), RuntimeLimits::default());
        let args = |step| [Argument::Scalar(126), Argument::Scalar(step)];
        assert!(matches!(
            vm.run(range, &args(1), &cancel),
            Ok(Value::Scalar(1))
        ));
        let Err(error) = vm.run(range, &args(2), &cancel) else {
            panic!("range end must not wrap from 127 to -128");
        };
        assert!(matches!(error.fault, Fault::Overflow));
        let location = error.location.unwrap();
        assert_eq!(location.body, image.image.body_index(add).unwrap());
        assert_eq!(location.pc, add_pc);
        let span = location.source.unwrap().span;
        assert_eq!(
            &SOURCE[span.start as usize..span.end as usize],
            "end + step"
        );
    }
}

#[test]
fn range_verifier_rejects_wrong_shape_width_authority_and_layout() {
    let cancel = CancellationToken::default();
    let program = compile(OptLevel::None, &cancel);
    let (make, _) = function(&program, "signed_range");
    let constructor = *program
        .instructions(make)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::MakeRange)
        .unwrap();
    let Operands::MakeRange {
        dst,
        start,
        end,
        kind,
    } = constructor.operands
    else {
        unreachable!()
    };
    for (operands, reason) in [
        (
            Operands::MakeRange {
                dst,
                start,
                end,
                kind: RangeKind::Inclusive,
            },
            "range constructor kind",
        ),
        // The second scalar parameter is i16; the real end is the checked i8 conversion.
        (
            Operands::MakeRange {
                dst,
                start,
                end: Some(1),
                kind,
            },
            "local operand exact type",
        ),
    ] {
        rejects(&program, make, constructor, operands, reason, &cancel);
    }

    let (body, site) = range_bound_sites(&program).next().unwrap();
    let Operands::RangeBound {
        dst,
        range,
        upper,
        import,
        layout,
    } = site.operands
    else {
        unreachable!()
    };
    let other_layout = range_bound_sites(&program)
        .find_map(|(other, op)| {
            let Operands::RangeBound {
                layout: other_layout,
                ..
            } = op.operands
            else {
                unreachable!()
            };
            (other_layout != layout
                && program.function(other).unwrap().identity.module()
                    == program.function(body).unwrap().identity.module())
            .then_some(other_layout)
        })
        .unwrap();
    for (operands, reason) in [
        (
            Operands::RangeBound {
                dst,
                range,
                upper,
                import: u16::MAX.into(),
                layout,
            },
            "RangeBound native import",
        ),
        (
            Operands::RangeBound {
                dst,
                range,
                upper,
                import,
                layout: other_layout,
            },
            "exact RangeBound result layout",
        ),
    ] {
        rejects(&program, body, site, operands, reason, &cancel);
    }
    let mut foreign = program.program().clone();
    let native = program.native_import(body, import).unwrap();
    foreign.modules[foreign.root.index()]
        .native_imports
        .push(native.clone());
    assert_eq!(
        VerifiedCompactProgram::new(foreign, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("reserved Foundation import ownership")
    );

    let mut reordered = program.program().clone();
    // Keep every copy consistent so shared-layout agreement cannot mask the
    // separate comparison with Core's authored variant order.
    let bound = bound_declaration();
    for layout in reordered
        .modules
        .iter_mut()
        .flat_map(|module| &mut module.enumerations)
    {
        if layout.declaration == bound {
            layout.variants.swap(0, 1);
        }
    }
    assert!(matches!(
        VerifiedCompactProgram::new(reordered, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("enum layout ABI" | "foreign layout ABI")
    ));

    let mut edited = program.program().clone();
    let evidence = edited
        .update_evidence
        .bodies
        .iter_mut()
        .find(|r| r.requirement.origin == edited.functions[body.index()].identity)
        .unwrap();
    evidence
        .requirement
        .calls
        .retain(|call| !matches!(call, CallRequirement::Layout(_)));
    assert_eq!(
        VerifiedCompactProgram::new(edited, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact update evidence")
    );
}

fn rejects(
    program: &VerifiedCompactProgram,
    body: FunctionRef,
    op: DecodedInstruction,
    operands: Operands,
    reason: &'static str,
    cancel: &CancellationToken,
) {
    let mut edited: CompactProgram = program.program().clone();
    let words = encode(op.opcode, operands).unwrap();
    edited.functions[body.index()].words[op.start_pc..op.next_pc].copy_from_slice(words.as_words());
    assert_eq!(
        VerifiedCompactProgram::new(edited, cancel).unwrap_err(),
        VerifyError::InvalidProduct(reason)
    );
}
