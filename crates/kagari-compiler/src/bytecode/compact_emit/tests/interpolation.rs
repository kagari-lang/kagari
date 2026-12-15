use super::source::{function_index, replace};
use crate::{
    bytecode::compact_emit::{
        emit, emit_with_level,
        fusion::{Fusions, Selected},
    },
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions,
        program::lower_program_with_demands,
    },
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_bytecode::{
    program::{CompactProgram, Origin},
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{DecodedInstruction, Opcode, Operands, formatting::BuiltinFormat},
};
use kagari_core_source::include_foundation;
use kagari_exec::{
    abi::representation::SlotType,
    exec_types::PublicItem,
    ids::FunctionRef,
    updates::{CallRequirement, CanonicalOperand, UnknownReason},
};
use kagari_mir::{
    instruction::{Constant, Instruction},
    passes::OptLevel,
    program::VerifiedMirProgram,
};
use kagari_runtime::compact::{CompactProviders, StringRoot};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{
    language::{Protocol, constructors::NativeTypeConstructor},
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::{collections::HashMap, sync::Arc};

const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-interpolation.kgr");

fn authored_mir(text: &str, cancel: &CancellationToken) -> VerifiedMirProgram {
    authored_mir_at_level(text, OptLevel::None, cancel)
}

fn authored_mir_at_level(
    text: &str,
    level: OptLevel,
    cancel: &CancellationToken,
) -> VerifiedMirProgram {
    let file = Arc::new(SourceFile::new("compact-interpolation.kgr", text));
    let root = file.id();
    let sources = include_foundation(SourceSnapshot::single_file(file), cancel).unwrap();
    let snapshot = SemanticDb::default().snapshot(sources, cancel).unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_program(&checked, cancel).unwrap();
    let mut options = MirLoweringOptions::default();
    options.optimization.level = level;
    lower_program_with_demands(&input, &options, None).unwrap()
}

#[test]
fn release_keeps_the_historical_display_demand_without_a_display_instruction() {
    let cancel = CancellationToken::default();
    let mir = authored_mir_at_level(SOURCE, OptLevel::Release, &cancel);
    let product = emit_with_level(&mir, OptLevel::Release, &cancel).unwrap();
    let body = FunctionRef::new(function_index(&product.functions, "dead_display"));
    let record = product
        .update_evidence
        .bodies
        .iter()
        .find(|record| record.requirement.origin == product.functions[body.index()].identity)
        .unwrap();
    assert!(
        record
            .requirement
            .calls
            .contains(&CallRequirement::Unknown(UnknownReason::NativeReentry))
    );
    let verified = roundtrip(&product, &cancel);
    assert!(
        !verified
            .instructions(body)
            .unwrap()
            .iter()
            .any(|op| op.opcode == Opcode::DisplayString)
    );
}

#[test]
fn authored_string_interpolation_preserves_rendering_order_and_phase_origins() {
    let cancel = CancellationToken::default();
    let mir = authored_mir(SOURCE, &cancel);
    let ordinary = roundtrip(&emit(&mir, &cancel).unwrap(), &cancel);
    let optimized = emit_with_level(&mir, OptLevel::Release, &cancel).unwrap();
    let fused = roundtrip(&optimized, &cancel);
    let render = FunctionRef::new(function_index(&optimized.functions, "render"));
    let baseline = ordinary.instructions(render).unwrap();
    let array = instruction(baseline, Opcode::MakeArrayRef);
    let Operands::MakeArray {
        dst: baseline_array,
        base,
        count,
    } = array.operands
    else {
        unreachable!()
    };
    let join = instruction(baseline, Opcode::StringPartsJoin);
    let Operands::Abc {
        b: parts,
        c: separator,
        ..
    } = join.operands
    else {
        unreachable!()
    };
    assert_eq!(parts, baseline_array);
    let separator_load = baseline
        .iter()
        .find(|op| op.start_pc == array.next_pc)
        .unwrap();
    let Operands::Index { reg, index } = separator_load.operands else {
        unreachable!()
    };
    assert_eq!(reg, separator);
    assert_eq!(ordinary.string_literal(render, index), Some(""));
    assert_eq!(separator_load.next_pc, join.start_pc);
    assert_eq!(
        source(&ordinary, render, array.start_pc),
        source(&ordinary, render, join.start_pc)
    );

    let code = fused.instructions(render).unwrap();
    let concat = instruction(code, Opcode::StrConcatN);
    let Operands::StrConcatN {
        dst,
        base: fused_base,
        array: temp,
        count: fused_count,
    } = concat.operands
    else {
        unreachable!()
    };
    assert_eq!(fused_count, count);
    assert_eq!(
        fused.function(render).unwrap().refs[temp as usize],
        SlotType::Value(Ty::array(Box::new(Ty::builtin(BuiltinType::String))))
    );
    assert_ne!(dst, temp);
    assert_eq!(
        source(&fused, render, concat.start_pc),
        source(&ordinary, render, join.start_pc)
    );
    assert!(
        !code
            .iter()
            .any(|op| matches!(op.opcode, Opcode::MakeArrayRef | Opcode::StringPartsJoin))
    );
    let expected = ["«", "{left}", "|", "{right}", "|", "{left}", "»"];
    assert_eq!(
        array_fragments(&ordinary, render, array, base, count),
        expected
    );
    assert_eq!(
        array_fragments(&fused, render, concat, fused_base, fused_count),
        expected
    );

    let string = NativeTypeConstructor::String.declaration();
    let alloc = optimized
        .modules
        .iter()
        .find(|module| &module.identity == string.module())
        .unwrap();
    // String also implements dispatchable ordering and iteration protocols.
    // Default is static and must remain metadata-only.
    let default = alloc.contract.public_items.iter().find_map(|item| match item {
        PublicItem::InterfaceTable(table)
            if matches!(table.trait_type.kind(), TyKind::Trait(interface) if interface.declaration.name() == Some("Default") && interface.declaration.module().path_eq(&["default"]))
                && table.for_type == Ty::builtin(BuiltinType::String) => Some(&table.key),
        _ => None,
    }).expect("String Default contract");
    assert!(
        alloc
            .vtables
            .iter()
            .all(|vtable| &vtable.application.key != default)
    );
    let evidence = optimized
        .update_evidence
        .bodies
        .iter()
        .find(|body| body.requirement.origin == optimized.functions[render.index()].identity)
        .unwrap();
    let display = Protocol::Display
        .definition()
        .child(DefinitionKind::Method, "display", 0)
        .unwrap();
    for site in evidence
        .actual_instructions
        .iter()
        .filter(|site| site.opcode == Opcode::DisplayString as u32)
    {
        assert_eq!(
            site.operands.last(),
            Some(&CanonicalOperand::Declaration(display.clone()))
        );
    }
    assert!(
        evidence
            .requirement
            .calls
            .iter()
            .all(|edge| !matches!(edge, CallRequirement::Native(_)))
    );

    let mut wrong_temp = optimized.clone();
    replace(
        &mut wrong_temp.functions[render.index()],
        concat,
        Operands::StrConcatN {
            dst,
            base: fused_base,
            array: dst,
            count,
        },
    );
    assert_eq!(
        VerifiedCompactProgram::new(wrong_temp, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("array operand requires exact array value")
    );
    // The first extra input in this run is the array temporary, not a String.
    assert_eq!(fused_base + count, temp);
    let mut wrong_count = optimized.clone();
    replace(
        &mut wrong_count.functions[render.index()],
        concat,
        Operands::StrConcatN {
            dst,
            base: fused_base,
            array: temp,
            count: count + 1,
        },
    );
    assert_eq!(
        VerifiedCompactProgram::new(wrong_count, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("local operand exact type")
    );
    let mut missing_out = optimized;
    let body = &mut missing_out.functions[render.index()];
    replace(
        body,
        concat,
        Operands::StrConcatN {
            dst,
            base: body.refs.len() as u32 + u32::from(body.max_out_refs),
            array: temp,
            count,
        },
    );
    assert_eq!(
        VerifiedCompactProgram::new(missing_out, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("outgoing window range")
    );
}

#[test]
fn builtin_interpolation_keeps_exact_format_modes() {
    let cancel = CancellationToken::default();
    let product = emit(&authored_mir(SOURCE, &cancel), &cancel).unwrap();
    let verified = roundtrip(&product, &cancel);
    let render = FunctionRef::new(function_index(&product.functions, "render_builtin"));
    let formats = verified
        .instructions(render)
        .unwrap()
        .iter()
        .filter(|op| op.opcode == Opcode::FormatBuiltin)
        .collect::<Vec<_>>();
    let [debug, display] = formats.as_slice() else {
        panic!("expected one String Debug and one scalar Display");
    };
    for (op, ty, protocol, text) in [
        (debug, BuiltinType::String, Protocol::Debug, "{left:?}"),
        (display, BuiltinType::I32, Protocol::Display, "{right}"),
    ] {
        let Operands::Abc { c, .. } = op.operands else {
            unreachable!()
        };
        let mode = BuiltinFormat::decode(c).unwrap();
        assert_eq!((mode.ty, mode.protocol()), (ty, protocol));
        assert_eq!(source(&verified, render, op.start_pc), text);
    }
    let Operands::Abc { a, b, .. } = display.operands else {
        unreachable!()
    };
    let unsigned = BuiltinFormat {
        ty: BuiltinType::U32,
        debug: false,
    }
    .encode()
    .unwrap();
    for (c, reason) in [
        (unsigned, "local operand exact type"),
        (u32::from(u8::MAX), "invalid builtin formatting mode"),
    ] {
        let mut forged = product.clone();
        replace(
            &mut forged.functions[render.index()],
            display,
            Operands::Abc { a, b, c },
        );
        assert_eq!(
            VerifiedCompactProgram::new(forged, &cancel).unwrap_err(),
            VerifyError::InvalidProduct(reason)
        );
    }
    let program = CompactProviders::core(&cancel)
        .unwrap()
        .into_engine()
        .link(verified, &cancel)
        .unwrap();
    let render = program
        .bind::<(StringRoot, i32), StringRoot>("render_builtin")
        .unwrap();
    let mut actor = program.runtime(Default::default());
    let left = actor.root_string("left\n", &cancel).unwrap();
    let value = actor
        .call_with_cancel(render, (&left, -42), &cancel)
        .unwrap();
    assert_eq!(actor.string(&value).unwrap(), "«\"left\\n\"|-42»");
}

#[test]
fn concat_selection_requires_empty_separator_and_common_origin() {
    let cancel = CancellationToken::default();
    let mir = authored_mir(SOURCE, &cancel);
    let source = mir
        .modules()
        .iter()
        .flat_map(|module| &module.functions)
        .find(|function| function.instance.declaration.name() == Some("render"))
        .unwrap();
    for change_separator in [true, false] {
        let mut body = source.clone();
        let (index, start) = body
            .blocks
            .iter()
            .enumerate()
            .find_map(|(index, block)| {
                block
                    .instructions
                    .iter()
                    .position(|op| matches!(op, Instruction::MakeArray { .. }))
                    .map(|start| (index, start))
            })
            .unwrap();
        let block = &mut body.blocks[index];
        if change_separator {
            let Instruction::LoadConst {
                constant: Constant::Str(separator),
                ..
            } = &mut block.instructions[start + 1]
            else {
                unreachable!()
            };
            assert!(separator.is_empty());
            separator.push('·');
        } else {
            block.instruction_spans[start].start += 1;
        }
        let plan = Fusions::select(&body, &cancel).unwrap();
        assert!(
            !plan
                .instructions(index, &body.blocks[index])
                .any(|(_, op)| matches!(op, Selected::Concat(_)))
        );
    }
}

fn array_fragments<'a>(
    program: &'a VerifiedCompactProgram,
    function: FunctionRef,
    consumer: &DecodedInstruction,
    base: u32,
    count: u32,
) -> Vec<&'a str> {
    let code = program.instructions(function).unwrap();
    let position = code
        .iter()
        .position(|op| op.start_pc == consumer.start_pc)
        .unwrap();
    let locals = program.function(function).unwrap().refs.len();
    let local_run = (base as usize) < locals;
    let staging = if local_run {
        position
    } else {
        position - count as usize
    };
    let mut fragments = HashMap::new();
    for op in &code[..staging] {
        match (op.opcode, op.operands) {
            (Opcode::LoadString | Opcode::LoadStringWide, Operands::Index { reg, index }) => {
                fragments.insert(reg, program.string_literal(function, index).unwrap());
            }
            (Opcode::DisplayString, Operands::Ab { a, .. }) => {
                fragments.insert(a, source(program, function, op.start_pc));
            }
            (Opcode::MoveRef, Operands::Ab { a, b }) => {
                if let Some(fragment) = fragments.get(&b).copied() {
                    fragments.insert(a, fragment);
                } else {
                    fragments.remove(&a);
                }
            }
            _ => {}
        }
    }
    if local_run {
        assert!(base as usize + count as usize <= locals);
        return (base..base + count).map(|reg| fragments[&reg]).collect();
    }
    code[staging..position]
        .iter()
        .enumerate()
        .map(|(offset, op)| {
            let (Opcode::MoveToOutRef, Operands::Ab { a, b }) = (op.opcode, op.operands) else {
                panic!("missing staged String fragment")
            };
            assert_eq!(a, base + offset as u32);
            fragments[&b]
        })
        .collect()
}

fn source(program: &VerifiedCompactProgram, function: FunctionRef, pc: usize) -> &'static str {
    let origin = program
        .function(function)
        .unwrap()
        .debug
        .origins
        .iter()
        .find(|origin| origin.pc as usize == pc)
        .unwrap();
    let Origin::Source { span, .. } = &origin.origin else {
        panic!("missing authored origin")
    };
    &SOURCE[span.start as usize..span.end as usize]
}

fn roundtrip(product: &CompactProgram, cancel: &CancellationToken) -> VerifiedCompactProgram {
    let bytes = wire::encode(product, cancel).unwrap();
    VerifiedCompactProgram::new(wire::decode(&bytes, cancel).unwrap(), cancel).unwrap()
}

fn instruction(code: &[DecodedInstruction], opcode: Opcode) -> &DecodedInstruction {
    code.iter().find(|op| op.opcode == opcode).unwrap()
}
