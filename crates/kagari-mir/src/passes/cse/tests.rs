use super::apply;
use crate::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope, MirLocalDebugInfo},
    function::{BasicBlock, MirFunction, MirLocal, MirModule, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{Constant, Instruction as I, MirValue, Terminator as T},
    passes::{Work, compaction, dead},
    verify::{MirVerificationErrorKind as Error, VerifiedMirModule, verify_mir},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_exec::{
    abi::representation::builtin_representation, exec_types::ConcreteFunctionIdentity,
    operations::BinaryOp, slots::SemanticSlots,
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

fn value(index: usize, ty: BuiltinType) -> MirValue {
    MirValue {
        temp: TempId::new(index),
        ty: builtin_representation(ty),
    }
}

fn int(index: usize) -> MirValue {
    value(index, BuiltinType::I32)
}

fn flag(index: usize) -> MirValue {
    value(index, BuiltinType::Bool)
}

fn block(instructions: Vec<I>, terminator: T) -> BasicBlock {
    BasicBlock {
        parameters: vec![],
        edge_arguments: Default::default(),
        instruction_spans: vec![Span::default(); instructions.len()],
        instruction_scopes: vec![0; instructions.len()],
        instructions,
        terminator: Some(terminator),
        terminator_span: None,
        terminator_scope: Some(0),
    }
}

fn module(blocks: Vec<BasicBlock>, types: &[BuiltinType], result: BuiltinType) -> MirModule {
    let identity = ModuleIdentity::single_file("cse");
    let declaration = DefinitionId::root(identity.clone())
        .unwrap()
        .child(DefinitionKind::Function, "main", 0)
        .unwrap();
    let effects = blocks.iter().fold(Default::default(), |effects, block| {
        block.instructions.iter().fold(
            block.terminator.as_ref().unwrap().effects().union(effects),
            |effects, instruction| effects.union(instruction.effects()),
        )
    });
    MirModule {
        functions: vec![MirFunction {
            carriers: Default::default(),
            semantic: SemanticSlots {
                registers: types.iter().copied().map(Ty::builtin).enumerate().collect(),
                result: Some(Ty::builtin(result)),
                ..Default::default()
            },
            id: InstanceId::new(0),
            instance: ConcreteFunctionIdentity {
                declaration,
                generated: None,
                arguments: vec![],
            },
            name: "main".into(),
            params: vec![],
            locals: vec![],
            temps: types
                .iter()
                .map(|&ty| MirTemp {
                    ty: builtin_representation(ty),
                })
                .collect(),
            blocks,
            entry: BlockId::new(0),
            return_type: builtin_representation(result),
            effects,
            debug: MirFunctionDebugMetadata {
                lexical_scopes: vec![MirLexicalScope {
                    parent: None,
                    local: None,
                }],
                ..Default::default()
            },
        }],
        identity,
        source_name: String::new(),
        abi: Default::default(),
        module_slots: vec![],
        dependencies: vec![],
        structures: vec![],
        enumerations: vec![],
        native_targets: vec![],
        external_types: vec![],
        interface_instances: vec![],
    }
}

fn run(module: MirModule, sweep: bool) -> VerifiedMirModule {
    let cancel = CancellationToken::default();
    let mut raw = verify_mir(module, &cancel).unwrap().into_unverified();
    let mut work = Work {
        used: 0,
        limit: 1_000,
        cancel: &cancel,
    };
    apply(&mut raw, &mut work).unwrap();
    let verified = verify_mir(raw, &cancel).unwrap();
    if !sweep {
        return verified;
    }
    let removals = dead::find(&verified, &mut work).unwrap();
    let mut raw = verified.into_unverified();
    compaction::apply(&mut raw, &removals, &mut work).unwrap();
    verify_mir(raw, &cancel).unwrap()
}

#[test]
fn scopes_leaders_to_dominators_and_keeps_authored_observations() {
    use BuiltinType::{Bool, I32};

    let load = |id, n| I::LoadConst {
        dst: int(id),
        constant: Constant::I32(n),
    };
    let lt = |id, lhs, rhs| I::Binary {
        dst: flag(id),
        op: BinaryOp::Lt,
        lhs: int(lhs),
        rhs: int(rhs),
    };
    let eq = |id, lhs, rhs| I::Binary {
        dst: flag(id),
        op: BinaryOp::Eq,
        lhs: flag(lhs),
        rhs: flag(rhs),
    };
    let local = LocalId::new(0);
    let id = BlockId::new;
    let entry = block(
        vec![
            I::LoadConst {
                dst: flag(0),
                constant: Constant::Bool(true),
            },
            load(1, 3),
            load(2, 4),
            lt(3, 1, 2),
            I::StoreLocal { local, src: int(1) },
        ],
        T::Branch {
            cond: flag(0),
            then_block: id(1),
            else_block: id(2),
        },
    );
    let mut left = block(vec![lt(4, 2, 1), lt(5, 2, 1)], T::Jump(id(3)));
    left.edge_arguments[0] = vec![flag(5)];
    let mut right = block(vec![lt(6, 2, 1)], T::Jump(id(3)));
    right.edge_arguments[0] = vec![flag(6)];
    let mut join = block(
        vec![
            lt(7, 1, 2),
            lt(9, 2, 1),
            lt(10, 2, 1),
            eq(11, 8, 10),
            eq(12, 11, 7),
            eq(13, 11, 7),
        ],
        T::Return(Some(flag(13))),
    );
    join.parameters = vec![flag(8)];
    let authored = Span::new(4, 11);
    join.instruction_spans[0] = authored;
    join.instruction_scopes[0] = 1;
    let mut raw = module(
        vec![entry, left, right, join],
        &[
            Bool, I32, I32, Bool, Bool, Bool, Bool, Bool, Bool, Bool, Bool, Bool, Bool, Bool,
        ],
        Bool,
    );
    let function = &mut raw.functions[0];
    function.locals.push(MirLocal {
        name: "home".into(),
        ty: int(1).ty,
    });
    function
        .semantic
        .locals
        .insert(local.index(), Ty::builtin(I32));
    function.debug.locals.push(MirLocalDebugInfo {
        local,
        name: "home".into(),
        span: Span::new(1, 3),
        ty: int(1).ty,
        is_parameter: false,
    });
    function.debug.lexical_scopes.push(MirLexicalScope {
        parent: Some(0),
        local: Some(local),
    });

    let output = run(raw, true);
    let blocks = &output.functions[0].blocks;
    assert!(
        matches!(blocks[1].instructions.as_slice(), [I::Binary { dst, op: BinaryOp::Lt, .. }] if *dst == flag(4))
    );
    assert_eq!(blocks[1].edge_arguments[0], [flag(4)]);
    assert!(
        matches!(blocks[2].instructions.as_slice(), [I::Binary { dst, op: BinaryOp::Lt, .. }] if *dst == flag(6))
    );
    assert_eq!(blocks[2].edge_arguments[0], [flag(6)]);
    let join = &blocks[3];
    assert!(matches!(join.instructions.as_slice(), [
        I::Move { dst, src },
        I::Binary { dst: reversed, op: BinaryOp::Lt, .. },
        I::Binary { op: BinaryOp::Eq, rhs: forwarded, .. },
        I::Binary { dst: result, op: BinaryOp::Eq, rhs, .. },
    ] if *dst == flag(7) && *src == flag(3) && *reversed == flag(9) && *forwarded == flag(9)
        && *result == flag(12) && *rhs == flag(7)));
    assert_eq!(
        join.instruction_spans,
        [authored, Span::default(), Span::default(), Span::default()]
    );
    assert_eq!(join.instruction_scopes, [1, 0, 0, 0]);
    assert!(matches!(join.terminator, Some(T::Return(Some(value))) if value == flag(12)));
}

#[test]
fn literals_require_exact_semantic_type_and_bits() {
    use BuiltinType::{F32, I8, I32, Unit};

    let load = |index, ty, constant| I::LoadConst {
        dst: value(index, ty),
        constant,
    };
    let body = block(
        vec![
            load(0, I8, Constant::I32(7)),
            load(1, I32, Constant::I32(7)),
            load(2, I8, Constant::I32(7)),
            load(3, F32, Constant::F32(0.0)),
            load(4, F32, Constant::F32(-0.0)),
            load(5, F32, Constant::F32(-0.0)),
        ],
        T::Return(None),
    );
    let output = run(
        module(vec![body], &[I8, I32, I8, F32, F32, F32], Unit),
        false,
    );
    assert!(matches!(&output.functions[0].blocks[0].instructions[..], [
        I::LoadConst { .. }, I::LoadConst { .. }, I::Move { dst: a, src: b },
        I::LoadConst { .. }, I::LoadConst { constant: Constant::F32(neg), .. }, I::Move { dst: c, src: d },
    ] if *a == value(2, I8) && *b == value(0, I8) && neg.is_sign_negative()
        && *c == value(5, F32) && *d == value(4, F32)));
}

#[test]
fn retains_trapping_arithmetic_and_mutable_local_reads() {
    use BuiltinType::{I32, Unit};

    let local = LocalId::new(0);
    let read = |id| I::LoadLocal {
        dst: int(id),
        local,
    };
    let div = |id| I::Binary {
        dst: int(id),
        op: BinaryOp::Div,
        lhs: int(1),
        rhs: int(3),
    };
    let body = block(
        vec![
            I::LoadConst {
                dst: int(0),
                constant: Constant::I32(1),
            },
            I::StoreLocal { local, src: int(0) },
            read(1),
            I::LoadConst {
                dst: int(2),
                constant: Constant::I32(0),
            },
            I::StoreLocal { local, src: int(2) },
            read(3),
            div(4),
            div(5),
        ],
        T::Return(None),
    );
    let mut raw = module(vec![body], &[I32; 6], Unit);
    raw.functions[0].locals.push(MirLocal {
        name: "home".into(),
        ty: int(0).ty,
    });
    raw.functions[0].semantic.locals.insert(0, Ty::builtin(I32));
    let output = run(raw, false);
    let ops = &output.functions[0].blocks[0].instructions;
    assert!(matches!(ops[5], I::LoadLocal { dst, local: home } if dst == int(3) && home == local));
    assert!(matches!(
        &ops[6..],
        [
            I::Binary {
                op: BinaryOp::Div,
                ..
            },
            I::Binary {
                op: BinaryOp::Div,
                ..
            }
        ]
    ));
}

#[test]
fn reports_budget_exhaustion_and_cancellation() {
    let mut raw = module(vec![block(vec![], T::Return(None))], &[], BuiltinType::Unit);
    let cancel = CancellationToken::default();
    let mut work = Work {
        used: 0,
        limit: 1,
        cancel: &cancel,
    };
    assert_eq!(
        apply(&mut raw, &mut work).unwrap_err().kind,
        Error::Limit {
            resource: "MIR optimization work",
            limit: 1
        }
    );
    cancel.cancel();
    assert_eq!(
        apply(&mut raw, &mut work).unwrap_err().kind,
        Error::Cancelled
    );
}
