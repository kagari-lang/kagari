use super::{PassOptions, optimize};
use crate::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope, MirLocalDebugInfo},
    function::{BasicBlock, MirFunction, MirLocal, MirModule, MirParameter, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{Constant, Instruction as I, MirValue, Terminator as T},
    verify::{VerifiedMirModule, verify_mir},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_exec::{
    abi::representation::ValueType, exec_types::ConcreteFunctionIdentity, operations::BinaryOp,
    slots::SemanticSlots,
};
use kagari_types::{arithmetic::OverflowPolicy, scalar::BuiltinType, ty::Ty};

fn value(index: usize) -> MirValue {
    MirValue {
        temp: TempId::new(index),
        ty: if index == 4 {
            ValueType::Bool
        } else {
            ValueType::I32
        },
    }
}

fn block(instructions: Vec<I>, terminator: T) -> BasicBlock {
    BasicBlock {
        parameters: vec![],
        edge_arguments: Default::default(),
        instruction_spans: (0..instructions.len())
            .map(|i| Span::new(i, i + 1))
            .collect(),
        instruction_scopes: vec![0; instructions.len()],
        instructions,
        terminator: Some(terminator),
        terminator_span: Some(Span::new(10, 11)),
        terminator_scope: Some(0),
    }
}

// The two arms pass (q, 1) and (q', q'), where q and q' are separately
// checked divisions. Only the first column agrees after forwarding.
fn divisions(cancel: &CancellationToken) -> VerifiedMirModule {
    let local = LocalId::new(0);
    let binary = |dst, op, lhs, rhs| I::Binary {
        dst: value(dst),
        op,
        lhs: value(lhs),
        rhs: value(rhs),
    };
    let mut entry = block(
        vec![
            I::LoadLocal {
                dst: value(0),
                local,
            },
            I::LoadConst {
                dst: value(1),
                constant: Constant::I32(1),
            },
            binary(2, BinaryOp::Div, 1, 0),
            binary(3, BinaryOp::Div, 1, 0),
            binary(4, BinaryOp::Lt, 0, 1),
        ],
        T::Branch {
            cond: value(4),
            then_block: BlockId::new(1),
            else_block: BlockId::new(1),
        },
    );
    entry.edge_arguments = [vec![value(2), value(1)], vec![value(3), value(3)]];
    let mut join = block(
        vec![binary(7, BinaryOp::Add, 5, 6)],
        T::Return(Some(value(7))),
    );
    join.parameters = vec![value(5), value(6)];
    let identity = ModuleIdentity::single_file("cleanup");
    let declaration = DefinitionId::root(identity.clone())
        .unwrap()
        .child(DefinitionKind::Function, "divide", 0)
        .unwrap();
    let int = Ty::builtin(BuiltinType::I32);
    let ty = ValueType::I32;
    let function = MirFunction {
        carriers: Default::default(),
        id: InstanceId::new(0),
        instance: ConcreteFunctionIdentity {
            declaration,
            arguments: vec![],
            generated: None,
        },
        name: "divide".into(),
        params: vec![MirParameter {
            name: "n".into(),
            local,
            ty,
        }],
        return_type: ty,
        locals: vec![MirLocal {
            name: "n".into(),
            ty,
        }],
        temps: (0..8).map(|i| MirTemp { ty: value(i).ty }).collect(),
        entry: BlockId::new(0),
        effects: entry
            .instructions
            .iter()
            .chain(&join.instructions)
            .fold(Default::default(), |effects, op| {
                effects.union(op.effects())
            }),
        blocks: vec![entry, join],
        semantic: SemanticSlots {
            registers: (0..8)
                .map(|i| {
                    (
                        i,
                        if i == 4 {
                            Ty::builtin(BuiltinType::Bool)
                        } else {
                            int.clone()
                        },
                    )
                })
                .collect(),
            params: [(0, int.clone())].into(),
            locals: [(0, int.clone())].into(),
            result: Some(int),
            ..Default::default()
        },
        debug: MirFunctionDebugMetadata {
            lexical_scopes: vec![MirLexicalScope {
                parent: None,
                local: None,
            }],
            locals: vec![MirLocalDebugInfo {
                name: "n".into(),
                local,
                ty,
                is_parameter: true,
                mutable: false,
                span: Span::default(),
            }],
            ..Default::default()
        },
    };
    verify_mir(
        MirModule {
            identity,
            source_name: "cleanup".into(),
            functions: vec![function],
            native_targets: vec![],
            interface_instances: vec![],
            external_types: vec![],
            dependencies: vec![],
            structures: vec![],
            enumerations: vec![],
            module_slots: vec![],
            abi: Default::default(),
        },
        cancel,
    )
    .unwrap()
}

#[test]
fn forwarding_collapses_only_the_agreeing_column_and_retains_the_first_trap() {
    let cancel = CancellationToken::default();
    let result = optimize(
        divisions(&cancel),
        OverflowPolicy::Checked,
        &PassOptions::default(),
        &cancel,
    )
    .unwrap();
    // CSE rewrites both edge arguments before the sweep sees the redundant move.
    assert_eq!(result.statistics.dead_operations_removed, 1);
    let [entry, join] = result.module.functions[0].blocks.as_slice() else {
        panic!("expected branch and join")
    };
    assert_eq!(entry.edge_arguments, [vec![value(1)], vec![value(2)]]);
    assert_eq!(join.parameters, [value(6)]);
    assert!(matches!(entry.instructions.as_slice(), [
        I::LoadLocal { .. },
        I::LoadConst { .. },
        I::Binary { op: BinaryOp::Div, dst, .. },
        I::Binary { op: BinaryOp::Lt, .. },
    ] if *dst == value(2)));
    assert_eq!(entry.instruction_spans[2], Span::new(2, 3));
    assert!(matches!(join.instructions.as_slice(), [
        I::Binary { op: BinaryOp::Add, lhs, rhs, .. },
    ] if *lhs == value(2) && *rhs == value(6)));
}
