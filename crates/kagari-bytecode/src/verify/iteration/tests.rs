//! Exercise the installation binder on independently encoded, verified windows.
//! The supplied pair models Runtime's proof boundary; no bodies are executed.

use super::Action;
use crate::{
    edit::rewrite,
    program::{
        CompactFunction, CompactModule, CompactProgram, ModuleRef,
        contract::{BodyRole, Layout, Shape},
    },
    verify::{VerifiedCompactParts, VerifiedCompactProgram, decode_body, groups, roots},
    word::{AggregateMember, Opcode, Operands, ResultSlot, encode},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    exec_types::ConcreteFunctionIdentity,
    ids::FunctionRef,
    layout::{EnumLayout, EnumVariantLayout, StructFieldLayout, StructLayout},
    roots::Point,
};
use kagari_types::{
    callable::Signature, scalar::BuiltinType, ty::Ty, variant::VariantShape, visibility::Visibility,
};
use std::{
    assert_matches,
    collections::{HashMap, HashSet},
};

type Instruction = (Opcode, Operands);

const END: Instruction = (Opcode::MoveToOutScalar, Operands::Ab { a: 5, b: 1 });
const START: Instruction = (Opcode::MoveToOutScalar, Operands::Ab { a: 4, b: 0 });
const CHANGE: Instruction = (Opcode::LoadImmI, Operands::Imm { dst: 1, imm: 5 });
const SPLIT: Instruction = (Opcode::Jump, Operands::Jump { offset: 1 });

fn emit(body: &mut CompactFunction, (opcode, operands): Instruction) {
    body.words
        .extend_from_slice(encode(opcode, operands).unwrap().as_words());
}

