//! Program closure tables do not introduce module-local layout obligations.

use crate::source::{
    admission::CheckedCompilation,
    lower::{MirLoweringError, instances::MirLoweringOptions},
    program::{lower_program_to_mir, scheduler::Scheduler, update_requests::RequestQueue},
};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{
        GenericParam, NominalTy, Ty, TyKind,
        binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
    },
};

use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_core_source::include_foundation;
use kagari_exec::{
    exec_types::{
        ConcreteFunctionIdentity, GeneratedEntry, InterfaceTableApplication, PublicItem,
        bridges::{InterfaceTableKey, ProtocolHelper},
    },
    updates::{BodyApplication, DemandRequests},
};
use kagari_mir::instruction::{CallTarget, Instruction};
use kagari_sema::{db::SemanticDb, program::CheckedProgram};
use kagari_source::{
    diagnostic::DiagnosticKind,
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

fn shared_tuple_bridge() -> CheckedProgram {
    let mut sources = SourceDatabase::default();
    insert(
        &mut sources,
        "provider",
        r#"
        use core::hash::Hash;
        pub trait Erase {
            fn erase<T: Hash>(self, value: T) -> Hash { value }
        }
        pub trait Wrap {
            fn bridge<T: Hash>(self, eraser: Erase, value: T) -> Hash {
                eraser.erase((value, true))
            }
        }
        struct Source {}
        impl Erase for Source {}
        impl Wrap for Source {}
        pub fn source() -> Wrap { Source {} }
        pub fn eraser() -> Erase { Source {} }
        "#,
    );
    let root = insert(
        &mut sources,
        "root",
        r#"
        use pkg::provider;
        use core::cmp::{Eq, PartialEq};
        use core::hash::Hash;
        struct Key<T> { val value: T }
        impl<T: Eq + Hash> PartialEq for Key<T> {
            fn eq(self, other: Self) -> bool { self.value == other.value }
        }
        impl<T: Eq + Hash> Eq for Key<T> {}
        impl<T: Eq + Hash> Hash for Key<T> {
            fn hash(self) -> i64 { self.value.hash() }
        }
        fn main() { val view = provider::source().bridge(provider::eraser(), Key { value: 7 }); }
        "#,
    );
    let mut analysis = SemanticDb::default();
    let source = include_foundation(sources.snapshot(), &Default::default()).unwrap();
    analysis
        .snapshot(source, &Default::default())
        .unwrap()
        .check_program(root, &Default::default())
        .unwrap()
}

#[test]
fn closed_tuple_bridge_does_not_root_caller_private_layout_in_provider() {
    let checked = shared_tuple_bridge();
    let input = CheckedCompilation::from_program(&checked, &Default::default()).unwrap();
    lower_program_to_mir(&input, &Default::default()).unwrap();

    let root_identity = checked.root().lowered.source.module_identity();
    let modules = input.modules();
    let root_index = modules
        .iter()
        .position(|module| module.source().module_identity() == root_identity)
        .unwrap();
    let provider_index = modules
        .iter()
        .position(|module| module.source().module_identity().path_eq(&["provider"]))
        .unwrap();
    let options = MirLoweringOptions::default();
    let mut scheduler =
        Scheduler::new(&input, root_identity, &options, RequestQueue::new(&input)).unwrap();
    scheduler.process_pending().unwrap();
    let before = scheduler.states[provider_index].usage;
    scheduler
        .discovery
        .scan(
            &scheduler.states,
            modules,
            &mut scheduler.requests,
            root_identity,
            &options,
        )
        .unwrap();
    scheduler.close().unwrap();
    let root = scheduler.states[root_index].state.products();
    let provider = scheduler.states[provider_index].state.products();
    let key = root
        .structures
        .iter()
        .find(|layout| {
            layout.arguments == [Ty::builtin(BuiltinType::I32)]
                && layout.declaration.name().is_some_and(|name| name == "Key")
        })
        .expect("the caller still owns its concrete private layout");

    let closed_table = provider
        .interface_instances
        .iter()
        .find(|instance| {
            matches!(instance.arguments.as_slice(), [ty, flag]
                if matches!(ty.kind(), TyKind::Struct(nominal) if nominal.declaration == key.declaration && nominal.arguments == key.arguments)
                    && *flag == Ty::builtin(BuiltinType::Bool))
        })
        .expect("the provider must retain the closed tuple table");
    let table = provider
        .abi
        .public_items
        .iter()
        .find_map(|item| match item {
            PublicItem::InterfaceTable(table) if table.key == closed_table.key => Some(table),
            _ => None,
        })
        .unwrap();
    let module = modules[provider_index].source().module_identity();
    let parameters = |role| {
        let owner = BinderOwner::Tuple(Box::new(TupleBinder {
            module: module.clone(),
            protocol: TupleProtocol::Hash,
            arity: 2,
            role,
        }));
        (0..2)
            .map(|position| GenericParam {
                owner: owner.clone(),
                position,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(table.generic_params, parameters(TupleBinderRole::Table));
    assert_eq!(
        table.methods[0].signature.params[0].ty,
        Ty::tuple(
            table
                .generic_params
                .iter()
                .map(GenericParam::as_type)
                .collect()
        )
    );

    let hash_member = Protocol::Hash
        .definition()
        .child(DefinitionKind::Method, "hash", 0)
        .unwrap();
    let wrapper_key = closed_table.key.wrapper(&hash_member).unwrap();
    let wrapper = provider
        .bridge_functions
        .iter()
        .find(|function| function.instance == wrapper_key)
        .unwrap();
    let wrapper_parameters = parameters(TupleBinderRole::Wrapper(hash_member));
    assert_eq!(
        wrapper.semantic.generic.as_ref().unwrap().parameters,
        wrapper_parameters
    );
    let call = wrapper
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .find_map(|instruction| match instruction {
            Instruction::Call {
                callee: CallTarget::Shared(call),
                ..
            } => Some(call),
            _ => None,
        })
        .expect("tuple wrapper forwards to the shared helper");
    assert_eq!(
        call.arguments,
        wrapper_parameters
            .iter()
            .map(GenericParam::as_type)
            .collect::<Vec<_>>()
    );
    let helper = provider
        .functions
        .iter()
        .find(|function| function.instance == call.instance)
        .unwrap();
    assert!(helper.instance.arguments.is_empty());
    assert!(helper.instance.enclosing().is_none());
    assert_eq!(helper.instance.module(), module);
    assert_eq!(
        helper.instance.generated.as_deref(),
        Some(&GeneratedEntry::ProtocolHelper(
            ProtocolHelper::SharedTuple {
                protocol: TupleProtocol::Hash,
                arity: 2.try_into().unwrap(),
            }
        ))
    );
    assert_eq!(
        helper.semantic.generic.as_ref().unwrap().parameters,
        parameters(TupleBinderRole::Helper)
    );
    assert!(
        !provider.structures.iter().any(|layout| {
            layout.declaration == key.declaration && layout.arguments == key.arguments
        }),
        "closing a shared bridge table must not add a provider layout or its generic charge",
    );
    let after = scheduler.states[provider_index].usage;
    assert_eq!(after.generic_admissions, before.generic_admissions);
    assert_eq!(after.generic_products, before.generic_products + 1);
    assert_eq!(
        after.deferred_generic_products,
        before.deferred_generic_products + 1
    );
    let key = Ty::structure(NominalTy {
        declaration: key.declaration.clone(),
        arguments: key.arguments.clone(),
        associated_types: Default::default(),
    });
    let mut available = options.clone();
    available.max_generic_instances = before.generic_admissions;
    let provider = &mut scheduler.states[provider_index].state;
    provider.check_budget(&available).unwrap();
    // A real, later layout demand must still be admitted and charged normally.
    let requests = DemandRequests {
        layouts: vec![key],
        ..Default::default()
    };
    let usage = provider
        .process(&requests, &scheduler.inputs, &options)
        .unwrap();
    assert_eq!(usage.generic_admissions, after.generic_admissions + 1);
    assert_eq!(usage.generic_products, after.generic_products + 1);
    assert_eq!(
        usage.deferred_generic_products,
        after.deferred_generic_products
    );
    assert!(matches!(provider.check_budget(&available),
        Err(MirLoweringError::Diagnostic(diagnostic))
            if matches!(diagnostic.kind, DiagnosticKind::CompileLimitExceeded {
                resource: "generic instances", limit
            } if limit == before.generic_admissions)
    ));
}

#[test]
fn retained_bridge_products_materialize_in_the_exact_supplying_module() {
    let checked = shared_tuple_bridge();
    let input = CheckedCompilation::from_program(&checked, &Default::default()).unwrap();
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
    let closed = identity(ProtocolHelper::Closed {
        protocol: Protocol::Hash,
        receiver: receiver.clone(),
        interface: None,
    });
    let shared = identity(ProtocolHelper::SharedTuple {
        protocol: TupleProtocol::Hash,
        arity: 3.try_into().unwrap(),
    });
    let options = MirLoweringOptions::default();
    let mut scheduler =
        Scheduler::new(&input, input.root(), &options, RequestQueue::new(&input)).unwrap();
    scheduler.close().unwrap();
    let requests = DemandRequests {
        functions: vec![closed.clone()],
        shared: vec![BodyApplication {
            body: shared.clone(),
            arguments: vec![receiver.clone(); 3],
        }],
        ..Default::default()
    };
    assert!(
        scheduler.states[provider]
            .state
            .products()
            .functions
            .iter()
            .all(|function| function.instance != closed && function.instance != shared)
    );
    assert!(scheduler.apply(requests).unwrap());
    scheduler.close().unwrap();
    let snapshot = scheduler.snapshot().unwrap();
    let functions = &snapshot.modules[provider].functions;
    let closed = functions
        .iter()
        .find(|function| function.instance == closed)
        .unwrap();
    assert_eq!(closed.semantic.params[&0], receiver);
    assert!(closed.semantic.generic.is_none());
    let shared = functions
        .iter()
        .find(|function| function.instance == shared)
        .unwrap();
    let parameters = &shared.semantic.generic.as_ref().unwrap().parameters;
    assert_eq!(parameters.len(), 3);
    assert!(parameters.iter().enumerate().all(|(position, param)| param.position == position && matches!(&param.owner,
        BinderOwner::Tuple(binder) if binder.arity == 3 && binder.module == *placement && binder.role == TupleBinderRole::Helper)));
    assert_eq!(
        shared.semantic.params[&0],
        Ty::tuple(parameters.iter().map(GenericParam::as_type).collect())
    );

    // No source body constructs these tables. The retained keys must recreate
    // both the closed table and the shared template plus its ordered application.
    let declaration = Protocol::Hash.definition();
    let member = declaration
        .child(DefinitionKind::Method, "hash", 0)
        .unwrap();
    let closed = InterfaceTableApplication {
        key: InterfaceTableKey::intrinsic(
            placement.clone(),
            receiver.clone(),
            NominalTy {
                declaration,
                arguments: vec![],
                associated_types: Default::default(),
            },
        ),
        arguments: vec![],
    };
    let shared = InterfaceTableApplication {
        key: InterfaceTableKey::SharedTuple {
            module: placement.clone(),
            protocol: TupleProtocol::Hash,
            arity: 3.try_into().unwrap(),
        },
        arguments: vec![receiver; 3],
    };
    let applications = [closed, shared];
    assert!(applications.iter().all(|application| {
        !snapshot.modules[provider]
            .interface_instances
            .contains(application)
    }));
    assert!(
        scheduler
            .apply(DemandRequests {
                constructions: applications.to_vec(),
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
}
