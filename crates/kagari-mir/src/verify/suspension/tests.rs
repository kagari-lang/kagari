use crate::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope, MirLocalDebugInfo},
    function::{BasicBlock, MirFunction, MirLocal, MirModule, MirParameter, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{Instruction as I, MirValue, OperationResult, Terminator},
    verify::{Context, layout, verify_function},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::{
    abi::representation::{ValueType, semantic_representation},
    exec_types::{ClosureKind, ConcreteFunctionIdentity, GeneratedEntry},
    slots::SemanticSlots,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

fn block(instructions: Vec<I>, terminator: Terminator) -> BasicBlock {
    BasicBlock {
        parameters: vec![],
        edge_arguments: Default::default(),
        instruction_spans: vec![Default::default(); instructions.len()],
        instruction_scopes: vec![0; instructions.len()],
        instructions,
        terminator: Some(terminator),
        terminator_span: Some(Default::default()),
        terminator_scope: Some(0),
    }
}

#[test]
fn only_the_edge_source_is_live_before_await() {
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
    let params = [host.clone(), future.clone()];
    let temps = [
        host.clone(),
        future.clone(),
        future.clone(),
        unit.clone(),
        host,
    ];
    let value = |index: usize| MirValue {
        temp: TempId::new(index),
        ty: semantic_representation(&temps[index]),
    };
    let player = LocalId::new(0);
    let entry = BlockId::new(0);
    let target = BlockId::new(1);
    let instance = ConcreteFunctionIdentity {
        declaration,
        generated: None,
        arguments: vec![],
    };
    let mut start = block(
        vec![
            I::LoadLocal {
                dst: value(0),
                local: player,
            },
            I::LoadLocal {
                dst: value(1),
                local: LocalId::new(1),
            },
            I::MakeFuture {
                dst: value(2),
                function: InstanceId::new(1),
                arguments: [value(0), value(1)].into_iter().collect(),
                future: future.clone(),
            },
            I::Await {
                dst: OperationResult::Value(value(3)),
                value: value(2),
                future,
            },
        ],
        Terminator::Jump(target),
    );
    start.edge_arguments[0] = vec![value(0)];
    let mut end = block(
        vec![I::StoreLocal {
            local: player,
            src: value(4),
        }],
        Terminator::Return(None),
    );
    end.parameters = vec![value(4)];
    let blocks = vec![start, end];
    let function = MirFunction {
        carriers: Default::default(),
        semantic: SemanticSlots {
            params: params.clone().into_iter().enumerate().collect(),
            locals: params.iter().cloned().enumerate().collect(),
            registers: temps.iter().cloned().enumerate().collect(),
            result: Some(unit),
            ..Default::default()
        },
        id: InstanceId::new(0),
        instance: instance.clone(),
        name: "wait".into(),
        params: params
            .iter()
            .enumerate()
            .map(|(index, ty)| MirParameter {
                name: format!("arg{index}"),
                local: LocalId::new(index),
                ty: semantic_representation(ty),
            })
            .collect(),
        locals: params
            .iter()
            .enumerate()
            .map(|(index, ty)| MirLocal {
                name: format!("arg{index}"),
                ty: semantic_representation(ty),
            })
            .collect(),
        debug: MirFunctionDebugMetadata {
            lexical_scopes: vec![MirLexicalScope {
                parent: None,
                local: None,
            }],
            locals: params
                .iter()
                .enumerate()
                .map(|(index, ty)| MirLocalDebugInfo {
                    local: LocalId::new(index),
                    name: format!("arg{index}"),
                    ty: semantic_representation(ty),
                    is_parameter: true,
                    mutable: false,
                    span: Default::default(),
                })
                .collect(),
            ..Default::default()
        },
        temps: temps
            .iter()
            .map(|ty| MirTemp {
                ty: semantic_representation(ty),
            })
            .collect(),
        effects: blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .fold(Default::default(), |effects, instruction| {
                effects.union(instruction.effects())
            }),
        blocks,
        entry,
        return_type: ValueType::Unit,
    };
    let mut cold_body = function.clone();
    cold_body.id = InstanceId::new(1);
    cold_body.instance = ConcreteFunctionIdentity {
        declaration: root,
        arguments: vec![],
        generated: Some(
            GeneratedEntry::Closure {
                owner: instance.into(),
                site: 0,
                kind: ClosureKind::AsyncBlock,
            }
            .into(),
        ),
    };
    cold_body.blocks = vec![block(vec![], Terminator::Return(None))];
    let module = MirModule {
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
    };
    let function = &module.functions[0];
    let context = Context {
        function: Some(function.id),
        block: None,
        instruction: None,
        span: None,
        cancel: &Default::default(),
    };
    // This local liveness witness supplies no Host declaration inventory.
    let checked = layout::ModuleIndex {
        module: &module,
        named: Default::default(),
        methods: Default::default(),
        structures: Default::default(),
        enumerations: Default::default(),
    };
    let analysis = verify_function(&checked, function, true, context).unwrap();
    let await_point = analysis.block(entry).unwrap().instruction(3).unwrap();
    assert!(await_point.live().contains_temp(value(0).temp));
    assert!(!await_point.live().contains_temp(value(4).temp));
    // The edge target overwrites the parameter before any script read. Its
    // lexical visibility must not create demand at either kind of point.
    for point in [await_point, analysis.block(entry).unwrap().terminator()] {
        assert!(point.debug_available().contains_local(player));
        assert!(!point.live().contains_local(player));
        assert!(point.live().contains_temp(value(0).temp));
    }
    let target_point = analysis.block(target).unwrap().instruction(0).unwrap();
    assert!(target_point.live().contains_temp(value(4).temp));
}
