mod arrays;

use super::{CallPolicy, effect, frame_effect, project};
use crate::{
    evidence::project_evidence,
    program::{
        CompactFunction, CompactModule, CompactProgram, ConstantOperand, ModuleRef, Origin,
        PcOrigin, SwitchCase, SwitchTable, TypedConstant,
    },
    verify::{
        VerifiedCompactProgram,
        operands::{
            Operation, Outgoing,
            Slot::{Root, Scalar},
        },
    },
    word::{Opcode, Operands, ResultSlot, encode},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    abi::{
        native_call::EXECUTION_CANCELLATION,
        representation::{SlotType, ValueType},
    },
    declarations::{FnDecl, NativeDeclaration, callable::CallableImplementation},
    exec_types::{
        ClosureKind, ConcreteFunctionIdentity, GeneratedEntry,
        named::{NamedContract, NamedDeclaration},
    },
    ids::FunctionRef,
    jit::{
        BlockParams, CallArgs, CallSite, CallTarget, ClosureInputs, Constructor, ConstructorKind,
        DirectCall, Home, InlineArgs, JitBody, JitInstruction, JitSlot, JumpKind, ScalarCondition,
        ScalarOperand, ScalarSnapshot, ScalarTerminator,
    },
    native_import::NativeImport,
    roots::Point,
    updates::{BodyClassification, BodyRecord, BodyRequirement, SourceRecord, UpdateEvidence},
};
use kagari_types::{
    callable::Signature,
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType::{Bool, I32, I64, String},
    ty::{Ty, TyKind},
    visibility::Visibility,
};

