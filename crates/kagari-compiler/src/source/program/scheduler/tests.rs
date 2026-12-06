//! Tuple bridges and retained products are materialized in their exact supplying module.

use crate::{
    bytecode::lower_program_to_bytecode,
    source::{
        admission::CheckedCompilation,
        lower::{MirLoweringError, instances::MirLoweringOptions},
        program::{
            SourceProgramError, lower_program_to_mir, scheduler::Scheduler,
            update_requests::RequestQueue,
        },
    },
};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

use kagari_base::identity::{DefinitionKind, ModuleIdentity, PackageId, definition::DefinitionId};
use kagari_bytecode::artifact::KbcArtifact;
use kagari_core_source::{CORE_PACKAGE_ID, packaged_modules};
use kagari_exec::{
    exec_types::{
        ConcreteFunctionIdentity, GeneratedEntry, InterfaceTableApplication, PublicItem,
        bridges::{InterfaceTableKey, ProtocolHelper},
    },
    updates::DemandRequests,
};
use kagari_mir::instruction::{CallTarget, Instruction};
use kagari_sema::{db::SemanticDb, program::CheckedProgram};
use kagari_source::{
    identity::FileId,
    source_database::{SourceDatabase, SourceLayer},
};

fn insert(sources: &mut SourceDatabase, name: &str, text: &str) -> FileId {
    let path = format!("mem://{name}");
    sources
        .bind_module(&path, ModuleIdentity::new("pkg", [name]).unwrap())
        .unwrap();
    sources.set(&path, text.into(), SourceLayer::Base).unwrap()
}

fn concrete_tuple_bridge() -> CheckedProgram {
    let mut sources = SourceDatabase::default();
    insert(
        &mut sources,
        "provider",
        include_str!(
            "../../../../tests/fixtures/language_foundation/concrete-tuple-bridge-provider.kgr"
        ),
    );
    let root = insert(
        &mut sources,
        "root",
        include_str!(
            "../../../../tests/fixtures/language_foundation/concrete-tuple-bridge-root.kgr"
        ),
    );
    let mut analysis = SemanticDb::default();
    // Compile the real Hash and Eq declarations without unrelated foundation modules.
    let snapshot = sources.snapshot();
    let mut assembly = snapshot.assembly();
    let modules = ["cmp", "default", "hash", "ops", "option"];
    assembly.add_files(
        packaged_modules()
            .iter()
            .filter(|source| {
                modules
                    .iter()
                    .any(|name| source.module_identity().path_eq(&[name]))
            })
            .cloned(),
    );
    assembly.add_common_aliases(&[("core".into(), PackageId::new(CORE_PACKAGE_ID))].into());
    let source = assembly.finish(&Default::default()).unwrap();
    analysis
        .snapshot(source, &Default::default())
        .unwrap()
        .check_program(root, &Default::default())
        .unwrap()
}

#[test]
fn concrete_tuple_bridges_deduplicate_by_receiver_and_keep_the_provider() {
    let checked = concrete_tuple_bridge();
    let input =
        CheckedCompilation::from_core_image_source(&checked, &[], &Default::default()).unwrap();
    let cancel = &Default::default();
    let program = lower_program_to_mir(&input, &Default::default()).unwrap();
    let bytecode = lower_program_to_bytecode(&program, cancel).unwrap();
    let bytes = KbcArtifact::from_verified(bytecode, Default::default(), cancel)
        .unwrap()
        .to_bytes()
        .unwrap();
    let artifact = KbcArtifact::from_bytes(&bytes).unwrap();
    assert!(artifact.source.is_none());
    artifact.into_verified(&Default::default(), cancel).unwrap();

    let root = program
        .modules()
        .iter()
        .find(|module| module.identity == *input.root())
        .unwrap();
    let provider = program
        .modules()
        .iter()
        .find(|module| module.identity.path_eq(&["provider"]))
        .unwrap();
    let key = root
        .structures
        .iter()
        .find(|layout| {
            layout.arguments == [Ty::builtin(BuiltinType::I32)]
                && layout.declaration.name().is_some_and(|name| name == "Key")
        })
        .expect("the caller still owns its concrete private layout");

    let key = Ty::structure(NominalTy {
        declaration: key.declaration.clone(),
        arguments: key.arguments.clone(),
        associated_types: Default::default(),
    });
    let module = &provider.identity;
    let interface = NominalTy {
        declaration: Protocol::Hash.definition(),
        arguments: vec![],
        associated_types: Default::default(),
    };
    let member = interface
        .declaration
        .child(DefinitionKind::Method, "hash", 0)
        .unwrap();
    assert_eq!(provider.interface_instances.len(), 2);
    for element in [key, Ty::builtin(BuiltinType::I32)] {
        let receiver = Ty::tuple(vec![element, Ty::builtin(BuiltinType::Bool)]);
        let key = InterfaceTableKey::intrinsic(module.clone(), receiver.clone(), interface.clone());
        assert!(
            provider
                .interface_instances
                .contains(&InterfaceTableApplication {
                    key: key.clone(),
                    arguments: vec![],
                })
        );
        let table = provider
            .abi
            .public_items
            .iter()
            .find_map(|item| match item {
                PublicItem::InterfaceTable(table) if table.key == key => Some(table),
                _ => None,
            })
            .unwrap();
        assert!(table.generic_params.is_empty());
        assert_eq!(table.methods[0].signature.params[0].ty, receiver);

        let wrapper_key = key.wrapper(&member).unwrap();
        let wrapper = provider
            .functions
            .iter()
            .find(|function| function.instance == wrapper_key)
            .unwrap();
        assert_eq!(wrapper.semantic.params[&0], receiver);
        let target = wrapper
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .find_map(|instruction| match instruction {
                Instruction::Call {
                    callee: CallTarget::Function(target),
                    ..
                } => Some(*target),
                _ => None,
            })
            .expect("tuple wrapper forwards to a concrete helper");
        let helper = &provider.functions[target.index()];
        assert_eq!(helper.semantic.params[&0], receiver);
        assert_eq!(helper.instance.module(), module);
        assert_eq!(
            helper.instance.generated.as_deref(),
            Some(&GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
                protocol: Protocol::Hash,
                receiver,
                interface: None,
            }))
        );
    }
}