fn program(stages: &[Instruction]) -> CompactProgram {
    let identity = ModuleIdentity::new("kagari-core", ["ops"]).unwrap();
    let owner = DefinitionId::root(identity.clone()).unwrap();
    let int = Ty::builtin(BuiltinType::I32);
    let text = Ty::builtin(BuiltinType::String);
    let cursor = Ty::array(Box::new(int.clone()));
    let range = owner
        .child(DefinitionKind::Struct, "RangeInclusive", 0)
        .unwrap();
    let range = StructLayout {
        fields: ["start", "end"]
            .map(|name| StructFieldLayout {
                declaration: range.child(DefinitionKind::Field, name, 0).unwrap(),
                name: name.into(),
                visibility: Visibility::Public,
                mutable: false,
                ty: int.clone(),
            })
            .into(),
        declaration: range,
        is_value: true,
        arguments: vec![int.clone()],
    };
    let item = owner.child(DefinitionKind::Enum, "Item", 0).unwrap();
    let item = EnumLayout {
        variants: [("Some", vec![int.clone()]), ("None", vec![])]
            .map(|(name, payload)| EnumVariantLayout {
                declaration: item.child(DefinitionKind::Variant, name, 0).unwrap(),
                shape: VariantShape::Positional,
                payload,
            })
            .into(),
        declaration: item,
        arguments: vec![],
    };
    let function = |name, params: Vec<Ty>, result| {
        let mut body = CompactFunction {
            identity: ConcreteFunctionIdentity {
                declaration: owner.child(DefinitionKind::Function, name, 0).unwrap(),
                arguments: vec![],
                generated: None,
            },
            signature: Signature { params, result },
            refs: vec![],
            scalars: vec![],
            max_out_refs: 0,
            max_out_scalars: 0,
            role: BodyRole::Ordinary,
            access: Visibility::Private,
            words: vec![],
            switches: vec![],
            interface_calls: vec![],
            debug: Default::default(),
        };
        for ty in &body.signature.params {
            let bank = match SlotBank::for_value(ty) {
                SlotBank::Scalar => &mut body.scalars,
                SlotBank::Ref => &mut body.refs,
            };
            bank.push(SlotType::Value(ty.clone()));
        }
        body
    };
    let mut open = function("open", vec![range.application()], cursor.clone());
    let mut next = function("next", vec![cursor.clone()], item.application());
    let mut helper = function(
        "helper",
        vec![int.clone(), range.application()],
        int.clone(),
    );
    emit(&mut open, (Opcode::Trap, Operands::None));
    emit(&mut next, (Opcode::Trap, Operands::None));
    emit(&mut helper, (Opcode::ReturnScalar, Operands::A { a: 0 }));

    // The first lifetime of ref 1 is an incoming value passed to helper.
    // The second is private. Both banks stage at relative offset one.
    let mut body = function(
        "caller",
        vec![int.clone(), text.clone(), range.application()],
        text,
    );
    body.refs
        .extend([cursor, item.application()].map(SlotType::Value));
    body.scalars
        .extend([int, Ty::builtin(BuiltinType::Bool)].map(SlotType::Value));
    body.max_out_refs = 2;
    body.max_out_scalars = 3;
    let stage = |b| (Opcode::MoveToOutRef, Operands::Ab { a: 5, b });
    let call = |target, scalar_base, result| {
        (
            Opcode::CallDirect,
            Operands::CallDirect {
                target,
                ref_base: 5,
                scalar_base,
                result,
            },
        )
    };
    emit(&mut body, stage(1));
    emit(&mut body, START);
    emit(&mut body, call(3, 4, ResultSlot::Scalar(1)));
    for &op in stages {
        emit(&mut body, op);
    }
    emit(
        &mut body,
        (
            Opcode::MakeStruct,
            Operands::Construct {
                dst: 1,
                ref_base: 0,
                scalar_base: 4,
                layout: 0,
                variant: None,
            },
        ),
    );
    emit(&mut body, CHANGE);
    emit(&mut body, stage(1));
    emit(&mut body, call(1, 0, ResultSlot::Ref(2)));
    emit(&mut body, stage(2));
    emit(&mut body, call(2, 0, ResultSlot::Ref(3)));
    let read = |dst, member| Operands::AggregateRead {
        receiver: 3,
        dst,
        layout: 0,
        member,
    };
    emit(
        &mut body,
        (
            Opcode::TestEnumVariant,
            read(2, AggregateMember::Variant(0)),
        ),
    );
    emit(
        &mut body,
        (
            Opcode::JumpIfFalse,
            Operands::Branch {
                condition: 2,
                offset: 3,
            },
        ),
    );
    emit(
        &mut body,
        (
            Opcode::GetEnumPayloadScalar,
            read(
                1,
                AggregateMember::Payload {
                    variant: 0,
                    field: 0,
                },
            ),
        ),
    );
    emit(&mut body, (Opcode::ReturnRef, Operands::A { a: 0 }));
    CompactProgram {
        overflow: Default::default(),
        root: ModuleRef::new(0),
        modules: vec![CompactModule {
            identity,
            realization_of: None,
            dependencies: vec![],
            structures: vec![range.application()],
            enumerations: vec![item.application()],
            layouts: vec![
                Layout {
                    access: Visibility::Public,
                    shape: Shape::Structure(range),
                },
                Layout {
                    access: Visibility::Public,
                    shape: Shape::Enumeration {
                        layout: item,
                        units: vec![false, true],
                    },
                },
            ],
            interfaces: vec![],
            exports: vec![],
            constants: vec![],
            statics: vec![],
            vtables: vec![],
            native_imports: vec![],
            host_fields: vec![],
        }],
        functions: vec![body, open, next, helper],
        entry: None,
        reflection: None,
        source_manifest: None,
        reload: None,
    }
}

fn prepare(
    program: CompactProgram,
    inspect: impl FnOnce(&VerifiedCompactProgram),
) -> VerifiedCompactParts {
    let cancel = CancellationToken::default();
    let verified = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let pairs = HashMap::from([(FunctionRef::new(1), FunctionRef::new(2))]);
    verified
        .prepare_for_link(false, &pairs, true, &HashSet::new(), &cancel, |product| {
            inspect(product);
            Ok::<_, Cancelled>(())
        })
        .unwrap()
        .0
}

