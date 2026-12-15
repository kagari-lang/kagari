use super::{CallPolicy, effect, frame_effect, project};
use crate::{
    evidence::project_evidence,
    program::{
        CompactFunction, CompactModule, CompactProgram, ConstantOperand, ModuleRef, Origin,
        PcOrigin, SlotType, SwitchCase, SwitchTable, TypedConstant,
    },
    verify::{
        VerifiedCompactProgram,
        operands::{
            Operation, Outgoing,
            Slot::{Root, Scalar},
        },
    },
    word::{
        Opcode, Operands, ResultSlot, encode,
        numeric::{NumericBinaryOp, NumericOp},
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    abi::representation::ValueType,
    declarations::{FnDecl, NativeDeclaration, callable::CallableImplementation},
    exec_types::{
        ClosureKind, ConcreteFunctionIdentity, GeneratedEntry,
        named::{NamedContract, NamedDeclaration},
    },
    ids::FunctionRef,
    jit::{
        ArrayBounds, CallArgs, CallSite, CallTarget, ClosureInputs, Constructor, ConstructorKind,
        DirectCall, EdgeArgument, InlineArgs, JitInstruction, JitSlot, ScalarOperand,
        ScalarSnapshot, ScalarTerminator, ScalarValue,
    },
    native_import::NativeImport,
    updates::{BodyClassification, BodyRecord, BodyRequirement, SourceRecord, UpdateEvidence},
};
use kagari_types::{
    callable::Signature,
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType::{Bool, I32, I64, String, U64},
    ty::{Ty, TyKind},
    visibility::Visibility,
};

#[test]
fn jit_projection_preserves_exact_targets_across_expansion_and_placement_limits() {
    let mut fixture = Fixture::new();
    let ty = Ty::builtin(I32);
    let mut body = |name| {
        let mut f = fixture.script(0, name, vec![ty.clone(); 2], ty.clone());
        f.scalars = vec![SlotType::Value(ty.clone()); 2];
        f
    };
    let mut caller = body("caller");
    let small = body("small");
    let mut large = body("large");
    large.max_out_scalars = 32768;
    caller.max_out_scalars = 2;
    // Exhaust substitution on the same leaf, then call a body whose cold
    // outgoing window exceeds both staging and packed admission capacity.
    for target in (0..256).map(|_| 1).chain([2]) {
        // Both planners must use declaration order, not move order.
        caller.emit(Opcode::MoveToOutScalar, Operands::Ab { a: 3, b: 0 });
        caller.emit(Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 1 });
        caller.emit(
            Opcode::CallDirect,
            Operands::CallDirect {
                ref_base: 0,
                scalar_base: 2,
                result: ResultSlot::Scalar(0),
                target,
            },
        );
    }
    for mut body in [caller, small, large] {
        body.emit(Opcode::ReturnScalar, Operands::A { a: 0 });
        fixture.body(body, vec![]);
    }
    let cancel = CancellationToken::default();
    let sealed = fixture.seal(&cancel);
    for policy in [CallPolicy::Canonical, CallPolicy::Inline] {
        let projected = project(&sealed, FunctionRef::new(0), policy, &cancel)
            .unwrap()
            .unwrap();
        let ops = &projected.blocks[0].instructions;
        let mut expanded = 0;
        let mut private = 0;
        let args = projected.arguments.unwrap();
        assert_eq!(args.operands.len(), 2 * 257);
        // Parameter 1 is unchanged. Each call replaces parameter 0, so its
        // old value and each preceding result must all have distinct IDs.
        let mut replaced = Vec::new();
        for (i, op) in ops.iter().enumerate() {
            let inputs = ScalarSnapshot {
                base: 2,
                count: 2,
                first: 2 * i as u32,
            };
            match op {
                JitInstruction::Inline(site) => {
                    assert_eq!(site.target, CallTarget::Current(1));
                    assert_eq!(site.args, InlineArgs::Snapshot(inputs));
                    expanded += 1;
                }
                JitInstruction::Direct(site) => {
                    assert_eq!(site.target, if i == 256 { 2 } else { 1 });
                    assert_eq!(site.pc, i * 4 + 2);
                    assert!(site.sources.is_empty());
                    assert_eq!(site.ends, [0, if i == 256 { 32770 } else { 2 }]);
                    assert_eq!(site.result, JitSlot::Scalar(0));
                    assert_eq!(
                        site.args,
                        CallArgs {
                            ref_base: 0,
                            roots: 0,
                            scalars: inputs
                        }
                    );
                    private += 1;
                }
                _ => panic!("unexpected call sequence {op:?}"),
            }
            let left = args.operands[2 * i];
            let right = args.operands[2 * i + 1];
            assert_eq!(args.values[left as usize], ScalarValue::Local(1));
            assert_eq!(args.values[right as usize], ScalarValue::Local(0));
            assert_eq!(left, args.operands[0]);
            replaced.push(right);
        }
        replaced.sort_unstable();
        replaced.dedup();
        assert_eq!(replaced.len(), 257);
        assert_eq!(args.values.len(), 258);
        match policy {
            CallPolicy::Canonical => assert_eq!(expanded, 0),
            CallPolicy::Inline => assert!(expanded > 0 && expanded < 256),
        }
        assert_eq!(expanded + private, 257);
    }
}

