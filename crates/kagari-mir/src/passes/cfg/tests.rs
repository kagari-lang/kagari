use super::apply;
use crate::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope, MirLocalDebugInfo},
    function::{BasicBlock, MirFunction, MirLocal, MirModule, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{
        CallTarget, Constant, Instruction as I, MirValue, OperationResult, Terminator as T,
    },
    passes::{Work, compaction, dead},
    verify::{VerifiedMirModule, verify_mir},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_exec::{
    abi::representation::ValueType,
    declarations::{FnDecl, NativeDeclaration, callable::CallableImplementation},
    effects::EffectSet,
    exec_types::ConcreteFunctionIdentity,
    native_import::NativeImport,
    operations::BinaryOp,
    slots::SemanticSlots,
};
use kagari_types::{
    callable::Signature, declaration::FnSignatureCore, scalar::BuiltinType, ty::Ty,
};

fn value(index: usize, ty: ValueType) -> MirValue {
    MirValue {
        temp: TempId::new(index),
        ty,
    }
}

fn int(index: usize) -> MirValue {
    value(index, ValueType::I32)
}

fn load(index: usize, constant: i32) -> I {
    I::LoadConst {
        dst: int(index),
        constant: Constant::I32(constant),
    }
}

fn load_flag(dst: MirValue) -> I {
    I::LoadConst {
        dst,
        constant: Constant::Bool(true),
    }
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

fn jump(target: usize) -> T {
    T::Jump(BlockId::new(target))
}

fn branch(cond: MirValue, yes: usize, no: usize) -> T {
    T::Branch {
        cond,
        then_block: BlockId::new(yes),
        else_block: BlockId::new(no),
    }
}

fn module(blocks: Vec<BasicBlock>, types: &[ValueType], return_type: ValueType) -> MirModule {
    let identity = ModuleIdentity::single_file("cfg");
    let root = DefinitionId::root(identity.clone()).unwrap();
    let semantic = |ty| {
        Ty::builtin(match ty {
            ValueType::Bool => BuiltinType::Bool,
            ValueType::I32 => BuiltinType::I32,
            ValueType::Unit => BuiltinType::Unit,
            _ => unreachable!("scalar fixture"),
        })
    };
    let effects = blocks.iter().fold(EffectSet::default(), |effects, block| {
        block.instructions.iter().fold(
            effects.union(block.terminator.as_ref().unwrap().effects()),
            |effects, instruction| effects.union(instruction.effects()),
        )
    });
    MirModule {
        identity,
        source_name: "cfg".into(),
        functions: vec![MirFunction {
            carriers: Default::default(),
            id: InstanceId::new(0),
            instance: ConcreteFunctionIdentity {
                declaration: root.child(DefinitionKind::Function, "main", 0).unwrap(),
                arguments: vec![],
                generated: None,
            },
            name: "main".into(),
            semantic: SemanticSlots {
                registers: types
                    .iter()
                    .enumerate()
                    .map(|(i, &ty)| (i, semantic(ty)))
                    .collect(),
                result: Some(semantic(return_type)),
                ..Default::default()
            },
            params: vec![],
            locals: vec![],
            temps: types.iter().map(|&ty| MirTemp { ty }).collect(),
            blocks,
            entry: BlockId::new(0),
            return_type,
            effects,
            debug: MirFunctionDebugMetadata {
                lexical_scopes: vec![MirLexicalScope {
                    parent: None,
                    local: None,
                }],
                ..Default::default()
            },
        }],
        native_targets: vec![],
        interface_instances: vec![],
        external_types: vec![],
        dependencies: vec![],
        structures: vec![],
        enumerations: vec![],
        module_slots: vec![],
        abi: Default::default(),
    }
}

fn run(raw: MirModule) -> VerifiedMirModule {
    let cancel = CancellationToken::default();
    let mut raw = verify_mir(raw, &cancel).unwrap().into_unverified();
    apply(
        &mut raw.functions,
        &mut Work::checked(&cancel, true, 10_000),
    )
    .unwrap();
    verify_mir(raw, &cancel).unwrap()
}

fn sweep(checked: VerifiedMirModule) -> VerifiedMirModule {
    let cancel = CancellationToken::default();
    let mut work = Work::checked(&cancel, true, 10_000);
    let removals = dead::find(&checked.functions, &mut work).unwrap();
    let mut raw = checked.into_unverified();
    compaction::apply(&mut raw.functions, &removals, &mut work).unwrap();
    verify_mir(raw, &cancel).unwrap()
}

fn debug_local(function: &mut MirFunction) -> LocalId {
    let local = LocalId::new(0);
    function.locals.push(MirLocal {
        name: "bound".into(),
        ty: ValueType::I32,
    });
    function
        .semantic
        .locals
        .insert(0, Ty::builtin(BuiltinType::I32));
    function.debug.locals.push(MirLocalDebugInfo {
        local,
        name: "bound".into(),
        ty: ValueType::I32,
        span: Span::new(9, 10),
        is_parameter: false,
    });
    function.debug.lexical_scopes.push(MirLexicalScope {
        parent: Some(0),
        local: Some(local),
    });
    local
}

#[test]
fn threads_both_same_target_arms_through_a_parameter_permutation() {
    let flag = value(0, ValueType::Bool);
    let mut first = block(vec![], jump(2));
    first.parameters = vec![int(3), int(4)];
    first.edge_arguments[0] = vec![int(4), int(3), int(2)];
    let mut second = block(vec![], jump(3));
    second.parameters = vec![int(5), int(6), int(7)];
    second.edge_arguments[0] = vec![int(7), int(5), int(6)];
    let mut join = block(
        vec![
            I::Binary {
                dst: int(11),
                op: BinaryOp::Add,
                lhs: int(8),
                rhs: int(9),
            },
            I::Binary {
                dst: int(12),
                op: BinaryOp::Sub,
                lhs: int(11),
                rhs: int(10),
            },
        ],
        T::Return(Some(int(12))),
    );
    join.parameters = vec![int(8), int(9), int(10)];
    let mut entry = block(
        vec![load_flag(flag), load(1, 42), load(2, 7)],
        branch(flag, 1, 1),
    );
    entry.edge_arguments = [vec![int(1), int(2)], vec![int(2), int(1)]];
    entry.terminator_span = Some(Span::new(20, 24));
    let mut types = [ValueType::I32; 14];
    types[0] = ValueType::Bool;
    let mut raw = module(
        vec![
            block(vec![load(13, 3)], T::Return(Some(int(13)))),
            first,
            second,
            join,
            entry,
        ],
        &types,
        ValueType::I32,
    );
    raw.functions[0].entry = BlockId::new(4);
    let checked = run(raw);
    assert_eq!(checked.functions[0].blocks.len(), 3);
    assert_eq!(checked.functions[0].entry, BlockId::new(2));

    let threaded = &checked.functions[0].blocks;
    assert_eq!(
        threaded[2].edge_arguments,
        [vec![int(2), int(2), int(1)], vec![int(2), int(1), int(2)]]
    );
    assert_eq!(threaded[1].parameters, [int(8), int(9), int(10)]);

    // The sweep forwards the common first argument, keeping the
    // permutation and the exact use of the eliminated parameter.
    let checked = sweep(checked);
    let body = &checked.functions[0];
    assert_eq!(body.blocks.len(), 2);
    assert_eq!(body.entry, BlockId::new(1));
    let entry = &body.blocks[1];
    assert!(
        matches!(entry.terminator, Some(T::Branch { cond, then_block, else_block })
        if cond == flag && then_block == BlockId::new(0) && then_block == else_block)
    );
    assert_eq!(entry.terminator_span, Some(Span::new(20, 24)));
    assert_eq!(
        entry.edge_arguments,
        [vec![int(2), int(1)], vec![int(1), int(2)]]
    );
    assert_eq!(body.blocks[0].parameters, [int(9), int(10)]);
    assert!(matches!(
        body.blocks[0].instructions[0],
        I::Binary { op: BinaryOp::Add, lhs, rhs, .. } if lhs == int(2) && rhs == int(9)
    ));
}

#[test]
fn a_dead_evidence_predecessor_keeps_its_unthreaded_edge() {
    let flag = value(0, ValueType::Bool);
    let mut entry = block(vec![load_flag(flag), load(1, 42)], branch(flag, 1, 1));
    entry.edge_arguments = [vec![int(1)], vec![int(1)]];
    let mut trampoline = block(vec![], jump(2));
    trampoline.parameters = vec![int(2)];
    trampoline.edge_arguments[0] = vec![int(2)];
    let mut join = block(vec![], T::Return(Some(int(3))));
    join.parameters = vec![int(3)];
    let mut evidence = block(vec![load(4, 9)], jump(1));
    evidence.edge_arguments[0] = vec![int(4)];
    let mut types = [ValueType::I32; 5];
    types[0] = ValueType::Bool;
    let mut raw = module(
        vec![entry, trampoline, join, evidence],
        &types,
        ValueType::I32,
    );
    let native = DefinitionId::root(raw.identity.clone())
        .unwrap()
        .child(DefinitionKind::Function, "touch", 0)
        .unwrap();
    let unit = Ty::builtin(BuiltinType::Unit);
    let import = NativeImport {
        receiver_access: None,
        result_adapter: None,
        instance: ConcreteFunctionIdentity {
            declaration: native.clone(),
            arguments: vec![],
            generated: None,
        },
        binding: native.clone(),
        signature: Signature {
            params: vec![],
            result: unit.clone(),
        },
        requirements: vec![],
        callables: vec![],
    };
    let call = I::Call {
        dst: OperationResult::DiscardUnit,
        callee: CallTarget::Native(Box::new(import.clone())),
        args: Default::default(),
    };
    let function = &mut raw.functions[0];
    function.effects = function.effects.union(call.effects());
    let evidence = &mut function.blocks[3];
    evidence.instructions.push(call);
    evidence.instruction_spans.push(Span::new(11, 16));
    evidence.instruction_scopes.push(0);
    raw.abi.native_declarations.push(NativeDeclaration {
        declaration: native.clone(),
        function: FnDecl {
            host_policy: None,
            method_policy: Default::default(),
            implementation: CallableImplementation::Native(native),
            signature: FnSignatureCore {
                name: "touch".into(),
                generic_params: vec![],
                bounds: vec![],
                params: vec![],
                return_type: unit,
            },
        },
        concrete_result: None,
        callable_requirements: vec![],
    });
    let checked = sweep(run(raw));
    let blocks = &checked.functions[0].blocks;
    assert!(
        matches!(blocks[0].terminator, Some(T::Branch { then_block, else_block, .. })
        if then_block == BlockId::new(2) && else_block == then_block)
    );
    assert!(matches!(blocks[3].terminator, Some(T::Jump(target)) if target == BlockId::new(1)));
    assert_eq!(blocks[3].edge_arguments[0], [int(4)]);
    assert_eq!(blocks[3].instruction_spans[1], Span::new(11, 16));
    let analysis = checked.analysis(InstanceId::new(0)).unwrap();
    assert!(!analysis.block(BlockId::new(3)).unwrap().reachable());
    assert!(!analysis.block(BlockId::new(1)).unwrap().reachable());
    assert_eq!(checked.native_applications().collect::<Vec<_>>(), [&import]);
}

#[test]
fn merges_a_chain_and_keeps_exact_trap_span_and_binding_visibility() {
    let local = LocalId::new(0);
    let flag = value(5, ValueType::Bool);
    let mut entry = block(vec![load(0, 42), load_flag(flag)], jump(1));
    entry.edge_arguments[0] = vec![int(0)];
    let mut store = block(
        vec![I::StoreLocal { local, src: int(1) }, load(3, 0)],
        jump(2),
    );
    store.parameters = vec![int(1)];
    store.edge_arguments[0] = vec![int(1)];
    store.instruction_spans = vec![Span::new(9, 10), Span::new(12, 13)];
    store.instruction_scopes = vec![0, 1];
    store.terminator_span = Some(Span::new(13, 19));
    store.terminator_scope = Some(1);
    let mut divide = block(
        vec![I::Binary {
            dst: int(4),
            op: BinaryOp::Div,
            lhs: int(2),
            rhs: int(3),
        }],
        branch(flag, 3, 4),
    );
    divide.parameters = vec![int(2)];
    divide.instruction_spans[0] = Span::new(20, 25);
    divide.instruction_scopes[0] = 1;
    divide.terminator_span = Some(Span::new(30, 33));
    divide.terminator_scope = Some(1);
    let mut raw = module(
        vec![
            entry,
            store,
            divide,
            block(vec![], T::Return(Some(int(2)))),
            block(vec![], T::Return(Some(int(4)))),
        ],
        &[
            ValueType::I32,
            ValueType::I32,
            ValueType::I32,
            ValueType::I32,
            ValueType::I32,
            ValueType::Bool,
        ],
        ValueType::I32,
    );
    debug_local(&mut raw.functions[0]);
    let checked = run(raw);
    let blocks = &checked.functions[0].blocks;
    assert_eq!(blocks.len(), 3);
    assert!(matches!(blocks[0].instructions[2], I::StoreLocal { src, .. } if src == int(0)));
    assert!(
        matches!(blocks[0].instructions[4], I::Binary { op: BinaryOp::Div, lhs, rhs, .. }
        if lhs == int(0) && rhs == int(3))
    );
    assert_eq!(
        blocks[0].instruction_spans[2..],
        [Span::new(9, 10), Span::new(12, 13), Span::new(20, 25)]
    );
    assert_eq!(blocks[0].instruction_scopes[2..], [0, 1, 1]);
    assert_eq!(blocks[0].terminator_span, Some(Span::new(30, 33)));
    assert_eq!(blocks[0].terminator_scope, Some(1));
    assert!(matches!(blocks[1].terminator, Some(T::Return(Some(value))) if value == int(0)));
    let analysis = checked
        .analysis(InstanceId::new(0))
        .unwrap()
        .block(BlockId::new(0))
        .unwrap();
    assert!(
        !analysis
            .instruction(2)
            .unwrap()
            .debug_available()
            .contains_local(local)
    );
    assert!(
        analysis
            .instruction(4)
            .unwrap()
            .debug_available()
            .contains_local(local)
    );
}

#[test]
fn does_not_bypass_a_parameter_definition_used_outside_the_trampoline() {
    let flag = value(0, ValueType::Bool);
    let mut entry = block(
        vec![load_flag(flag), load(1, 8), load(2, 13)],
        branch(flag, 1, 1),
    );
    entry.edge_arguments = [vec![int(1)], vec![int(2)]];
    let mut trampoline = block(vec![], jump(2));
    trampoline.parameters = vec![int(3)];
    let checked = run(module(
        vec![entry, trampoline, block(vec![], T::Return(Some(int(3))))],
        &[
            ValueType::Bool,
            ValueType::I32,
            ValueType::I32,
            ValueType::I32,
        ],
        ValueType::I32,
    ));
    let blocks = &checked.functions[0].blocks;
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].edge_arguments, [vec![int(1)], vec![int(2)]]);
    assert_eq!(blocks[1].parameters, [int(3)]);
    assert!(matches!(blocks[1].terminator, Some(T::Return(Some(value))) if value == int(3)));
}

