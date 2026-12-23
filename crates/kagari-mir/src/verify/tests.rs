use crate::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope},
    function::{BasicBlock, MirFunction, MirLocal, MirModule, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{
        AggregateFieldRef, CallTarget, Constant, Instruction, MirValue, OperationResult,
        StructFieldInit, Terminator,
    },
    verify::{MirVerificationErrorKind as Error, verify_mir},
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
            dst: OperationResult::Value(dst),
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
fn divergent_call_requires_a_never_signature_and_no_continuation() {
    let mut good = module();
    let function = &mut good.functions[0];
    function.semantic.result = Some(Ty::builtin(BuiltinType::Never));
    function.return_type = ValueType::Never;
    function.blocks = vec![block(vec![], Terminator::Unreachable)];
    function.effects = Terminator::Unreachable.effects();
    let call = append(
        function,
        Instruction::Call {
            dst: OperationResult::Diverges,
            callee: CallTarget::Function(function.id),
            args: Default::default(),
        },
    );
    verify_mir(good.clone(), &Default::default()).unwrap();

    let mut continued = good.clone();
    append(
        &mut continued.functions[0],
        Instruction::LoadConst {
            dst: value(0),
            constant: Constant::Bool(true),
        },
    );
    let reason = "divergent operation must end its block with Unreachable";
    assert_exact_error(continued, call, reason);

    let mut jumping = good.clone();
    jumping.functions[0].blocks[0].terminator = Some(Terminator::Jump(BlockId::new(0)));
    assert_exact_error(jumping, call, reason);

    let Instruction::Call { dst, .. } = &mut good.functions[0].blocks[0].instructions[call] else {
        unreachable!()
    };
    *dst = OperationResult::DiscardUnit;
    let error = verify_mir(good, &Default::default()).unwrap_err();
    assert_eq!(error.instruction, Some(call));
    assert_eq!(
        error.kind,
        Error::Contract(ContractError::TypeMismatch {
            context: "call destination",
            expected: ValueType::Never,
            found: ValueType::Unit,
        })
    );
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
        is_value: false,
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
    let make = append(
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
                owner: structure.clone(),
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
    let mut product = good.clone();
    product.structures[0].is_value = true;
    assert_eq!(
        verify_mir(product.clone(), &Default::default())
            .unwrap_err()
            .kind,
        Error::InvalidStructLayout
    );
    product.structures[0].fields[0].mutable = false;
    assert_exact_error(product.clone(), make, "struct destination");
    product.functions[0]
        .semantic
        .registers
        .insert(object.temp.index(), Ty::value_struct(structure.clone()));
    verify_mir(product.clone(), &Default::default()).unwrap();
    let write = append(
        &mut product.functions[0],
        Instruction::WriteAggregateField {
            base: object,
            field: AggregateFieldRef {
                owner: structure,
                slot: 0,
            },
            value: item,
        },
    );
    let error = verify_mir(product, &Default::default()).unwrap_err();
    assert_eq!(error.instruction, Some(write));
    assert_eq!(error.kind, Error::ReadOnlyField);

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
fn liveness_of_entry_reachable_cycle_does_not_require_an_exit() {
    let mut module = module();
    let loop_id = BlockId::new(1);
    let loop_body = &mut module.functions[0].blocks[loop_id.index()];
    loop_body.terminator = Some(Terminator::Jump(loop_id));
    loop_body.edge_arguments[0] = vec![value(3)];
    let verified = verify_mir(module, &Default::default()).unwrap();
    let facts = verified
        .analysis(InstanceId::new(0))
        .unwrap()
        .block(loop_id)
        .unwrap();
    assert!(facts.reachable());
    assert_eq!(
        facts.terminator().live().temps().collect::<Vec<_>>(),
        [value(3).temp]
    );
    assert_eq!(facts.terminator().roots().temps().next(), None);
}

#[test]
fn sparse_points_do_not_allocate_dense_snapshots_for_a_wide_frame() {
    const SPARSE_END: usize = 3000;
    // Sparse ramps consume less memory. Keep a wide enough dense middle
    // to exceed the unchanged 64 MiB limit even after that reduction.
    const DENSE_END: usize = 6000;
    let mut module = module();
    let function = &mut module.functions[0];
    function.temps.resize(
        65_537,
        MirTemp {
            ty: ValueType::Unit,
        },
    );
    let unit = |index| MirValue {
        temp: TempId::new(index),
        ty: ValueType::Unit,
    };
    let load = |index| Instruction::LoadConst {
        dst: unit(index),
        constant: Constant::Unit,
    };
    for index in 4..SPARSE_END {
        function
            .semantic
            .registers
            .insert(index, Ty::builtin(BuiltinType::Unit));
        append(function, load(index));
    }
    let sink = LocalId::new(0);
    function.locals.push(MirLocal {
        name: "sink".into(),
        ty: ValueType::Unit,
    });
    function
        .semantic
        .locals
        .insert(sink.index(), Ty::builtin(BuiltinType::Unit));
    // Cross the inline snapshot boundary in both directions with a live
    // operand whose logical ID cannot be represented by a physical slot.
    let first = function.blocks[0].instructions.len();
    for index in [65_535, 65_536] {
        function
            .semantic
            .registers
            .insert(index, Ty::builtin(BuiltinType::Unit));
        append(function, load(index));
    }
    for index in [65_535, 65_536] {
        append(
            function,
            Instruction::StoreLocal {
                local: sink,
                src: unit(index),
            },
        );
    }
    let sparse = verify_mir(module.clone(), &Default::default()).unwrap();
    let facts = sparse
        .analysis(InstanceId::new(0))
        .unwrap()
        .block(BlockId::new(0))
        .unwrap();
    assert_eq!(facts.terminator().logical_offset(), SPARSE_END + 3);
    for (offset, expected) in [
        &[0, 1, 2][..],
        &[0, 1, 2, 65_535],
        &[0, 1, 2, 65_535, 65_536],
        &[0, 1, 2, 65_536],
    ]
    .into_iter()
    .enumerate()
    {
        let point = facts.instruction(first + offset).unwrap();
        assert_eq!(
            point.live().temps().map(TempId::index).collect::<Vec<_>>(),
            expected
        );
    }
    assert_eq!(
        facts.terminator().live().temps().collect::<Vec<_>>(),
        [value(0).temp, value(1).temp, value(2).temp]
    );

    // Defining and then reading thousands of values makes the same frame
    // actually retain dense snapshots over thousands of points.
    let function = &mut module.functions[0];
    for index in SPARSE_END..DENSE_END {
        function
            .semantic
            .registers
            .insert(index, Ty::builtin(BuiltinType::Unit));
        append(function, load(index));
    }
    for index in 4..DENSE_END {
        append(
            function,
            Instruction::StoreLocal {
                local: sink,
                src: unit(index),
            },
        );
    }
    assert_eq!(
        verify_mir(module, &Default::default()).unwrap_err().kind,
        Error::Limit {
            resource: "MIR retained analysis bytes",
            limit: 64 * 1024 * 1024,
        }
    );
}

#[test]
fn a_temporary_cannot_be_defined_twice() {
    let mut module = module();
    let block = &mut module.functions[0].blocks[0];
    let duplicate = block.instructions[0].clone();
    let value = duplicate.output().unwrap();
    block.instructions.insert(1, duplicate);
    block
        .instruction_spans
        .insert(1, block.instruction_spans[0]);
    block
        .instruction_scopes
        .insert(1, block.instruction_scopes[0]);
    let error = verify_mir(module, &Default::default()).unwrap_err();
    assert_eq!(error.block, Some(BlockId::new(0)));
    assert_eq!(error.kind, Error::DuplicateTempDefinition(value.temp));
}
