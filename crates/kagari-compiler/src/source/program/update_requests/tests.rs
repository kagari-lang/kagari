use crate::tests::common::{compilation, lower_root, program_ok};
use std::slice;

use super::*;
use crate::source::lower::{
    ModuleLowering, ModuleLoweringInputs,
    instances::{MirLoweringOptions, bridge_identities::BridgeIdentities},
    module_contract,
};
use kagari_common::identity::definition::DefinitionId;
use kagari_contract::{
    callable::{
        construction::evidence::{
            ConstructionRequirement, ConstructionSelection, ConstructionWitness,
        },
        interface::InterfaceCallContract,
        shared::SharedCall,
    },
    types::named::NamedContract,
    updates::{
        BodyApplication, CallRequirement, UpdateEvidence,
        demands::{Coverage, expand_requests},
        limits::Budget,
    },
};
use kagari_hir::program::CheckedProgram;
use kagari_types::{
    callable::{CallableImplementation, Signature},
    scalar::BuiltinType,
    ty::NominalTy,
};

fn checked(source: &str) -> CheckedProgram {
    program_ok(source)
}

fn inventory(module: &CheckedProgram) -> Vec<NamedDeclaration> {
    let input = compilation(module);
    module_contract(input.module(input.root()).unwrap(), &Default::default())
        .unwrap()
        .named_declarations
}

fn named(module: &CheckedProgram, name: &str) -> DefinitionId {
    let input = compilation(module);
    let contract =
        module_contract(input.module(input.root()).unwrap(), &Default::default()).unwrap();
    contract
        .named_declarations
        .iter()
        .map(|item| item.declaration.clone())
        .chain(
            contract
                .private_types
                .iter()
                .map(|item| item.declaration.clone()),
        )
        .chain(
            contract
                .trait_contracts
                .iter()
                .map(|item| item.declaration.clone()),
        )
        .find(|id| id.name() == Some(name))
        .unwrap_or_else(|| panic!("missing checked declaration {name}"))
}

