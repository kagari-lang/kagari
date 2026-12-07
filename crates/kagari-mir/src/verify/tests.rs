use crate::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope, MirLocalDebugInfo},
    function::{BasicBlock, MirFunction, MirLocal, MirModule, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{Constant, Instruction, MirValue, Terminator},
    verify::{MirVerificationErrorKind as Error, analyze_legacy_bridge, verify_mir},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::{
    abi::representation::ValueType, contracts::ContractError, exec_types::ConcreteFunctionIdentity,
    slots::SemanticSlots,
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

fn value(index: usize) -> MirValue {
    MirValue {
        temp: TempId::new(index),
        ty: if index == 0 {
            ValueType::Bool
        } else {
            ValueType::I32
        },
    }
}

fn block(instructions: Vec<Instruction>, terminator: Terminator) -> BasicBlock {
    BasicBlock {
        parameters: vec![],
        edge_arguments: Default::default(),
        instruction_scopes: vec![0; instructions.len()],
        instruction_spans: vec![Default::default(); instructions.len()],
        instructions,
        terminator: Some(terminator),
        terminator_span: Some(Default::default()),
        terminator_scope: Some(0),
    }
}

fn module() -> MirModule {
    let identity = ModuleIdentity::single_file("edge-types");
    let declaration = DefinitionId::root(identity.clone())
        .unwrap()
        .child(DefinitionKind::Function, "choose", 0)
        .unwrap();
    let target = BlockId::new(1);
    let mut entry = block(
        vec![
            Instruction::LoadConst {
                dst: value(0),
                constant: Constant::Bool(true),
            },
            Instruction::LoadConst {
                dst: value(1),
                constant: Constant::I32(1),
            },
            Instruction::LoadConst {
                dst: value(2),
                constant: Constant::I32(2),
            },
        ],
        Terminator::Branch {
            cond: value(0),
            then_block: target,
            else_block: target,
        },
    );
    entry.edge_arguments = [vec![value(1)], vec![value(2)]];
    let mut merge = block(vec![], Terminator::Return(Some(value(3))));
    merge.parameters = vec![value(3)];
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let function = MirFunction {
        carriers: Default::default(),
        semantic: SemanticSlots {
            registers: [
                Ty::builtin(BuiltinType::Bool),
                i32_ty.clone(),
                i32_ty.clone(),
                i32_ty.clone(),
            ]
            .into_iter()
            .enumerate()
            .collect(),
            result: Some(i32_ty),
            ..Default::default()
        },
        id: InstanceId::new(0),
        instance: ConcreteFunctionIdentity {
            declaration,
            generated: None,
            arguments: vec![],
        },
        name: "choose".into(),
        debug: MirFunctionDebugMetadata {
            lexical_scopes: vec![MirLexicalScope {
                parent: None,
                local: None,
            }],
            ..Default::default()
        },
        params: vec![],
        locals: vec![],
        temps: (0..4)
            .map(|index| MirTemp {
                ty: value(index).ty,
            })
            .collect(),
        blocks: vec![entry, merge],
        entry: BlockId::new(0),
        return_type: ValueType::I32,
        effects: Default::default(),
    };
    MirModule {
        identity,
        functions: vec![function],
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

#[test]
fn same_target_branch_checks_both_edges_and_the_exact_semantic_width() {
    let module = module();
    let verified = verify_mir(module.clone(), &Default::default()).unwrap();
    let entry = verified
        .analysis(InstanceId::new(0))
        .unwrap()
        .block(BlockId::new(0))
        .unwrap()
        .terminator();
    assert!(entry.live().contains_temp(value(1).temp));
    assert!(entry.live().contains_temp(value(2).temp));
    assert!(!entry.live().contains_temp(value(3).temp));

    let mut bad = module.clone();
    // i8 and i32 carry identical physical tags but are not interchangeable.
    bad.functions[0]
        .semantic
        .registers
        .insert(2, Ty::builtin(BuiltinType::I8));
    let error = verify_mir(bad, &Default::default()).unwrap_err();
    assert_eq!(error.block, Some(BlockId::new(0)));
    assert_eq!(
        error.kind,
        Error::Contract(ContractError::InvalidOperation {
            reason: "edge argument semantic type does not match block parameter",
        })
    );

    let mut bad = module.clone();
    bad.functions[0].blocks[0].edge_arguments[1][0].ty = ValueType::Bool;
    assert_eq!(
        verify_mir(bad, &Default::default()).unwrap_err().kind,
        Error::Contract(ContractError::TypeMismatch {
            context: "temporary annotation",
            expected: ValueType::I32,
            found: ValueType::Bool,
        })
    );

    let mut bad = module.clone();
    bad.functions[0].blocks[0].edge_arguments[1].clear();
    assert_eq!(
        verify_mir(bad, &Default::default()).unwrap_err().kind,
        Error::EdgeArity {
            expected: 1,
            found: 0
        }
    );

    let mut bad = module;
    bad.functions[0].blocks[1].edge_arguments[0] = vec![value(3)];
    assert_eq!(
        verify_mir(bad, &Default::default()).unwrap_err().kind,
        Error::EdgeArity {
            expected: 0,
            found: 1
        }
    );
}

#[test]
fn an_edge_cannot_read_the_parameter_it_defines_at_the_target() {
    let mut module = module();
    module.functions[0].blocks[0].edge_arguments[1][0] = value(3);
    let error = verify_mir(module, &Default::default()).unwrap_err();
    assert_eq!(error.block, Some(BlockId::new(0)));
    assert_eq!(error.instruction, None);
    assert_eq!(error.kind, Error::UninitializedTemp(value(3).temp));
}

#[test]
fn legacy_analysis_checks_the_rewritten_transport_paths_without_ssa_exemption() {
    let mut module = module();
    let function = &mut module.functions[0];
    let cancel = Default::default();
    assert_eq!(
        analyze_legacy_bridge(function, &cancel).unwrap_err().kind,
        Error::InvalidBlockParameters
    );

    let local = LocalId::new(0);
    function.locals.push(MirLocal {
        name: "seen".into(),
        ty: ValueType::I32,
    });
    function
        .semantic
        .locals
        .insert(local.index(), Ty::builtin(BuiltinType::I32));
    function.debug.locals.push(MirLocalDebugInfo {
        local,
        name: "seen".into(),
        ty: ValueType::I32,
        is_parameter: false,
        span: Default::default(),
    });
    function.debug.lexical_scopes.push(MirLexicalScope {
        parent: Some(0),
        local: Some(local),
    });
    function.blocks[0].edge_arguments = Default::default();
    function.blocks[0].terminator = Some(Terminator::Branch {
        cond: value(0),
        then_block: BlockId::new(2),
        else_block: BlockId::new(3),
    });
    let merge = BlockId::new(1);
    function.blocks[1].parameters.clear();
    function.blocks[1].terminator_scope = Some(1);
    for index in [1, 2] {
        let src = value(index);
        function.blocks.push(block(
            vec![
                Instruction::Move { dst: value(3), src },
                Instruction::StoreLocal { local, src },
            ],
            Terminator::Jump(merge),
        ));
    }
    let analysis = analyze_legacy_bridge(function, &cancel).unwrap();
    let entry = analysis.block(function.entry).unwrap().terminator();
    let transport = analysis.block(BlockId::new(3)).unwrap();
    let merged = analysis.block(merge).unwrap().terminator();
    assert!(entry.live().contains_temp(value(2).temp));
    assert!(!entry.live().contains_temp(value(3).temp));
    assert!(transport.terminator().live().contains_temp(value(3).temp));
    assert!(merged.debug_available().contains_local(local));
    assert_eq!(transport.start_offset(), 8);

    let mut missing_move = function.clone();
    missing_move.blocks[3] = block(vec![], Terminator::Jump(merge));
    let error = analyze_legacy_bridge(&missing_move, &cancel).unwrap_err();
    assert_eq!(error.block, Some(merge));
    assert_eq!(error.kind, Error::UninitializedTemp(value(3).temp));

    let error = verify_mir(module, &cancel).unwrap_err();
    assert_eq!(error.block, Some(BlockId::new(3)));
    assert_eq!(error.kind, Error::DuplicateTempDefinition(value(3).temp));
}
