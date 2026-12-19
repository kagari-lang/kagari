use super::*;
use crate::declarations::{
    FnDecl, NativeDeclaration,
    callable::{CallableImplementation, MethodPolicy},
};
use crate::{
    call_contracts::construction::evidence::{
        ConstructionRequirement, ConstructionSelection, ConstructionWitness,
    },
    exec_types::{
        InterfaceTableApplication,
        named::{ImplementationContract, NamedContract, NamedDeclaration},
    },
};
use kagari_types::{declaration::FnSignatureCore, visibility::Visibility};
use std::slice;

#[test]
fn actual_arithmetic_and_call_index_meaning_are_independently_checked() {
    let f = Fixture::new();
    let declared = f.body("body", vec![]);
    validate_executable_edges(&declared, &declared, &mut f.budget()).unwrap();
    let mut extracted = declared.clone();
    extracted.actual_instructions[0].opcode = 2;
    assert_eq!(declared.requirement.calls, extracted.requirement.calls);
    assert_eq!(
        validate_executable_edges(&declared, &extracted, &mut f.budget()),
        Err(UpdateError::InvalidEvidence)
    );
    let mut declared = f.body(
        "calls",
        vec![
            CallRequirement::Direct(f.identity("a")),
            CallRequirement::Direct(f.identity("b")),
        ],
    );
    declared.actual_instructions[0].operands = vec![CanonicalOperand::Call(0)];
    let mut extracted = declared.clone();
    extracted.requirement.calls.swap(0, 1);
    assert_eq!(
        validate_executable_edges(&declared, &extracted, &mut f.budget()),
        Err(UpdateError::InvalidEvidence)
    );
}

#[test]
fn one_walker_batches_all_missing_products_then_strictly_revalidates() {
    let f = Fixture::new();
    let mut candidate = f.evidence();
    let function = f.identity("requested");
    let implementation = InterfaceTableApplication {
        key: (f
            .root
            .child(DefinitionKind::Impl, "implementation", 0)
            .unwrap())
        .into(),
        arguments: vec![Ty::builtin(BuiltinType::I32)],
    };
    let interface = NominalTy {
        declaration: f.root.child(DefinitionKind::Trait, "Marker", 0).unwrap(),
        arguments: vec![],
        associated_types: Default::default(),
    };
    let ty = Ty::builtin(BuiltinType::I32);
    let mut envelope = publication_demands(&candidate, &mut f.budget()).unwrap();
    envelope.requirements.extend([
        CallRequirement::Unknown(UnknownReason::FunctionValue),
        CallRequirement::Direct(function.clone()),
        CallRequirement::Direct(function.clone()),
        CallRequirement::Interface(Box::new(InterfaceCallContract {
            interface: interface.clone(),
            method_slot: 0,
        })),
        CallRequirement::Construction(Box::new(ConstructionWitness {
            requirement: ConstructionRequirement {
                receiver: ty.clone(),
                interface: interface.clone(),
            },
            selection: ConstructionSelection::Declared {
                implementation: implementation.clone(),
                operations: vec![],
                constructions: vec![],
            },
        })),
        CallRequirement::Layout(ty.clone()),
    ]);
    let mut budget = f.budget();
    let requests = expand_requests(&envelope, &coverage(&candidate), &mut budget).unwrap();
    assert_eq!(requests.functions, slice::from_ref(&function));

    assert_eq!(requests.constructions, slice::from_ref(&implementation));
    assert_eq!(requests.layouts, slice::from_ref(&ty));
    assert_eq!(
        check_coverage(&envelope, &coverage(&candidate), &mut f.budget()),
        Err(UpdateError::MissingTarget(function.clone()))
    );
    let parameter = GenericParam {
        owner: implementation.key.authored().unwrap().into(),
        position: 0,
    };
    let header = NamedDeclaration {
        declaration: implementation.key.authored().unwrap().clone(),
        visibility: Visibility::Private,
        contract: NamedContract::Implementation(ImplementationContract {
            receiver: parameter.as_type(),
            generic_params: vec![parameter],
            bounds: vec![],
            trait_type: Some(Ty::interface(interface.clone())),
        }),
    };
    let imported = DeclarationCorrespondence::new()
        .import(&requests, [header], &f.cancel)
        .unwrap();
    assert_eq!(imported.functions[0].declaration, function.declaration);
    assert_eq!(
        imported.constructions,
        [InterfaceTableApplication {
            key: f.root.child(DefinitionKind::Impl, "", 0).unwrap().into(),
            arguments: implementation.arguments.clone(),
        }]
    );
    // Simulate the existing planner supplying the batch; no second demand solver.
    candidate.bodies.push(f.body("requested", vec![]));
    candidate.targets.push(CurrentTarget {
        application: function.clone(),
        body: function.clone(),
        module: 0,
        function: FunctionRef::new(10),
    });
    let methods = [ConstructionMethod {
        interface,
        receiver: ty.clone(),
        slot: 0,
        body: function,
        parameters: vec![],
        arguments: vec![],
    }];
    let constructions = [implementation];
    let layouts = [ty];
    let mut available = coverage(&candidate);
    available.methods = &methods;
    available.constructions = &constructions;
    available.layouts = &layouts;
    assert!(
        expand_requests(&envelope, &available, &mut budget)
            .unwrap()
            .is_empty()
    );
    check_coverage(&envelope, &available, &mut budget).unwrap();
}

