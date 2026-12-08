use crate::bytecode::compact_emit::assembly::Assembly;
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_bytecode::compact::{
    program::Origin,
    word::{Opcode, Operands, decode_at},
};

mod arrays;
mod async_resume;
mod branches;
mod closures;
mod field_writes;
mod host;
mod interfaces;
mod interpolation;
mod result;
mod statics;
mod tail;

mod source {
    use crate::{
        bytecode::compact_emit::{
            EmitError, FunctionError, emit, emit_with_level,
            fusion::{Fusions, Selected},
            liveness::intervals,
            slots::Slots,
        },
        source::{
            admission::CheckedCompilation, lower::instances::MirLoweringOptions,
            program::lower_program_with_demands,
        },
    };
    use kagari_base::cancellation::CancellationToken;
    use kagari_bytecode::{
        compact::{
            program::{CompactFunction, Origin, SlotType},
            verify::{VerifiedCompactProgram, VerifyError},
            wire,
            word::{AggregateMember, DecodedInstruction, Opcode, Operands, ResultSlot, encode},
        },
        instruction::ConstantOperand,
    };
    use kagari_exec::{
        abi::representation::builtin_representation, ids::FunctionRef, operations::BinaryOp,
        updates::CallRequirement,
    };
    use kagari_mir::{
        function::{BasicBlock, MirTemp, MirTy},
        ids::{BlockId, TempId},
        instruction::{Constant, Instruction, MirValue, Terminator},
        passes::OptLevel,
        program::VerifiedMirProgram,
        verify::verify_mir,
    };
    use kagari_sema::db::SemanticDb;
    use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
    use kagari_types::{
        scalar::BuiltinType,
        ty::{Ty, TyKind},
    };
    use std::{collections::HashMap, sync::Arc};

    const SCALARS: &str = include_str!("../../../tests/fixtures/compact-scalar.kgr");
    const SLICE_2: &str = include_str!("../../../tests/fixtures/compact-slice2.kgr");
    const AGGREGATES: &str = include_str!("../../../tests/fixtures/compact-aggregates.kgr");

    pub(super) fn mir(source: &str) -> VerifiedMirProgram {
        mir_with_level(source, OptLevel::Release)
    }

    pub(super) fn mir_with_level(source: &str, level: OptLevel) -> VerifiedMirProgram {
        let cancel = CancellationToken::default();
        let file = Arc::new(SourceFile::new("compact.kgr", source));
        let root = file.id();
        let snapshot = SemanticDb::default()
            .snapshot(SourceSnapshot::single_file(file), &cancel)
            .unwrap();
        let checked = snapshot.check_program(root, &cancel).unwrap();
        let input = CheckedCompilation::from_program(&checked, &cancel).unwrap();
        let mut options = MirLoweringOptions::default();
        options.optimization.level = level;
        lower_program_with_demands(&input, &options, None).unwrap()
    }