#[test]
fn retained_bridge_products_materialize_in_the_exact_supplying_module() {
    let checked = concrete_tuple_bridge();
    let input =
        CheckedCompilation::from_core_image_source(&checked, &[], &Default::default()).unwrap();
    let provider = input
        .modules()
        .iter()
        .position(|module| module.source().module_identity().path_eq(&["provider"]))
        .unwrap();
    let placement = input.modules()[provider].source().module_identity();
    let identity = |helper| ConcreteFunctionIdentity {
        declaration: DefinitionId::root(placement.clone()).unwrap(),
        generated: Some(GeneratedEntry::ProtocolHelper(helper).into()),
        arguments: vec![],
    };
    let receiver = Ty::builtin(BuiltinType::U64);
    let tuple = Ty::tuple(vec![receiver.clone(); 2]);
    let closed = identity(ProtocolHelper::Closed {
        protocol: Protocol::Hash,
        receiver: tuple.clone(),
        interface: None,
    });
    let options = MirLoweringOptions::default();
    let mut scheduler =
        Scheduler::new(&input, input.root(), &options, RequestQueue::new(&input)).unwrap();
    scheduler.close().unwrap();
    let requests = DemandRequests {
        functions: vec![closed.clone()],
        ..Default::default()
    };
    assert!(
        scheduler.states[provider]
            .state
            .products()
            .functions
            .iter()
            .all(|function| function.instance != closed)
    );
    assert!(scheduler.apply(requests).unwrap());
    scheduler.close().unwrap();
    let snapshot = scheduler.snapshot().unwrap();
    let functions = &snapshot.modules[provider].functions;
    let closed = functions
        .iter()
        .find(|function| function.instance == closed)
        .unwrap();
    assert_eq!(closed.semantic.params[&0], tuple);
    // Replay a closed wrapper independently of the table, as a retained call
    // can outlive the body that originally boxed its receiver.
    let declaration = Protocol::Hash.definition();
    let member = declaration
        .child(DefinitionKind::Method, "hash", 0)
        .unwrap();
    let interface = NominalTy {
        declaration,
        arguments: vec![],
        associated_types: Default::default(),
    };
    let closed = InterfaceTableApplication {
        key: InterfaceTableKey::intrinsic(placement.clone(), tuple, interface.clone()),
        arguments: vec![],
    };
    let constructed = InterfaceTableApplication {
        key: InterfaceTableKey::intrinsic(
            placement.clone(),
            Ty::tuple(vec![receiver; 3]),
            interface.clone(),
        ),
        arguments: vec![],
    };
    let applications = [closed, constructed];
    assert!(applications.iter().all(|application| {
        !snapshot.modules[provider]
            .interface_instances
            .contains(application)
    }));
    assert!(
        scheduler
            .apply(DemandRequests {
                functions: vec![applications[0].key.wrapper(&member).unwrap()],
                constructions: vec![applications[1].clone()],
                ..Default::default()
            })
            .unwrap()
    );
    scheduler.close().unwrap();
    let snapshot = scheduler.snapshot().unwrap();
    let provider = &snapshot.modules[provider];
    for application in applications {
        assert!(provider.interface_instances.contains(&application));
        let wrapper = application.key.wrapper(&member).unwrap();
        assert!(
            provider
                .functions
                .iter()
                .any(|body| body.instance == wrapper)
        );
    }

    let unhashable = InterfaceTableApplication {
        key: InterfaceTableKey::intrinsic(
            placement.clone(),
            Ty::tuple(vec![
                Ty::builtin(BuiltinType::F64),
                Ty::builtin(BuiltinType::Bool),
            ]),
            interface,
        ),
        arguments: vec![],
    };
    assert!(
        scheduler
            .apply(DemandRequests {
                constructions: vec![unhashable],
                ..Default::default()
            })
            .unwrap()
    );
    assert!(matches!(
        scheduler.close(),
        Err(SourceProgramError::Lowering {
            module,
            error: MirLoweringError::MissingBinding("requested interface table"),
        }) if module.as_ref() == placement
    ));
}
