use crate::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope, MirLocalDebugInfo},
    function::{BasicBlock, MirFunction, MirLocal, MirModule, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{
        AggregateFieldRef, CallTarget, Constant, Instruction, MirValue, StructFieldInit, Terminator,
    },
    verify::{MirVerificationErrorKind as Error, analyze_legacy_bridge, verify_mir},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::{
    abi::representation::{ValueType, semantic_representation},
    contracts::ContractError,
    exec_types::ConcreteFunctionIdentity,
    layout::{StructFieldLayout, StructLayout},
    numeric_exec::{NumericConversion, NumericOperation},
    slots::SemanticSlots,
};
use kagari_types::{
    integer::IntegerOp,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
    visibility::Visibility,
};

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

fn temp(function: &mut MirFunction, ty: Ty) -> MirValue {
    let index = function.temps.len();
    let representation = semantic_representation(&ty);
    function.temps.push(MirTemp { ty: representation });
    function.semantic.registers.insert(index, ty);
    MirValue {
        temp: TempId::new(index),
        ty: representation,
    }
}

fn append(function: &mut MirFunction, instruction: Instruction) -> usize {
    function.effects = function.effects.union(instruction.effects());
    let block = &mut function.blocks[0];
    let position = block.instructions.len();
    block.instructions.push(instruction);
    block.instruction_spans.push(Default::default());
    block.instruction_scopes.push(0);
    position
}

fn assert_exact_error(module: MirModule, instruction: usize, reason: &'static str) {
    let error = verify_mir(module, &Default::default()).unwrap_err();
    assert_eq!(error.instruction, Some(instruction));
    assert_eq!(
        error.kind,
        Error::Contract(ContractError::InvalidOperation { reason })
    );
}

#[test]
fn numeric_contracts_check_exact_width_and_literal_bounds() {
    let mut good = module();
    let function = &mut good.functions[0];
    let small = Ty::builtin(BuiltinType::I8);
    let lhs = temp(function, small.clone());
    let dst = temp(function, small);
    let converted = temp(function, Ty::builtin(BuiltinType::I32));
    let load = append(
        function,
        Instruction::LoadConst {
            dst: lhs,
            constant: Constant::I32(127),
        },
    );
    let numeric = append(
        function,
        Instruction::Numeric {
            dst,
            lhs,
            rhs: None,
            operation: NumericOperation {
                op: IntegerOp::BitNot,
                input: BuiltinType::I8,
                rhs: None,
            },
        },
    );
    let convert = append(
        function,
        Instruction::Convert {
            dst: converted,
            src: dst,
            conversion: NumericConversion {
                source: BuiltinType::I8,
                target: BuiltinType::I32,
            },
        },
    );
    verify_mir(good.clone(), &Default::default()).unwrap();

    let mut edited = good.clone();
    edited.functions[0]
        .semantic
        .registers
        .insert(lhs.temp.index(), Ty::builtin(BuiltinType::I32));
    assert_exact_error(edited, numeric, "numeric input");

    let mut edited = good.clone();
    edited.functions[0]
        .semantic
        .registers
        .insert(converted.temp.index(), Ty::builtin(BuiltinType::I8));
    assert_exact_error(edited, convert, "conversion destination");

    good.functions[0].blocks[0].instructions[load] = Instruction::LoadConst {
        dst: lhs,
        constant: Constant::I32(128),
    };
    assert_exact_error(
        good,
        load,
        "constant does not fit its exact destination type",
    );
}

#[test]
fn a_direct_call_result_must_match_the_callees_exact_result() {
    let mut good = module();
    let mut callee = good.functions[0].clone();
    callee.id = InstanceId::new(1);
    callee.instance.declaration = callee
        .instance
        .declaration
        .parent()
        .unwrap()
        .child(DefinitionKind::Function, "narrow", 0)
        .unwrap();
    let i8_ty = Ty::builtin(BuiltinType::I8);
    for slot in 1..=3 {
        callee.semantic.registers.insert(slot, i8_ty.clone());
    }
    callee.semantic.result = Some(i8_ty.clone());
    good.functions.push(callee);
    let caller = &mut good.functions[0];
    let dst = temp(caller, i8_ty);
    let call = append(
        caller,
        Instruction::Call {
            dst: Some(dst),
            callee: CallTarget::Function(InstanceId::new(1)),
            args: Default::default(),
        },
    );
    verify_mir(good.clone(), &Default::default()).unwrap();
    good.functions[0]
        .semantic
        .registers
        .insert(dst.temp.index(), Ty::builtin(BuiltinType::I32));
    assert_exact_error(good, call, "call destination");
}

#[test]
fn aggregate_projections_check_exact_field_element_and_tuple_component() {
    let mut good = module();
    let dependency = ModuleIdentity::single_file("narrow-records.kgr");
    good.dependencies.push(dependency.clone());
    let owner = DefinitionId::root(dependency)
        .unwrap()
        .child(DefinitionKind::Struct, "Small", 0)
        .unwrap();
    let structure = NominalTy {
        declaration: owner.clone(),
        arguments: vec![],
        associated_types: Default::default(),
    };
    let small = Ty::builtin(BuiltinType::I8);
    good.structures.push(StructLayout {
        declaration: owner.clone(),
        arguments: vec![],
        fields: vec![StructFieldLayout {
            visibility: Visibility::Public,
            declaration: owner.child(DefinitionKind::Field, "item", 0).unwrap(),
            name: "item".into(),
            ty: small.clone(),
            mutable: true,
        }],
    });
    let f = &mut good.functions[0];
    let item = temp(f, small.clone());
    append(
        f,
        Instruction::LoadConst {
            dst: item,
            constant: Constant::I32(42),
        },
    );
    let object = temp(f, Ty::structure(structure.clone()));
    append(
        f,
        Instruction::MakeStruct {
            dst: object,
            structure: structure.clone(),
            fields: [StructFieldInit {
                slot: 0,
                value: item,
            }]
            .into_iter()
            .collect(),
        },
    );
    let array = temp(f, Ty::array(Box::new(small.clone())));
    append(
        f,
        Instruction::MakeArray {
            dst: array,
            element: small.clone(),
            elements: [item, item].into_iter().collect(),
        },
    );
    let tuple = temp(
        f,
        Ty::tuple(vec![Ty::builtin(BuiltinType::I32), small.clone()]),
    );
    append(
        f,
        Instruction::MakeTuple {
            dst: tuple,
            elements: [value(2), item].into_iter().collect(),
        },
    );
    let field_dst = temp(f, small.clone());
    let array_dst = temp(f, small.clone());
    let tuple_dst = temp(f, small);
    let field = append(
        f,
        Instruction::ReadAggregateField {
            dst: field_dst,
            base: object,
            field: AggregateFieldRef {
                owner: structure,
                slot: 0,
            },
        },
    );
    let array = append(
        f,
        Instruction::ReadAggregateIndex {
            dst: array_dst,
            base: array,
            index: value(1),
        },
    );
    let tuple_read = append(
        f,
        Instruction::ReadAggregateIndex {
            dst: tuple_dst,
            base: tuple,
            index: value(1),
        },
    );
    verify_mir(good.clone(), &Default::default()).unwrap();
    for (dst, op, reason) in [
        (field_dst, field, "field read"),
        (array_dst, array, "array indexed value"),
        (tuple_dst, tuple_read, "tuple indexed value"),
    ] {
        let mut edited = good.clone();
        edited.functions[0]
            .semantic
            .registers
            .insert(dst.temp.index(), Ty::builtin(BuiltinType::I32));
        assert_exact_error(edited, op, reason);
    }
    let mut in_place_update = good;
    let update = append(
        &mut in_place_update.functions[0],
        Instruction::WriteAggregateIndex {
            base: tuple,
            index: value(1),
            value: item,
        },
    );
    assert_exact_error(
        in_place_update,
        update,
        "tuple update must produce a new SSA value",
    );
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