#[test]
fn private_window_and_grouped_call_share_a_typed_home_not_coordinates() {
    let id = FunctionRef::new(0);
    let parts = prepare(program(&[END, START]), |product| {
        let native = product.iteration(id).unwrap();
        let groups = product.groups(id).unwrap();
        assert_eq!(groups.param_words(), 2);
        assert_matches!(
            groups.action(0),
            Some(groups::Action::Stage {
                offset: 2,
                src: 1,
                width: 2,
                ..
            })
        );
        assert_matches!(
            groups.action(2),
            Some(groups::Action::Call { base: Some(12), .. })
        );
        assert_matches!(
            native.action(5),
            Some(Action::Bounds {
                first: 5,
                limit: 6,
                start: 0,
                end: 3
            })
        );
        assert_matches!(
            native.action(8),
            Some(Action::Open {
                cursor: 7,
                inclusive: true,
                ..
            })
        );
        assert_matches!(native.action(11), Some(Action::Test { cursor: 7, dst: 4 }));
        assert_matches!(
            native.action(13),
            Some(Action::Yield {
                cursor: 7,
                dst: 3,
                ..
            })
        );
        let cancel = CancellationToken::default();
        let vm = product.local_roots(id, &cancel).unwrap().unwrap();
        let code = product.native_instructions(id).unwrap();
        let projected = roots::derive(
            product.flow(id),
            code,
            product.function(id).unwrap(),
            false,
            &cancel,
        )
        .unwrap()
        .unwrap();
        // Only the VM passes the first range as a reference. Both must
        // keep the unrelated string, but never a stale cursor or option.
        assert_eq!(vm.masks(Point::before(0)).next(), Some(3));
        assert_eq!(projected.map.masks(Point::before(0)).next(), Some(1));
        for op in &code[3..] {
            let before = Point::before(op.start_pc as u32);
            assert_eq!(vm.masks(before).next(), Some(1));
            assert_eq!(projected.map.masks(before).next(), Some(1));
        }
    });
    let vm = &parts.iterations[&id];
    assert_matches!(vm.action(3), Some(Action::Skip));
    assert_matches!(vm.action(4), Some(Action::Skip));
    assert_matches!(
        vm.action(5),
        Some(Action::Bounds {
            first: 3,
            limit: 4,
            start: 0,
            end: 1
        })
    );
    assert_matches!(vm.action(8), Some(Action::Open { cursor: 5, .. }));
    let frame = &parts.frames[&id];
    assert_eq!(frame.home(1).unwrap().start.scalars, 3 + 6 + 3);
    assert_eq!(frame.access(2).unwrap().inputs[0].cell, 5);
    for ordinal in 0..parts.decoded[0].len() {
        if vm.action(ordinal).is_some() {
            assert!(parts.groups[&id].action(ordinal).is_none());
            assert!(frame.access(ordinal).is_none());
        }
    }
}

#[test]
fn private_bounds_do_not_extend_the_vm_component_bank() {
    let mut draft = program(&[END, START]);
    let body = &mut draft.functions[0];
    // Keep the incoming argument in ref 1 and give Bounds its own ref 4.
    // Both share a type: the last stage (now private) can supply the
    // verifier's layout exemplar for the earlier, ordinary call.
    body.refs.push(body.refs[1].clone());
    let cancel = CancellationToken::default();
    let mut constructed = false;
    rewrite(body, &cancel, |mut op| {
        match &mut op.operands {
            Operands::Construct { dst, .. } => {
                *dst = 4;
                constructed = true;
            }
            Operands::Ab { b, .. }
                if constructed && op.opcode == Opcode::MoveToOutRef && *b == 1 =>
            {
                *b = 4;
            }
            _ => {}
        }
        vec![(op.opcode, op.operands)]
    })
    .unwrap();
    let parts = prepare(draft, |_| {});
    let id = FunctionRef::new(0);
    let frame = &parts.frames[&id];
    let Some(Action::Bounds { first, limit, .. }) = parts.iterations[&id].action(5) else {
        panic!("expected private bounds");
    };
    let private = frame.home(4).unwrap();
    assert_eq!(private.start.scalars, first as usize);
    assert_eq!(
        private.start.plus(private.layout.width).scalars,
        limit as usize + 1
    );
    assert_eq!(private.layout.width.roots, 0);
    let input = frame.access(2).unwrap().inputs[0];
    let (stage, layout) = frame.source(input);
    assert_eq!(input.cell, 5);
    assert_eq!(layout, frame.home(1).unwrap().layout.as_ref());
    assert_eq!(layout.width.scalars, 2);
    let other = frame
        .home(3)
        .map_or(0, |home| usize::from(home.layout.width.scalars));

    // Three locals, six private words, three outgoing, one incoming
    // product and its stage. A boxed item can have its own tag/payload.
    assert_eq!(frame.extent, [7, 3 + 6 + 3 + 2 + 2 + other]);
    assert_eq!(stage.scalars, frame.locals.scalars);
}

