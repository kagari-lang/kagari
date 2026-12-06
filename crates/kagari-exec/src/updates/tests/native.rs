use super::*;
use crate::declarations::TraitDef;
use crate::{
    call_contracts::witness::OperationWitness,
    effects::EffectSet,
    exec_types::{GeneratedEntry, bridges::ProtocolHelper},
    native_import::callables::{NativeCallableApplication, NativeCallableOrigin},
    updates::admission::validate_semantics,
};
use kagari_base::identity::definition::DefinitionId;
use kagari_types::declaration::FnSignatureCore;
use kagari_types::{
    declaration::Param,
    language::{Protocol, operation::NativeCallableRequirement},
};
use std::slice;

#[test]
fn native_application_retains_each_exact_module_owned_adapter_environment() {
    let f = Fixture::new();
    let hash = Protocol::Hash.definition();
    let member = hash.child(DefinitionKind::Method, "hash", 0).unwrap();
    let receiver = Ty::builtin(BuiltinType::U64);
    let result = Ty::builtin(BuiltinType::I64);
    let required = NativeCallableRequirement {
        receiver: receiver.clone(),
        interface: NominalTy {
            declaration: hash.clone(),
            arguments: vec![],
            associated_types: Default::default(),
        },
        member,
        arguments: vec![],
    };
    let contract = TraitDef {
        name: "Hash".into(),
        conversion_adapter: None,
        generic_params: vec![],
        bounds: vec![],
        supertraits: vec![],
        associated_types: vec![],
        associated_consts: vec![],
        methods: vec![FnDecl {
            host_policy: None,
            method_policy: MethodPolicy::default(),
            implementation: CallableImplementation::Required,
            signature: FnSignatureCore {
                name: "hash".into(),
                generic_params: vec![],
                bounds: vec![],
                params: vec![Param {
                    name: "self".into(),
                    ty: Ty::self_type(hash.clone()),
                    mutable: false,
                }],
                return_type: result.clone(),
            },
        }],
    };
    let binding = f.identity("native_binding").declaration;
    let instance = f.identity("native");
    let declaration = NativeDeclaration {
        path_operation: None,
        concrete_result: None,
        declaration: instance.declaration.clone(),
        function: FnDecl {
            host_policy: None,
            method_policy: MethodPolicy::default(),
            implementation: CallableImplementation::Native(binding.clone()),
            signature: FnSignatureCore {
                name: "native".into(),
                generic_params: vec![],
                bounds: vec![],
                params: vec![],
                return_type: Ty::builtin(BuiltinType::I32),
            },
        },
        callable_requirements: vec![required.clone()],
    };
    let other = DefinitionId::root(ModuleIdentity::single_file("dependency.kgr")).unwrap();
    let mut candidate = f.evidence();
    let mut imports = Vec::new();
    let mut adapters = Vec::new();
    for owner in [f.root.clone(), other] {
        let adapter = ConcreteFunctionIdentity {
            generated: Some(
                GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
                    protocol: Protocol::Hash,
                    receiver: receiver.clone(),
                    interface: None,
                })
                .into(),
            ),
            declaration: owner,
            arguments: vec![],
        };
        let signature = Signature {
            params: vec![receiver.clone()],
            result: result.clone(),
        };
        let mut body = f.body("adapter_fixture", vec![]);
        body.requirement.origin = adapter.clone();
        body.classification = BodyClassification::IntrinsicAdapter(adapter.clone());
        body.signature = signature.clone();
        candidate.bodies.push(body);
        imports.push(NativeImport {
            receiver_access: None,
            result_adapter: None,
            generic: None,
            instance: instance.clone(),
            binding: binding.clone(),
            signature: Signature {
                params: vec![],
                result: declaration.function.signature.return_type.clone(),
            },
            requirements: vec![],
            callables: vec![OperationWitness::Selected(Box::new(
                NativeCallableApplication {
                    origin: NativeCallableOrigin::ProtocolAdapter,
                    requirement: required.clone(),
                    instance: adapter.clone(),
                    implementation: CallableImplementation::Script,
                    signature,
                    effects: EffectSet::native_call(),
                },
            ))],
        });
        adapters.push(adapter);
    }
    candidate.selections = imports
        .iter()
        .cloned()
        .map(|import| CallRequirement::Native(Box::new(import)))
        .collect();
    let catalog =
        ProofCatalog::new(vec![], [], [(hash, &contract)], [&declaration], &f.cancel).unwrap();
    for import in &imports {
        assert!(
            import
                .matches_declaration(&declaration, &catalog, &f.cancel)
                .unwrap()
        );
    }
    let direct_declarations = f.direct_declarations();
    validate_semantics(
        &candidate,
        &direct_declarations,
        &imports,
        &catalog,
        &mut f.budget(),
    )
    .unwrap();
    let natives: Vec<_> = imports
        .iter()
        .map(|import| NativeClosure {
            import,
            callbacks: None,
        })
        .collect();
    let mut envelope = publication_demands(&candidate, &mut f.budget()).unwrap();
    envelope
        .requirements
        .insert(0, CallRequirement::Direct(instance));
    let mut available = coverage(&candidate);
    available.natives = &natives;
    check_coverage(&envelope, &available, &catalog, &mut f.budget()).unwrap();
    assert!(
        expand_requests(&envelope, &available, &catalog, &mut f.budget())
            .unwrap()
            .is_empty()
    );
    // Either missing adapter must fail, regardless of import ordering or whether
    // the same native application was already visited through another environment.
    for missing in &adapters {
        let mut incomplete = candidate.clone();
        incomplete
            .bodies
            .retain(|body| body.requirement.origin != *missing);
        let mut available = coverage(&incomplete);
        available.natives = &natives;
        assert_eq!(
            check_coverage(&envelope, &available, &catalog, &mut f.budget()),
            Err(UpdateError::MissingTarget(missing.clone()))
        );
        assert_eq!(
            expand_requests(&envelope, &available, &catalog, &mut f.budget())
                .unwrap()
                .functions,
            slice::from_ref(missing)
        );
    }
    // A different valid placement is not a substitute for an exact retained import.
    available.natives = &natives[..1];
    assert_eq!(
        check_coverage(&envelope, &available, &catalog, &mut f.budget()),
        Err(UpdateError::InvalidEvidence)
    );
    assert_eq!(
        validate_semantics(
            &candidate,
            &direct_declarations,
            &imports[..1],
            &catalog,
            &mut f.budget()
        ),
        Err(UpdateError::InvalidEvidence)
    );
    let mut forged = imports[1].clone();
    let OperationWitness::Selected(call) = &mut forged.callables[0] else {
        panic!()
    };
    call.instance.generated = Some(
        GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
            protocol: Protocol::Hash,
            receiver: Ty::builtin(BuiltinType::I32),
            interface: None,
        })
        .into(),
    );
    assert!(
        call.instance
            .valid_placement(call.instance.declaration.module())
    );
    assert!(
        !catalog
            .callable_matches(&required, call, &f.cancel)
            .unwrap()
    );
    let forged_natives = [
        NativeClosure {
            import: &imports[0],
            callbacks: None,
        },
        NativeClosure {
            import: &forged,
            callbacks: None,
        },
    ];
    available.natives = &forged_natives;
    assert_eq!(
        check_coverage(&envelope, &available, &catalog, &mut f.budget()),
        Err(UpdateError::InvalidEvidence)
    );
    assert_eq!(
        validate_semantics(
            &candidate,
            &direct_declarations,
            [&imports[0], &forged],
            &catalog,
            &mut f.budget()
        ),
        Err(UpdateError::InvalidEvidence)
    );
    let mut forged_evidence = candidate.clone();
    forged_evidence.selections[1] = CallRequirement::Native(Box::new(forged));
    assert_eq!(
        validate_semantics(
            &forged_evidence,
            &direct_declarations,
            &imports,
            &catalog,
            &mut f.budget()
        ),
        Err(UpdateError::InvalidEvidence)
    );
}
