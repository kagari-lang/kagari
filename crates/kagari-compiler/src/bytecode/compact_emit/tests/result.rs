use super::source::{function_index, mir, mir_with_level, replace};
use crate::{
    bytecode::compact_emit::emit_with_level,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions,
        program::lower_program_with_demands,
    },
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_bytecode::{
    program::{CompactProgram, Origin, SlotBank},
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{AggregateMember, DecodedInstruction, Opcode, Operands, ResultSlot},
};
use kagari_core_source::include_foundation;
use kagari_exec::{ids::FunctionRef, updates::CallRequirement};
use kagari_mir::{
    instruction::{Instruction, Terminator},
    passes::OptLevel,
    program::{VerifiedMirProgram, updates, verify_program},
};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{
    language::binding::{control_flow_declaration, option, result, result_declaration},
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::{slice, sync::Arc};

const RESULT: &str = include_str!("../../../../tests/fixtures/compact-result.kgr");

#[test]
fn impossible_and_empty_entries_start_at_their_real_terminators() {
    let source = include_str!("../../../../tests/fixtures/compact-entry.kgr");
    let cancel = CancellationToken::default();
    let mut input = mir(source).into_unverified();
    let empty = input
        .modules
        .iter_mut()
        .flat_map(|module| &mut module.functions)
        .find(|function| function.name == "empty")
        .unwrap();
    // Source lowering can materialize Unit; exercise a genuinely empty MIR block.
    let [block] = empty.blocks.as_mut_slice() else {
        panic!("empty function must have one block");
    };
    block.instructions.clear();
    block.instruction_spans.clear();
    block.instruction_scopes.clear();
    block.terminator = Some(Terminator::Return(None));
    empty.temps.clear();
    empty.semantic.registers.clear();
    input.update_evidence =
        updates::refresh(&input.modules, &input.update_evidence, &cancel).unwrap();
    let mir = verify_program(input, &cancel).unwrap();
    for level in [OptLevel::None, OptLevel::Release] {
        let program = emit_with_level(&mir, level, &cancel).unwrap();
        let id = function_id(&program, "impossible");
        let body = &program.functions[id.index()];
        let i32_ty = Ty::builtin(BuiltinType::I32);
        assert_eq!(
            body.signature.params,
            [
                Ty::builtin(BuiltinType::Never),
                i32_ty.clone(),
                Ty::array(Box::new(i32_ty))
            ]
        );
        assert_eq!(body.param_counts(), (1, 1));
        assert_eq!((body.refs.len(), body.scalars.len()), (1, 1));
        if level == OptLevel::Release {
            assert!(body.debug.locals.is_empty());
        } else {
            assert_eq!(body.debug.locals.len(), 2);
            for (name, bank) in [("other", SlotBank::Scalar), ("items", SlotBank::Ref)] {
                let watch = body
                    .debug
                    .locals
                    .iter()
                    .find(|local| local.name == name)
                    .unwrap();
                assert_eq!((watch.bank, watch.slot, watch.pcs.clone()), (bank, 0, 0..1));
            }
        }
        let verified = VerifiedCompactProgram::new(program, &cancel).unwrap();
        let project = function_id(verified.program(), "project");
        let code = verified.instructions(project).unwrap();
        let call = instruction(code, Opcode::CallDirect);
        let trap = instruction(code, Opcode::Trap);
        assert_eq!(call.next_pc, trap.start_pc);
        let origin = verified
            .function(project)
            .unwrap()
            .debug
            .origins
            .iter()
            .find(|origin| origin.pc as usize == trap.start_pc)
            .unwrap();
        let Origin::Source { span, .. } = &origin.origin else {
            panic!("projection must retain its source origin");
        };
        assert_eq!(
            &source[span.start as usize..span.end as usize],
            "observe(value, divisor).item"
        );
        let empty = function_id(verified.program(), "empty");
        for (id, opcode) in [(id, Opcode::Trap), (empty, Opcode::ReturnUnit)] {
            let body = verified.function(id).unwrap();
            let [instruction] = verified.instructions(id).unwrap() else {
                panic!("entry must contain only its real terminator");
            };
            assert_eq!(instruction.opcode, opcode);
            assert_eq!((instruction.start_pc, instruction.next_pc), (0, 1));
            let [origin] = body.debug.origins.as_slice() else {
                panic!("terminator must own the entry origin");
            };
            assert_eq!(origin.pc, 0);
            assert!(matches!(origin.origin, Origin::Source { .. }));
        }
        let body = verified.function(empty).unwrap();
        let value = body.debug.locals.iter().find(|local| local.name == "value");
        assert_eq!(
            value.map(|local| local.pcs.clone()),
            (level != OptLevel::Release).then_some(0..1)
        );
    }
}

#[test]
fn diverging_calls_preserve_slot_reuse_and_fusion_even_after_pruning() {
    let source = include_str!("../../../../tests/fixtures/compact-never.kgr");
    let cancel = CancellationToken::default();
    let admit = |input: &VerifiedMirProgram, level| {
        let product = emit_with_level(input, level, &cancel).unwrap();
        VerifiedCompactProgram::new(product, &cancel).unwrap()
    };
    let input = mir_with_level(source, OptLevel::None);
    let fresh = admit(&input, OptLevel::None);
    let reused = admit(&input, OptLevel::Debug);
    let optimized = admit(&mir(source), OptLevel::Release);
    for (name, survives) in [("cold", true), ("short_circuit", false)] {
        let id = function_id(fresh.program(), name);
        let code = fresh.instructions(id).unwrap();
        let call = instruction(code, Opcode::CallDirect);
        assert!(matches!(
            call.operands,
            Operands::CallDirect {
                result: ResultSlot::Unit,
                ..
            }
        ));
        assert!(
            code.iter()
                .any(|op| op.start_pc == call.next_pc && op.opcode == Opcode::Trap)
        );
        assert!(
            reused.function(id).unwrap().scalars.len() < fresh.function(id).unwrap().scalars.len()
        );

        let id = function_id(optimized.program(), name);
        let code = optimized.instructions(id).unwrap();
        assert_eq!(
            code.iter().any(|op| op.opcode == Opcode::CallDirect),
            survives
        );
        assert!(matches!(
            instruction(code, Opcode::RemI32Imm).operands,
            Operands::AluImm { imm: 97, .. }
        ));
    }
}

fn authored_mir(cancel: &CancellationToken) -> VerifiedMirProgram {
    let file = Arc::new(SourceFile::new("compact-result.kgr", RESULT));
    let root = file.id();
    let sources = include_foundation(SourceSnapshot::single_file(file), cancel).unwrap();
    // Compile the authored Result protocol with the imports of core::ops, including
    // core::option's Default dependency. Other providers require Native evidence.
    let modules = [
        "result", "convert", "ops", "cmp", "iter", "option", "default",
    ];
    let sources = sources
        .project_modules(
            |file| {
                let module = file.module_identity();
                let dependency = module.package().as_str() == "kagari-core"
                    && module
                        .segment(0)
                        .is_some_and(|name| modules.contains(&name));
                (file.id() == root || dependency).then(|| module.clone())
            },
            sources.packages().clone(),
            cancel,
        )
        .unwrap();
    let snapshot = SemanticDb::default().snapshot(sources, cancel).unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_exact_provider_evidence(&checked, [], cancel).unwrap();
    let mut options = MirLoweringOptions::default();
    options.optimization.level = OptLevel::None;
    lower_program_with_demands(&input, &options, None).unwrap()
}

#[test]
fn authored_result_protocol_roundtrips_compact() {
    let cancel = CancellationToken::default();
    let mir = authored_mir(&cancel);
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let residual = result(Ty::builtin(BuiltinType::Never), i32_ty.clone());
    let TyKind::Enum(residual_type) = residual.kind() else {
        panic!("expected Result residual");
    };
    let forward = mir
        .modules()
        .iter()
        .flat_map(|module| &module.functions)
        .find(|body| body.instance.declaration.name() == Some("from_residual"))
        .unwrap();
    assert_eq!(forward.semantic.params[&0], residual);
    // Result<!, i32> is inhabited. The Ok edge ends at its own trap before
    // projecting the impossible value, even without any optimization.
    let ok = forward
        .blocks
        .iter()
        .find_map(|block| {
            let Instruction::TestEnumVariant {
                dst,
                enumeration,
                variant: 0,
                ..
            } = block.instructions.last()?
            else {
                return None;
            };
            let Terminator::Branch {
                cond, then_block, ..
            } = block.terminator.as_ref()?
            else {
                return None;
            };
            (cond == dst && enumeration == residual_type)
                .then(|| &forward.blocks[then_block.index()])
        })
        .expect("Ok branch of the concrete residual");
    assert!(ok.instructions.is_empty());
    assert!(matches!(ok.terminator, Some(Terminator::Unreachable)));
    assert!(
        forward
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .any(|op| {
                matches!(
                    op,
                    Instruction::ReadEnumPayload { dst, enumeration, variant: 1, index: 0, .. }
                        if enumeration == residual_type
                            && forward.semantic.registers[&dst.temp.index()] == i32_ty
                )
            })
    );
    let regular = result(i32_ty.clone(), i32_ty.clone());
    for level in [OptLevel::None, OptLevel::Release] {
        let emitted = emit_with_level(&mir, level, &cancel).unwrap();
        let bytes = wire::encode(&emitted, &cancel).unwrap();
        let verified =
            VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
        let program = verified.program();
        check_identical_carriers(&verified);
        check_rebuilt_carriers(&verified);

        let protocol = function_id(program, "protocol");
        let calls = direct_calls(verified.instructions(protocol).unwrap());
        let [origin, branch, from_residual] = calls[..] else {
            panic!("expected origin, branch, and residual calls")
        };
        assert_eq!(origin, function_id(program, "origin"));
        for (body_id, name, arity, input, constructed) in [
            (branch, "branch", 2, &regular, &residual),
            (from_residual, "from_residual", 3, &residual, &regular),
        ] {
            let body = verified.function(body_id).unwrap();
            assert_eq!(body.signature.params, slice::from_ref(input));
            let application = &body.identity;
            assert_eq!(
                application.declaration.module(),
                result_declaration().module()
            );
            assert_eq!(application.declaration.kind(), Some(DefinitionKind::Method));
            assert_eq!(application.declaration.name(), Some(name));
            assert_eq!(application.arguments, vec![i32_ty.clone(); arity]);
            assert!(
                program
                    .update_evidence
                    .targets
                    .iter()
                    .any(|target| target.function == body_id && &target.application == application)
            );
            let evidence = program
                .update_evidence
                .bodies
                .iter()
                .find(|record| &record.requirement.origin == application)
                .unwrap();
            assert!(
                evidence
                    .requirement
                    .calls
                    .contains(&CallRequirement::Layout(constructed.clone()))
            );
        }

        let flow = &verified.function(branch).unwrap().signature.result;
        let TyKind::Enum(nominal) = flow.kind() else {
            panic!("expected ControlFlow return type");
        };
        assert_eq!(nominal.declaration, control_flow_declaration());
        assert_eq!(nominal.arguments, [residual.clone(), i32_ty.clone()]);
        let scalar = slice::from_ref(&i32_ty);
        construction(&verified, origin, &regular, 1, scalar);
        let err = construction(&verified, branch, &residual, 1, scalar);
        let brk = construction(&verified, branch, flow, 0, slice::from_ref(&residual));
        assert!(err.start_pc < brk.start_pc);
        let forwarded = construction(&verified, from_residual, &regular, 1, scalar);

        let body = verified.function(from_residual).unwrap();
        assert_eq!(body.signature.result, regular);
        assert!(
            !body
                .refs
                .iter()
                .chain(&body.scalars)
                .any(|slot| slot.semantic_type().is_never())
        );
        let code = verified.instructions(from_residual).unwrap();
        assert!(
            instruction(code, Opcode::TestEnumVariant).start_pc
                < instruction(code, Opcode::Trap).start_pc
        );
        let read = instruction(code, Opcode::GetEnumPayloadScalar);
        let Operands::AggregateRead {
            dst,
            receiver,
            member:
                AggregateMember::Payload {
                    variant: 1,
                    field: 0,
                },
            ..
        } = read.operands
        else {
            panic!("expected Err payload of the residual");
        };
        assert_eq!(body.refs[receiver as usize].semantic_type(), &residual);
        assert_eq!(body.scalars[dst as usize].semantic_type(), &i32_ty);
        assert!(read.start_pc < forwarded.start_pc);
        if level == OptLevel::None {
            reject_impossible_ok(program, branch, err, from_residual, read, &cancel);
        }
    }
}

fn direct_calls(code: &[DecodedInstruction]) -> Vec<FunctionRef> {
    code.iter()
        .filter_map(|op| match op.operands {
            Operands::CallDirect { target, .. } => Some(FunctionRef::new(target as usize)),
            _ => None,
        })
        .collect()
}

fn check_identical_carriers(verified: &VerifiedCompactProgram) {
    let program = verified.program();
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let origin = function_id(program, "origin");
    for (name, carrier, calls) in [
        (
            "propagate",
            result(i32_ty.clone(), i32_ty.clone()),
            slice::from_ref(&origin),
        ),
        ("propagate_option", option(i32_ty.clone()), &[][..]),
    ] {
        let id = function_id(program, name);
        let body = verified.function(id).unwrap();
        let code = verified.instructions(id).unwrap();
        assert_eq!(direct_calls(code), calls, "{name}");
        let test = instruction(code, Opcode::TestEnumVariant);
        let Operands::AggregateRead {
            receiver,
            member: AggregateMember::Variant(0),
            ..
        } = test.operands
        else {
            panic!("expected a direct Ok/Some test in {name}");
        };
        assert_eq!(body.refs[receiver as usize].semantic_type(), &carrier);
        let mut reads = code.iter().filter(|op| {
            matches!(
                op.opcode,
                Opcode::GetEnumPayloadScalar | Opcode::GetEnumPayloadRef
            )
        });
        let read = reads.next().unwrap();
        assert!(test.start_pc < read.start_pc);
        assert!(matches!(read.operands, Operands::AggregateRead {
            receiver: source,
            member: AggregateMember::Payload { variant: 0, field: 0 },
            ..
        } if source == receiver));
        assert!(reads.next().is_none(), "{name} must not project a failure");

        // Only the authored Ok/Some allocates. The other return uses the tested carrier.
        let success = construction(verified, id, &carrier, 0, slice::from_ref(&i32_ty));
        let Operands::Construct { dst, .. } = success.operands else {
            unreachable!()
        };
        assert_eq!(
            code.iter()
                .filter(|op| op.opcode == Opcode::MakeEnum)
                .count(),
            1
        );
        let mut returns = code.iter().filter_map(|op| match (op.opcode, op.operands) {
            (Opcode::ReturnRef, Operands::A { a }) => Some(a),
            _ => None,
        });
        // Release can reuse the receiver slot for the success result.
        let first = returns.next().unwrap();
        let second = returns.next().unwrap();
        assert!(
            [[receiver, dst], [dst, receiver]].contains(&[first, second]),
            "{name}"
        );
        assert!(returns.next().is_none());
    }
}

fn check_rebuilt_carriers(verified: &VerifiedCompactProgram) {
    let program = verified.program();
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let bool_ty = Ty::builtin(BuiltinType::Bool);
    for (name, target, payload) in [
        (
            "change_success",
            result(bool_ty.clone(), i32_ty.clone()),
            slice::from_ref(&i32_ty),
        ),
        ("change_option", option(bool_ty), &[][..]),
    ] {
        let id = function_id(program, name);
        assert!(
            direct_calls(verified.instructions(id).unwrap()).is_empty(),
            "{name}"
        );
        construction(verified, id, &target, 1, payload);
    }

    let id = function_id(program, "convert_error");
    let code = verified.instructions(id).unwrap();
    let calls = direct_calls(code);
    let [from] = calls[..] else {
        panic!("expected only the selected From<Cause> conversion");
    };
    let conversion = verified.function(from).unwrap();
    let caller = verified.function(id).unwrap();
    let method = &conversion.identity.declaration;
    assert_eq!(method.module(), caller.identity.declaration.module());
    assert_eq!(method.kind(), Some(DefinitionKind::Method));
    assert_eq!(method.name(), Some("from"));
    assert_eq!(conversion.signature.result, i32_ty);
    let [cause] = conversion.signature.params.as_slice() else {
        panic!("expected a single conversion input");
    };
    assert!(matches!(cause.kind(), TyKind::Struct(ty) if ty.declaration.name() == Some("Cause")));
    assert_eq!(
        caller.signature.params,
        [result(i32_ty.clone(), cause.clone())]
    );
    let read = instruction(code, Opcode::GetEnumPayloadRef);
    assert!(matches!(
        read.operands,
        Operands::AggregateRead {
            member: AggregateMember::Payload {
                variant: 1,
                field: 0
            },
            ..
        }
    ));
    let call = instruction(code, Opcode::CallDirect);
    let target = result(i32_ty.clone(), i32_ty.clone());
    let err = construction(verified, id, &target, 1, slice::from_ref(&i32_ty));
    assert!(read.start_pc < call.start_pc && call.start_pc < err.start_pc);
}

fn construction<'a>(
    verified: &'a VerifiedCompactProgram,
    id: FunctionRef,
    ty: &Ty,
    variant: u32,
    payload: &[Ty],
) -> &'a DecodedInstruction {
    let TyKind::Enum(nominal) = ty.kind() else {
        panic!("expected enum type");
    };
    let body = verified.function(id).unwrap();
    for op in verified.instructions(id).unwrap() {
        let Operands::Construct {
            layout,
            dst,
            variant: Some(index),
            ..
        } = op.operands
        else {
            continue;
        };
        if index != variant || body.refs[dst as usize].semantic_type() != ty {
            continue;
        }
        assert_eq!(op.opcode, Opcode::MakeEnum);
        let layout = verified.enum_layout(id, layout).unwrap();
        assert_eq!(layout.declaration, nominal.declaration);
        assert_eq!(layout.arguments, nominal.arguments);
        assert_eq!(layout.variants[index as usize].payload, payload);
        return op;
    }
    panic!("missing variant {variant} of {ty:?}");
}

