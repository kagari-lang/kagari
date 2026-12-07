use crate::{
    analysis::FunctionAnalysis,
    debug::{MirFunctionDebugMetadata, MirLexicalScope, MirLocalDebugInfo},
    function::{BasicBlock, MirFunction, MirLocal, MirModule, MirParameter, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{Constant, Instruction as I, MirValue, PathRef, Terminator},
    verify::{Context, MirVerificationError, MirVerificationErrorKind, verify_function},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::{
    abi::representation::ValueType,
    contracts::ContractError,
    effects::EffectSet,
    exec_types::{ClosureKind, ConcreteFunctionIdentity, GeneratedEntry},
    slots::SemanticSlots,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

fn block(instructions: Vec<I>, terminator: Terminator) -> BasicBlock {
    BasicBlock {
        parameters: Vec::new(),
        edge_arguments: Default::default(),
        instruction_spans: vec![Default::default(); instructions.len()],
        instruction_scopes: vec![0; instructions.len()],
        instructions,
        terminator: Some(terminator),
        terminator_span: Some(Default::default()),
        terminator_scope: Some(0),
    }
}

const PHYSICAL: [ValueType; 14] = [
    ValueType::HostHandle,
    ValueType::HeapObject,
    ValueType::HostHandle,
    ValueType::Unit,
    ValueType::HeapObject,
    ValueType::I32,
    ValueType::HeapObject,
    ValueType::HeapObject,
    ValueType::I32,
    ValueType::HostHandle,
    ValueType::HostHandle,
    ValueType::HeapObject,
    ValueType::HostHandle,
    ValueType::HostHandle,
];

fn value(index: usize) -> MirValue {
    MirValue {
        temp: TempId::new(index),
        ty: PHYSICAL[index],
    }
}

fn retention_fixture() -> MirModule {
    let identity = ModuleIdentity::single_file("retention");
    let root = DefinitionId::root(identity.clone()).unwrap();
    let declaration = root.child(DefinitionKind::Function, "wait", 0).unwrap();
    let host = Ty::host(root.child(DefinitionKind::HostType, "Player", 0).unwrap());
    let core = DefinitionId::root(ModuleIdentity::single_file("core")).unwrap();
    let unit = Ty::builtin(BuiltinType::Unit);
    let future = Ty::native_object(NominalTy {
        declaration: core.child(DefinitionKind::NativeType, "Future", 0).unwrap(),
        arguments: vec![unit.clone()],
        associated_types: Default::default(),
    });

    let player = LocalId::new(0);
    let id = InstanceId::new(0);
    let blocks = vec![
        block(
            vec![
                I::LoadLocal {
                    dst: value(0),
                    local: player,
                },
                I::LoadLocal {
                    dst: value(1),
                    local: LocalId::new(1),
                },
                I::MakePathView {
                    dst: value(2),
                    root_or_view: value(0),
                    path: PathRef {
                        declaration: None,
                        contract_fingerprint: 0,
                        root_ty: PHYSICAL[0],
                        result_ty: PHYSICAL[0],
                        read_only: true,
                        debug_name: "related".into(),
                    },
                    dynamic_args: Default::default(),
                },
                I::MakeTuple {
                    dst: value(4),
                    elements: [value(0), value(2)].into_iter().collect(),
                },
                I::LoadConst {
                    dst: value(5),
                    constant: Constant::I32(0),
                },
                // Peel a wrapper tuple before selecting a sibling of the view.
                I::MakeTuple {
                    dst: value(6),
                    elements: [value(4)].into_iter().collect(),
                },
                I::ReadAggregateIndex {
                    dst: value(7),
                    base: value(6),
                    index: value(5),
                },
                I::LoadConst {
                    dst: value(8),
                    constant: Constant::I32(0),
                },
                I::ReadAggregateIndex {
                    dst: value(9),
                    base: value(7),
                    index: value(8),
                },
                I::StoreLocal {
                    local: player,
                    src: value(9),
                },
            ],
            Terminator::Jump(BlockId::new(1)),
        ),
        block(
            vec![
                I::LoadLocal {
                    dst: value(10),
                    local: player,
                },
                I::MakeFuture {
                    dst: value(11),
                    function: InstanceId::new(1),
                    arguments: [value(10), value(1)].into_iter().collect(),
                    future: future.clone(),
                },
                I::StoreLocal {
                    local: player,
                    src: value(9),
                },
                I::Await {
                    dst: value(3),
                    value: value(11),
                    future: future.clone(),
                },
            ],
            Terminator::Return(None),
        ),
    ];
    let types = [host.clone(), future.clone()];
    let pair = Ty::tuple(vec![host.clone(), host.clone()]);
    let index = Ty::builtin(BuiltinType::I32);
    let params: Vec<_> = (0..2)
        .map(|index| MirParameter {
            name: format!("arg{index}"),
            local: LocalId::new(index),
            ty: PHYSICAL[index],
        })
        .collect();
    let function = MirFunction {
        carriers: Default::default(),
        semantic: SemanticSlots {
            params: types.clone().into_iter().enumerate().collect(),
            locals: types.into_iter().enumerate().collect(),
            registers: [
                (0, host.clone()),
                (1, future.clone()),
                (2, host.clone()),
                (3, unit.clone()),
                (4, pair.clone()),
                (5, index.clone()),
                (6, Ty::tuple(vec![pair.clone()])),
                (7, pair),
                (8, index),
                (9, host.clone()),
                (10, host.clone()),
                (11, future),
                (12, host.clone()),
                (13, host),
            ]
            .into_iter()
            .collect(),
            result: Some(unit),
            ..Default::default()
        },
        id,
        instance: ConcreteFunctionIdentity {
            generated: None,
            declaration,
            arguments: vec![],
        },
        name: "wait".into(),
        locals: params
            .iter()
            .map(|p| MirLocal {
                name: p.name.clone(),
                ty: p.ty,
            })
            .collect(),
        debug: MirFunctionDebugMetadata {
            lexical_scopes: vec![MirLexicalScope {
                parent: None,
                local: None,
            }],
            locals: params
                .iter()
                .map(|p| MirLocalDebugInfo {
                    local: p.local,
                    name: p.name.clone(),
                    ty: p.ty,
                    is_parameter: true,
                    span: Default::default(),
                })
                .collect(),
            ..Default::default()
        },
        params,
        temps: PHYSICAL.map(|ty| MirTemp { ty }).to_vec(),
        effects: blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .fold(Default::default(), |effects: EffectSet, i| {
                effects.union(i.effects())
            }),
        blocks,
        entry: BlockId::new(0),
        return_type: ValueType::Unit,
    };
    let mut cold_body = function.clone();
    cold_body.id = InstanceId::new(1);
    cold_body.instance = ConcreteFunctionIdentity {
        declaration: root,
        arguments: vec![],
        generated: Some(
            GeneratedEntry::Closure {
                owner: function.instance.clone().into(),
                site: 0,
                kind: ClosureKind::AsyncBlock,
            }
            .into(),
        ),
    };
    cold_body.blocks = vec![block(vec![], Terminator::Return(None))];
    MirModule {
        identity,
        functions: vec![function, cold_body],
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

fn verify_case(
    module: &MirModule,
    function: &MirFunction,
) -> Result<FunctionAnalysis, MirVerificationError> {
    let context = Context {
        function: Some(function.id),
        block: None,
        instruction: None,
        span: None,
        cancel: &Default::default(),
    };
    verify_function(module, function, context, &mut Default::default())
}

#[test]
fn typed_host_local_cannot_hide_path_provenance_at_retention_points() {
    let module = retention_fixture();
    let function = &module.functions[0];
    verify_case(&module, function).unwrap();
    for (at, reason) in [
        (1, "cannot capture a host path view"),
        (3, "host capability live across await"),
    ] {
        let mut invalid = function.clone();
        invalid.blocks[0].instructions[7] = I::LoadConst {
            dst: value(8),
            constant: Constant::I32(1),
        };
        if at == 3 {
            // Capture the original handle, then park the projected debug local.
            invalid.blocks[0].instructions[9] = I::StoreLocal {
                local: LocalId::new(0),
                src: value(0),
            };
        }
        let error = verify_case(&module, &invalid).unwrap_err();
        assert_eq!(error.block, Some(BlockId::new(1)));
        assert_eq!(error.instruction, Some(at));
        assert_eq!(
            error.kind,
            MirVerificationErrorKind::Contract(ContractError::InvalidOperation { reason })
        );
    }
}

#[test]
fn only_the_edge_source_is_live_before_await() {
    let module = retention_fixture();
    let mut function = module.functions[0].clone();
    let mut instructions = function.blocks[0].instructions[..3].to_vec();
    let I::Await { dst, future, .. } = &function.blocks[1].instructions[3] else {
        panic!("await in retention fixture");
    };
    instructions.push(I::Await {
        dst: *dst,
        value: value(1),
        future: future.clone(),
    });
    let target = BlockId::new(1);
    function.blocks[0] = block(instructions, Terminator::Jump(target));
    function.blocks[0].edge_arguments[0] = vec![value(0)];
    function.blocks[1] = block(
        vec![I::StoreLocal {
            local: LocalId::new(0),
            src: value(12),
        }],
        Terminator::Return(None),
    );
    function.blocks[1].parameters = vec![value(12)];

    let analysis = verify_case(&module, &function).unwrap();
    let await_point = analysis
        .block(function.entry)
        .unwrap()
        .instruction(3)
        .unwrap();
    assert!(await_point.live().contains_temp(value(0).temp));
    assert!(!await_point.live().contains_temp(value(12).temp));
    let target_point = analysis.block(target).unwrap().instruction(0).unwrap();
    assert!(target_point.live().contains_temp(value(12).temp));

    function.blocks[0].edge_arguments[0][0] = value(2);
    let error = verify_case(&module, &function).unwrap_err();
    assert_eq!(error.block, Some(function.entry));
    assert_eq!(error.instruction, Some(3));
    assert_eq!(
        error.kind,
        MirVerificationErrorKind::Contract(ContractError::InvalidOperation {
            reason: "host capability live across await",
        })
    );
}

#[test]
fn loop_edge_swaps_path_provenance_in_parallel_before_joining() {
    let module = retention_fixture();
    let mut function = module.functions[0].clone();
    let target = BlockId::new(1);
    function.blocks[0].instructions.truncate(3);
    function.blocks[0].instruction_spans.truncate(3);
    function.blocks[0].instruction_scopes.truncate(3);
    function.blocks[0].edge_arguments[0] = vec![value(2), value(0)];
    let mut capture = function.blocks[1].instructions[1].clone();
    let I::MakeFuture { arguments, .. } = &mut capture else {
        panic!("Future creation in retention fixture");
    };
    arguments[0] = value(13);
    function.blocks[1] = block(vec![capture], Terminator::Jump(target));
    function.blocks[1].parameters = vec![value(12), value(13)];
    function.blocks[1].edge_arguments[0] = vec![value(12), value(13)];
    verify_case(&module, &function).unwrap();

    // Only later loop iterations can capture a view. An in-place sequential
    // update would clobber the first parameter before reading its old fact.
    function.blocks[1].edge_arguments[0].swap(0, 1);
    let error = verify_case(&module, &function).unwrap_err();
    assert_eq!(error.block, Some(target));
    assert_eq!(error.instruction, Some(0));
    assert_eq!(
        error.kind,
        MirVerificationErrorKind::Contract(ContractError::InvalidOperation {
            reason: "cannot capture a host path view",
        })
    );
}