#[test]
fn jit_projection_uses_owner_native_signature_without_losing_scalar_self_tail() {
    let i32_ty = Ty::builtin(I32);
    let mut fixture = Fixture::new();
    fixture.native(0, "root_native", vec![], i32_ty.clone());
    fixture.native(1, "step", vec![i32_ty.clone()], i32_ty.clone());
    let mut body = fixture.script(1, "recur", vec![i32_ty.clone()], i32_ty.clone());
    body.scalars = vec![SlotType::Value(i32_ty)];
    body.max_out_scalars = 2;
    body.emit(Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    body.emit(
        Opcode::CallNative,
        Operands::CallNative {
            ref_base: 0,
            scalar_base: 2,
            result: ResultSlot::Scalar(0),
            import: 0,
        },
    );
    body.emit(Opcode::MoveToOutScalar, Operands::Ab { a: 1, b: 0 });
    body.emit(
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 1,
            result: ResultSlot::Scalar(0),
            target: 0,
        },
    );
    body.emit(Opcode::ReturnScalar, Operands::A { a: 0 });
    fixture.body(body, vec![]);

    let cancel = CancellationToken::default();
    let sealed = fixture.seal(&cancel);
    let body = project(&sealed, FunctionRef::new(0), CallPolicy::Canonical, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(body.outgoing_scalars, 2);
    let args = body.arguments.unwrap();
    assert_eq!(args.operands, [0, 1]);
    assert_eq!(
        args.values,
        [ScalarValue::Local(0), ScalarValue::Captured(ValueType::I32)]
    );
    assert_eq!(
        body.blocks[0].instructions,
        [
            JitInstruction::Call(CallSite {
                pc: 1,
                target: CallTarget::Native(0),
                args: CallArgs {
                    ref_base: 0,
                    roots: 0,
                    scalars: ScalarSnapshot {
                        base: 2,
                        first: 0,
                        count: 1
                    }
                },
                self_tail: false,
                result: JitSlot::Scalar(0)
            }),
            JitInstruction::Stage {
                pc: 3,
                value: 1,
                src: 0
            },
            JitInstruction::Call(CallSite {
                pc: 4,
                target: CallTarget::Current(0),
                args: CallArgs {
                    ref_base: 0,
                    roots: 0,
                    scalars: ScalarSnapshot {
                        base: 1,
                        first: 1,
                        count: 1
                    }
                },
                self_tail: true,
                result: JitSlot::Scalar(0)
            }),
        ]
    );
    assert_eq!(
        body.blocks[0].terminator,
        ScalarTerminator::Return {
            pc: 6,
            value: JitSlot::Scalar(0)
        }
    );
}

#[test]
fn jit_projection_banks_native_and_closure_calls_and_loads_capture_prefix() {
    let [text, capture, arg] = [String, I32, I64].map(Ty::builtin);
    let mut fixture = Fixture::new();
    fixture.native(1, "step", vec![capture.clone()], capture.clone());
    let mut creator = fixture.script(
        1,
        "creator",
        vec![text.clone(), capture.clone(), arg.clone()],
        arg.clone(),
    );
    let owner = creator.identity.clone();
    let captures = vec![text.clone(), capture.clone()];
    let signature = Signature {
        params: vec![arg.clone()],
        result: arg.clone(),
    };
    let callable = Ty::new(TyKind::Function {
        params: signature.params.clone(),
        result: Box::new(arg.clone()),
    });
    creator.refs = [text.clone(), callable].map(SlotType::Value).into();
    creator.scalars = [capture.clone(), arg.clone()].map(SlotType::Value).into();
    creator.max_out_refs = 1;
    creator.max_out_scalars = 1;
    for (opcode, operands) in [
        (Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 }),
        (
            Opcode::CallNative,
            Operands::CallNative {
                ref_base: 0,
                scalar_base: 2,
                result: ResultSlot::Scalar(0),
                import: 0,
            },
        ),
        // Move order differs from the declared capture order.
        (Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 }),
        (Opcode::MoveToOutRef, Operands::Ab { a: 2, b: 0 }),
        (
            Opcode::MakeClosure,
            Operands::MakeClosure {
                ref_base: 2,
                scalar_base: 2,
                dst: 1,
                target: 1,
            },
        ),
        (Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 1 }),
        (
            Opcode::CallClosure,
            Operands::CallClosure {
                receiver: 1,
                ref_base: 0,
                scalar_base: 2,
                result: ResultSlot::Scalar(1),
            },
        ),
        (Opcode::ReturnScalar, Operands::A { a: 1 }),
    ] {
        creator.emit(opcode, operands);
    }
    fixture.body(creator, vec![]);

    let mut closure = CompactFunction {
        identity: ConcreteFunctionIdentity {
            declaration: DefinitionId::root(owner.declaration.module().clone()).unwrap(),
            generated: Some(
                GeneratedEntry::Closure {
                    owner: owner.into(),
                    site: 0,
                    kind: ClosureKind::Sync,
                }
                .into(),
            ),
            arguments: vec![],
        },
        signature,
        refs: vec![SlotType::Value(text)],
        scalars: [capture, arg].map(SlotType::Value).into(),
        max_out_refs: 0,
        max_out_scalars: 0,
        is_async: false,
        words: vec![],
        switches: vec![],
        interface_calls: vec![],
        debug: Default::default(),
    };
    closure.emit(Opcode::CaptureRef, Operands::A { a: 0 });
    closure.emit(Opcode::CaptureScalar, Operands::A { a: 0 });
    // Re-enter the first executable word with an updated value. The
    // capture declarations belong only to initial ingress.
    closure.emit(
        Opcode::JumpIfLtI32Imm,
        Operands::CompareBranchImm {
            lhs: 0,
            imm: 0,
            invert: false,
            offset: 4,
        },
    );
    closure.emit(Opcode::LoadImmI, Operands::Imm { dst: 0, imm: -1 });
    closure.emit(Opcode::JumpBack, Operands::Jump { offset: -3 });
    closure.emit(Opcode::ReturnScalar, Operands::A { a: 1 });
    fixture.body(closure, captures);

    let cancel = CancellationToken::default();
    let sealed = fixture.seal(&cancel);
    let operands = &sealed.flow(FunctionRef::new(0)).operands;
    assert_eq!(operands.arguments(4), Some([Root(0), Scalar(0)].as_slice()));
    assert_eq!(operands.operations[6].reads, [Some(Root(1)), None, None]);
    assert_eq!(operands.arguments(6), Some([Scalar(0)].as_slice()));
    let creator = project(&sealed, FunctionRef::new(0), CallPolicy::Canonical, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(
        creator.blocks[0].instructions,
        [
            JitInstruction::Call(CallSite {
                pc: 1,
                target: CallTarget::Native(0),
                args: CallArgs {
                    ref_base: 0,
                    roots: 0,
                    scalars: ScalarSnapshot {
                        first: 0,
                        base: 2,
                        count: 1
                    }
                },
                self_tail: false,
                result: JitSlot::Scalar(0)
            }),
            JitInstruction::CopyRoot { dst: 2, src: 0 },
            // String storage is opaque, but a closure needs a transitive
            // retention check for any capture graph.
            JitInstruction::Construct(Constructor {
                pc: 5,
                requires_host_check: true,
                dst: 1,
                kind: ConstructorKind::Closure(FunctionRef::new(1)),
                args: CallArgs {
                    ref_base: 2,
                    roots: 1,
                    scalars: ScalarSnapshot {
                        first: 1,
                        base: 2,
                        count: 1
                    }
                },
            }),
            JitInstruction::Direct(Box::new(DirectCall {
                pc: 8,
                target: 1,
                captures: Some(ClosureInputs {
                    receiver: 1,
                    refs: 1,
                    scalars: 1,
                    dispatch_tag: 0,
                }),
                args: CallArgs {
                    ref_base: 2,
                    roots: 0,
                    scalars: ScalarSnapshot {
                        first: 2,
                        base: 2,
                        count: 1
                    }
                },
                sources: Box::new([]),
                ends: [1, 2],
                consumed: [1, 2],
                extents: [1, 2],
                result: JitSlot::Scalar(1),
            })),
        ]
    );
    let args = creator.arguments.unwrap();
    assert_eq!(args.operands, [0, 1, 2]);
    assert_eq!(
        args.values,
        [
            ScalarValue::Local(0),
            ScalarValue::Local(0),
            ScalarValue::Local(1)
        ]
    );
    let closure = project(&sealed, FunctionRef::new(1), CallPolicy::Canonical, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(closure.param_count, 2);
    assert_eq!(closure.slots, [ValueType::I32, ValueType::I64]);
    let [entry, ret, back] = closure.blocks.as_slice() else {
        panic!("capture declarations must not form a projected block");
    };
    assert!(entry.instructions.is_empty());
    assert!(matches!(
        entry.terminator,
        ScalarTerminator::Branch { yes: 1, no: 2, .. }
    ));
    assert_eq!(
        back.instructions,
        [JitInstruction::Constant {
            dst: 0,
            bits: u64::MAX
        }]
    );
    assert_eq!(
        back.terminator,
        ScalarTerminator::Jump {
            target: 0,
            poll: Some(5)
        }
    );
    assert_eq!(
        ret.terminator,
        ScalarTerminator::Return {
            pc: 6,
            value: JitSlot::Scalar(1)
        }
    );
}

#[test]
fn jit_projection_supplies_staged_values_on_folded_and_residual_switch_edges() {
    let mut fixture = Fixture::new();
    let ty = Ty::builtin(I32);
    fixture.native(0, "sink", vec![ty.clone()], ty.clone());
    let mut body = fixture.script(0, "choose", vec![ty.clone()], ty.clone());
    body.scalars = vec![SlotType::Value(ty)];
    body.max_out_scalars = 2;
    body.switches.push(SwitchTable {
        default: 3,
        cases: [(0, 3), (1, 5), (100, 1), (101, 7), (102, 7)]
            .into_iter()
            .map(|(key, offset)| SwitchCase {
                choice: TypedConstant {
                    ty: I32,
                    value: ConstantOperand::I32(key),
                },
                offset,
            })
            .collect(),
    });
    // The two selected rows overwrite the local but keep the first
    // argument. Only key 100 replaces it, then enters the shared default
    // row. Keys 101 and 102 jump to the final join from the same residual
    // switch. All paths overwrite the local again before the call.
    for (opcode, operands) in [
        (Opcode::MoveToOutScalar, Operands::Ab { a: 1, b: 0 }),
        (Opcode::Switch, Operands::Index { reg: 0, index: 0 }),
        (Opcode::LoadImmI, Operands::Imm { dst: 0, imm: 23 }),
        (Opcode::MoveToOutScalar, Operands::Ab { a: 1, b: 0 }),
        (Opcode::LoadImmI, Operands::Imm { dst: 0, imm: 7 }),
        (Opcode::Jump, Operands::Jump { offset: 3 }),
        (Opcode::LoadImmI, Operands::Imm { dst: 0, imm: 9 }),
        (Opcode::Jump, Operands::Jump { offset: 1 }),
        (Opcode::LoadImmI, Operands::Imm { dst: 0, imm: 99 }),
        // The non-argument position dies at the same call.
        (Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 }),
        (
            Opcode::CallNative,
            Operands::CallNative {
                ref_base: 0,
                scalar_base: 1,
                result: ResultSlot::Scalar(0),
                import: 0,
            },
        ),
        // This local use receives its ID before the preceding join is
        // resolved, but must still occupy the second operand position.
        (Opcode::MoveToOutScalar, Operands::Ab { a: 1, b: 0 }),
        (
            Opcode::CallNative,
            Operands::CallNative {
                ref_base: 0,
                scalar_base: 1,
                result: ResultSlot::Scalar(0),
                import: 0,
            },
        ),
        (Opcode::ReturnScalar, Operands::A { a: 0 }),
    ] {
        body.emit(opcode, operands);
    }
    fixture.body(body, vec![]);
    let cancel = CancellationToken::default();
    let sealed = fixture.seal(&cancel);
    let body = project(&sealed, FunctionRef::new(0), CallPolicy::Inline, &cancel)
        .unwrap()
        .unwrap();
    let ScalarTerminator::Select(select) = &body.blocks[0].terminator else {
        panic!("expected folded switch");
    };
    let args = body.arguments.unwrap();
    let capture = |pc| {
        body.blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .find_map(|op| match *op {
                JitInstruction::Stage {
                    pc: origin, value, ..
                } if pc == origin => Some(value as u32),
                _ => None,
            })
            .expect("original or replacement argument")
    };
    let (first, other) = (capture(0), capture(3));
    assert_ne!(first, other);
    assert!(matches!(
        body.blocks[select.target].instructions.as_slice(),
        [
            JitInstruction::Constant { bits: 99, .. },
            JitInstruction::Call(CallSite {
                args: CallArgs {
                    scalars: ScalarSnapshot { first: 0, .. },
                    ..
                },
                ..
            }),
            JitInstruction::Call(CallSite {
                args: CallArgs {
                    scalars: ScalarSnapshot { first: 1, .. },
                    ..
                },
                ..
            })
        ]
    ));
    let [input, result] = args.operands[..] else {
        panic!("expected the staged input followed by the local result")
    };
    assert_eq!(args.values[result as usize], ScalarValue::Local(0));
    assert_eq!(
        args.values[input as usize],
        ScalarValue::Captured(ValueType::I32)
    );
    let ScalarTerminator::Switch { cases, default, .. } = &body.blocks[select.default].terminator
    else {
        panic!("expected residual switch");
    };
    let [(100, outlier), (101, a), (102, b)] = cases[..] else {
        panic!("missing outliers")
    };
    assert_eq!((a, b), (select.target, select.target));
    let merged = args
        .transfers
        .iter()
        .find(|edge| edge.to == *default as u32)
        .expect("the default merges two different arguments")
        .parameter;
    assert_ne!(merged, input);
    assert_eq!(
        args.values[merged as usize],
        ScalarValue::Captured(ValueType::I32)
    );
    let edge = |from: usize, to: usize, parameter, value| EdgeArgument {
        from: from as u32,
        to: to as u32,
        parameter,
        value,
    };
    assert_eq!(
        args.transfers,
        [
            edge(0, select.target, input, first),
            edge(*default, select.target, input, merged),
            edge(outlier, *default, merged, other),
            edge(select.default, *default, merged, first),
            edge(select.default, select.target, input, first),
        ]
    );
}

