//! Program closure tables do not introduce module-local layout obligations.

use crate::source::{
    admission::CheckedCompilation,
    lower::{MirLoweringError, instances::MirLoweringOptions},
    program::{lower_program_to_mir, scheduler::Scheduler, update_requests::RequestQueue},
};

use kagari_common::identity::{DefinitionKind, ModuleIdentity};
use kagari_contract::{types::PublicItem, updates::DemandRequests};
use kagari_core_source::include_foundation;
use kagari_hir::{analysis::AnalysisDatabase, program::CheckedProgram};
use kagari_mir::instruction::{CallTarget, Instruction};
use kagari_source::{
    diagnostic::DiagnosticKind,
    identity::FileId,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{
        GenericParam, NominalTy, Ty,
        binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
    },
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
    let mut analysis = AnalysisDatabase::default();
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
    let mut scheduler = Scheduler::new(&input, root_identity, &options, RequestQueue::new(&input));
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
            layout.arguments == [Ty::Builtin(BuiltinType::I32)]
                && layout.declaration.name().is_some_and(|name| name == "Key")
        })
        .expect("the caller still owns its concrete private layout");

    let closed_table = provider
        .interface_instances
        .iter()
        .find(|instance| {
            matches!(&instance.arguments[..], [Ty::Struct(nominal), Ty::Builtin(BuiltinType::Bool)]
                if nominal.declaration == key.declaration && nominal.arguments == key.arguments)
        })
        .expect("the provider must retain the closed tuple table");
    let table = provider
        .abi
        .public_items
        .iter()
        .find_map(|item| match item {
            PublicItem::InterfaceTable(table) if table.declaration == closed_table.declaration => {
                Some(table)
            }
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
        table.methods[0].params[0].ty,
        Ty::Tuple(
            table
                .generic_params
                .iter()
                .map(GenericParam::as_type)
                .collect()
        )
    );

    let wrapper = provider
        .bridge_functions
        .iter()
        .find(|function| function.instance.declaration.parent() == Some(&closed_table.declaration))
        .unwrap();
    let hash_member = Protocol::Hash
        .definition()
        .child(DefinitionKind::Method, "hash", 0)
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
    let key = Ty::Struct(NominalTy {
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
        .process(
            &requests,
            &scheduler.inputs,
            &options,
            &mut scheduler.bridges,
        )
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