#[test]
fn fully_private_iteration_needs_only_the_ordinary_cursor_bank() {
    let mut draft = program(&[END, START]);
    let body = &mut draft.functions[0];
    body.signature.params.pop();
    let cancel = CancellationToken::default();
    let code = decode_body(body, &cancel).unwrap();
    let start = code[3].start_pc;
    rewrite(body, &cancel, |op| {
        if op.start_pc == 0 {
            vec![CHANGE]
        } else if op.start_pc < start {
            vec![]
        } else {
            vec![(op.opcode, op.operands)]
        }
    })
    .unwrap();
    let parts = prepare(draft, |_| {});
    let id = FunctionRef::new(0);
    let iteration = &parts.iterations[&id];
    assert_eq!(iteration.locals().len(), 6);
    assert_matches!(iteration.action(3), Some(Action::Bounds { first: 3, .. }));
    assert!(!parts.frames.contains_key(&id));
    let helper = &parts.frames[&FunctionRef::new(3)];
    assert!(helper.home(0).is_some());
    assert!(helper.access(0).is_none());
}

#[test]
fn ordinary_definition_before_private_reuse_keeps_a_component_home() {
    let mut draft = program(&[END, START]);
    let body = &mut draft.functions[0];
    // No input or outgoing reference should force this local to survive.
    // Only its second definition is consumed by the private protocol.
    body.signature.params.pop();
    let cancel = CancellationToken::default();
    let code = decode_body(body, &cancel).unwrap();
    let make = code[5];
    let start = code[3].start_pc;
    rewrite(body, &cancel, |op| {
        let original = (op.opcode, op.operands);
        if op.start_pc == 0 {
            vec![
                START,
                (Opcode::MoveToOutScalar, Operands::Ab { a: 5, b: 0 }),
                (make.opcode, make.operands),
                (
                    Opcode::GetStructFieldScalar,
                    Operands::AggregateRead {
                        receiver: 1,
                        dst: 1,
                        layout: 0,
                        member: AggregateMember::Field(1),
                    },
                ),
            ]
        } else if op.start_pc < start {
            vec![]
        } else {
            vec![original]
        }
    })
    .unwrap();
    let parts = prepare(draft, |_| {});
    let id = FunctionRef::new(0);
    let frame = &parts.frames[&id];
    assert_matches!(
        parts.iterations[&id].action(6),
        Some(Action::Bounds { first: 3, .. })
    );
    assert_eq!(frame.access(2).unwrap().output, Some(1));
    assert_eq!(frame.home(1).unwrap().start.scalars, 3 + 6 + 3);
    assert_eq!(frame.access(3).unwrap().inputs[0].cell, 1);
    assert!(frame.access(6).is_none());
}

#[test]
fn a_join_with_the_incoming_range_keeps_the_entire_protocol_rooted() {
    let mut draft = program(&[END, START]);
    let body = &mut draft.functions[0];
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
    let parts = prepare(draft, |product| {
        let vm = product.local_roots(id, &cancel).unwrap().unwrap();
        let stage = product.instructions(id).unwrap()[8];
        assert_eq!(
            vm.masks(Point::before(stage.start_pc as u32)).next(),
            Some(3)
        );
    });
    assert!(!parts.iterations.contains_key(&id));
    assert_eq!(parts.frames[&id].access(6).unwrap().output, Some(1));
}

#[test]
fn shared_source_is_private_but_split_dirty_or_clobbered_windows_stay_intact() {
    let id = FunctionRef::new(0);
    let same = (Opcode::MoveToOutScalar, Operands::Ab { a: 5, b: 0 });
    let parts = prepare(program(&[START, same]), |_| {});
    assert_matches!(
        parts.iterations[&id].action(5),
        Some(Action::Bounds {
            start: 0,
            end: 0,
            ..
        })
    );

    let root = (Opcode::MoveToOutRef, Operands::Ab { a: 4, b: 0 });
    for stages in [
        &[root, START, END][..],
        &[START, SPLIT, START, END],
        &[END, CHANGE, START],
        &[START, SPLIT, END],
    ] {
        let parts = prepare(program(stages), |_| {});
        assert!(!parts.iterations.contains_key(&id));
        let make = parts.frames[&id].access(3 + stages.len()).unwrap();
        assert!(make.consumes);
        assert_eq!(make.output, Some(1));
    }
}