#[test]
fn contract_batches_materialize_all_five_products_without_specializing_shared_bodies() {
    let checked = checked(include_str!(
        "../../../../tests/fixtures/updates/demand-products.kgr"
    ));
    let i32_ty = Ty::Builtin(BuiltinType::I32);
    let i64_ty = Ty::Builtin(BuiltinType::I64);
    let nominal = |declaration, arguments| NominalTy {
        declaration,
        arguments,
        associated_types: Default::default(),
    };
    let receiver = Ty::Struct(nominal(named(&checked, "Box"), vec![i32_ty.clone()]));
    let layout = Ty::Struct(nominal(named(&checked, "Unused"), vec![i64_ty.clone()]));
    let interface = nominal(named(&checked, "Read"), vec![]);
    let implementation = inventory(&checked).into_iter().find(|item| matches!(&item.contract, NamedContract::Implementation(contract) if contract.trait_type == Some(Ty::Trait(interface.clone())))).unwrap().declaration;
    let function = ConcreteFunctionIdentity {
        declaration: named(&checked, "retained"),
        arguments: vec![i32_ty.clone()],
    };
    let shared_id = named(&checked, "shared");
    let shared = ConcreteFunctionIdentity {
        declaration: shared_id.clone(),
        arguments: vec![],
    };
    let construction = InterfaceTableApplication {
        declaration: implementation,
        arguments: vec![i32_ty.clone()],
    };
    let evidence = UpdateEvidence {
        source_manifest: None,
        sources: vec![],
        bodies: vec![],
        initializers: vec![],
        targets: vec![],
        selections: vec![],
    };
    let coverage = Coverage {
        evidence: &evidence,
        methods: &[],
        constructions: &[],
        layouts: &[],
        natives: &[],
    };
    let envelope = DemandEnvelope {
        requirements: vec![
            CallRequirement::Direct(function.clone()),
            CallRequirement::Shared(Box::new(SharedCall {
                instance: shared.clone(),
                implementation: CallableImplementation::Script,
                arguments: vec![i64_ty.clone()],
                signature: Signature {
                    params: vec![i64_ty.clone()],
                    result: i64_ty.clone(),
                },
                receiver_access: None,
                operations: vec![],
                constructions: vec![],
            })),
            CallRequirement::Interface(Box::new(InterfaceCallContract {
                interface: interface.clone(),
                receiver: Some(receiver.clone()),
                method_slot: 0,
                arguments: vec![],
                operations: vec![],
                constructions: vec![],
                normalizations: vec![],
            })),
            CallRequirement::Construction(Box::new(ConstructionWitness {
                requirement: ConstructionRequirement {
                    receiver,
                    interface,
                },
                selection: ConstructionSelection::Declared {
                    implementation: construction.clone(),
                    operations: vec![],
                    constructions: vec![],
                },
            })),
            CallRequirement::Layout(layout.clone()),
        ],
        ..Default::default()
    };
    let cancel = CancellationToken::default();
    let mut budget = Budget::new(Default::default(), &cancel).unwrap();
    let initial = lower_root(&checked, &Default::default()).unwrap();
    let proofs = proof_catalog(slice::from_ref(&initial), &cancel).unwrap();
    let batch = expand_requests(&envelope, &coverage, &proofs, &mut budget).unwrap();
    assert_eq!(batch.functions.as_slice(), slice::from_ref(&function));
    assert_eq!(
        batch.shared,
        [BodyApplication {
            body: shared.clone(),
            arguments: vec![i64_ty]
        }]
    );
    assert_eq!(batch.interfaces.len(), 1);
    assert_eq!(
        batch.constructions.as_slice(),
        slice::from_ref(&construction)
    );
    assert_eq!(batch.layouts.as_slice(), slice::from_ref(&layout));
    let input = compilation(&checked);
    let module = input.module(input.root()).unwrap();
    let owner = input.root();
    let mut queue = RequestQueue::new(&input);
    assert!(
        queue
            .apply(batch, module.environment().aggregates(), owner, &cancel)
            .unwrap()
    );
    let options = MirLoweringOptions::default();
    let inputs = ModuleLoweringInputs::new(&input);
    let mut bridges = BridgeIdentities::default();
    let mut state = ModuleLowering::initialize(module, &inputs, &options, &mut bridges).unwrap();
    state
        .process(
            queue.module(owner).unwrap(),
            &inputs,
            &options,
            &mut bridges,
        )
        .unwrap();
    let result = state.snapshot(&inputs, &options).unwrap();
    assert!(
        result
            .module
            .functions
            .iter()
            .any(|body| body.instance == function)
    );
    let bodies = result
        .module
        .functions
        .iter()
        .filter(|body| body.instance.declaration == shared_id)
        .collect::<Vec<_>>();
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0].instance, shared);
    assert_eq!(
        bodies[0]
            .semantic
            .generic
            .as_ref()
            .unwrap()
            .parameters
            .len(),
        1
    );
    assert_eq!(
        result
            .module
            .interface_instances
            .iter()
            .filter(|instance| *instance == &construction)
            .count(),
        1,
        "both construction and interface method demands select the same table",
    );
    let read = result
        .module
        .functions
        .iter()
        .find(|body| {
            body.instance
                .declaration
                .name()
                .is_some_and(|name| name == "read")
        })
        .unwrap();
    assert_eq!(read.instance.arguments, [i32_ty]);
    assert!(read.semantic.generic.is_none());
    let Ty::Struct(layout) = layout else {
        unreachable!()
    };
    assert!(
        result.module.structures.iter().any(
            |item| item.declaration == layout.declaration && item.arguments == layout.arguments
        )
    );
    let limited = MirLoweringOptions {
        max_generic_instances: 0,
        ..Default::default()
    };
    let mut limited_bridges = BridgeIdentities::default();
    assert!(
        ModuleLowering::initialize(module, &inputs, &limited, &mut limited_bridges)
            .and_then(|mut state| {
                state.process(
                    queue.module(owner).unwrap(),
                    &inputs,
                    &limited,
                    &mut limited_bridges,
                )?;
                state.snapshot(&inputs, &limited)
            })
            .is_err()
    );
}

