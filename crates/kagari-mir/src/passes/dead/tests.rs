use super::find;
use crate::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope, MirLocalDebugInfo},
    function::{BasicBlock, MirFunction, MirLocal, MirModule, MirParameter, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{
        CallTarget, Constant, Instruction as I, MirValue, OperationResult, Terminator as T,
    },
    passes::{Work, compaction},
    program::{
        records::MirProgram,
        updates::{self, EvidenceInputs},
        verify_program,
    },
    verify::{VerifiedMirModule, verify_mir},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_exec::{
    abi::representation::ValueType,
    declarations::{
        FnDecl, NativeDeclaration, TypeDef, TypeDefKind, callable::CallableImplementation,
        native::NativeStorageLayout,
    },
    effects::EffectSet,
    exec_types::{
        ClosureKind, ConcreteFunctionIdentity, GeneratedEntry, PublicItem,
        named::{NamedContract, NamedDeclaration},
    },
    native_import::NativeImport,
    operations::BinaryOp,
    slots::SemanticSlots,
    updates::{BodyClassification, SourceRecord},
};
use kagari_types::{
    callable::Signature,
    declaration::FnSignatureCore,
    language::binding,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, TyKind},
    visibility::Visibility,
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

fn jump(target: usize) -> T {
    T::Jump(BlockId::new(target))
}

fn function(blocks: Vec<BasicBlock>, types: &[ValueType], return_type: ValueType) -> MirFunction {
    let semantic = |ty| match ty {
        ValueType::I32 => Some(Ty::builtin(BuiltinType::I32)),
        ValueType::Bool => Some(Ty::builtin(BuiltinType::Bool)),
        ValueType::Unit => Some(Ty::builtin(BuiltinType::Unit)),
        _ => None,
    };
    let root = DefinitionId::root(ModuleIdentity::single_file("dce")).unwrap();
    MirFunction {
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
                .filter_map(|(i, &ty)| Some((i, semantic(ty)?)))
                .collect(),
            result: semantic(return_type),
            ..Default::default()
        },
        params: vec![],
        locals: vec![],
        temps: types.iter().map(|&ty| MirTemp { ty }).collect(),
        entry: BlockId::new(0),
        return_type,
        effects: blocks.iter().fold(EffectSet::default(), |effects, block| {
            block.instructions.iter().fold(
                effects.union(block.terminator.as_ref().unwrap().effects()),
                |effects, instruction| effects.union(instruction.effects()),
            )
        }),
        blocks,
        debug: MirFunctionDebugMetadata {
            lexical_scopes: vec![MirLexicalScope {
                parent: None,
                local: None,
            }],
            ..Default::default()
        },
    }
}

