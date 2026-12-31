//! Independently encoded product windows exercise VM and native coordinates.
use super::{load, product, public};
use crate::{
    edit::rewrite,
    program::{CompactFunction, CompactProgram},
    verify::{
        VerifiedCompactParts, VerifiedCompactProgram, decode_body,
        groups::Action,
        roots,
        tests::{emit, fixture},
    },
    word::{Opcode, Operands, ResultSlot},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_exec::{abi::representation::SlotType, ids::FunctionRef, roots::Point};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::assert_matches;

type Instruction = (Opcode, Operands);

const END: Instruction = (Opcode::MoveToOutScalar, Operands::Ab { a: 5, b: 1 });
const START: Instruction = (Opcode::MoveToOutScalar, Operands::Ab { a: 4, b: 0 });

fn window(stages: &[Instruction], separate: bool) -> CompactProgram {
    let mut program = fixture(
        &[BuiltinType::I32],
        &[BuiltinType::I32, BuiltinType::Bool],
        BuiltinType::String,
    );
    let owner = DefinitionId::root(program.modules[0].identity.clone()).unwrap();
    let int = Ty::builtin(BuiltinType::I32);
    let pair = product(&owner, "Pair", &[("x", int.clone()), ("y", int)]);
    let ty = pair.application();
    program.modules[0].structures.push(ty.clone());
    program.modules[0].layouts.push(public(pair));
    let mut helper = fixture(&[BuiltinType::I32], &[], BuiltinType::I32)
        .functions
        .remove(0);
    helper.identity.declaration = owner.child(DefinitionKind::Function, "helper", 0).unwrap();
    helper.signature.params.push(ty.clone());
    helper.refs.push(SlotType::Value(ty.clone()));
    emit(&mut helper, Opcode::ReturnScalar, Operands::A { a: 0 });
    program.functions.push(helper);

    let body = &mut program.functions[0];
    let text = Ty::builtin(BuiltinType::String);
    body.signature.params.extend([text.clone(), ty.clone()]);
    body.refs = [text, ty.clone()].map(SlotType::Value).into();
    if separate {
        body.refs.push(SlotType::Value(ty));
    }
    body.max_out_refs = 2;
    body.max_out_scalars = 3;
    let ref_base = body.refs.len() as u32 + 1;
    let call = |body: &mut CompactFunction, b| {
        emit(body, Opcode::MoveToOutRef, Operands::Ab { a: ref_base, b });
        emit(body, START.0, START.1);
        emit(
            body,
            Opcode::CallDirect,
            Operands::CallDirect {
                target: 1,
                ref_base,
                scalar_base: 4,
                result: ResultSlot::Scalar(1),
            },
        );
    };
    call(body, 1);
    for &(op, args) in stages {
        emit(body, op, args);
    }
    let dst = if separate { 2 } else { 1 };
    emit(
        body,
        Opcode::MakeStruct,
        Operands::Construct {
            dst,
            ref_base: 0,
            scalar_base: 4,
            layout: 0,
            variant: None,
        },
    );
    call(body, dst);
    emit(body, Opcode::ReturnRef, Operands::A { a: 0 });
    program
}

fn prepare(
    program: &CompactProgram,
    inspect: impl FnOnce(&VerifiedCompactProgram),
) -> VerifiedCompactParts {
    let cancel = CancellationToken::default();
    load(program)
        .unwrap()
        .prepare_for_link(false, true, &Default::default(), &cancel, |verified| {
            inspect(verified);
            Ok::<_, Cancelled>(())
        })
        .unwrap()
        .0
}

#[test]
fn reused_pair_has_distinct_vm_and_native_roots_and_scalar_offsets() {
    let id = FunctionRef::new(0);
    let parts = prepare(&window(&[END, START], false), |product| {
        let groups = product.groups(id).unwrap();
        assert_eq!(groups.param_words(), 2);
        for stage in [0, 6] {
            assert_matches!(
                groups.action(stage),
                Some(Action::Stage {
                    offset: 2,
                    src: 1,
                    width: 2,
                    ..
                })
            );
            assert_matches!(
                groups.action(stage + 2),
                Some(Action::Call { base: Some(6), .. })
            );
        }
        let cancel = CancellationToken::default();
        let vm = product.local_roots(id, &cancel).unwrap().unwrap();
        let code = product.native_instructions(id).unwrap();
        let native = roots::derive(
            product.flow(id),
            code,
            product.function(id).unwrap(),
            false,
            &cancel,
        )
        .unwrap()
        .unwrap();
        // Only the VM stages a reference for the pair. Both engines must
        // preserve the unrelated string across both lifetimes.
        for (index, op) in code.iter().enumerate() {
            let point = Point::before(op.start_pc as u32);
            assert_eq!(
                vm.masks(point).next(),
                Some(if matches!(index, 0 | 6) { 3 } else { 1 })
            );
            assert_eq!(native.map.masks(point).next(), Some(1));
        }
    });
    let frame = &parts.frames[&id];
    assert_eq!(frame.home(1).unwrap().start.scalars, 6);
    assert_eq!(frame.access(5).unwrap().output, Some(1));
    for ordinal in [2, 8] {
        assert_eq!(frame.access(ordinal).unwrap().inputs[0].cell, 3);
    }
}

#[test]
fn equal_layouts_keep_distinct_homes_and_share_the_stage() {
    let parts = prepare(&window(&[END, START], true), |_| {});
    let frame = &parts.frames[&FunctionRef::new(0)];
    assert_eq!(frame.home(1).unwrap().start.scalars, 6);
    assert_eq!(frame.home(2).unwrap().start.scalars, 8);
    assert_eq!(frame.access(5).unwrap().output, Some(2));
    for ordinal in [2, 8] {
        let input = frame.access(ordinal).unwrap().inputs[0];
        assert_eq!(input.cell, 4);
        let (stage, layout) = frame.source(input);
        assert_eq!(stage.scalars, 10);
        assert_eq!(layout, frame.home(1).unwrap().layout.as_ref());
    }
    assert_eq!(frame.extent[1], 12);
}

#[test]
fn join_keeps_the_incoming_or_replaced_pair_live() {
    let mut program = window(&[END, START], false);
    let body = &mut program.functions[0];
    body.signature
        .params
        .extend([BuiltinType::I32, BuiltinType::Bool].map(Ty::builtin));
    let cancel = CancellationToken::default();
    let code = decode_body(body, &cancel).unwrap();
    let start = code[3].start_pc;
    let offset = (code[5].next_pc - start) as i64;
    rewrite(body, &cancel, |op| {
        let original = (op.opcode, op.operands);
        if op.start_pc == start {
            vec![
                (
                    Opcode::JumpIfTrue,
                    Operands::Branch {
                        condition: 2,
                        offset,
                    },
                ),
                original,
            ]
        } else {
            vec![original]
        }
    })
    .unwrap();
    let id = FunctionRef::new(0);
    let parts = prepare(&program, |product| {
        let vm = product.local_roots(id, &cancel).unwrap().unwrap();
        let stage = product.instructions(id).unwrap()[7];
        assert_eq!(
            vm.masks(Point::before(stage.start_pc as u32)).next(),
            Some(3)
        );
    });
    assert_eq!(parts.frames[&id].access(6).unwrap().output, Some(1));
}

#[test]
fn shared_split_dirty_and_clobbered_windows_consume_staged_values() {
    let same = (Opcode::MoveToOutScalar, Operands::Ab { a: 5, b: 0 });
    let root = (Opcode::MoveToOutRef, Operands::Ab { a: 2, b: 0 });
    let change = (Opcode::LoadImmI, Operands::Imm { dst: 1, imm: 5 });
    let split = (Opcode::Jump, Operands::Jump { offset: 1 });
    for stages in [
        &[START, same][..],
        &[root, START, END],
        &[START, split, START, END],
        &[END, change, START],
        &[START, split, END],
    ] {
        let parts = prepare(&window(stages, false), |_| {});
        let frame = &parts.frames[&FunctionRef::new(0)];
        let make = frame.access(3 + stages.len()).unwrap();
        assert!(make.consumes);
        assert_eq!(make.output, Some(1));
        assert_eq!(frame.access(6 + stages.len()).unwrap().inputs[0].cell, 3);
    }
}