// Each join here has one demanded scalar. Keep all its predecessors,
// including the implicit ABI entry and the distinct residual switch.
fn scalar_edges(body: &JitBody) -> Vec<(usize, u32, u32, u32)> {
    let mut edges = Vec::new();
    for (to, block) in body.blocks.iter().enumerate() {
        let Some(join) = block.parameters.get(&body.ssa.joins) else {
            continue;
        };
        let mut parameters = join.parameters();
        let parameter = parameters.next().expect("one block parameter");
        assert_eq!(parameters.next(), None);
        for &from in join.predecessors() {
            let mut args = join.inputs(from).expect("incoming arguments");
            let (id, value) = args.next().unwrap();
            assert_eq!(id, parameter);
            assert_eq!(args.next(), None);
            edges.push((to, from, id, value));
        }
    }
    edges
}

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
    // Repeat a leaf beyond the poll-aware substitution budget, then call
    // a body whose cold outgoing window exceeds packed admission capacity.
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
    for (target, extent) in [(1, 2), (2, 32770)] {
        let body = project(
            &sealed,
            FunctionRef::new(target),
            CallPolicy::Canonical,
            &cancel,
        )
        .unwrap()
        .unwrap();
        assert_eq!(body.slots.len() + body.outgoing_scalars, extent);
        assert!(!body.banked());
    }
    for policy in [CallPolicy::Canonical, CallPolicy::Inline] {
        let projected = project(&sealed, FunctionRef::new(0), policy, &cancel)
            .unwrap()
            .unwrap();
        let ops = &projected.blocks[0].instructions;
        let mut expanded = 0;
        let mut private = 0;
        let args = projected.ssa;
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
                    assert!(!site.args.deferred);
                    assert!(site.args.deferred_roots(&args.operands).is_empty());
                    assert_eq!(site.result, JitSlot::Scalar(i as u32 + 2));
                    assert_eq!(
                        site.args,
                        CallArgs {
                            deferred: false,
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
            assert_eq!(args.homes[left as usize], Home::Scalar(1));
            assert_eq!(args.homes[right as usize], Home::Scalar(0));
            assert_eq!(left, 1);
            assert_eq!(right, if i == 0 { 0 } else { i as u32 + 1 });
            replaced.push(right);
        }
        replaced.sort_unstable();
        replaced.dedup();
        assert_eq!(replaced.len(), 257);
        assert_eq!(args.homes.len(), 259);
        if EXECUTION_CANCELLATION && policy == CallPolicy::Inline {
            assert!(expanded > 0 && expanded < 256);
        } else {
            assert_eq!(expanded, 0);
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
    let args = body.ssa;
    assert_eq!(args.operands[..], [0, 1]);
    assert_eq!(args.homes[..], [Home::Scalar(0); 3]);
    assert_eq!(
        body.blocks[0].instructions,
        [
            JitInstruction::Call(CallSite {
                pc: 1,
                target: CallTarget::Native(0),
                args: CallArgs {
                    deferred: false,
                    ref_base: 0,
                    roots: 0,
                    scalars: ScalarSnapshot {
                        base: 2,
                        first: 0,
                        count: 1
                    }
                },
                self_tail: false,
                result: JitSlot::Scalar(1)
            }),
            JitInstruction::Call(CallSite {
                pc: 4,
                target: CallTarget::Current(0),
                args: CallArgs {
                    deferred: false,
                    ref_base: 0,
                    roots: 0,
                    scalars: ScalarSnapshot {
                        base: 1,
                        first: 1,
                        count: 1
                    }
                },
                self_tail: true,
                result: JitSlot::Scalar(2)
            }),
        ]
    );
    assert_eq!(
        body.blocks[0].terminator,
        ScalarTerminator::Return {
            pc: 6,
            value: JitSlot::Scalar(2)
        }
    );
}

#[test]
fn pending_calls_preserve_loop_inputs_and_drop_replaced_destinations() {
    let mut fixture = Fixture::new();
    let text = Ty::builtin(String);
    let boolean = Ty::builtin(Bool);
    let mut caller = fixture.script(
        0,
        "caller",
        vec![text.clone(), boolean.clone()],
        text.clone(),
    );
    caller.refs = vec![SlotType::Value(text.clone()); 66];
    caller.scalars = vec![SlotType::Value(boolean)];
    caller.max_out_refs = 1;
    let mut identity = fixture.script(0, "identity", vec![text.clone()], text.clone());
    identity.refs = vec![SlotType::Value(text)];
    identity.emit(Opcode::ReturnRef, Operands::A { a: 0 });

    let call = |body: &mut CompactFunction, source, dest| {
        body.emit(Opcode::MoveToOutRef, Operands::Ab { a: 66, b: source });
        let pc = body.words.len() as u32;
        body.emit(
            Opcode::CallDirect,
            Operands::CallDirect {
                ref_base: 66,
                scalar_base: 0,
                result: ResultSlot::Ref(dest),
                target: 1,
            },
        );
        pc
    };
    caller.emit(Opcode::MoveRef, Operands::Ab { a: 64, b: 0 });
    let head = caller.words.len();
    let first = call(&mut caller, 64, 65);
    let second = call(&mut caller, 0, 1);
    caller.emit(
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 0,
            offset: 2,
        },
    );
    let offset = head as i64 - caller.words.len() as i64;
    caller.emit(Opcode::JumpBack, Operands::Jump { offset });
    let last = call(&mut caller, 65, 1);
    caller.emit(Opcode::ReturnRef, Operands::A { a: 1 });
    fixture.body(caller, vec![]);
    fixture.body(identity, vec![]);
    let cancel = CancellationToken::default();
    let sealed = fixture.seal(&cancel);
    let projected = project(&sealed, FunctionRef::new(0), CallPolicy::Canonical, &cancel)
        .unwrap()
        .unwrap();
    let roots = projected.ssa.local_roots.unwrap().map;
    // Slot 64 survives only via the back edge. Slot 65 survives the
    // second call via the exit edge. The final return reads the new 1.
    assert_eq!(
        roots.masks(Point::suspended(first)).collect::<Vec<_>>(),
        [1, 1]
    );
    assert_eq!(
        roots.masks(Point::suspended(second)).collect::<Vec<_>>(),
        [1, 3]
    );
    assert_eq!(
        roots.masks(Point::suspended(last)).collect::<Vec<_>>(),
        [0, 0]
    );
    // Reload the first result even across the lane boundary. The next
    // call's result is overwritten on both paths before any read.
    assert_eq!(roots.masks(Point::after(first)).collect::<Vec<_>>(), [1, 3]);
    assert_eq!(
        roots.masks(Point::after(second)).collect::<Vec<_>>(),
        [1, 3]
    );
    assert_eq!(roots.masks(Point::after(last)).collect::<Vec<_>>(), [2, 0]);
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
    let arguments = |index: usize| {
        let Outgoing::Consume { id, .. } = operands.operations[index].outgoing else {
            panic!("expected outgoing arguments");
        };
        operands.window(id).1
    };
    assert_eq!(arguments(4), [Root(0), Scalar(0)]);
    assert_eq!(operands.operations[6].reads, [Some(Root(1)), None, None]);
    assert_eq!(arguments(6), [Scalar(0)]);
    let creator = project(&sealed, FunctionRef::new(0), CallPolicy::Canonical, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!((creator.param_count, creator.ref_count), (2, 1));
    // The capture belongs to the input snapshot by construction time.
    // The closure receiver stays live until its target owns the call.
    let code = sealed.instructions(FunctionRef::new(0)).unwrap();
    let roots = &creator.ssa.local_roots.as_ref().unwrap().map;
    let at = |ordinal: usize| code[ordinal].start_pc as u32;
    assert_eq!(roots.masks(Point::before(at(1))).next(), Some(1));
    assert_eq!(roots.masks(Point::before(at(4))).next(), Some(0));
    assert_eq!(roots.masks(Point::before(at(6))).next(), Some(2));
    assert_eq!(roots.masks(Point::suspended(at(6))).next(), Some(0));
    let text = creator.param_count as u32;
    let [0, updated, captured, 1] = creator.ssa.operands[..] else {
        panic!("expected the native result and the text capture before the closure argument");
    };
    let JitInstruction::Construct(Constructor {
        dst: callable,
        args,
        ..
    }) = creator.blocks[0].instructions[1]
    else {
        panic!("expected a closure producer");
    };
    assert_eq!(captured, text);
    assert_eq!(args.root_values(&creator.ssa.operands), [text]);
    let ScalarTerminator::Return {
        value: JitSlot::Scalar(result),
        ..
    } = creator.blocks[0].terminator
    else {
        panic!("expected the generated call result");
    };
    assert_eq!(creator.ssa.homes.len(), 6);
    assert_eq!(
        [0, 1, updated, result].map(|id| creator.ssa.homes[id as usize]),
        [0, 1, 0, 1].map(Home::Scalar)
    );
    assert_ne!(updated, 0);
    assert_ne!(result, 1);
    assert_eq!(
        [text, callable].map(|id| creator.ssa.homes[id as usize]),
        [Home::Root(0), Home::Root(1)]
    );
    assert_eq!(
        creator.blocks[0].instructions,
        [
            JitInstruction::Call(CallSite {
                pc: 1,
                target: CallTarget::Native(0),
                args: CallArgs {
                    deferred: false,
                    ref_base: 0,
                    roots: 0,
                    scalars: ScalarSnapshot {
                        first: 0,
                        base: 2,
                        count: 1
                    }
                },
                self_tail: false,
                result: JitSlot::Scalar(updated)
            }),
            // String storage is opaque, but a closure needs a transitive
            // retention check for any capture graph.
            JitInstruction::Construct(Constructor {
                pc: 5,
                requires_host_check: true,
                dst: callable,
                kind: ConstructorKind::Closure(FunctionRef::new(1)),
                args: CallArgs {
                    deferred: true,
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
                scalar_receiver: false,
                slot: None,
                pc: 8,
                target: 1,
                captures: Some(ClosureInputs {
                    receiver: callable,
                    refs: 1,
                    scalars: 1,
                    dispatch_tag: 0,
                }),
                args: CallArgs {
                    deferred: false,
                    ref_base: 2,
                    roots: 0,
                    scalars: ScalarSnapshot {
                        first: 3,
                        base: 2,
                        count: 1
                    }
                },
                result: JitSlot::Scalar(result),
            })),
        ]
    );
    let closure = project(&sealed, FunctionRef::new(1), CallPolicy::Canonical, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!((closure.param_count, closure.ref_count), (2, 1));
    assert_eq!(closure.ssa.homes[2], Home::Root(0));
    assert_eq!(closure.slots, [ValueType::I32, ValueType::I64]);
    let [entry, ret, back] = closure.blocks.as_slice() else {
        panic!("capture declarations must not form a projected block");
    };
    assert!(entry.instructions.is_empty());
    let ScalarTerminator::Branch {
        condition:
            ScalarCondition::LessI32 {
                lhs,
                rhs: ScalarOperand::Immediate(0),
            },
        yes: 1,
        no: 2,
    } = entry.terminator
    else {
        panic!("expected the loop header to test the updated capture")
    };
    let [
        JitInstruction::Constant {
            dst,
            bits: u64::MAX,
        },
    ] = back.instructions[..]
    else {
        panic!("expected the replacement capture")
    };
    assert_ne!(lhs, 0);
    assert_ne!(lhs, dst);
    assert_eq!(closure.ssa.homes[lhs as usize], Home::Scalar(0));
    assert_eq!(closure.ssa.homes[dst as usize], Home::Scalar(0));
    assert_eq!(
        scalar_edges(&closure),
        [(0, 2, lhs, dst), (0, BlockParams::ENTRY, lhs, 0)]
    );
    assert_eq!(
        back.terminator,
        ScalarTerminator::Jump {
            target: 0,
            kind: JumpKind::BackEdge(5)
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
    let args = &body.ssa;
    let first = 0;
    let other = body
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .find_map(|op| match *op {
            JitInstruction::Constant { bits: 23, dst } => Some(dst),
            _ => None,
        })
        .expect("replacement scalar");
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
    let JitInstruction::Call(site) = &body.blocks[select.target].instructions[1] else {
        panic!("expected the first call")
    };
    assert_eq!(site.result, JitSlot::Scalar(result));
    assert_eq!(args.homes[result as usize], Home::Scalar(0));
    assert_eq!(args.homes[input as usize], Home::Scalar(0));
    assert_ne!(input, result);
    let ScalarTerminator::Switch { cases, default, .. } = &body.blocks[select.default].terminator
    else {
        panic!("expected residual switch");
    };
    let [(100, outlier), (101, a), (102, b)] = cases[..] else {
        panic!("missing outliers")
    };
    assert_eq!((a, b), (select.target, select.target));
    let merged = body.blocks[*default]
        .parameters
        .get(&args.joins)
        .expect("the default merges two different arguments")
        .parameters()
        .next()
        .unwrap();
    assert_ne!(merged, input);
    assert_eq!(args.homes[merged as usize], Home::Scalar(0));
    assert_eq!(
        scalar_edges(&body),
        [
            (*default, outlier as u32, merged, other),
            (*default, select.default as u32, merged, first),
            (select.target, 0, input, first),
            (select.target, *default as u32, input, merged),
            (select.target, select.default as u32, input, first),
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
    fixture.0.modules[1].constants.push(TypedConstant {
        ty: String,
        value: ConstantOperand::Str("replacement".into()),
    });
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
    // Stage the ingress root before replacing its source. Only the
    // fallthrough path stages the new value and the other scalar.
    body.emit(Opcode::MoveToOutScalar, Operands::Ab { a: 3, b: 0 });
    body.emit(Opcode::MoveToOutRef, Operands::Ab { a: 1, b: 0 });
    body.emit(Opcode::LoadString, Operands::Index { reg: 0, index: 0 });
    body.emit(
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 0,
            offset: 3,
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
    let args = &projected.ssa;
    // The native signature is (String, Bool), the bank order is scalar then root.
    let [input, root] = args.operands[..] else {
        panic!("expected both window arguments");
    };
    let Home::Scalar(slot) = args.homes[input as usize] else {
        panic!("expected the scalar window's declaration");
    };
    assert_eq!(projected.slots[slot as usize], ValueType::Bool);
    assert_eq!((projected.param_count, projected.ref_count), (2, 1));
    let original = projected.param_count as u32;
    assert_eq!(args.homes[root as usize], Home::RootWindow(0));
    let blocks = &projected.blocks;
    let ScalarTerminator::Branch {
        yes: ready,
        no: partial,
        ..
    } = blocks[0].terminator
    else {
        panic!("expected the optional high root");
    };
    assert_eq!(
        blocks[partial].instructions,
        [JitInstruction::StageRoot {
            dst: 33,
            src: original
        }]
    );
    let [JitInstruction::Call(call)] = blocks[ready].instructions[..] else {
        panic!("expected the zero-argument call");
    };
    assert_eq!(
        (call.pc, call.args.roots, call.args.scalars.count),
        (2, 0, 0)
    );
    assert!(call.args.root_values(&args.operands).is_empty());
    let ScalarTerminator::Jump {
        target: left,
        kind: JumpKind::Forward,
    } = blocks[ready].terminator
    else {
        panic!("missing jump")
    };
    let a = call.scalar_result().unwrap();
    let b = 1;
    let ScalarTerminator::Branch {
        condition: ScalarCondition::Truthy(flag),
        yes,
        no: right,
    } = blocks[left].terminator
    else {
        panic!("expected conditional replacement")
    };
    assert_eq!(flag, a);
    assert_ne!(a, b);
    assert!(![a, b].contains(&input));
    let [
        JitInstruction::StageRoot { dst: 1, src },
        JitInstruction::Literal {
            dst: replacement, ..
        },
    ] = blocks[left].instructions[..]
    else {
        panic!("expected the original root to be staged before its overwrite");
    };
    assert_eq!(src, original);
    assert_ne!(original, replacement);
    assert_eq!(args.homes[replacement as usize], Home::Root(0));
    assert_eq!(
        blocks[right].instructions,
        [JitInstruction::StageRoot {
            dst: 1,
            src: replacement
        }]
    );
    assert_eq!(
        [0, partial, ready, left, right, yes].map(|id| blocks[id].staged_entry),
        [0, 0, 33, 0, 1, 1]
    );
    let [JitInstruction::Call(sink)] = blocks[yes].instructions[..] else {
        panic!("expected the call to consume the merged window");
    };
    assert_eq!(
        sink.args,
        CallArgs {
            deferred: false,
            ref_base: 1,
            roots: 1,
            scalars: ScalarSnapshot {
                first: 0,
                base: 3,
                count: 1
            },
        }
    );
    assert_eq!(sink.args.root_values(&args.operands), [root]);
    let join = blocks[yes]
        .parameters
        .get(&args.joins)
        .expect("mixed window join");
    assert_eq!(args.joins.len(), 1);
    assert_eq!(join.predecessors(), [left as u32, right as u32]);
    for (from, scalar, text) in [(left, a, original), (right, b, replacement)] {
        let values = join.inputs(from as u32).unwrap().collect::<Vec<_>>();
        assert_eq!(values.len(), 2);
        assert!(values.contains(&(input, scalar)));
        assert!(values.contains(&(root, text)));
    }
}

#[test]
fn jit_projection_effects_keep_typed_local_roles_and_missing_inputs() {
    let root = Some(Root(2));
    let scalar = Some(Scalar(3));
    let other = Some(Scalar(5));
    let r = JitSlot::Root(2);
    let s = JitSlot::Scalar(3);
    let t = JitSlot::Scalar(5);
    let empty = JitSlot::Empty;
    for (opcode, reads, write, inputs, output) in [
        (
            Opcode::HostSetFieldScalar,
            [root, scalar, None],
            None,
            [r, s, empty],
            empty,
        ),
        (
            Opcode::HostGetFieldScalar,
            [root, None, None],
            scalar,
            [r, empty, empty],
            s,
        ),
        (
            Opcode::HostSetFieldRef,
            [root, Some(Root(3)), None],
            None,
            [r, JitSlot::Root(3), empty],
            empty,
        ),
        (
            Opcode::HostGetFieldRef,
            [root, None, None],
            Some(Root(3)),
            [r, empty, empty],
            JitSlot::Root(3),
        ),
        (
            Opcode::StoreStaticScalar,
            [other, None, None],
            None,
            [t, empty, empty],
            empty,
        ),
        (Opcode::LoadStaticScalar, [None; 3], other, [empty; 3], t),
        (
            Opcode::StoreStaticRef,
            [root, None, None],
            None,
            [r, empty, empty],
            empty,
        ),
        (
            Opcode::MakeInterface,
            [Some(Scalar(2)), None, None],
            Some(Root(1)),
            [JitSlot::Scalar(2), empty, empty],
            JitSlot::Root(1),
        ),
        (
            Opcode::MakeInterface,
            [root, None, None],
            Some(Root(1)),
            [r, empty, empty],
            JitSlot::Root(1),
        ),
        (
            Opcode::UpcastInterface,
            [root, None, None],
            Some(Root(1)),
            [r, empty, empty],
            JitSlot::Root(1),
        ),
        (
            Opcode::StringPartsJoin,
            [root, Some(Root(3)), None],
            Some(Root(1)),
            [r, JitSlot::Root(3), empty],
            JitSlot::Root(1),
        ),
        (
            Opcode::MakeRange,
            [None, scalar, None],
            root,
            [empty, s, empty],
            r,
        ),
        (
            Opcode::ArraySetScalar,
            [root, scalar, other],
            None,
            [r, s, t],
            empty,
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
                output,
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