#[test]
fn unknown_preserves_uncalled_published_targets_without_freezing_bodies() {
    let f = Fixture::new();
    let mut old = f.evidence();
    old.bodies[2].requirement.calls = vec![CallRequirement::Unknown(UnknownReason::FunctionValue)];
    let history = publication_demands(&old, &mut f.budget()).unwrap();
    check_coverage(&history, &coverage(&old), &mut f.budget()).unwrap();
    let mut candidate = old.clone();
    let missing = candidate.targets.pop().unwrap().application;
    assert_eq!(
        check_coverage(&history, &coverage(&candidate), &mut f.budget()),
        Err(UpdateError::MissingTarget(missing.clone()))
    );
    assert_eq!(
        expand_requests(&history, &coverage(&candidate), &mut f.budget())
            .unwrap()
            .functions,
        [missing]
    );
    let mut candidate = old.clone();
    candidate.bodies[0].actual_instructions[0].opcode = 99;
    let added = f.body("added", vec![]);
    let added_identity = added.requirement.origin.clone();
    candidate.targets.push(CurrentTarget {
        application: added_identity.clone(),
        body: added_identity.clone(),
        module: 0,
        function: FunctionRef::new(candidate.bodies.len()),
    });
    candidate.bodies.push(added);
    let demands = check_coverage(&history, &coverage(&candidate), &mut f.budget()).unwrap();
    assert!(
        demands
            .requirements
            .contains(&CallRequirement::Direct(added_identity))
    );
}

