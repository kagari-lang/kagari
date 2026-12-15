use crate::{
    source::program::lower_program_with_demands,
    tests::common::{bare_compilation as compilation, bare_program as checked},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};
use std::slice;

use super::*;
use crate::source::lower::{
    MirLoweringError, ModuleLowering, ModuleLoweringInputs, instances::MirLoweringOptions,
    module_contract,
};
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::{
    call_contracts::{
        construction::{
            ConstructionMethod,
            evidence::{ConstructionRequirement, ConstructionSelection, ConstructionWitness},
        },
        interface::InterfaceCallContract,
    },
    exec_types::named::NamedContract,
    updates::{
        CallRequirement, UpdateEvidence,
        demands::{Coverage, Publication, expand_requests},
        limits::Budget,
    },
};
use kagari_sema::program::CheckedProgram;
use kagari_source::diagnostic::DiagnosticKind;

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
fn contract_batches_materialize_each_concrete_demand_product() {
    let checked = checked(include_str!(
        "../../../../tests/fixtures/updates/demand-products.kgr"
    ));
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let i64_ty = Ty::builtin(BuiltinType::I64);
    let nominal = |declaration, arguments| NominalTy {
        declaration,
        arguments,
        associated_types: Default::default(),
    };
    let receiver = Ty::structure(nominal(named(&checked, "Box"), vec![i32_ty.clone()]));
    let layout = Ty::structure(nominal(named(&checked, "Unused"), vec![i64_ty.clone()]));
    let interface = nominal(named(&checked, "Read"), vec![]);
    let implementation = inventory(&checked).into_iter().find(|item| matches!(&item.contract, NamedContract::Implementation(contract) if contract.trait_type == Some(Ty::interface(interface.clone())))).unwrap().declaration;
    let function = ConcreteFunctionIdentity {
        generated: None,
        declaration: named(&checked, "retained"),
        arguments: vec![i32_ty.clone()],
    };
    let read = ConcreteFunctionIdentity {
        generated: None,
        declaration: implementation
            .child(DefinitionKind::Method, "read", 0)
            .unwrap(),
        arguments: vec![i32_ty.clone()],
    };
    let construction = InterfaceTableApplication {
        key: implementation.into(),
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
    let method = ConstructionMethod {
        interface: interface.clone(),
        receiver: receiver.clone(),
        slot: 0,
        body: read.clone(),
        parameters: vec![],
        arguments: vec![],
    };
    let coverage = Coverage {
        publication: Publication::verified(&evidence),
        methods: slice::from_ref(&method),
        constructions: &[],
        layouts: &[],
        natives: &[],
    };
    let envelope = DemandEnvelope {
        requirements: vec![
            CallRequirement::Direct(function.clone()),
            CallRequirement::Interface(Box::new(InterfaceCallContract {
                interface: interface.clone(),
                receiver: None,
                method_slot: 0,
                arguments: vec![],
                operations: vec![],
                constructions: vec![],
                normalizations: vec![],
            })),
            CallRequirement::Construction(Box::new(ConstructionWitness {
                requirement: ConstructionRequirement {
                    receiver: receiver.clone(),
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
    };
    let cancel = CancellationToken::default();
    let mut budget = Budget::new(Default::default(), &cancel).unwrap();
    let input = compilation(&checked);
    let initial = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    let proofs = proof_catalog(
        initial.modules().iter().map(|module| {
            (
                &module.identity,
                &module.abi,
                module.enumerations.as_slice(),
            )
        }),
        &cancel,
    )
    .unwrap();
    let batch = expand_requests(&envelope, &coverage, &proofs, &mut budget).unwrap();
    assert_eq!(batch.functions, [function.clone(), read.clone()]);

    assert_eq!(
        batch.constructions.as_slice(),
        slice::from_ref(&construction)
    );
    assert_eq!(batch.layouts.as_slice(), slice::from_ref(&layout));
    let module = input.module(input.root()).unwrap();
    let owner = input.root();
    let mut queue = RequestQueue::new(&input);
    let options = MirLoweringOptions::default();
    let inputs = ModuleLoweringInputs::new(&input, &cancel).unwrap();
    assert!(queue.apply(batch, &cancel).unwrap());
    let mut state = ModuleLowering::initialize(module, &inputs, &options).unwrap();
    let delta = queue.take_pending(owner).unwrap();
    state.process(&delta, &inputs, &options).unwrap();
    let result = state.finish(&inputs, &options).unwrap();
    assert!(
        result
            .module
            .functions
            .iter()
            .any(|body| body.instance == function)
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
        .find(|body| body.instance == read)
        .unwrap();
    assert_eq!(read.semantic.params[&0], receiver);
    assert_eq!(read.semantic.result.as_ref(), Some(&i32_ty));
    let TyKind::Struct(layout) = layout.kind() else {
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
    let mut state = ModuleLowering::initialize(module, &inputs, &limited).unwrap();
    let Err(MirLoweringError::Diagnostic(diagnostic)) = state.process(&delta, &inputs, &limited)
    else {
        panic!("expected the retained request to exceed the instance limit");
    };
    assert_eq!(
        diagnostic.kind,
        DiagnosticKind::CompileLimitExceeded {
            resource: "generic instances",
            limit: 0,
        }
    );
    assert_eq!(
        diagnostic.span, None,
        "retained requests have no caller span"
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
        generated: None,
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
fn retained_methods_specialize_receiver_and_method_binders_independently() {
    let checked = checked(include_str!(
        "../../../../tests/fixtures/updates/concrete-method-binders.kgr"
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
    let receiver_argument = Ty::builtin(BuiltinType::I32);
    let method_arguments = [
        Ty::builtin(BuiltinType::I64),
        Ty::builtin(BuiltinType::Bool),
    ];
    let identities = method_arguments
        .each_ref()
        .map(|argument| ConcreteFunctionIdentity {
            generated: None,
            declaration: method.clone(),
            arguments: vec![receiver_argument.clone(), argument.clone()],
        });
    let requests = DemandRequests {
        functions: identities.to_vec(),
        ..Default::default()
    };
    let input = compilation(&checked);
    let module = input.module(input.root()).unwrap();
    let options = MirLoweringOptions::default();
    let inputs = ModuleLoweringInputs::new(&input, &options.cancel).unwrap();
    let mut state = ModuleLowering::initialize(module, &inputs, &options).unwrap();
    let delta = LoweringRequests {
        products: requests,
        boxes: vec![],
    };
    state.process(&delta, &inputs, &options).unwrap();
    let lowered = state.finish(&inputs, &options).unwrap();
    let methods = lowered
        .module
        .functions
        .iter()
        .filter(|body| body.instance.declaration == method)
        .collect::<Vec<_>>();
    assert_eq!(methods.len(), identities.len());
    for (identity, argument) in identities.iter().zip(method_arguments) {
        let body = methods
            .iter()
            .find(|body| &body.instance == identity)
            .unwrap();
        let TyKind::Struct(receiver) = body.semantic.params[&0].kind() else {
            panic!("expected applied receiver layout");
        };
        assert_eq!(receiver.arguments, slice::from_ref(&receiver_argument));
        assert_eq!(body.semantic.params[&1], argument);
        assert_eq!(body.semantic.result.as_ref(), Some(&argument));
    }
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
            generated: None,
            declaration: old,
            arguments: vec![Ty::builtin(BuiltinType::I32)],
        })],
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
