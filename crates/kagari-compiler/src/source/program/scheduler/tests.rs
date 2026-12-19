//! Tuple bridges and retained products are materialized in their exact supplying module.

use crate::source::{
    admission::CheckedCompilation,
    lower::{MirLoweringError, instances::MirLoweringOptions},
    program::{
        SourceProgramError, lower_program_with_demands, scheduler::Scheduler,
        update_requests::RequestQueue,
    },
};
use kagari_types::{
    language::{Protocol, operation::NativeCallableRequirement},
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

use crate::tests::common::source_free_compact;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, PackageId, definition::DefinitionId},
};
use kagari_bytecode::evidence::Demands;
use kagari_core_image as core_image;
use kagari_core_source::{CORE_PACKAGE_ID, packaged_modules};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    exec_types::{
        ConcreteFunctionIdentity, GeneratedEntry, InterfaceTableApplication, PublicItem,
        bridges::{InterfaceTableKey, ProtocolHelper},
    },
    updates::{CallRequirement, DemandRequests, demands::publication_demands, limits::Budget},
};
use kagari_mir::instruction::{CallTarget, Instruction};
use kagari_sema::{
    compile_input::native::checked_native_signature,
    db::{ModuleView, SemanticDb},
    program::CheckedProgram,
};
use kagari_source::{
    identity::FileId,
    source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
};

fn insert(sources: &mut SourceDatabase, name: &str, text: &str) -> FileId {
    let path = format!("mem://{name}");
    sources
        .bind_module(&path, ModuleIdentity::new("pkg", [name]).unwrap())
        .unwrap();
    sources.set(&path, text.into(), SourceLayer::Base).unwrap()
}

fn protocol_sources(sources: &SourceDatabase) -> SourceSnapshot {
    // Compile the real protocol declarations without unrelated foundation providers.
    let snapshot = sources.snapshot();
    let mut assembly = snapshot.assembly();
    let modules = ["cmp", "default", "hash", "iter", "ops", "option"];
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
    assembly.finish(&Default::default()).unwrap()
}

fn comparison_provider(file: ModuleView<'_>, cancel: &CancellationToken) -> ExecutableModule {
    let identity = file.source().module_identity().clone();
    let owner = DefinitionId::root(identity.clone()).unwrap();
    // The declarations are closed, but each importer supplies its own generated
    // PartialEq helpers. An application ID alone cannot identify the witnesses.
    let native_declarations =
        [("same", BuiltinType::I32), ("same_wide", BuiltinType::U64)].map(|(name, scalar)| {
            let declaration = owner.child(DefinitionKind::Function, name, 0).unwrap();
            let signature = checked_native_signature(file, &declaration, cancel)
                .unwrap()
                .signature;
            let interface = Protocol::PartialEq.definition();
            NativeDeclaration {
                declaration: declaration.clone(),
                function: FnDecl {
                    signature,
                    implementation: CallableImplementation::Native(declaration),
                    host_policy: None,
                    method_policy: Default::default(),
                },
                callable_requirements: vec![NativeCallableRequirement {
                    receiver: Ty::builtin(scalar),
                    member: interface.child(DefinitionKind::Method, "eq", 0).unwrap(),
                    interface: NominalTy {
                        declaration: interface,
                        arguments: vec![],
                        associated_types: Default::default(),
                    },
                    arguments: vec![],
                }],
                concrete_result: None,
            }
        });
    ExecutableModule {
        identity,
        native_declarations: native_declarations.into(),
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    }
}

