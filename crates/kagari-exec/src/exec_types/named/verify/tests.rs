use crate::declarations::{FnDecl, callable::CallableImplementation};
use crate::{
    exec_types::{
        ConcreteFunctionIdentity,
        named::{
            ImplementationContract, NamedContract, NamedDeclaration,
            correspondence::validate_inventory,
            verify::{SignatureScope, signature_matches, validate},
        },
    },
    layout::LayoutValidationError,
    slots::SemanticSlots,
};
use kagari_base::identity::definition::DefinitionId;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, references::DefinitionReferenceError},
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::{GenericBound, GenericParam, NominalTy, Ty},
    visibility::Visibility,
};
use std::slice;

#[test]
fn unused_trait_headers_must_be_coherent_across_the_linked_inventory() {
    let left = ModuleIdentity::new("coherence", ["left"]).unwrap();
    let right = ModuleIdentity::new("coherence", ["right"]).unwrap();
    let left_root = DefinitionId::root(left.clone()).unwrap();
    let right_root = DefinitionId::root(right.clone()).unwrap();
    let owner = left_root.child(DefinitionKind::Impl, "", 0).unwrap();
    let other = right_root.child(DefinitionKind::Impl, "", 0).unwrap();
    let local = left_root.child(DefinitionKind::Impl, "", 1).unwrap();
    let interface = |name, arguments| NominalTy {
        declaration: left_root.child(DefinitionKind::Trait, name, 0).unwrap(),
        arguments,
        associated_types: Default::default(),
    };
    let header = |declaration, generic_params, bounds, receiver, argument| NamedDeclaration {
        declaration,
        visibility: Visibility::Private,
        ambiguous_local_body: None,
        contract: NamedContract::Implementation(ImplementationContract {
            generic_params,
            bounds,
            receiver,
            trait_type: Some(Ty::interface(interface("Convert", vec![argument]))),
        }),
    };
    let t = GenericParam {
        owner: (&owner).into(),
        position: 0,
    };
    let blanket = header(
        owner,
        vec![t.clone()],
        vec![GenericBound {
            ty: t.as_type(),
            constraints: vec![interface("Marker", vec![])],
        }],
        t.as_type(),
        t.as_type(),
    );
    let int = Ty::builtin(BuiltinType::I32);
    let concrete = |argument| header(other.clone(), vec![], vec![], int.clone(), argument);
    let disjoint = concrete(Ty::builtin(BuiltinType::U32));
    let conflicting = concrete(int.clone());
    let cancel = CancellationToken::default();
    // No dispatch slots or proof queries. Each provider is valid in isolation.
    validate(slice::from_ref(&blanket), &[], &left, &cancel).unwrap();
    validate(slice::from_ref(&conflicting), &[], &right, &cancel).unwrap();
    validate_inventory([&blanket, &disjoint], &cancel).unwrap();
    assert_eq!(
        validate_inventory([&blanket, &conflicting], &cancel),
        Err(DefinitionReferenceError::InvalidContract)
    );
    assert_eq!(
        validate(
            &[
                blanket,
                NamedDeclaration {
                    declaration: local,
                    ..conflicting
                }
            ],
            &[],
            &left,
            &cancel
        ),
        Err(LayoutValidationError::Invalid)
    );
}

#[test]
fn signature_substitution_applies_receiver_and_method_parameters_in_order() {
    let module = DefinitionId::root(ModuleIdentity::single_file("named-signatures")).unwrap();
    let owner = module.child(DefinitionKind::Impl, "", 0).unwrap();
    let method = owner.child(DefinitionKind::Method, "read", 0).unwrap();
    let structure = module.child(DefinitionKind::Struct, "Box", 0).unwrap();
    let receiver_parameter = GenericParam {
        owner: owner.into(),
        position: 0,
    };
    let first = GenericParam {
        owner: (&method).into(),
        position: 0,
    };
    let second = GenericParam {
        owner: (&method).into(),
        position: 1,
    };
    let receiver = |ty| {
        Ty::structure(NominalTy {
            declaration: structure.clone(),
            arguments: vec![ty],
            associated_types: Default::default(),
        })
    };
    let record = NamedDeclaration {
        declaration: method.clone(),
        visibility: Visibility::Private,
        ambiguous_local_body: None,
        contract: NamedContract::Function(FnDecl {
            implementation: CallableImplementation::Script,
            host_policy: None,
            method_policy: Default::default(),
            signature: FnSignatureCore {
                name: "read".into(),
                generic_params: vec![receiver_parameter.clone(), first.clone(), second.clone()],
                bounds: vec![],
                params: vec![
                    Param {
                        name: "self".into(),
                        ty: receiver(receiver_parameter.as_type()),
                        mutable: false,
                    },
                    Param {
                        name: "first".into(),
                        ty: first.as_type(),
                        mutable: false,
                    },
                    Param {
                        name: "second".into(),
                        ty: second.as_type(),
                        mutable: false,
                    },
                ],
                return_type: Ty::tuple(vec![
                    receiver_parameter.as_type(),
                    first.as_type(),
                    second.as_type(),
                ]),
            },
        }),
    };
    {
        let concrete = [
            Ty::builtin(BuiltinType::I32),
            Ty::builtin(BuiltinType::I64),
            Ty::builtin(BuiltinType::Bool),
        ];
        let identity = ConcreteFunctionIdentity {
            generated: None,
            declaration: method,
            arguments: concrete.to_vec(),
        };
        let arguments = concrete.to_vec();
        let semantic = SemanticSlots {
            params: [
                (0, receiver(arguments[0].clone())),
                (1, arguments[1].clone()),
                (2, arguments[2].clone()),
            ]
            .into(),
            result: Some(Ty::tuple(arguments.clone())),
            ..Default::default()
        };
        let matches = |semantic: &SemanticSlots| {
            signature_matches(
                SignatureScope::Local,
                slice::from_ref(&record),
                &identity,
                semantic,
                &Default::default(),
            )
        };
        assert!(semantic.types_valid(Some(&identity), &Default::default()));
        assert!(matches(&semantic));

        let mut wrong_receiver = semantic.clone();
        wrong_receiver
            .params
            .insert(0, receiver(Ty::builtin(BuiltinType::U32)));
        assert!(!matches(&wrong_receiver));
        let mut wrong_result = semantic.clone();
        wrong_result.result = Some(Ty::builtin(BuiltinType::Unit));
        assert!(!matches(&wrong_result));
        let mut missing_slot = semantic.clone();
        missing_slot.params.remove(&1);
        missing_slot.params.insert(3, arguments[1].clone());
        assert!(!matches(&missing_slot));

        let mut extra_identity_argument = identity.clone();
        extra_identity_argument
            .arguments
            .push(Ty::builtin(BuiltinType::Bool));
        assert!(!signature_matches(
            SignatureScope::Local,
            slice::from_ref(&record),
            &extra_identity_argument,
            &semantic,
            &Default::default()
        ));
        let mut reordered = identity.clone();
        reordered.arguments.swap(0, 1);
        assert!(!signature_matches(
            SignatureScope::Local,
            slice::from_ref(&record),
            &reordered,
            &semantic,
            &Default::default()
        ));
        let mut missing = identity;
        missing.arguments.pop();
        assert!(!signature_matches(
            SignatureScope::Local,
            slice::from_ref(&record),
            &missing,
            &semantic,
            &Default::default()
        ));
    }
}
