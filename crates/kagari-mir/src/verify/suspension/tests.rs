use super::analyze_entry;
use crate::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope, MirLocalDebugInfo},
    function::{BasicBlock, MirFunction, MirLocal, MirModule, MirParameter, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{Instruction as I, MirValue, OperationResult, Terminator},
    verify::MirVerificationErrorKind as Error,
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

fn host_across_await() -> MirModule {
    let identity = ModuleIdentity::single_file("suspension");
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

#[test]
fn only_the_edge_source_is_live_before_await() {
    let module = host_across_await();
    let analysis = analyze_entry(&module).unwrap();
    let entry = analysis.block(BlockId::new(0)).unwrap();
    let await_point = entry.instruction(3).unwrap();
    let player = LocalId::new(0);
    let source = TempId::new(0);
    let parameter = TempId::new(4);
    let (locals, temps) = module.functions[0].root_slots();
    assert!(locals.contains(&player));
    assert!(temps.contains(&source));
    assert!(entry.instruction(0).unwrap().roots().contains_local(player));
    assert!(!await_point.live().contains_temp(parameter));
    // The edge target overwrites the parameter before any script read. Its
    // lexical visibility must not create demand at either kind of point.
    for point in [await_point, entry.terminator()] {
        assert!(point.debug_available().contains_local(player));
        assert!(!point.live().contains_local(player));
        assert!(point.live().contains_temp(source));
        assert!(point.roots().contains_temp(source));
        assert!(!point.roots().contains_local(player));
    }
    let target_point = analysis
        .block(BlockId::new(1))
        .unwrap()
        .instruction(0)
        .unwrap();
    assert!(target_point.live().contains_temp(parameter));
    assert!(target_point.roots().contains_temp(parameter));
}

#[test]
fn future_capture_requires_the_exact_host_type_even_with_the_same_carrier() {
    let mut module = host_across_await();
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    let team = Ty::host(root.child(DefinitionKind::HostType, "Team", 0).unwrap());
    let callee = &mut module.functions[1];
    callee.semantic.params.insert(0, team.clone());
    callee.semantic.locals.insert(0, team);
    let error = analyze_entry(&module).unwrap_err();
    assert_eq!(error.instruction, Some(2));
    assert_eq!(error.kind, Error::InvalidCall(InstanceId::new(1)));
}

#[test]
fn a_host_value_cannot_use_the_heap_carrier_of_a_capture_cell() {
    let mut module = host_across_await();
    module.functions[0].temps[0].ty = ValueType::HeapObject;
    let error = analyze_entry(&module).unwrap_err();
    assert_eq!(error.kind, Error::InvalidTemp(TempId::new(0)));
}