#[test]
fn checked_concrete_native_registration_and_unknown_callbacks_are_supported() {
    let f = Fixture::new();
    let mut candidate = f.evidence();
    let identity = f.identity("native");
    let binding = f.identity("native_binding").declaration;
    let signature = Signature {
        params: vec![],
        result: Ty::builtin(BuiltinType::I32),
    };
    let native = NativeImport {
        receiver_access: None,
        result_adapter: None,
        instance: ConcreteFunctionIdentity {
            generated: None,
            declaration: identity.declaration.clone(),
            arguments: vec![],
        },
        binding: binding.clone(),
        signature: signature.clone(),
        requirements: vec![],
        callables: vec![],
    };
    let declaration = NativeDeclaration {
        concrete_result: None,
        declaration: identity.declaration.clone(),
        function: FnDecl {
            host_policy: None,
            method_policy: MethodPolicy::default(),
            implementation: CallableImplementation::Native(binding.clone()),
            signature: FnSignatureCore {
                name: "native".into(),
                generic_params: vec![],
                bounds: vec![],
                params: vec![],
                return_type: signature.result.clone(),
            },
        },
        callable_requirements: vec![],
    };

    candidate.bodies[2]
        .requirement
        .calls
        .push(CallRequirement::Native(Box::new(NativeWitness::new(
            f.root.module(),
            native.clone(),
        ))));
    let mut retained_declaration = declaration.clone();
    retained_declaration.declaration = f.identity("retained").declaration;
    retained_declaration.function.signature.name = "retained".into();
    retained_declaration.function.implementation =
        CallableImplementation::Native(retained_declaration.declaration.clone());
    assert_eq!(
        native.matches_application(&declaration, &f.cancel),
        Ok(true)
    );
    let mut invalid = native.clone();
    invalid.binding = identity.declaration;
    assert_eq!(
        invalid.matches_application(&declaration, &f.cancel),
        Ok(false)
    );
    let envelope = publication_demands(&candidate, &mut f.budget()).unwrap();
    let natives = [NativeClosure::borrowed(f.root.module(), &native)];
    let mut available = coverage(&candidate);
    available.natives = &natives;
    check_coverage(&envelope, &available, &mut f.budget()).unwrap();
    assert!(
        expand_requests(&envelope, &available, &mut f.budget())
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        check_coverage(&envelope, &coverage(&candidate), &mut f.budget()),
        Err(UpdateError::MissingNative(native.instance.clone()))
    );
    assert_eq!(
        expand_requests(&envelope, &coverage(&candidate), &mut f.budget()).unwrap(),
        DemandRequests {
            native_witnesses: vec![NativeWitness::new(f.root.module(), native.clone())],
            ..Default::default()
        },
    );
    let invalid_natives = [NativeClosure::borrowed(f.root.module(), &invalid)];
    available.natives = &invalid_natives;
    assert_eq!(
        check_coverage(&envelope, &available, &mut f.budget()),
        Err(UpdateError::InvalidEvidence),
    );

    // A retained concrete import must be requested even when current source only
    // calls a different declaration. Supplying the request never proves coverage.
    let mut concrete = native.clone();
    concrete.instance.declaration = retained_declaration.declaration.clone();
    concrete.binding = concrete.instance.declaration.clone();
    let mut retained = publication_demands(&candidate, &mut f.budget()).unwrap();
    retained
        .requirements
        .push(CallRequirement::Native(Box::new(NativeWitness::new(
            f.root.module(),
            concrete.clone(),
        ))));
    let mut available = coverage(&candidate);
    available.natives = &natives;
    assert_eq!(
        check_coverage(&retained, &available, &mut f.budget()),
        Err(UpdateError::MissingNative(concrete.instance.clone())),
    );
    assert_eq!(
        expand_requests(&retained, &available, &mut f.budget()).unwrap(),
        DemandRequests {
            native_witnesses: vec![NativeWitness::new(f.root.module(), concrete.clone())],
            ..Default::default()
        },
    );
    let supplied = [
        NativeClosure::borrowed(f.root.module(), &native),
        NativeClosure::borrowed(f.root.module(), &concrete),
    ];
    available.natives = &supplied;
    check_coverage(&retained, &available, &mut f.budget()).unwrap();
    assert!(
        expand_requests(&retained, &available, &mut f.budget())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn request_expansion_observes_bytes_work_and_cancellation() {
    let f = Fixture::new();
    let candidate = f.evidence();
    let mut envelope = publication_demands(&candidate, &mut f.budget()).unwrap();
    envelope
        .requirements
        .push(CallRequirement::Direct(f.identity("missing")));
    let mut budget = Budget::new(
        Limits {
            bytes: 0,
            ..Limits::default()
        },
        &f.cancel,
    )
    .unwrap();
    assert_eq!(
        expand_requests(&envelope, &coverage(&candidate), &mut budget),
        Err(UpdateError::LimitExceeded)
    );
    let mut budget = Budget::new(
        Limits {
            visits: 0,
            ..Limits::default()
        },
        &f.cancel,
    )
    .unwrap();
    assert_eq!(
        expand_requests(&envelope, &coverage(&candidate), &mut budget),
        Err(UpdateError::LimitExceeded)
    );
    let mut budget = f.budget();
    f.cancel.cancel();
    assert_eq!(
        expand_requests(&envelope, &coverage(&candidate), &mut budget),
        Err(UpdateError::Cancelled)
    );
}