fn reject_impossible_ok(
    program: &CompactProgram,
    branch: FunctionRef,
    err: &DecodedInstruction,
    forward: FunctionRef,
    read: &DecodedInstruction,
    cancel: &CancellationToken,
) {
    // Keep the real carrier, layout and slots. Only Ok's payload is uninhabited.
    for (id, op, reason) in [
        (branch, err, "uninhabited outgoing window input"),
        (
            forward,
            read,
            "aggregate read result bank or uninhabited type",
        ),
    ] {
        let mut invalid = program.clone();
        let mut operands = op.operands;
        match &mut operands {
            Operands::Construct {
                variant: Some(variant),
                ..
            }
            | Operands::AggregateRead {
                member: AggregateMember::Payload { variant, .. },
                ..
            } => *variant = 0,
            _ => unreachable!(),
        }
        replace(&mut invalid.functions[id.index()], op, operands);
        assert_eq!(
            VerifiedCompactProgram::new(invalid, cancel).unwrap_err(),
            VerifyError::InvalidProduct(reason)
        );
    }
}

fn function_id(program: &CompactProgram, name: &str) -> FunctionRef {
    FunctionRef::new(function_index(&program.functions, name))
}

fn instruction(code: &[DecodedInstruction], opcode: Opcode) -> &DecodedInstruction {
    code.iter().find(|op| op.opcode == opcode).unwrap()
}