#[test]
fn release_threads_scoped_forward_stops_but_preserves_the_loop_poll() {
    let local = LocalId::new(0);
    let flag = value(0, ValueType::Bool);
    let entry = block(
        vec![
            load_flag(flag),
            load(1, 7),
            I::StoreLocal { local, src: int(1) },
        ],
        jump(1),
    );
    let mut origin = block(vec![], jump(2));
    origin.terminator_span = Some(Span::default());
    let mut scoped = block(vec![], jump(3));
    scoped.terminator_scope = Some(1);
    let header = block(vec![], branch(flag, 4, 5));
    let mut latch = block(vec![], jump(3));
    latch.terminator_span = Some(Span::new(20, 25));
    latch.terminator_scope = Some(1);
    let mut raw = module(
        vec![
            entry,
            origin,
            scoped,
            header,
            latch,
            block(vec![], T::Return(None)),
        ],
        &[ValueType::Bool, ValueType::I32],
        ValueType::Unit,
    );
    debug_local(&mut raw.functions[0]);
    let checked = run(raw);
    let blocks = &checked.functions[0].blocks;
    assert_eq!(blocks.len(), 4);
    assert!(matches!(blocks[0].terminator, Some(T::Jump(target)) if target == BlockId::new(1)));
    assert_eq!(blocks[2].terminator_span, Some(Span::new(20, 25)));
    assert_eq!(blocks[2].terminator_scope, Some(1));
    assert!(matches!(blocks[2].terminator, Some(T::Jump(target)) if target == BlockId::new(1)));
    let analysis = checked.analysis(InstanceId::new(0)).unwrap();
    assert!(
        analysis
            .block(BlockId::new(2))
            .unwrap()
            .terminator()
            .debug_available()
            .contains_local(local)
    );
}