#[test]
fn requests_route_exact_names_only_to_admitted_modules() {
    let program = checked("fn main() -> i32 { 1 }");
    let input = compilation(&program);
    let mut queue = RequestQueue::new(&input);
    let define_main = |module: &ModuleIdentity| {
        let root = DefinitionId::root(module.clone()).unwrap();
        root.child(DefinitionKind::Function, "main", 0).unwrap()
    };
    let outside = ModuleIdentity::new("outside", ["not_admitted"]).unwrap();
    let request = |declaration| ConcreteFunctionIdentity {
        declaration,
        arguments: vec![],
    };
    let outside_id = define_main(&outside);
    assert_eq!(outside_id.module(), &outside);
    assert!(input.module(&outside).is_none());
    assert!(matches!(
        queue.function(request(outside_id)),
        Err(MirLoweringError::MissingBinding("requested output module"))
    ));

    assert!(!queue.has_pending());
    let declaration = named(&program, "main");
    let independently_named = define_main(input.root());
    assert_eq!(declaration, independently_named);
    assert!(queue.function(request(declaration)).unwrap());
    assert!(!queue.function(request(independently_named)).unwrap());
    assert!(queue.has_pending());
}

#[test]
fn shared_receiver_and_method_binder_identity_remains_exact() {
    let checked = checked(include_str!(
        "../../../../tests/fixtures/updates/shared-binders.kgr"
    ));
    let method = inventory(&checked)
        .into_iter()
        .find(|record| {
            let path = &record.declaration.clone();
            path.segments()
                .first()
                .is_some_and(|part| part.kind == DefinitionKind::Impl)
                && path.name().is_some_and(|name| name == "read")
        })
        .unwrap()
        .declaration;
    let identity = ConcreteFunctionIdentity {
        declaration: method.clone(),
        arguments: vec![Ty::Builtin(BuiltinType::I32)],
    };
    let requests = DemandRequests {
        shared: vec![BodyApplication {
            body: identity.clone(),
            arguments: vec![Ty::Builtin(BuiltinType::I64)],
        }],
        ..Default::default()
    };
    let input = compilation(&checked);
    let module = input.module(input.root()).unwrap();
    let options = MirLoweringOptions::default();
    let inputs = ModuleLoweringInputs::new(&input);
    let mut bridges = BridgeIdentities::default();
    let mut state = ModuleLowering::initialize(module, &inputs, &options, &mut bridges).unwrap();
    state
        .process(&requests, &inputs, &options, &mut bridges)
        .unwrap();
    let lowered = state.snapshot(&inputs, &options).unwrap();
    let method = lowered
        .module
        .functions
        .iter()
        .find(|body| body.instance.declaration == method)
        .unwrap();
    assert_eq!(method.instance, identity);
    assert_eq!(
        method.semantic.generic.as_ref().unwrap().parameters.len(),
        1
    );
    assert_eq!(
        method.semantic.params[&1],
        method.semantic.generic.as_ref().unwrap().parameters[0].as_type()
    );
}

#[test]
fn retained_impl_members_follow_semantic_headers_after_reordering() {
    let before = checked(
        "struct A {} struct B {} impl A { fn keep<T>(x: T) -> T { x } } impl B { fn other<T>(x: T) -> T { x } }",
    );
    let after = checked(
        "struct A {} struct B {} impl B { fn other<T>(x: T) -> T { x } } impl A { fn keep<T>(x: T) -> T { x } }",
    );
    let old = named(&before, "keep");
    let new = named(&after, "keep");
    assert_ne!(old.clone(), new.clone());
    let history = DemandEnvelope {
        requirements: vec![CallRequirement::Direct(ConcreteFunctionIdentity {
            declaration: old,
            arguments: vec![Ty::Builtin(BuiltinType::I32)],
        })],
        ..Default::default()
    };
    let imported = import_retained(
        &history,
        &inventory(&before),
        &inventory(&after),
        &Default::default(),
    )
    .unwrap();
    assert!(
        matches!(&imported.requirements[0], CallRequirement::Direct(target) if target.declaration == new)
    );
    let changed = checked("struct A {} struct B {} impl B { fn keep<T>(x: T) -> T { x } }");
    assert!(
        import_retained(
            &history,
            &inventory(&before),
            &inventory(&changed),
            &Default::default()
        )
        .is_err()
    );
}
