use super::promote;
use crate::{
    analysis::SafepointKind,
    debug::{MirFunctionDebugMetadata, MirLexicalScope, MirLocalDebugInfo},
    function::{BasicBlock, MirCarrier, MirFunction, MirLocal, MirModule, MirParameter, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{Constant, Instruction as I, MirValue, Terminator as T},
    verify::{MirVerificationErrorKind as Error, verify_mir},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_exec::{
    abi::representation::semantic_representation, exec_types::ConcreteFunctionIdentity,
    slots::SemanticSlots,
};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::slice;

fn value(index: usize, ty: &Ty) -> MirValue {
    MirValue {
        temp: TempId::new(index),
        ty: semantic_representation(ty),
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

fn module(blocks: Vec<BasicBlock>, locals: &[Ty], registers: &[Ty], result: Ty) -> MirModule {
    let identity = ModuleIdentity::single_file("promotion");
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
        functions: vec![MirFunction {
            carriers: Default::default(),
            semantic: SemanticSlots {
                registers: registers.iter().cloned().enumerate().collect(),
                locals: locals.iter().cloned().enumerate().collect(),
                result: Some(result.clone()),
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
            locals: locals
                .iter()
                .enumerate()
                .map(|(index, ty)| MirLocal {
                    name: format!("home_{index}"),
                    ty: semantic_representation(ty),
                })
                .collect(),
            temps: registers
                .iter()
                .map(|ty| MirTemp {
                    ty: semantic_representation(ty),
                })
                .collect(),
            blocks,
            entry: BlockId::new(0),
            return_type: semantic_representation(&result),
            effects,
            debug: MirFunctionDebugMetadata {
                lexical_scopes: vec![MirLexicalScope {
                    parent: None,
                    local: None,
                }],
                ..Default::default()
            },
        }],
    }
}

fn run(module: &mut MirModule) {
    promote(
        &mut module.functions[0],
        10_000,
        &CancellationToken::default(),
    )
    .unwrap();
}

fn jump(target: usize) -> T {
    T::Jump(BlockId::new(target))
}

fn branch(cond: MirValue, then_block: usize, else_block: usize) -> T {
    T::Branch {
        cond,
        then_block: BlockId::new(then_block),
        else_block: BlockId::new(else_block),
    }
}

fn scalar_loop() -> MirModule {
    let scalar = Ty::builtin(BuiltinType::I8);
    let bool_ty = Ty::builtin(BuiltinType::Bool);
    let v = |index| value(index, &scalar);
    let test = value(0, &bool_ty);
    let local = LocalId::new(0);
    let mut blocks = vec![
        block(
            vec![
                I::LoadConst {
                    dst: test,
                    constant: Constant::Bool(false),
                },
                I::LoadConst {
                    dst: v(1),
                    constant: Constant::I32(5),
                },
                I::StoreLocal { local, src: v(1) },
            ],
            jump(1),
        ),
        block(vec![I::LoadLocal { dst: v(2), local }], branch(test, 2, 5)),
        block(vec![], branch(test, 3, 4)),
        block(
            vec![
                I::LoadConst {
                    dst: v(3),
                    constant: Constant::I32(10),
                },
                I::StoreLocal { local, src: v(3) },
            ],
            branch(test, 6, 6),
        ),
        block(vec![], jump(6)),
        block(vec![], T::Return(Some(v(2)))),
        block(vec![], jump(1)),
    ];
    blocks[3].edge_arguments = [vec![v(1)], vec![v(3)]];
    blocks[4].edge_arguments[0] = vec![v(1)];
    blocks[6].parameters.push(v(4));
    module(
        blocks,
        slice::from_ref(&scalar),
        &[
            bool_ty,
            scalar.clone(),
            scalar.clone(),
            scalar.clone(),
            scalar.clone(),
        ],
        scalar.clone(),
    )
}

#[test]
fn loop_renames_the_diamond_and_appends_to_each_existing_edge() {
    let mut input = scalar_loop();
    verify_mir(input.clone(), &Default::default()).unwrap();
    run(&mut input);
    let function = &input.functions[0];
    let blocks = &function.blocks;
    let [header] = blocks[1].parameters.as_slice() else {
        panic!("expected a loop parameter")
    };
    let [existing, join] = blocks[6].parameters.as_slice() else {
        panic!("expected one new join parameter")
    };
    let scalar = Ty::builtin(BuiltinType::I8);
    let v = |index| value(index, &scalar);
    assert_eq!(*existing, v(4));
    assert_eq!(blocks[0].edge_arguments[0], [v(1)]);
    assert_eq!(
        blocks[3].edge_arguments,
        [vec![v(1), v(3)], vec![v(3), v(3)]]
    );
    assert_eq!(blocks[4].edge_arguments[0], [v(1), *header]);
    assert_eq!(blocks[6].edge_arguments[0], [*join]);
    assert!(
        matches!(blocks[1].instructions.as_slice(), [I::Move { dst, src }] if *dst == v(2) && src == header)
    );
    assert_eq!(function.semantic.registers[&header.temp.index()], scalar);
    assert_eq!(function.semantic.registers[&join.temp.index()], scalar);
    assert!(function.locals.is_empty());
    assert!(function.semantic.locals.is_empty());
    verify_mir(input, &Default::default()).unwrap();
}

#[test]
fn a_backedge_store_is_not_an_initial_value() {
    let mut input = scalar_loop();
    let entry = &mut input.functions[0].blocks[0];
    entry.instructions.pop();
    entry.instruction_spans.pop();
    entry.instruction_scopes.pop();
    run(&mut input);
    assert!(input.functions[0].blocks[1].parameters.is_empty());
    assert_eq!(
        verify_mir(input, &Default::default()).unwrap_err().kind,
        Error::UninitializedLocal(LocalId::new(0))
    );
}

#[test]
fn keeps_the_home_when_a_dead_edge_would_need_a_new_argument() {
    let mut input = scalar_loop();
    let function = &mut input.functions[0];
    let mut dead = block(vec![], jump(6));
    dead.edge_arguments[0].push(function.blocks[3].edge_arguments[0][0]);
    function.blocks.push(dead);
    run(&mut input);
    let function = &input.functions[0];
    assert_eq!(function.locals.len(), 1);
    assert_eq!(function.blocks[6].parameters.len(), 1);
    assert_eq!(function.blocks[7].edge_arguments[0].len(), 1);
    verify_mir(input, &Default::default()).unwrap();
}

#[test]
fn heap_join_keeps_the_exact_type_and_is_rooted_across_an_allocation() {
    let element = Ty::builtin(BuiltinType::I32);
    let array = Ty::array(Box::new(element.clone()));
    let bool_ty = Ty::builtin(BuiltinType::Bool);
    let test = value(0, &bool_ty);
    let v = |index| value(index, &array);
    let local = LocalId::new(0);
    let alloc = |index| I::MakeArray {
        dst: v(index),
        element: element.clone(),
        elements: Default::default(),
    };
    let mut input = module(
        vec![
            block(
                vec![I::LoadConst {
                    dst: test,
                    constant: Constant::Bool(false),
                }],
                branch(test, 1, 2),
            ),
            block(vec![alloc(1), I::StoreLocal { local, src: v(1) }], jump(3)),
            block(vec![alloc(2), I::StoreLocal { local, src: v(2) }], jump(3)),
            block(
                vec![alloc(3), I::LoadLocal { dst: v(4), local }],
                T::Return(Some(v(4))),
            ),
        ],
        slice::from_ref(&array),
        &[
            bool_ty,
            array.clone(),
            array.clone(),
            array.clone(),
            array.clone(),
        ],
        array.clone(),
    );
    run(&mut input);
    let function = &input.functions[0];
    let join = function.blocks[3].parameters[0];
    assert_eq!(function.semantic.registers[&join.temp.index()], array);
    assert_eq!(function.blocks[1].edge_arguments[0], [v(1)]);
    assert_eq!(function.blocks[2].edge_arguments[0], [v(2)]);
    let verified = verify_mir(input, &Default::default()).unwrap();
    let analysis = verified.analysis(InstanceId::new(0)).unwrap();
    let safepoint = analysis
        .block(BlockId::new(3))
        .unwrap()
        .instruction(0)
        .unwrap();
    assert_eq!(safepoint.safepoint(), SafepointKind::Runtime);
    assert_eq!(safepoint.roots().temps().collect::<Vec<_>>(), [join.temp]);
    assert_eq!(safepoint.roots().locals().count(), 0);
}

#[test]
fn a_cell_carrier_can_share_the_exact_type_of_its_heap_payload() {
    let element = Ty::builtin(BuiltinType::I32);
    let payload = Ty::array(Box::new(element.clone()));
    let v = |index| value(index, &payload);
    let local = LocalId::new(0);
    let mut input = module(
        vec![block(
            vec![
                I::MakeArray {
                    dst: v(0),
                    element,
                    elements: Default::default(),
                },
                I::MakeCell {
                    dst: v(1),
                    value: v(0),
                },
                I::StoreLocal { local, src: v(1) },
                I::LoadLocal { dst: v(2), local },
                I::ReadCell {
                    dst: v(3),
                    cell: v(2),
                },
            ],
            T::Return(Some(v(3))),
        )],
        slice::from_ref(&payload),
        &[
            payload.clone(),
            payload.clone(),
            payload.clone(),
            payload.clone(),
        ],
        payload.clone(),
    );
    let carriers = &mut input.functions[0].carriers;
    carriers.locals.insert(local.index(), MirCarrier::Cell);
    carriers.registers = [(1, MirCarrier::Cell), (2, MirCarrier::Cell)].into();
    run(&mut input);
    let function = &input.functions[0];
    assert_eq!(function.locals.len(), 1);
    assert!(
        matches!(function.blocks[0].instructions[2], I::StoreLocal { local: home, src } if home == local && src == v(1))
    );
    assert!(
        matches!(function.blocks[0].instructions[3], I::LoadLocal { local: home, dst } if home == local && dst == v(2))
    );
    verify_mir(input, &Default::default()).unwrap();
}

#[test]
fn compaction_preserves_abi_homes_and_lexical_debug_availability() {
    let ty = Ty::builtin(BuiltinType::I32);
    let v = |index| value(index, &ty);
    let (argument, scratch, authored) = (LocalId::new(0), LocalId::new(1), LocalId::new(2));
    let mut body = block(
        vec![
            I::LoadLocal {
                dst: v(0),
                local: argument,
            },
            I::StoreLocal {
                local: scratch,
                src: v(0),
            },
            I::LoadLocal {
                dst: v(1),
                local: scratch,
            },
            I::StoreLocal {
                local: authored,
                src: v(1),
            },
            I::LoadLocal {
                dst: v(2),
                local: authored,
            },
        ],
        T::Return(Some(v(2))),
    );
    body.instruction_scopes[3..].fill(1);
    body.terminator_scope = Some(1);
    let span = Span::new(4, 8);
    body.instruction_spans[2] = span;
    let mut input = module(
        vec![body],
        &[ty.clone(), ty.clone(), ty.clone()],
        &[ty.clone(), ty.clone(), ty.clone()],
        ty.clone(),
    );
    let function = &mut input.functions[0];
    function.params.push(MirParameter {
        local: argument,
        name: "argument".into(),
        ty: v(0).ty,
    });
    function.semantic.params.insert(0, ty.clone());
    for (local, name, is_parameter) in [(argument, "argument", true), (authored, "authored", false)]
    {
        function.debug.locals.push(MirLocalDebugInfo {
            local,
            name: name.into(),
            span,
            ty: v(0).ty,
            is_parameter,
        });
    }
    function.debug.lexical_scopes.push(MirLexicalScope {
        parent: Some(0),
        local: Some(authored),
    });
    run(&mut input);
    let function = &input.functions[0];
    let body = &function.blocks[0];
    assert_eq!(function.params[0].local, argument);
    assert_eq!(function.debug.locals[1].local, scratch);
    assert_eq!(function.debug.lexical_scopes[1].local, Some(scratch));
    assert_eq!(body.instruction_spans[1], span);
    assert_eq!(body.instruction_scopes, [0, 0, 1, 1]);
    assert!(
        matches!(body.instructions.as_slice(), [I::LoadLocal { local: param, .. }, I::Move { .. }, I::StoreLocal { local: store, .. }, I::LoadLocal { local: load, .. }] if *param == argument && *store == scratch && *load == scratch)
    );
    let verified = verify_mir(input, &Default::default()).unwrap();
    let analysis = verified.analysis(InstanceId::new(0)).unwrap();
    let block = analysis.block(BlockId::new(0)).unwrap();
    assert!(
        !block
            .instruction(2)
            .unwrap()
            .debug_available()
            .contains_local(scratch)
    );
    assert!(
        block
            .instruction(3)
            .unwrap()
            .debug_available()
            .contains_local(scratch)
    );
}

#[test]
fn rejects_budget_exhaustion_and_cancellation() {
    let mut input = scalar_loop();
    let cancel = CancellationToken::default();
    assert!(matches!(
        promote(&mut input.functions[0], 24, &cancel)
            .unwrap_err()
            .kind,
        Error::Limit { limit: 24, .. }
    ));
    cancel.cancel();
    assert_eq!(
        promote(&mut input.functions[0], 10_000, &cancel)
            .unwrap_err()
            .kind,
        Error::Cancelled
    );
}