#[test]
fn removed_closed_calls_retain_native_witnesses_in_the_original_importer() {
    const ACTIVE: &str = "use pkg::provider; pub fn value(x: i32) -> bool {
        provider::same(x, 0) && provider::same_wide(x as u64, 0u64)
    }";
    const IDLE: &str = "use pkg::provider; pub fn value(x: i32) -> bool { true }";
    let options = MirLoweringOptions::default();
    let cancel = &options.cancel;
    let lower = |first, second, retained| {
        let mut sources = SourceDatabase::default();
        insert(&mut sources, "first", first);
        insert(&mut sources, "second", second);
        let provider = insert(
            &mut sources,
            "provider",
            "use core::cmp::PartialEq;
             pub native fn same(left: i32, right: i32) -> bool;
             pub native fn same_wide(left: u64, right: u64) -> bool;",
        );
        let root = insert(
            &mut sources,
            "root",
            include_str!("../../../../tests/fixtures/updates/retained-native-root.kgr"),
        );
        let snapshot = SemanticDb::default()
            .snapshot(protocol_sources(&sources), cancel)
            .unwrap();
        let file = snapshot.module(provider).unwrap();
        let provider = comparison_provider(file, cancel);
        let checked = snapshot.check_program(root, cancel).unwrap();
        let input = CheckedCompilation::from_program_with_provider_evidence(
            &checked,
            &[(&provider.identity, &provider)],
            cancel,
        )
        .unwrap();
        lower_program_with_demands(&input, &options, retained).unwrap()
    };
    let live = lower(ACTIVE, IDLE, None);
    let proof = publication_demands(
        live.update_evidence(),
        &mut Budget::new(Default::default(), cancel).unwrap(),
    )
    .unwrap();
    let loaded = source_free_compact(&live, cancel);
    let retained = Demands::capture(
        &loaded,
        &mut Budget::new(Default::default(), cancel).unwrap(),
    )
    .unwrap()
    .unwrap();
    let required = proof
        .requirements
        .iter()
        .filter_map(|edge| match edge {
            CallRequirement::Native(witness) if witness.importer.path_eq(&["first"]) => {
                Some(witness.as_ref())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(required.len(), 2);
    for witness in &required {
        assert!(witness.importer.path_eq(&["first"]));
        assert_ne!(witness.import.instance.module(), &witness.importer);
        assert!(
            witness
                .import
                .callables
                .iter()
                .any(|call| call.instance.generated.is_some()
                    && call.instance.module() == &witness.importer),
            "{:?}",
            witness.import.callables
        );
    }

    for peer_calls in [false, true] {
        let candidate = lower(
            IDLE,
            if peer_calls { ACTIVE } else { IDLE },
            Some(&retained),
        );
        let importer = candidate
            .modules()
            .iter()
            .find(|module| module.identity.path_eq(&["first"]))
            .unwrap();
        assert!(
            candidate
                .update_evidence()
                .bodies
                .iter()
                .filter(|body| body.requirement.origin.module() == &importer.identity)
                .all(|body| !body
                    .requirement
                    .calls
                    .iter()
                    .any(|edge| matches!(edge, CallRequirement::Native(_))))
        );
        for witness in &required {
            assert!(importer.native_targets.contains(&witness.import));
            let coverage = candidate.update_coverage();
            let matching = coverage
                .natives
                .iter()
                .filter(|native| native.import.instance == witness.import.instance)
                .collect::<Vec<_>>();
            assert_eq!(matching.len(), 1 + usize::from(peer_calls));
            assert!(
                matching
                    .iter()
                    .any(|native| native.importer.as_ref() == &witness.importer
                        && native.import.as_ref() == &witness.import)
            );
            if peer_calls {
                assert!(
                    matching
                        .iter()
                        .any(|native| native.importer.path_eq(&["second"])
                            && native.import.as_ref() != &witness.import)
                );
            }
        }
    }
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
    SemanticDb::default()
        .snapshot(protocol_sources(&sources), &Default::default())
        .unwrap()
        .check_program(root, &Default::default())
        .unwrap()
}

fn bridge_image(checked: &CheckedProgram) -> CheckedCompilation<'_> {
    // Root the whole provider cohort, including the iterator's overflow entry.
    let evidence = core_image::evidence()
        .unwrap()
        .iter()
        .filter(|record| checked.dependencies(&record.identity).is_some())
        .cloned()
        .collect::<Vec<_>>();
    CheckedCompilation::from_core_image_source(checked, &evidence, &Default::default()).unwrap()
}

#[test]
fn concrete_tuple_bridges_deduplicate_by_receiver_and_keep_the_provider() {
    let checked = concrete_tuple_bridge();
    let input = bridge_image(&checked);
    let cancel = &Default::default();
    let program = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    source_free_compact(&program, cancel);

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
    let input = bridge_image(&checked);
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
    let mut scheduler = Scheduler::new(
        &input,
        input.root(),
        &options,
        RequestQueue::new(&input),
        Default::default(),
    )
    .unwrap();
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
    let products = scheduler.states[provider].state.products();
    let closed = products
        .functions
        .iter()
        .chain(products.bridge_functions)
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
    assert!(
        applications
            .iter()
            .all(|application| { !products.interface_instances.contains(application) })
    );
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
    let provider = scheduler.states[provider].state.products();
    for application in applications {
        assert!(provider.interface_instances.contains(&application));
        let wrapper = application.key.wrapper(&member).unwrap();
        assert!(
            provider
                .bridge_functions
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