#[test]
fn projection_keeps_partial_root_staging_at_a_join_until_consumption() {
    let mut fixture = Fixture::new();
    let [flag, text] = [Bool, String].map(Ty::builtin);
    fixture.native(1, "ready", vec![], flag.clone());
    let mut inputs = vec![text.clone(), flag.clone()];
    fixture.native(1, "sink", inputs.clone(), flag.clone());
    inputs.push(flag.clone());
    let mut body = fixture.script(1, "probe", inputs, flag.clone());
    body.refs = vec![SlotType::Value(text)];
    body.scalars = vec![SlotType::Value(flag); 2];
    body.max_out_refs = 40;
    body.max_out_scalars = 2;
    body.emit(
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 0,
            offset: 2,
        },
    );
    body.emit(Opcode::MoveToOutRef, Operands::Ab { a: 33, b: 0 });
    // Zero actual arguments still consume all staged roots.
    body.emit(
        Opcode::CallNative,
        Operands::CallNative {
            ref_base: 0,
            scalar_base: 0,
            result: ResultSlot::Scalar(0),
            import: 0,
        },
    );
    body.emit(Opcode::Jump, Operands::Jump { offset: 1 });
    // The root precedes the scalar in the native signature. It must
    // neither consume an operand ID nor shift the joined value's ID.
    body.emit(Opcode::MoveToOutScalar, Operands::Ab { a: 3, b: 0 });
    body.emit(
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 0,
            offset: 2,
        },
    );
    body.emit(Opcode::MoveToOutScalar, Operands::Ab { a: 3, b: 1 });
    body.emit(Opcode::MoveToOutRef, Operands::Ab { a: 1, b: 0 });
    body.emit(
        Opcode::CallNative,
        Operands::CallNative {
            ref_base: 1,
            scalar_base: 3,
            result: ResultSlot::Scalar(0),
            import: 1,
        },
    );
    body.emit(Opcode::ReturnScalar, Operands::A { a: 0 });
    fixture.body(body, vec![]);
    let cancel = CancellationToken::default();
    let sealed = fixture.seal(&cancel);
    let projected = project(&sealed, FunctionRef::new(0), CallPolicy::Canonical, &cancel)
        .unwrap()
        .unwrap();
    let args = projected.arguments.unwrap();
    let [input] = args.operands[..] else {
        panic!("expected one joined scalar");
    };
    assert_eq!(
        args.values[input as usize],
        ScalarValue::Captured(ValueType::Bool)
    );
    let mut joined = false;
    let mut seen = Vec::new();
    for (index, block) in projected.blocks.iter().enumerate() {
        for op in &block.instructions {
            if let JitInstruction::Stage { pc, value, src } = *op {
                seen.push((pc, src, index, value));
            }
        }
        if matches!(
            block.instructions.first(),
            Some(JitInstruction::Call(CallSite {
                pc: 2,
                args: CallArgs {
                    roots: 0,
                    scalars: ScalarSnapshot { count: 0, .. },
                    ..
                },
                ..
            }))
        ) {
            assert_eq!(block.staged_entry, 33);
            joined = true;
        } else {
            assert_eq!(block.staged_entry, 0);
        }
    }
    assert!(joined);
    let [(5, 0, left, a), (7, 1, right, b)] = seen[..] else {
        panic!("expected both scalar moves");
    };
    assert_ne!(a, b);
    let ScalarTerminator::Branch { yes, no, .. } = projected.blocks[left].terminator else {
        panic!("expected conditional replacement")
    };
    assert_eq!(no, right);
    let edge = |from: usize, value: usize| EdgeArgument {
        from: from as u32,
        to: yes as u32,
        parameter: input,
        value: value as u32,
    };
    assert_eq!(args.transfers, [edge(left, a), edge(right, b)]);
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
        ],
        text.clone(),
    );
    body.refs = vec![SlotType::Value(array); 8];
    body.refs[1] = SlotType::Value(text);
    body.scalars = [I32, Bool, U64, U64]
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
    body.emit(Opcode::LoadImmI, Operands::Imm { dst: 2, imm: 1 });
    body.emit(Opcode::MoveScalar, Operands::Ab { a: 3, b: 2 });
    body.emit(Opcode::LoadConst, Operands::Index { reg: 2, index: 0 });
    body.emit(Opcode::ArrayRepeatRef, Operands::Abc { a: 3, b: 1, c: 3 });
    body.emit(Opcode::ArrayRepeatRef, Operands::Abc { a: 4, b: 1, c: 2 });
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
    for a in [0, 2, 5, 6, 3, 0] {
        body.emit(Opcode::ArrayGetRef, Operands::Abc { a, b: 0, c: 1 });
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
    body.emit(Opcode::JumpBack, Operands::Jump { offset: -5 });
    body.emit(Opcode::ReturnRef, Operands::A { a: 1 });
    // A dead write must not disqualify r2.
    body.emit(Opcode::MoveRef, Operands::Ab { a: 2, b: 4 });
    body.emit(Opcode::ReturnRef, Operands::A { a: 1 });
    fixture.body(body, vec![]);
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
    let body = project(&sealed, FunctionRef::new(0), CallPolicy::Inline, &cancel)
        .unwrap()
        .unwrap();
    assert!(matches!(
        body.blocks[0].instructions.first(),
        Some(JitInstruction::Construct(Constructor {
            pc: 0,
            requires_host_check: false,
            dst: 0,
            kind: ConstructorKind::RefArray,
            args: CallArgs {
                ref_base: 1,
                roots: 1,
                scalars: ScalarSnapshot {
                    first: 0,
                    base: 0,
                    count: 0
                }
            },
        }))
    ));
    let concat = code[ordinal].start_pc;
    assert!(
        body.blocks[0]
            .instructions
            .contains(&JitInstruction::Effect {
                pc: concat,
                inputs: [None, None],
                output: None
            })
    );
    let bindings = body
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter_map(|op| match op {
            JitInstruction::BindArrayLength { root, length } => Some((*root, *length)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(bindings, [(2, ScalarOperand::Immediate(1))]);
    // r0 is overwritten before its first read. At its second use the
    // back edge can supply an empty array. Both inputs of r3 have one
    // element. r5 changes from the wide to the short copy. r6 takes
    // the temporary made by StrConcatN.
    let uses = body
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|op| match op {
            JitInstruction::Array {
                receiver, bounds, ..
            } => Some((*receiver, *bounds)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        uses,
        [
            (5, ArrayBounds::Dynamic),
            (0, ArrayBounds::Exact(1)),
            (2, ArrayBounds::Exact(1)),
            (5, ArrayBounds::Exact(1)),
            (6, ArrayBounds::Exact(1)),
            (3, ArrayBounds::Exact(1)),
            (0, ArrayBounds::Dynamic)
        ]
    );
    let canonical = project(&sealed, FunctionRef::new(0), CallPolicy::Canonical, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(canonical, body);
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
    fixture.body(body, vec![]);
    let cancel = CancellationToken::default();
    let sealed = fixture.seal(&cancel);
    let body = project(&sealed, FunctionRef::new(0), CallPolicy::Inline, &cancel)
        .unwrap()
        .unwrap();
    let bounds = body
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|op| match op {
            JitInstruction::Array { bounds, .. } => Some(*bounds),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(bounds, [ArrayBounds::Dynamic, ArrayBounds::InRange]);
}

#[test]
fn jit_projection_effects_use_locals_not_receivers_metadata_or_windows() {
    let r = Some(Root(2));
    let s = Some(Scalar(3));
    let other = Some(Scalar(5));
    let empty = [None; 2];
    for (opcode, reads, write, inputs, output) in [
        (
            Opcode::HostSetFieldScalar,
            [r, s, None],
            None,
            [Some(3), None],
            None,
        ),
        (
            Opcode::HostGetFieldScalar,
            [r, None, None],
            s,
            empty,
            Some(3),
        ),
        (
            Opcode::HostSetFieldRef,
            [r, Some(Root(3)), None],
            None,
            empty,
            None,
        ),
        (
            Opcode::HostGetFieldRef,
            [r, None, None],
            Some(Root(3)),
            empty,
            None,
        ),
        (
            Opcode::StoreStaticScalar,
            [other, None, None],
            None,
            [Some(5), None],
            None,
        ),
        (Opcode::LoadStaticScalar, [None; 3], other, empty, Some(5)),
        (Opcode::StoreStaticRef, [r, None, None], None, empty, None),
        (
            Opcode::MakeInterface,
            [Some(Scalar(2)), None, None],
            Some(Root(1)),
            [Some(2), None],
            None,
        ),
        (
            Opcode::MakeInterface,
            [r, None, None],
            Some(Root(1)),
            empty,
            None,
        ),
        (
            Opcode::UpcastInterface,
            [r, None, None],
            Some(Root(1)),
            empty,
            None,
        ),
        (
            Opcode::StringPartsJoin,
            [r, Some(Root(3)), None],
            Some(Root(1)),
            empty,
            None,
        ),
        (Opcode::MakeRange, [None, s, None], r, [None, Some(3)], None),
        (
            Opcode::ArraySetScalar,
            [r, s, other],
            None,
            [Some(3), Some(5)],
            None,
        ),
    ] {
        let operation = Operation {
            reads,
            write,
            temporary: None,
            outgoing: Outgoing::Unchanged,
        };
        assert!(frame_effect(opcode), "{opcode:?}");
        assert_eq!(
            effect(19, &operation),
            JitInstruction::Effect {
                pc: 19,
                inputs,
                output
            },
            "{opcode:?}"
        );
    }
}

struct Fixture(CompactProgram);

impl Fixture {
    fn new() -> Self {
        let mut modules = ["root", "owner"].map(|name| CompactModule {
            identity: ModuleIdentity::single_file(name),
            dependencies: vec![],
            contract: Default::default(),
            external_types: vec![],
            structures: vec![],
            enumerations: vec![],
            constants: vec![],
            statics: vec![],
            vtables: vec![],
            native_imports: vec![],
            host_fields: vec![],
        });
        modules[0].dependencies.push(ModuleRef::new(1));
        Self(CompactProgram {
            overflow: Default::default(),
            root: ModuleRef::new(0),
            modules: modules.into(),
            functions: vec![],
            exports: Default::default(),
            source_manifest: None,
            update_evidence: UpdateEvidence {
                source_manifest: None,
                sources: vec![],
                bodies: vec![],
                initializers: vec![],
                targets: vec![],
                selections: vec![],
            },
        })
    }

    fn declare(
        &mut self,
        module: usize,
        name: &str,
        signature: &Signature,
        native: bool,
    ) -> ConcreteFunctionIdentity {
        let module = &mut self.0.modules[module];
        let declaration = DefinitionId::root(module.identity.clone())
            .unwrap()
            .child(DefinitionKind::Function, name, 0)
            .unwrap();
        let function = FnDecl {
            signature: FnSignatureCore {
                name: name.into(),
                generic_params: vec![],
                bounds: vec![],
                params: signature
                    .params
                    .iter()
                    .enumerate()
                    .map(|(index, ty)| Param {
                        name: format!("arg{index}"),
                        ty: ty.clone(),
                        mutable: false,
                    })
                    .collect(),
                return_type: signature.result.clone(),
            },
            implementation: if native {
                CallableImplementation::Native(declaration.clone())
            } else {
                CallableImplementation::Script
            },
            host_policy: None,
            method_policy: Default::default(),
        };
        module.contract.named_declarations.push(NamedDeclaration {
            declaration: declaration.clone(),
            visibility: Visibility::Private,
            ambiguous_local_body: None,
            contract: NamedContract::Function(function.clone()),
        });
        let instance = ConcreteFunctionIdentity {
            declaration: declaration.clone(),
            arguments: vec![],
            generated: None,
        };
        if native {
            module.contract.native_declarations.push(NativeDeclaration {
                declaration: declaration.clone(),
                function,
                callable_requirements: vec![],
                concrete_result: None,
            });
            module.native_imports.push(NativeImport {
                instance: instance.clone(),
                binding: declaration.clone(),
                signature: signature.clone(),
                receiver_access: None,
                result_adapter: None,
                requirements: vec![],
                callables: vec![],
            });
        }
        self.0.update_evidence.sources.push(SourceRecord {
            declaration,
            tokens: vec![],
            inputs: vec![],
            calls: vec![],
            bodies: vec![],
        });
        instance
    }

    fn native(&mut self, module: usize, name: &str, params: Vec<Ty>, result: Ty) {
        self.declare(module, name, &Signature { params, result }, true);
    }

    fn script(
        &mut self,
        module: usize,
        name: &str,
        params: Vec<Ty>,
        result: Ty,
    ) -> CompactFunction {
        let signature = Signature { params, result };
        CompactFunction {
            identity: self.declare(module, name, &signature, false),
            signature,
            refs: vec![],
            scalars: vec![],
            max_out_refs: 0,
            max_out_scalars: 0,
            is_async: false,
            words: vec![],
            switches: vec![],
            interface_calls: vec![],
            debug: Default::default(),
        }
    }

    fn body(&mut self, body: CompactFunction, captures: Vec<Ty>) {
        let evidence = &mut self.0.update_evidence;
        let origin = &body.identity;
        let owner = origin.enclosing().unwrap_or(origin);
        evidence
            .sources
            .iter_mut()
            .find(|source| source.declaration == owner.declaration)
            .unwrap()
            .bodies
            .push(origin.clone());
        let mut signature = body.signature.clone();
        signature.params.splice(..0, captures.iter().cloned());
        evidence.bodies.push(BodyRecord {
            requirement: BodyRequirement {
                origin: origin.clone(),
                calls: vec![],
            },
            classification: origin.enclosing().map_or_else(
                || BodyClassification::Named(origin.declaration.clone()),
                |owner| BodyClassification::Closure(owner.clone()),
            ),
            signature,
            captures,
            initializer_code: None,
            actual_format: 0,
            actual_instructions: vec![],
        });
        self.0.functions.push(body);
    }

    fn seal(mut self, cancel: &CancellationToken) -> VerifiedCompactProgram {
        project_evidence(&mut self.0, cancel).unwrap();
        VerifiedCompactProgram::new(self.0, cancel).unwrap()
    }
}

impl CompactFunction {
    fn emit(&mut self, opcode: Opcode, operands: Operands) {
        let pc = self.words.len() as u32;
        self.words
            .extend_from_slice(encode(opcode, operands).unwrap().as_words());
        self.debug.origins.push(PcOrigin {
            pc,
            origin: Origin::Synthetic,
        });
    }
}