    #[test]
    fn source_free_aggregates_have_exact_local_layouts_and_ordered_windows() {
        let cancel = CancellationToken::default();
        let mir = mir_with_level(AGGREGATES, OptLevel::None);
        for level in [OptLevel::None, OptLevel::Release] {
            let program = emit_with_level(&mir, level, &cancel).unwrap();
            let bytes = wire::encode(&program, &cancel).unwrap();
            let verified =
                VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel)
                    .unwrap();
            let bodies = &verified.program().functions;
            let main = FunctionRef::new(function_index(bodies, "main"));
            let read = FunctionRef::new(function_index(bodies, "read"));
            let code = verified.instructions(main).unwrap();
            let (pair_site, ref_base, scalar_base) = code
                .iter()
                .enumerate()
                .find_map(|(i, instruction)| match instruction.operands {
                    Operands::Construct {
                        ref_base,
                        scalar_base,
                        layout,
                        variant: None,
                        ..
                    } if verified.struct_layout(main, layout).unwrap().name() == Some("Pair") => {
                        Some((i, ref_base, scalar_base))
                    }
                    _ => None,
                })
                .unwrap();
            let stages = &code[pair_site - 3..pair_site];
            assert_eq!(
                stages.iter().map(|op| op.opcode).collect::<Vec<_>>(),
                [
                    Opcode::MoveToOutScalar,
                    Opcode::MoveToOutRef,
                    Opcode::MoveToOutScalar
                ]
            );
            let scalar_sources = [0, 2].map(|i| {
                let Operands::Ab { a, b } = stages[i].operands else {
                    panic!("scalar staging move")
                };
                assert_eq!(a, scalar_base + i as u32 / 2);
                b
            });
            let program = verified.program();
            let constants = &program.modules[program.root.index()].constants;
            for (src, expected) in scalar_sources.into_iter().zip([4, 2]) {
                let value =
                    code[..pair_site]
                        .iter()
                        .rev()
                        .find_map(|op| match (op.opcode, op.operands) {
                            (
                                Opcode::LoadConst | Opcode::LoadConstWide,
                                Operands::Index { reg, index },
                            ) if reg == src => match constants[index as usize].value {
                                ConstantOperand::I32(value) => Some(value),
                                _ => None,
                            },
                            _ => None,
                        });
                assert_eq!(value, Some(expected), "stage fields in declaration order");
            }
            assert!(matches!(stages[1].operands, Operands::Ab { a, .. } if a == ref_base));

            let mut constructions = code
                .iter()
                .filter_map(|instruction| match instruction.operands {
                    Operands::Construct {
                        layout,
                        variant: Some(variant),
                        ..
                    } => {
                        let enumeration = verified.enum_layout(main, layout).unwrap();
                        assert_eq!(enumeration.declaration.name(), Some("Packet"));
                        enumeration.variants[variant as usize].declaration.name()
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            constructions.sort_unstable();
            assert_eq!(constructions, ["Data", "Empty"]);
            let code = verified.instructions(read).unwrap();
            for opcode in [
                Opcode::TestEnumVariant,
                Opcode::GetEnumPayloadRef,
                Opcode::GetEnumPayloadScalar,
                Opcode::GetStructFieldRef,
                Opcode::GetStructFieldScalar,
            ] {
                assert!(
                    code.iter().any(|op| op.opcode == opcode),
                    "missing {opcode}"
                );
            }
        }
    }

    #[test]
    fn aggregate_admission_proves_types_and_uses_member_identity_not_wire_indices() {
        let cancel = CancellationToken::default();
        let mir = mir_with_level(AGGREGATES, OptLevel::None);
        let program = emit(&mir, &cancel).unwrap();
        let verified = VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
        let root = program.root.index();
        let mut relocated = program.clone();
        assert_eq!(relocated.modules[root].structures.len(), 2);
        relocated.modules[root].structures.swap(0, 1);
        for (i, body) in relocated.functions.iter_mut().enumerate() {
            for op in verified.instructions(FunctionRef::new(i)).unwrap() {
                let operands = match op.operands {
                    Operands::Construct {
                        ref_base,
                        scalar_base,
                        dst,
                        layout,
                        variant: None,
                    } => Operands::Construct {
                        ref_base,
                        scalar_base,
                        dst,
                        layout: 1 - layout,
                        variant: None,
                    },
                    Operands::AggregateRead {
                        receiver,
                        dst,
                        layout,
                        member: AggregateMember::Field(field),
                    } => Operands::AggregateRead {
                        receiver,
                        dst,
                        layout: 1 - layout,
                        member: AggregateMember::Field(field),
                    },
                    _ => continue,
                };
                replace(body, op, operands);
            }
        }
        VerifiedCompactProgram::new(relocated, &cancel)
            .expect("layout relocation leaves canonical evidence intact");

        let pair = program.modules[root]
            .structures
            .iter()
            .position(|layout| layout.name() == Some("Pair"))
            .unwrap() as u32;
        let read = function_index(&program.functions, "read");
        let access = verified.instructions(FunctionRef::new(read)).unwrap().iter().find(|op| matches!(op.operands, Operands::AggregateRead { layout, member: AggregateMember::Field(0), .. } if layout == pair)).unwrap();
        let Operands::AggregateRead { receiver, dst, .. } = access.operands else {
            unreachable!()
        };
        let mut wrong_owner = program.clone();
        replace(
            &mut wrong_owner.functions[read],
            access,
            Operands::AggregateRead {
                receiver,
                dst,
                layout: 1 - pair,
                member: AggregateMember::Field(0),
            },
        );
        assert_eq!(
            VerifiedCompactProgram::new(wrong_owner, &cancel).unwrap_err(),
            VerifyError::InvalidProduct("aggregate operand exact layout type")
        );

        let mut other_field = program.clone();
        replace(
            &mut other_field.functions[read],
            access,
            Operands::AggregateRead {
                receiver,
                dst,
                layout: pair,
                member: AggregateMember::Field(2),
            },
        );
        assert_eq!(
            VerifiedCompactProgram::new(other_field, &cancel).unwrap_err(),
            VerifyError::InvalidProduct("compact update evidence")
        );

        let mut missing_demand = program.clone();
        let read_identity = &program.functions[read].identity;
        let calls = &mut missing_demand
            .update_evidence
            .bodies
            .iter_mut()
            .find(|record| &record.requirement.origin == read_identity)
            .unwrap()
            .requirement
            .calls;
        let len = calls.len();
        calls.retain(|edge| {
            !matches!(edge, CallRequirement::Layout(ty)
            if matches!(ty.kind(), TyKind::Struct(ty) if ty.declaration.name() == Some("Pair")))
        });
        assert_eq!(calls.len(), len - 1);
        assert_eq!(
            VerifiedCompactProgram::new(missing_demand, &cancel).unwrap_err(),
            VerifyError::InvalidProduct("compact update evidence")
        );

        let main = function_index(&program.functions, "main");
        let code = verified.instructions(FunctionRef::new(main)).unwrap();
        let construct = code
            .iter()
            .find(|op| {
                matches!(
                    op.operands,
                    Operands::Construct {
                        variant: Some(0),
                        ..
                    }
                )
            })
            .unwrap();
        let Operands::Construct {
            ref_base,
            scalar_base,
            dst,
            layout,
            ..
        } = construct.operands
        else {
            unreachable!()
        };
        let mut other_variant = program.clone();
        replace(
            &mut other_variant.functions[main],
            construct,
            Operands::Construct {
                ref_base,
                scalar_base,
                dst,
                layout,
                variant: Some(1),
            },
        );
        assert_eq!(
            VerifiedCompactProgram::new(other_variant, &cancel).unwrap_err(),
            VerifyError::InvalidProduct("compact update evidence")
        );

        let op = code
            .iter()
            .find(|op| op.opcode == Opcode::MoveToOutScalar)
            .unwrap();
        let Operands::Ab { a, .. } = op.operands else {
            unreachable!()
        };
        let mut wrong_input = program;
        // `main`'s first scalar slot is its initialized bool parameter, not i32.
        replace(
            &mut wrong_input.functions[main],
            op,
            Operands::Ab { a, b: 0 },
        );
        assert_eq!(
            VerifiedCompactProgram::new(wrong_input, &cancel).unwrap_err(),
            VerifyError::InvalidProduct("uninitialized or mistyped aggregate input")
        );
    }

    pub(super) fn function_index(bodies: &[CompactFunction], name: &str) -> usize {
        bodies
            .iter()
            .position(|body| body.identity.declaration.name() == Some(name))
            .unwrap()
    }

    pub(super) fn replace(body: &mut CompactFunction, op: &DecodedInstruction, operands: Operands) {
        let encoded = encode(op.opcode, operands).unwrap();
        body.words[op.start_pc..op.next_pc].copy_from_slice(encoded.as_words());
    }

    #[test]
    fn source_free_product_preserves_global_targets_exact_windows_and_origins() {
        let cancel = CancellationToken::default();
        let mir = mir(SCALARS);
        let emitted = emit(&mir, &cancel).unwrap();
        let bytes = wire::encode(&emitted, &cancel).unwrap();
        let verified = VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel)
            .expect("decoded compact code must pass independent admission");
        let program = verified.program();
        assert_eq!(program.exports, *mir.exports());
        assert_eq!(program.modules[program.root.index()].identity, *mir.root());
        assert_eq!(program.modules.len(), mir.modules().len());
        for (out, input) in program.modules.iter().zip(mir.modules()) {
            assert_eq!(out.identity, input.identity);
            assert_eq!(
                out.dependencies
                    .iter()
                    .map(|id| &program.modules[id.index()].identity)
                    .collect::<Vec<_>>(),
                input.dependencies.iter().collect::<Vec<_>>()
            );
        }
        let before = mir.update_evidence();
        let after = &program.update_evidence;
        assert_eq!(after.source_manifest, before.source_manifest);
        assert_eq!(after.sources, before.sources);
        assert_eq!(after.initializers, before.initializers);
        assert_eq!(after.selections, before.selections);
        for body in &before.bodies {
            let projected = after
                .bodies
                .iter()
                .find(|candidate| candidate.requirement.origin == body.requirement.origin)
                .unwrap();
            assert_eq!(projected.classification, body.classification);
            assert_eq!(projected.signature, body.signature);
            assert_eq!(projected.captures, body.captures);
            assert_eq!(projected.format, body.format);
            assert_eq!(projected.instructions, body.instructions);
            assert_ne!(projected.actual_format, body.actual_format);
        }
        for target in &after.targets {
            assert_eq!(
                program.functions[target.function.index()].identity,
                target.body
            );
            assert_eq!(
                &program.modules[target.module as usize].identity,
                target.body.module()
            );
        }

        let id = |name| {
            FunctionRef::new(
                program
                    .functions
                    .iter()
                    .position(|function| function.identity.declaration.name() == Some(name))
                    .unwrap(),
            )
        };
        let main = verified.function(id("main")).unwrap();
        let instructions = verified.instructions(id("main")).unwrap();
        let calls: Vec<_> = instructions
            .iter()
            .enumerate()
            .filter_map(|(i, instruction)| match instruction.operands {
                Operands::CallDirect {
                    target,
                    ref_base,
                    scalar_base,
                    ..
                } => Some((i, target, ref_base, scalar_base)),
                _ => None,
            })
            .collect();
        assert_eq!(calls.len(), 2);
        let (inner, target, ref_base, scalar_base) = calls[0];
        assert_eq!(target as usize, id("one").index());
        assert_eq!((ref_base, scalar_base), (0, 0));
        let (outer, target, ref_base, scalar_base) = calls[1];
        assert_eq!(target as usize, id("select").index());
        assert_eq!((ref_base, scalar_base), (0, main.scalars.len() as u32));
        assert_eq!(main.max_out_scalars, 3);
        assert!(inner < outer - 3);
        for (i, ty) in [BuiltinType::I32, BuiltinType::Bool, BuiltinType::I32]
            .into_iter()
            .enumerate()
        {
            let move_to_out = instructions[outer - 3 + i];
            assert_eq!(move_to_out.opcode, Opcode::MoveToOutScalar);
            let Operands::Ab { a, b } = move_to_out.operands else {
                panic!("outgoing write")
            };
            assert_eq!(a, scalar_base + i as u32);
            assert_eq!(main.scalars[b as usize], SlotType::Value(Ty::builtin(ty)));
        }
        let after_call = instructions[outer + 1..]
            .iter()
            .find(|instruction| instruction.opcode == Opcode::AddI32)
            .unwrap();
        for (pc, text) in [
            (
                instructions[outer].start_pc,
                "helpers::select(9, true, helpers::one())",
            ),
            (after_call.start_pc, "subtotal + 3"),
        ] {
            let entry = main
                .debug
                .origins
                .iter()
                .find(|entry| entry.pc as usize == pc)
                .unwrap();
            let Origin::Source { file, span } = &entry.origin else {
                panic!("authored instruction origin")
            };
            let manifest = after.source_manifest.as_ref().unwrap();
            assert!(
                manifest.documents[*file as usize]
                    .modules
                    .contains(mir.root())
            );
            assert_eq!(&SCALARS[span.start as usize..span.end as usize], text);
        }
        assert_eq!(instructions[0].opcode, Opcode::Poll);
        assert!(
            matches!(main.debug.origins.first(), Some(entry) if entry.pc == 0 && matches!(entry.origin, Origin::Source { .. }))
        );
        assert!(
            verified
                .instructions(id("select"))
                .unwrap()
                .iter()
                .any(|instruction| instruction.opcode == Opcode::JumpIfFalse)
        );

        let preserve = verified.function(id("preserve")).unwrap();
        let relay = verified.function(id("relay")).unwrap();
        let pair = SlotType::Value(Ty::tuple(vec![
            Ty::builtin(BuiltinType::I32),
            Ty::builtin(BuiltinType::Bool),
        ]));
        assert_eq!(relay.refs[0], pair);
        assert!(
            verified
                .instructions(id("relay"))
                .unwrap()
                .iter()
                .any(|instruction| instruction.opcode == Opcode::EqI32)
        );
        assert_eq!(
            relay.scalars[..2],
            [
                SlotType::Value(Ty::builtin(BuiltinType::I32)),
                SlotType::Value(Ty::builtin(BuiltinType::Bool))
            ]
        );
        assert_eq!((preserve.max_out_refs, preserve.max_out_scalars), (1, 2));
        let code = verified.instructions(id("preserve")).unwrap();
        let call = code
            .iter()
            .position(|instruction| instruction.opcode == Opcode::CallDirect)
            .unwrap();
        assert!(
            matches!(code[call].operands, Operands::CallDirect { ref_base, scalar_base, result: ResultSlot::Ref(_), target }
            if ref_base == preserve.refs.len() as u32 && scalar_base == preserve.scalars.len() as u32 && target as usize == id("relay").index())
        );
        assert_eq!(code[call - 2].opcode, Opcode::MoveToOutRef);
        assert_eq!(code.last().unwrap().opcode, Opcode::ReturnRef);
    }

    #[test]
    fn parallel_copy_cycles_use_distinct_scratch_for_exact_types_in_one_bank() {
        let mir = mir(SCALARS);
        let function = mir
            .modules()
            .iter()
            .flat_map(|module| &module.functions)
            .find(|function| function.name == "relay")
            .unwrap();
        let cancel = CancellationToken::default();
        let mut slots = Slots::new(function, None, &cancel).unwrap();
        let pair = |builtin| {
            let ty = Ty::builtin(builtin);
            let mut values = function
                .temps
                .iter()
                .enumerate()
                .filter_map(|(index, temp)| {
                    let id = TempId::new(index);
                    (function.temp_type(id) == Some(MirTy::Value(&ty))).then_some(MirValue {
                        temp: id,
                        ty: temp.ty,
                    })
                });
            [values.next().unwrap(), values.next().unwrap()]
        };
        let [a, b] = pair(BuiltinType::I32);
        let [p, q] = pair(BuiltinType::Bool);
        let first_scratch = slots.scalars.len();
        let copies = slots
            .edge(
                function,
                function.debug.source_span,
                &[a, b, p, q],
                &[b, a, q, p],
                &cancel,
            )
            .unwrap();
        assert_eq!(
            &slots.scalars[first_scratch..],
            &[
                SlotType::Value(Ty::builtin(BuiltinType::I32)),
                SlotType::Value(Ty::builtin(BuiltinType::Bool))
            ]
        );
        let keys = [a, b, p, q].map(|value| slots.value(value));
        let mut contents: HashMap<_, _> = keys.into_iter().zip([17, 29, 0, 1]).collect();
        for (dst, src) in copies {
            assert_eq!(slots.ty(dst), slots.ty(src));
            contents.insert(dst, contents[&src]);
        }
        assert_eq!(keys.map(|slot| contents[&slot]), [29, 17, 1, 0]);
    }

    #[test]
    fn emission_levels_only_fuse_adjacent_exact_i32_immediates_in_release() {
        let cancel = CancellationToken::default();
        let mir = mir_with_level(SLICE_2, OptLevel::None);
        let bytes =
            |level| wire::encode(&emit_with_level(&mir, level, &cancel).unwrap(), &cancel).unwrap();
        assert_eq!(
            bytes(OptLevel::None),
            wire::encode(&emit(&mir, &cancel).unwrap(), &cancel).unwrap()
        );
        let release = bytes(OptLevel::Release);
        assert_eq!(release, bytes(OptLevel::Release));
        let admit = |bytes| {
            VerifiedCompactProgram::new(wire::decode(bytes, &cancel).unwrap(), &cancel).unwrap()
        };
        let debug_bytes = bytes(OptLevel::Debug);
        let debug = admit(&debug_bytes);
        let release = admit(&release);
        for (program, is_release) in [(&debug, false), (&release, true)] {
            for (index, body) in program.program().functions.iter().enumerate() {
                let code = program.instructions(FunctionRef::new(index)).unwrap();
                let fused: Vec<_> = code
                    .iter()
                    .filter_map(|inst| {
                        let Operands::AluImm { imm, .. } = inst.operands else {
                            return None;
                        };
                        Some((inst.opcode, imm, inst.start_pc))
                    })
                    .collect();
                match body.identity.declaration.name() {
                    Some("checked") if is_release => {
                        assert_eq!(
                            fused
                                .iter()
                                .map(|&(op, imm, _)| (op, imm))
                                .collect::<Vec<_>>(),
                            [
                                (Opcode::AddI32Imm, 127),
                                (Opcode::SubI32Imm, -128),
                                (Opcode::MulI32Imm, -3),
                            ]
                        );
                        for ((_, _, pc), expected) in fused.into_iter().zip([
                            "value + 127",
                            "(value + 127) - -128",
                            "((value + 127) - -128) * -3",
                        ]) {
                            let origin = &body
                                .debug
                                .origins
                                .iter()
                                .find(|entry| entry.pc as usize == pc)
                                .unwrap()
                                .origin;
                            let Origin::Source { span, .. } = origin else {
                                panic!("arithmetic origin")
                            };
                            assert_eq!(&SLICE_2[span.start as usize..span.end as usize], expected);
                        }
                    }
                    Some("checked") => {
                        assert!(fused.is_empty());
                        for opcode in [Opcode::AddI32, Opcode::SubI32, Opcode::MulI32] {
                            assert!(code.iter().any(|inst| inst.opcode == opcode));
                        }
                    }
                    Some("not_immediate") => {
                        assert!(fused.is_empty());
                        assert!(code.iter().any(|inst| inst.opcode == Opcode::SubI32));
                    }
                    Some("wide") => {
                        assert!(fused.is_empty());
                        assert!(code.iter().any(|inst| inst.opcode == Opcode::AddI64));
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn self_loop_keeps_live_through_values_and_parallel_writes_disjoint() {
        let cancel = CancellationToken::default();
        let mut input = mir_with_level(SLICE_2, OptLevel::None).into_unverified();
        let root = input
            .modules
            .iter()
            .position(|module| module.identity == input.root)
            .unwrap();
        let mut module = input.modules.remove(root);
        let function = module
            .functions
            .iter_mut()
            .find(|function| function.name == "loop_slots")
            .unwrap();
        let seed = function.params[0].local;
        let seen = function
            .debug
            .locals
            .iter()
            .find(|local| local.name == "seen")
            .unwrap()
            .local;
        let scope = function
            .debug
            .lexical_scopes
            .iter()
            .position(|scope| scope.local == Some(seen))
            .unwrap();
        function.temps.clear();
        function.semantic.registers.clear();
        let mut temp = |ty| {
            let index = function.temps.len();
            let ty = builtin_representation(ty);
            function.temps.push(MirTemp { ty });
            MirValue {
                temp: TempId::new(index),
                ty,
            }
        };
        let [
            invariant,
            first,
            second,
            p,
            q,
            unused,
            early,
            limit,
            late,
            result,
        ] = [(); 10].map(|()| temp(BuiltinType::I32));
        let wide = temp(BuiltinType::I64);
        let cond = temp(BuiltinType::Bool);
        function.semantic.registers = (0..10)
            .map(|index| (index, Ty::builtin(BuiltinType::I32)))
            .chain([
                (wide.temp.index(), Ty::builtin(BuiltinType::I64)),
                (cond.temp.index(), Ty::builtin(BuiltinType::Bool)),
            ])
            .collect();
        let span = function.debug.source_span;
        let block =
            |parameters, edge_arguments, instructions: Vec<Instruction>, terminator, scope| {
                BasicBlock {
                    parameters,
                    edge_arguments,
                    instruction_spans: vec![span; instructions.len()],
                    instruction_scopes: vec![scope; instructions.len()],
                    instructions,
                    terminator: Some(terminator),
                    terminator_span: Some(span),
                    terminator_scope: Some(scope),
                }
            };
        let constant = |dst, constant| Instruction::LoadConst { dst, constant };
        let binary = |dst, op, lhs, rhs| Instruction::Binary { dst, op, lhs, rhs };
        let head = BlockId::new(1);
        let exit = BlockId::new(2);
        function.entry = BlockId::new(0);
        function.blocks = vec![
            block(
                vec![],
                [vec![first, second, second], vec![]],
                vec![
                    Instruction::LoadLocal {
                        dst: invariant,
                        local: seed,
                    },
                    Instruction::StoreLocal {
                        local: seen,
                        src: invariant,
                    },
                    constant(first, Constant::I32(2)),
                    constant(second, Constant::I32(3)),
                ],
                Terminator::Jump(head),
                0,
            ),
            block(
                vec![p, q, unused],
                [vec![q, p, limit], vec![early]],
                vec![
                    binary(early, BinaryOp::Add, p, invariant),
                    Instruction::StoreLocal {
                        local: seen,
                        src: early,
                    },
                    constant(wide, Constant::I64(7)),
                    constant(limit, Constant::I32(4)),
                    binary(late, BinaryOp::Sub, q, limit),
                    binary(cond, BinaryOp::Lt, early, late),
                ],
                Terminator::Branch {
                    cond,
                    then_block: head,
                    else_block: exit,
                },
                scope,
            ),
            block(
                vec![result],
                Default::default(),
                vec![],
                Terminator::Return(Some(result)),
                scope,
            ),
        ];
        let id = function.id;
        let module = verify_mir(module, &cancel).unwrap();
        let function = &module.functions[id.index()];
        let fusions = Fusions::select(function, &cancel).unwrap();
        // The adjacent Sub also uses its literal on the backedge, even though
        // the receiving parameter is unused. The load cannot be dropped.
        assert!(
            fusions
                .instructions(head.index(), &function.blocks[head.index()])
                .all(|(_, inst)| matches!(inst, Selected::Mir(_)))
        );
        let analysis = module.analysis(id).unwrap();
        let ranges = intervals(function, analysis, &fusions, &cancel).unwrap();
        let mut slots = Slots::new(function, Some(ranges), &cancel).unwrap();
        let baseline = Slots::new(function, None, &cancel).unwrap();
        assert!(slots.scalars.len() < baseline.scalars.len());
        assert_eq!(slots.local(seed), baseline.local(seed));
        assert_eq!(slots.local(seen), baseline.local(seen));
        for value in [
            first, second, p, q, unused, early, limit, late, result, wide, cond,
        ] {
            let slot = slots.value(value);
            assert_ne!(slot, slots.local(seed));
            assert_ne!(slot, slots.local(seen));
            if value != result {
                assert_ne!(slot, slots.value(invariant));
            }
            assert_eq!(slots.ty(slot), baseline.ty(baseline.value(value)));
        }
        // Parallel swap plus a dying source. No destination may
        // overlap the loop invariant or another destination, even if unused.
        let back = &function.blocks[head.index()];
        let copies = slots
            .edge(
                function,
                span,
                &back.parameters,
                &back.edge_arguments[0],
                &cancel,
            )
            .unwrap();
        let values = [p, q, limit, invariant].map(|value| slots.value(value));
        let mut contents: HashMap<_, _> = values.into_iter().zip([17, 29, 4, 100]).collect();
        for (dst, src) in copies {
            contents.insert(dst, contents[&src]);
        }
        assert_eq!(
            [p, q, unused, invariant].map(|value| contents[&slots.value(value)]),
            [29, 17, 4, 100]
        );
    }

    #[test]
    fn rejects_verified_but_unsupported_arithmetic_at_its_origin() {
        let text = include_str!("../../../tests/fixtures/compact-unsupported.kgr");
        let mir = mir(text);
        let cancel = CancellationToken::default();
        let error = emit(&mir, &cancel).unwrap_err();
        let EmitError::Function {
            function,
            span,
            problem: FunctionError::Unsupported(_),
        } = error
        else {
            panic!("{error:?}")
        };
        assert_eq!(function.declaration.name(), Some("main"));
        assert_eq!(&text[span.start..span.end], "a / b");
        cancel.cancel();
        assert!(matches!(emit(&mir, &cancel), Err(EmitError::Cancelled)));
    }
}

#[test]
fn relaxation_promotes_cascading_wide_branch_and_keeps_prefix_origin() {
    let mir = source::mir("fn main() {}");
    let function = mir
        .modules()
        .iter()
        .find(|module| &module.identity == mir.root())
        .unwrap()
        .functions
        .first()
        .unwrap();
    let mut asm = Assembly::new(function);
    let head = asm.label();
    let near = asm.label();
    let far = asm.label();
    let origin = Span::new(2, 7);
    asm.bind(head);
    asm.transfer(near, Some(300), origin);
    asm.transfer(far, None, Span::default());
    for _ in 0..32764 {
        asm.op(Opcode::Poll, Operands::None, Span::default())
            .unwrap();
    }
    asm.bind(near);
    for _ in 0..3 {
        asm.op(Opcode::Poll, Operands::None, Span::default())
            .unwrap();
    }
    asm.bind(far);
    asm.transfer(head, None, Span::default());
    let super::assembly::Assembled { words, origins, .. } = asm
        .finish(
            |span| {
                Ok(Origin::Source {
                    file: 0,
                    span: span.start as u32..span.end as u32,
                })
            },
            &CancellationToken::default(),
        )
        .unwrap();
    let branch = decode_at(&words, 0).unwrap();
    let jump = decode_at(&words, branch.next_pc).unwrap();
    assert_eq!(branch.opcode, Opcode::JumpIfFalseLong);
    assert_eq!(
        branch.operands,
        Operands::Branch {
            condition: 300,
            offset: 32769
        }
    );
    assert_eq!(decode_at(&words, 32769).unwrap().opcode, Opcode::Poll);
    assert_eq!(jump.opcode, Opcode::JumpLong);
    assert_eq!(jump.operands, Operands::Jump { offset: 32769 });
    let back = decode_at(&words, 32772).unwrap();
    assert_eq!(back.opcode, Opcode::JumpBackLong);
    assert_eq!(back.operands, Operands::Jump { offset: -32772 });
    assert_eq!(origins[0].pc, 0);
    assert_eq!(
        origins[0].origin,
        Origin::Source {
            file: 0,
            span: 2..7
        }
    );
    assert_eq!(origins[1].pc, 3);
}
