use super::*;
use crate::declarations::{
    FnDecl, NativeDeclaration,
    callable::{CallableImplementation, MethodPolicy},
};
use crate::{
    effects::EffectSet,
    exec_types::{GeneratedEntry, bridges::ProtocolHelper},
    native_import::callables::{NativeCallableApplication, NativeCallableOrigin},
};
use kagari_base::identity::definition::DefinitionId;
use kagari_types::declaration::FnSignatureCore;
use kagari_types::language::{Protocol, operation::NativeCallableRequirement};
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
    let binding = f.identity("native_binding").declaration;
    let instance = f.identity("native");
    let declaration = NativeDeclaration {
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
    let owners = [f.root.module().clone(), other.module().clone()];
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

            instance: instance.clone(),
            binding: binding.clone(),
            signature: Signature {
                params: vec![],
                result: declaration.function.signature.return_type.clone(),
            },
            requirements: vec![],
            callables: vec![NativeCallableApplication {
                origin: NativeCallableOrigin::ProtocolAdapter,
                requirement: required.clone(),
                instance: adapter.clone(),
                implementation: CallableImplementation::Script,
                signature,
                effects: EffectSet::native_call(),
            }],
        });
        adapters.push(adapter);
    }
    candidate.selections = imports
        .iter()
        .zip(&owners)
        .map(|(import, owner)| {
            CallRequirement::Native(Box::new(NativeWitness::new(owner, import.clone())))
        })
        .collect();
    for import in &imports {
        assert!(import.matches_application(&declaration, &f.cancel).unwrap());
    }
    let natives: Vec<_> = imports
        .iter()
        .zip(&owners)
        .map(|(import, owner)| NativeClosure::borrowed(owner, import))
        .collect();
    let mut envelope = publication_demands(&candidate, &mut f.budget()).unwrap();
    envelope
        .requirements
        .insert(0, CallRequirement::Direct(instance));
    let mut available = coverage(&candidate);
    available.natives = &natives;
    check_coverage(&envelope, &available, &mut f.budget()).unwrap();
    assert!(
        expand_requests(&envelope, &available, &mut f.budget())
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
            check_coverage(&envelope, &available, &mut f.budget()),
            Err(UpdateError::MissingTarget(missing.clone()))
        );
        assert_eq!(
            expand_requests(&envelope, &available, &mut f.budget())
                .unwrap()
                .functions,
            slice::from_ref(missing)
        );
    }
    // A different valid placement is not a substitute for an exact retained import.
    available.natives = &natives[..1];
    assert_eq!(
        check_coverage(&envelope, &available, &mut f.budget()),
        Err(UpdateError::InvalidEvidence)
    );
    assert_eq!(
        expand_requests(&envelope, &available, &mut f.budget()).unwrap(),
        DemandRequests {
            native_witnesses: vec![NativeWitness::new(&owners[1], imports[1].clone())],
            ..Default::default()
        },
    );
    let mut forged = imports[1].clone();
    let call = &mut forged.callables[0];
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
    assert!(!call.structurally_valid());
    assert_eq!(
        forged.matches_application(&declaration, &f.cancel),
        Ok(false)
    );
    let forged_natives = [
        NativeClosure::borrowed(&owners[0], &imports[0]),
        NativeClosure::borrowed(&owners[1], &forged),
    ];
    available.natives = &forged_natives;
    assert_eq!(
        check_coverage(&envelope, &available, &mut f.budget()),
        Err(UpdateError::InvalidEvidence)
    );
}