fn module(functions: Vec<MirFunction>) -> MirModule {
    MirModule {
        identity: ModuleIdentity::single_file("dce"),
        source_name: String::new(),
        functions,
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

fn eliminate(module: MirModule) -> (VerifiedMirModule, usize) {
    let cancel = CancellationToken::default();
    let mut work = Work::checked(&cancel, false);
    let checked = verify_mir(module, &cancel).unwrap();
    let removals = find(&checked.functions, &mut work).unwrap();
    assert!(!removals.is_empty());
    let mut raw = checked.into_unverified();
    compaction::apply(&mut raw.functions, &removals, &mut work).unwrap();
    (verify_mir(raw, &cancel).unwrap(), removals.len())
}

#[test]
fn a_dead_loop_cycle_does_not_root_edge_arguments_but_both_live_arms_survive() {
    let flag = value(0, ValueType::Bool);
    let mut entry = block(
        vec![
            load(1, 0),
            load(2, 41),
            I::LoadConst {
                dst: flag,
                constant: Constant::Bool(true),
            },
            load(3, 42),
            load(4, 0),
        ],
        T::Branch {
            cond: flag,
            then_block: BlockId::new(2),
            else_block: BlockId::new(2),
        },
    );
    entry.edge_arguments = [vec![int(1), int(2), int(4)], vec![int(4), int(3), int(1)]];
    // SSA recurrence setup is synthetic, not an authored observation.
    entry.instruction_spans[0] = Span::default();
    entry.instruction_spans[4] = Span::default();
    let mut header = block(vec![], jump(3));
    header.parameters = vec![int(5), int(6), int(7)];
    header.edge_arguments[0] = header.parameters.clone();
    let mut latch = block(
        vec![I::Move {
            dst: int(11),
            src: int(8),
        }],
        T::Branch {
            cond: flag,
            then_block: BlockId::new(2),
            else_block: BlockId::new(4),
        },
    );
    latch.instruction_spans[0] = Span::default();
    latch.parameters = vec![int(8), int(9), int(10)];
    latch.edge_arguments[0] = vec![int(11), int(9), int(10)];
    let mut types = [ValueType::I32; 12];
    types[0] = ValueType::Bool;
    let mut body = function(
        vec![
            block(vec![], T::Unreachable),
            entry,
            header,
            latch,
            block(vec![], T::Return(Some(int(9)))),
        ],
        &types,
        ValueType::I32,
    );
    body.entry = BlockId::new(1);
    let (checked, removed) = eliminate(module(vec![body]));
    let body = &checked.functions[0];
    assert_eq!(removed, 3);
    assert_eq!(body.entry, BlockId::new(0));
    let [entry, header, latch, exit] = body.blocks.as_slice() else {
        panic!("only executable blocks should remain")
    };
    assert!(
        matches!(&entry.terminator, Some(T::Branch { then_block, else_block, .. }) if then_block.index() == 1 && else_block.index() == 1)
    );
    assert_eq!(entry.edge_arguments, [vec![int(2)], vec![int(3)]]);
    assert_eq!(
        entry.instruction_spans,
        [Span::new(1, 2), Span::new(2, 3), Span::new(3, 4)]
    );
    assert_eq!(header.parameters, [int(6)]);
    assert_eq!(header.edge_arguments[0], [int(6)]);
    assert!(matches!(&header.terminator, Some(T::Jump(target)) if target.index() == 2));
    assert!(latch.instructions.is_empty());
    assert_eq!(latch.parameters, [int(9)]);
    assert_eq!(latch.edge_arguments, [vec![int(9)], vec![]]);
    assert!(
        matches!(&latch.terminator, Some(T::Branch { then_block, else_block, .. }) if then_block.index() == 1 && else_block.index() == 3)
    );
    assert!(matches!(&exit.terminator, Some(T::Return(Some(result))) if *result == int(9)));
}

#[test]
fn unused_parameter_does_not_erase_a_reachable_trap_or_debug_assignment() {
    let local = LocalId::new(0);
    let mut entry = block(
        vec![
            load(0, 1),
            load(1, 0),
            I::StoreLocal { local, src: int(0) },
            I::Binary {
                dst: int(2),
                op: BinaryOp::Div,
                lhs: int(0),
                rhs: int(1),
            },
        ],
        jump(1),
    );
    entry.instruction_scopes[3] = 1;
    entry.terminator_scope = Some(1);
    entry.edge_arguments[0] = vec![int(2)];
    let mut exit = block(vec![], T::Return(None));
    exit.terminator_scope = Some(1);
    exit.parameters = vec![int(3)];
    let mut body = function(vec![entry, exit], &[ValueType::I32; 4], ValueType::Unit);
    body.locals.push(MirLocal {
        name: "seen".into(),
        ty: ValueType::I32,
    });
    body.semantic
        .locals
        .insert(0, Ty::builtin(BuiltinType::I32));
    body.debug.locals.push(MirLocalDebugInfo {
        local,
        name: "seen".into(),
        span: Span::new(2, 3),
        ty: ValueType::I32,
        is_parameter: false,
        mutable: false,
    });
    body.debug.lexical_scopes.push(MirLexicalScope {
        parent: Some(0),
        local: Some(local),
    });
    let (checked, removed) = eliminate(module(vec![body]));
    let blocks = &checked.functions[0].blocks;
    assert_eq!(removed, 0);
    assert!(blocks[0].edge_arguments[0].is_empty());
    assert!(blocks[1].parameters.is_empty());
    assert!(
        matches!(&blocks[0].instructions[2], I::StoreLocal { local: written, src } if *written == local && *src == int(0))
    );
    assert!(matches!(
        &blocks[0].instructions[3],
        I::Binary {
            op: BinaryOp::Div,
            ..
        }
    ));
    assert_eq!(blocks[0].instruction_spans[3], Span::new(3, 4));
    assert_eq!(blocks[0].instruction_scopes[3], 1);
}

fn generated(owner: &ConcreteFunctionIdentity, index: usize, kind: ClosureKind) -> MirFunction {
    let local = LocalId::new(0);
    let mut body = function(vec![block(vec![], T::Return(None))], &[], ValueType::Unit);
    body.id = InstanceId::new(index);
    body.instance = ConcreteFunctionIdentity {
        declaration: owner.declaration.parent().unwrap().clone(),
        arguments: vec![],
        generated: Some(
            GeneratedEntry::Closure {
                owner: owner.clone().into(),
                site: index as u32,
                kind,
            }
            .into(),
        ),
    };
    body.effects.may_suspend = kind == ClosureKind::AsyncBlock;
    body.params.push(MirParameter {
        name: "capture".into(),
        ty: ValueType::I32,
        local,
    });
    body.locals.push(MirLocal {
        name: "capture".into(),
        ty: ValueType::I32,
    });
    body.debug.locals.push(MirLocalDebugInfo {
        local,
        name: "capture".into(),
        span: Default::default(),
        ty: ValueType::I32,
        is_parameter: true,
        mutable: false,
    });
    body.semantic
        .params
        .insert(0, Ty::builtin(BuiltinType::I32));
    body.semantic
        .locals
        .insert(0, Ty::builtin(BuiltinType::I32));
    body
}

#[test]
fn disconnected_sites_keep_lexical_captures_and_required_native_imports() {
    let future_id = binding::future_declaration();
    let identity = future_id.module().clone();
    let root = DefinitionId::root(identity.clone()).unwrap();
    let native = root.child(DefinitionKind::Function, "touch", 0).unwrap();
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
    let future = Ty::native_object(NominalTy {
        declaration: future_id.clone(),
        arguments: vec![unit.clone()],
        associated_types: Default::default(),
    });
    let mut owner = function(
        vec![
            block(vec![], T::Return(None)),
            block(vec![load(0, 7)], jump(3)),
            block(vec![load(1, 8)], T::Return(None)),
            block(
                vec![I::MakeClosure {
                    dst: value(2, ValueType::HeapObject),
                    function: InstanceId::new(1),
                    captures: [int(0)].into_iter().collect(),
                }],
                jump(0),
            ),
            block(
                vec![I::MakeFuture {
                    dst: value(3, ValueType::HeapObject),
                    function: InstanceId::new(2),
                    arguments: [int(0)].into_iter().collect(),
                    future: future.clone(),
                }],
                jump(0),
            ),
            block(
                vec![I::Call {
                    dst: OperationResult::DiscardUnit,
                    callee: CallTarget::Native(Box::new(import.clone())),
                    args: Default::default(),
                }],
                jump(0),
            ),
        ],
        &[
            ValueType::I32,
            ValueType::I32,
            ValueType::HeapObject,
            ValueType::HeapObject,
        ],
        ValueType::Unit,
    );
    owner.semantic.registers.insert(
        2,
        Ty::new(TyKind::Function {
            params: vec![],
            result: Box::new(unit.clone()),
        }),
    );
    owner.semantic.registers.insert(3, future);
    owner.instance.declaration = root.child(DefinitionKind::Function, "main", 0).unwrap();
    let main = owner.instance.clone();
    let closure = generated(&main, 1, ClosureKind::Sync);
    let resume = generated(&main, 2, ClosureKind::AsyncBlock);
    let classifications = [
        (
            main.clone(),
            BodyClassification::Named(main.declaration.clone()),
        ),
        (
            closure.instance.clone(),
            BodyClassification::Closure(main.clone()),
        ),
        (
            resume.instance.clone(),
            BodyClassification::Async(main.clone()),
        ),
    ];
    let mut raw = module(vec![owner, closure, resume]);
    raw.identity = identity.clone();
    raw.abi.public_items.push(PublicItem::Type(TypeDef {
        name: "Future".into(),
        kind: TypeDefKind::NativeStorage(NativeStorageLayout::Future),
        generic_params: vec![GenericParam {
            owner: future_id.into(),
            position: 0,
        }],
        bounds: vec![],
        fields: vec![],
        variants: vec![],
    }));
    raw.abi.named_declarations.push(NamedDeclaration {
        declaration: main.declaration.clone(),
        visibility: Visibility::Private,
        contract: NamedContract::Function(FnDecl {
            host_policy: None,
            method_policy: Default::default(),
            implementation: CallableImplementation::Script,
            signature: FnSignatureCore {
                name: "main".into(),
                generic_params: vec![],
                bounds: vec![],
                params: vec![],
                return_type: unit,
            },
        }),
    });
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
                return_type: Ty::builtin(BuiltinType::Unit),
            },
        },
        concrete_result: None,
        callable_requirements: vec![],
    });
    let cancel = CancellationToken::default();
    let evidence = updates::build(
        std::slice::from_ref(&raw),
        EvidenceInputs {
            sources: vec![SourceRecord {
                declaration: main.declaration.clone(),
                tokens: vec![],
                inputs: vec![],
                calls: vec![],
                bodies: vec![],
            }],
            initializers: vec![],
            selections: vec![],
            classifications: classifications.clone().into(),
        },
        &cancel,
    )
    .unwrap();
    let (checked, removed) = eliminate(raw);
    assert_eq!(removed, 1);
    let blocks = &checked.functions[0].blocks;
    assert_eq!(blocks.len(), 5);
    assert_eq!(checked.functions.len(), classifications.len());
    assert!(checked.native_targets.is_empty());
    assert_eq!(checked.native_applications().collect::<Vec<_>>(), [&import]);
    for (function, (before, _)) in checked.functions.iter().zip(&classifications) {
        assert_eq!(&function.instance, before);
    }
    let analysis = checked.analysis(InstanceId::new(0)).unwrap();
    for index in [1, 2, 3, 4] {
        assert!(!analysis.block(BlockId::new(index)).unwrap().reachable());
    }
    assert!(matches!(
        &blocks[1].instructions[..],
        [I::LoadConst {
            constant: Constant::I32(7),
            ..
        }]
    ));
    assert!(
        matches!(&blocks[2].instructions[..], [I::MakeClosure { captures, .. }] if captures.as_slice() == [int(0)])
    );
    assert!(
        matches!(&blocks[3].instructions[..], [I::MakeFuture { arguments, .. }] if arguments.as_slice() == [int(0)])
    );
    let modules = vec![checked.into_unverified()];
    let refreshed = updates::refresh(&modules, &evidence, &cancel).unwrap();
    for body in &refreshed.publication.bodies[1..] {
        assert_eq!(body.captures, [Ty::builtin(BuiltinType::I32)]);
    }
    assert_ne!(refreshed.listings[0], evidence.listings[0]);
    assert_eq!(
        refreshed.publication.bodies[0].requirement.calls,
        evidence.publication.bodies[0].requirement.calls
    );
    verify_program(
        MirProgram {
            interface_views: Default::default(),
            overflow: Default::default(),
            root: identity,
            modules,
            exports: Default::default(),
            update_evidence: refreshed,
        },
        &cancel,
    )
    .unwrap();
}
