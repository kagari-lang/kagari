//! Array element transfers and per-use bounds across overwrites and joins.

use super::*;
use crate::{
    program::contract::{Key, Layout, ServiceRole, Shape},
    verify::{Record, Rule, Site, VerifyError},
    wire,
    word::{
        AggregateMember,
        numeric::{NumericBinaryOp, NumericOp},
    },
};
use kagari_base::cancellation::Cancelled;
use kagari_codegen::compact::guards::{ArrayBounds, Guards};
use kagari_exec::{
    heap::ArrayKind,
    jit::{FieldLayout, FieldShape, ProductTransfer, Transfer},
    layout::{StructFieldLayout, StructLayout},
};
use kagari_types::scalar::BuiltinType::U64;
use std::{assert_matches, collections::HashSet};

#[test]
fn host_stores_project_as_root_writes_but_a_cell_is_not_its_payload() {
    let mut fixture = Fixture::new();
    fixture.0.modules.truncate(1);
    let module = &mut fixture.0.modules[0];
    module.dependencies.clear();
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    let host = Ty::host(root.child(DefinitionKind::HostType, "Handle", 0).unwrap());
    module.layouts.push(Layout {
        access: Visibility::Private,
        shape: Shape::Service {
            ty: host.clone(),
            role: ServiceRole::Host,
            binding: Key {
                owner: module.identity.clone(),
                symbol: "Handle".into(),
                arguments: vec![],
            },
        },
    });
    let declaration = root.child(DefinitionKind::Struct, "Holder", 0).unwrap();
    let holder = StructLayout {
        fields: vec![StructFieldLayout {
            declaration: declaration.child(DefinitionKind::Field, "item", 0).unwrap(),
            name: "item".into(),
            visibility: Visibility::Private,
            ty: host.clone(),
            mutable: true,
        }],
        declaration,
        is_value: false,
        arguments: vec![],
    };
    let record = holder.application();
    module.structures.push(record.clone());
    module.layouts.push(Layout {
        access: Visibility::Private,
        shape: Shape::Structure(holder),
    });
    let array = Ty::array(Box::new(host.clone()));
    let mut body = fixture.script(
        0,
        "store",
        vec![
            array.clone(),
            record.clone(),
            host.clone(),
            Ty::builtin(U64),
        ],
        host.clone(),
    );
    body.role = BodyRole::Captured;
    body.refs = vec![
        SlotType::Cell(host.clone()),
        SlotType::Value(array),
        SlotType::Value(record),
        SlotType::Value(host),
    ];
    body.scalars.push(SlotType::Value(Ty::builtin(U64)));
    body.emit(Opcode::CaptureRef, Operands::A { a: 0 });
    body.emit(Opcode::ArraySetRef, Operands::Abc { a: 1, b: 0, c: 3 });
    body.emit(
        Opcode::SetStructFieldRef,
        Operands::StructFieldWrite {
            receiver: 2,
            src: 3,
            layout: 0,
            field: 0,
        },
    );
    body.emit(Opcode::WriteCellRef, Operands::Ab { a: 0, b: 3 });
    body.emit(Opcode::ReturnRef, Operands::A { a: 3 });
    fixture.body(body);

    let cancel = CancellationToken::default();
    let bytes = wire::encode(&fixture.0, &cancel).unwrap();
    let mut program = wire::decode(&bytes, &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
    let body = project(&verified, FunctionRef::new(0), &cancel).unwrap();
    let [
        JitInstruction::Array {
            receiver: array,
            storage,
            index,
            transfer: Transfer::WriteRoot(value),
            ..
        },
        JitInstruction::Field {
            receiver: holder,
            layout: field,
            transfer: Transfer::WriteRoot(item),
            ..
        },
        JitInstruction::Field {
            receiver: cell,
            layout,
            transfer: Transfer::WriteRoot(payload),
            ..
        },
    ] = body.blocks[0].instructions[..]
    else {
        panic!("expected managed root stores");
    };
    assert_eq!(storage.physical(), ArrayKind::Ref);
    assert_eq!((index, item, payload), (0, value, value));
    assert_eq!(
        [cell, array, holder, value].map(|id| body.ssa.homes[id as usize]),
        [0, 1, 2, 3].map(Home::Root)
    );
    assert_eq!(field.shape, FieldShape::Struct { mutable: true });
    assert_eq!(
        layout,
        FieldLayout {
            shape: FieldShape::Cell,
            ..field
        }
    );
    assert_eq!(layout.word(Transfer::WriteRoot(value)), Some(0));

    program.functions[0].words[1] = encode(Opcode::ArraySetRef, Operands::Abc { a: 1, b: 0, c: 0 })
        .unwrap()
        .as_words()[0];
    assert_matches!(
        VerifiedCompactProgram::new(program, &cancel),
        Err(VerifyError::InvalidProduct {
            rule: Rule::Word,
            site: Site {
                record: Record::Function(0),
                pc: Some(1)
            },
            reason: "local operand exact type",
        })
    );
}

#[test]
fn nested_product_windows_follow_fields_and_keep_unsupported_array_uses_rooted() {
    let mut fixture = Fixture::new();
    let module = &mut fixture.0.modules[0];
    let owner = DefinitionId::root(module.identity.clone()).unwrap();
    let mut product = |name: &str, fields: &[(&str, Ty)]| {
        let declaration = owner.child(DefinitionKind::Struct, name, 0).unwrap();
        let shape = StructLayout {
            fields: fields
                .iter()
                .map(|(name, ty)| StructFieldLayout {
                    declaration: declaration.child(DefinitionKind::Field, name, 0).unwrap(),
                    name: (*name).into(),
                    visibility: Visibility::Public,
                    mutable: false,
                    ty: ty.clone(),
                })
                .collect(),
            declaration,
            is_value: true,
            arguments: vec![],
        };
        let ty = shape.application();
        module.structures.push(ty.clone());
        module.layouts.push(Layout {
            access: Visibility::Public,
            shape: Shape::Structure(shape),
        });
        ty
    };
    let int = Ty::builtin(I32);
    let point = product("Point", &[("x", int.clone()), ("y", int.clone())]);
    let wrap = product("Wrap", &[("item", point.clone())]);
    let tagged = product("Tagged", &[("point", point.clone()), ("tag", int.clone())]);
    let tags = Ty::array(Box::new(tagged.clone()));
    let wraps = Ty::array(Box::new(wrap.clone()));
    let mut body = fixture.script(
        0,
        "project",
        vec![tags.clone(), wraps.clone(), int.clone(), Ty::builtin(U64)],
        int.clone(),
    );
    body.refs = [tags, wraps, wrap, point, tagged]
        .map(SlotType::Value)
        .into();
    body.scalars = [int, Ty::builtin(U64)].map(SlotType::Value).into();
    body.max_out_refs = 2;
    body.max_out_scalars = 2;
    let field = |receiver, dst, layout, ordinal| Operands::AggregateRead {
        receiver,
        dst,
        layout,
        member: AggregateMember::Field(ordinal),
    };
    let load_wrap = Operands::Abc { a: 1, b: 1, c: 2 };
    body.emit(Opcode::ArrayGetRef, load_wrap);
    body.emit(Opcode::GetStructFieldRef, field(2, 3, 1, 0));
    // Stage tag first, at nonzero bases. Its physical position follows both
    // point lanes, not just the single Compact argument for the point.
    body.emit(Opcode::MoveToOutScalar, Operands::Ab { a: 3, b: 0 });
    body.emit(Opcode::MoveToOutRef, Operands::Ab { a: 6, b: 3 });
    body.emit(
        Opcode::MakeStruct,
        Operands::Construct {
            ref_base: 6,
            scalar_base: 3,
            dst: 4,
            layout: 2,
            variant: None,
        },
    );
    body.emit(Opcode::GetStructFieldScalar, field(4, 0, 2, 1));
    // These new lifetimes use the same typed homes, but require roots:
    // Tagged has no flat recipe; repeat checks Wrap's declared fields.
    let access = Operands::Abc { a: 0, b: 1, c: 4 };
    body.emit(Opcode::ArrayGetRef, access);
    body.emit(Opcode::ArraySetRef, access);
    body.emit(Opcode::ArrayGetRef, load_wrap);
    body.emit(Opcode::GetStructFieldRef, field(2, 3, 1, 0));
    body.emit(Opcode::MoveToOutRef, Operands::Ab { a: 6, b: 3 });
    body.emit(
        Opcode::MakeStruct,
        Operands::Construct {
            ref_base: 6,
            scalar_base: 0,
            dst: 2,
            layout: 1,
            variant: None,
        },
    );
    body.emit(Opcode::ArrayRepeatRef, Operands::Abc { a: 1, b: 2, c: 1 });
    body.emit(Opcode::ReturnScalar, Operands::A { a: 0 });
    fixture.body(body);
    let cancel = CancellationToken::default();
    let id = FunctionRef::new(0);
    let (_, projected) = fixture
        .seal(&cancel)
        .prepare_for_link(false, true, &HashSet::new(), &cancel, |program| {
            Ok::<_, Cancelled>(project(program, id, &cancel).unwrap())
        })
        .unwrap();
    let [
        JitInstruction::ProductArray {
            transfer: ProductTransfer::Read(input),
            ..
        },
        JitInstruction::Copy { src: x, dst: px },
        JitInstruction::Copy { src: y, dst: py },
        JitInstruction::Copy { src: first, .. },
        JitInstruction::Copy { src: second, .. },
        JitInstruction::Copy {
            src: tag,
            dst: last,
        },
        JitInstruction::Copy { src: selected, .. },
        JitInstruction::Effect {
            output: JitSlot::Root(old),
            ..
        },
        JitInstruction::Effect {
            inputs: [_, _, JitSlot::Root(stored)],
            ..
        },
        JitInstruction::ProductArray {
            transfer: ProductTransfer::ReadRoot(wrapped),
            ..
        },
        JitInstruction::Effect {
            inputs: [JitSlot::Root(receiver), _, _],
            output: JitSlot::Root(child),
            ..
        },
        JitInstruction::Construct(Constructor {
            kind: ConstructorKind::MappedStruct,
            args,
            dst: rebuilt,
            ..
        }),
        JitInstruction::ArrayRepeat {
            value: JitSlot::Root(repeated),
            ..
        },
    ] = projected.blocks[0].instructions.as_slice()
    else {
        panic!(
            "unexpected product transfers: {:?}",
            projected.blocks[0].instructions
        );
    };
    assert_eq!(input.as_ref(), [*x, *y]);
    assert_eq!((first, second), (px, py));
    assert_eq!((*tag, selected), (0, last));
    assert_eq!((stored, receiver, repeated), (old, wrapped, rebuilt));
    assert_eq!((args.ref_base, args.scalars.count), (6, 0));
    assert_eq!(args.root_values(&projected.ssa.operands), [*child]);
    assert_eq!(projected.outgoing_scalars, 4);
}

#[test]
fn jit_projection_tracks_array_values_across_back_edges_and_temporary_writes() {
    let text = Ty::builtin(String);
    let array = Ty::array(Box::new(text.clone()));
    let mut fixture = Fixture::new();
    let mut body = fixture.script(
        1,
        "read",
        vec![
            array.clone(),
            text.clone(),
            Ty::builtin(I32),
            Ty::builtin(Bool),
            Ty::builtin(I32),
            Ty::builtin(I32),
            Ty::builtin(I32),
            Ty::builtin(I32),
        ],
        text.clone(),
    );
    body.refs = vec![SlotType::Value(array); 8];
    body.refs[1] = SlotType::Value(text);
    body.scalars = [I32, Bool, I32, I32, I32, I32, U64, U64]
        .map(|ty| SlotType::Value(Ty::builtin(ty)))
        .into();
    fixture.0.modules[1].constants.push(TypedConstant {
        ty: U64,
        value: ConstantOperand::U64(65_537),
    });
    // r0 is an incoming parameter. r6 starts empty before concatenation.
    for (dst, base, count) in [(0, 1, 1), (2, 1, 1), (6, 0, 0), (7, 0, 0)] {
        body.emit(
            Opcode::MakeArrayRef,
            Operands::MakeArray { dst, base, count },
        );
    }
    // Capture the count by value and overwrite its source. The second
    // count has identical low 16 bits but cannot use the narrow proof.
    body.emit(Opcode::LoadImmI, Operands::Imm { dst: 6, imm: 1 });
    body.emit(Opcode::MoveScalar, Operands::Ab { a: 7, b: 6 });
    body.emit(Opcode::LoadConst, Operands::Index { reg: 6, index: 0 });
    let first_pc = body.words.len();
    body.emit(Opcode::ArrayRepeatRef, Operands::Abc { a: 3, b: 1, c: 7 });
    let second_pc = body.words.len();
    body.emit(Opcode::ArrayRepeatRef, Operands::Abc { a: 4, b: 1, c: 6 });
    body.emit(Opcode::MoveRef, Operands::Ab { a: 5, b: 4 });
    body.emit(Opcode::ArrayGetRef, Operands::Abc { a: 5, b: 0, c: 1 });
    body.emit(Opcode::MoveRef, Operands::Ab { a: 5, b: 3 });
    // The fused operation overwrites r6 before it produces the string.
    body.emit(
        Opcode::StrConcatN,
        Operands::StrConcatN {
            dst: 1,
            base: 1,
            array: 6,
            count: 1,
        },
    );
    // The first length-one check forces s0 to zero. Reuse it for
    // r2, then use independent indices to test the exact lengths.
    // The final r0 can be empty even with a known zero index.
    for (a, b) in [(0, 0), (2, 0), (2, 2), (5, 3), (6, 4), (3, 5), (0, 0)] {
        body.emit(Opcode::ArrayGetRef, Operands::Abc { a, b, c: 1 });
    }
    body.emit(
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 1,
            offset: 4,
        },
    );
    body.emit(Opcode::MoveRef, Operands::Ab { a: 3, b: 2 });
    body.emit(Opcode::MoveRef, Operands::Ab { a: 0, b: 7 });
    // The temporary array is first read in the loop header. It remains
    // invariant across a backedge which replaces the other two arrays.
    body.emit(Opcode::JumpBack, Operands::Jump { offset: -6 });
    body.emit(Opcode::ReturnRef, Operands::A { a: 1 });
    // A dead write must not disqualify r2.
    body.emit(Opcode::MoveRef, Operands::Ab { a: 2, b: 4 });
    body.emit(Opcode::ReturnRef, Operands::A { a: 1 });
    fixture.body(body);
    let cancel = CancellationToken::default();
    let sealed = fixture.seal(&cancel);
    let code = sealed.instructions(FunctionRef::new(0)).unwrap();
    let ordinal = code
        .iter()
        .position(|op| op.opcode == Opcode::StrConcatN)
        .unwrap();
    let op = &sealed.flow(FunctionRef::new(0)).operands.operations[ordinal];
    assert_eq!(op.outgoing, Outgoing::LocalRefs(1..2));
    assert_eq!((op.temporary, op.write), (Some(Root(6)), Some(Root(1))));
    let body = project(&sealed, FunctionRef::new(0), &cancel).unwrap();
    let [entry, header, ret, back] = body.blocks.as_slice() else {
        panic!("expected the loop, its exit and its backedge");
    };
    let home = |id: u32| body.ssa.homes[id as usize];
    let [
        JitInstruction::Construct(Constructor {
            pc: 0,
            dst: initial,
            kind: ConstructorKind::RefArray,
            args: first_args,
        }),
        JitInstruction::Construct(Constructor {
            dst: fixed,
            args: fixed_args,
            ..
        }),
        JitInstruction::BindArrayLength { .. },
        JitInstruction::Construct(Constructor { dst: old, .. }),
        JitInstruction::Construct(Constructor { dst: empty, .. }),
        JitInstruction::Constant { dst: one, bits: 1 },
        JitInstruction::Copy { src, dst: saved },
        JitInstruction::Constant {
            dst: large,
            bits: 65_537,
        },
        JitInstruction::ArrayRepeat {
            pc: first,
            dst: repeated,
            value: JitSlot::Root(7),
            count: short_count,
            ..
        },
        JitInstruction::ArrayRepeat {
            pc: second,
            dst: long,
            value: JitSlot::Root(7),
            count: long_count,
            ..
        },
        JitInstruction::CopyRoot {
            src: long_source,
            dst: wide,
        },
        JitInstruction::Array {
            transfer: Transfer::ReadRoot(part),
            ..
        },
        JitInstruction::CopyRoot {
            src: short_source,
            dst: short,
        },
        JitInstruction::Concat {
            pc,
            dst: text,
            temporary: array,
            args,
        },
        ref remaining @ ..,
    ] = entry.instructions[..]
    else {
        panic!("expected repeated arrays, the selected string and its concatenation");
    };
    assert!(
        remaining
            .iter()
            .all(|op| matches!(op, JitInstruction::Array { .. }))
    );
    assert_eq!((body.param_count, body.ref_count), (6, 2));
    assert_eq!([6, initial].map(home), [Home::Root(0); 2]);
    assert_ne!(initial, 6);
    assert_eq!([fixed, old, empty].map(home), [2, 6, 7].map(Home::Root));

    // The first count was copied before the second replaced its home.
    assert_eq!([one, saved, large].map(home), [6, 7, 6].map(Home::Scalar));
    assert_ne!(one, large);
    assert_eq!((src, short_count, long_count), (one, saved, large));
    assert_eq!((first, second), (first_pc, second_pc));
    assert_eq!([repeated, long].map(home), [3, 4].map(Home::Root));
    assert_eq!((long_source, short_source), (long, repeated));
    assert_eq!([wide, short].map(home), [Home::Root(5); 2]);
    assert_ne!(wide, short);

    // Both operations take the local r1 window. Concat replaces its
    // input only after it has produced a distinct temporary array.
    assert_eq!(pc, code[ordinal].start_pc);
    assert_eq!([array, part, text].map(home), [6, 1, 1].map(Home::Root));
    assert_ne!(array, old);
    assert_ne!(part, 7);
    assert!(![7, part].contains(&text));
    assert_eq!(body.ssa.operands.as_ref(), [7, 7, part]);
    assert_eq!(first_args.root_values(&body.ssa.operands), [7]);
    assert_eq!(fixed_args.root_values(&body.ssa.operands), [7]);
    assert_eq!(args.root_values(&body.ssa.operands), [part]);
    for (first, inputs) in [first_args, fixed_args, args].into_iter().enumerate() {
        assert_eq!(
            inputs,
            CallArgs {
                deferred: false,
                ref_base: 1,
                roots: 1,
                scalars: ScalarSnapshot {
                    first: first as u32,
                    ..ScalarSnapshot::default()
                }
            }
        );
    }
    let bindings = body
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter_map(|op| match op {
            JitInstruction::BindArrayLength { root, length } => Some((*root, *length)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(bindings, [(fixed, ScalarOperand::Immediate(1))]);
    let proofs = Guards::derive(&body, &cancel).unwrap();
    let uses = body
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter_map(|op| match *op {
            JitInstruction::Array {
                receiver,
                pc,
                transfer: Transfer::ReadRoot(dst),
                ..
            } => Some((receiver, proofs.bounds(pc), dst)),
            _ => None,
        })
        .collect::<Vec<_>>();
    let [
        (before, ArrayBounds::Dynamic, _),
        (original, ArrayBounds::Exact(1), _),
        (known, ArrayBounds::InRange, _),
        (constant, ArrayBounds::Exact(1), _),
        (after, ArrayBounds::Exact(1), _),
        (temporary, ArrayBounds::Exact(1), _),
        (same_length, ArrayBounds::Exact(1), _),
        (varying, ArrayBounds::Dynamic, last),
    ] = uses[..]
    else {
        panic!("unexpected array reads {uses:?}")
    };
    assert_eq!(
        (before, original, known, constant, after, temporary),
        (wide, initial, fixed, fixed, short, array)
    );
    assert_eq!(
        proofs.array_length(wide),
        Some(ScalarOperand::Immediate(65_537))
    );
    for id in [short, temporary, same_length] {
        assert_eq!(proofs.array_length(id), Some(ScalarOperand::Immediate(1)));
    }
    assert_eq!(proofs.array_length(varying), None);
    assert_ne!(last, text);
    assert!(
        matches!(ret.terminator, ScalarTerminator::Return { value: JitSlot::Root(id), .. } if id == last)
    );
    // Both inputs of r3 have length one. Only the backedge can supply
    // an empty array to r0. Neither parameter can reuse a producer ID.
    let [
        JitInstruction::CopyRoot {
            dst: one,
            src: source,
        },
        JitInstruction::CopyRoot {
            dst: zero,
            src: empty_source,
        },
    ] = back.instructions[..]
    else {
        panic!("expected both replacements");
    };
    assert_eq!((source, empty_source), (fixed, empty));
    assert_eq!(
        [same_length, one, varying, zero].map(home),
        [3, 3, 0, 0].map(Home::Root)
    );
    assert!(![initial, zero].contains(&varying));
    assert!(![repeated, one].contains(&same_length));
    let join = header
        .parameters
        .get(&body.ssa.joins)
        .expect("live array parameters");
    assert_eq!(join.predecessors(), [0, 3]);
    assert_eq!(join.parameters().len(), 2);
    for (from, a, b) in [(0, initial, repeated), (3, zero, one)] {
        let inputs = join.inputs(from).unwrap().collect::<Vec<_>>();
        assert!(inputs.contains(&(varying, a)));
        assert!(inputs.contains(&(same_length, b)));
    }
}

#[test]
fn jit_projection_proves_only_indices_below_every_incoming_length() {
    let mut fixture = Fixture::new();
    let ty = Ty::builtin(I32);
    let mut body = fixture.script(0, "lookup", vec![ty.clone(), Ty::builtin(Bool)], ty.clone());
    body.refs = vec![SlotType::Value(Ty::array(Box::new(ty)))];
    body.scalars = [I32, Bool, U64, I32, I32, I32]
        .map(|ty| SlotType::Value(Ty::builtin(ty)))
        .into();
    let mask = NumericOp::Binary {
        op: NumericBinaryOp::BitAnd,
        input: I32,
        rhs: I32,
    };
    let array = Operands::Abc { a: 0, b: 0, c: 2 };
    let read = Operands::Abc { a: 0, b: 4, c: 5 };
    body.emit(Opcode::LoadImmI, Operands::Imm { dst: 2, imm: 9 });
    body.emit(Opcode::LoadImmI, Operands::Imm { dst: 3, imm: 7 });
    body.emit(Opcode::ArrayRepeatScalar, array);
    // Both masks fit the initial allocation. Only 7 & i is safe
    // after replacement. With i = 8, the first read must still trap.
    let head = body.words.len() as i64;
    body.emit(
        Opcode::NumericBinaryImm,
        Operands::NumericImm {
            dst: 4,
            lhs: 0,
            imm: 8,
            op: mask,
        },
    );
    body.emit(Opcode::ArrayGetScalar, read);
    body.emit(
        Opcode::NumericBinary,
        Operands::Numeric {
            dst: 4,
            lhs: 3,
            rhs: Some(0),
            op: mask,
        },
    );
    body.emit(Opcode::ArrayGetScalar, read);
    body.emit(
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 1,
            offset: 4,
        },
    );
    body.emit(Opcode::LoadImmI, Operands::Imm { dst: 2, imm: 8 });
    body.emit(Opcode::ArrayRepeatScalar, array);
    body.emit(
        Opcode::JumpBack,
        Operands::Jump {
            offset: head - body.words.len() as i64,
        },
    );
    body.emit(Opcode::ReturnScalar, Operands::A { a: 5 });
    fixture.body(body);
    let cancel = CancellationToken::default();
    let sealed = fixture.seal(&cancel);
    let body = project(&sealed, FunctionRef::new(0), &cancel).unwrap();
    let proofs = Guards::derive(&body, &cancel).unwrap();
    let bounds = body
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|op| match op {
            JitInstruction::Array { pc, receiver, .. } => {
                assert_eq!(proofs.array_length(*receiver), None);
                Some(proofs.bounds(*pc))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(bounds, [ArrayBounds::Dynamic, ArrayBounds::InRange]);
}
