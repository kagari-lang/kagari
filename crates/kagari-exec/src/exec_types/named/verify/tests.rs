use crate::declarations::{FnDecl, callable::CallableImplementation};
use crate::{
    call_contracts::generic::GenericBody,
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
use kagari_types::declaration::FnSignatureCore;
use kagari_types::{
    declaration::Param,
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
            trait_type: Some(Ty::Trait(interface("Convert", vec![argument]))),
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
    let int = Ty::Builtin(BuiltinType::I32);
    let concrete = |argument| header(other.clone(), vec![], vec![], int.clone(), argument);
    let disjoint = concrete(Ty::Builtin(BuiltinType::U32));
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
fn executable_bounds_cannot_add_an_unauthored_witness_requirement() {
    let root = DefinitionId::root(ModuleIdentity::single_file("bound-forgery")).unwrap();
    let function = root.child(DefinitionKind::Function, "f", 0).unwrap();
    let read = root.child(DefinitionKind::Trait, "Read", 0).unwrap();
    let parameter = GenericParam {
        owner: (&function).into(),
        position: 0,
    };
    let mut record = NamedDeclaration {
        declaration: function.clone(),
        visibility: Visibility::Private,
        ambiguous_local_body: None,
        contract: NamedContract::Function(FnDecl {
            implementation: CallableImplementation::Script,
            host_policy: None,
            method_policy: Default::default(),
            signature: FnSignatureCore {
                name: "f".into(),
                generic_params: vec![parameter.clone()],
                bounds: vec![],
                params: vec![Param {
                    name: "x".into(),
                    ty: parameter.as_type(),
                    mutable: false,
                }],
                return_type: Ty::Builtin(BuiltinType::I32),
            },
        }),
    };
    let identity = ConcreteFunctionIdentity {
        generated: None,
        declaration: function,
        arguments: vec![],
    };
    let mut semantic = SemanticSlots {
        generic: Some(GenericBody {
            parameters: vec![parameter.clone()],
            bounds: vec![],
        }),
        params: [(0, parameter.as_type())].into(),
        result: Some(Ty::Builtin(BuiltinType::I32)),
        ..Default::default()
    };
    assert!(signature_matches(
        SignatureScope::Local,
        slice::from_ref(&record),
        &identity,
        &semantic,
        &Default::default()
    ));
    semantic
        .generic
        .as_mut()
        .unwrap()
        .bounds
        .push(GenericBound {
            ty: parameter.as_type(),
            constraints: vec![NominalTy {
                declaration: read.clone(),
                arguments: vec![],
                associated_types: Default::default(),
            }],
        });
    assert!(semantic.types_valid(Some(&identity), &Default::default()));
    assert!(!signature_matches(
        SignatureScope::Local,
        slice::from_ref(&record),
        &identity,
        &semantic,
        &Default::default()
    ));

    let NamedContract::Function(function) = &mut record.contract else {
        unreachable!()
    };
    function.signature.bounds = semantic.generic.as_ref().unwrap().bounds.clone();
    let output = read
        .child(DefinitionKind::AssociatedType, "Output", 0)
        .unwrap();
    function.signature.bounds[0].constraints[0]
        .associated_types
        .insert(output.clone(), Ty::Builtin(BuiltinType::I32));
    let matches = |semantic: &SemanticSlots| {
        signature_matches(
            SignatureScope::Local,
            slice::from_ref(&record),
            &identity,
            semantic,
            &Default::default(),
        )
    };
    // Requiring only Read is weaker than the authored Read<Output = i32>.
    assert!(matches(&semantic));
    let bound = semantic.generic.as_ref().unwrap().bounds[0].clone();
    semantic.generic.as_mut().unwrap().bounds.push(bound);
    assert!(matches(&semantic));
    semantic.generic.as_mut().unwrap().bounds[0].constraints[0]
        .associated_types
        .insert(output, Ty::Builtin(BuiltinType::Bool));
    assert!(!matches(&semantic));
    semantic.generic.as_mut().unwrap().bounds.clear();
    assert!(matches(&semantic));
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(!signature_matches(
        SignatureScope::Local,
        slice::from_ref(&record),
        &identity,
        &semantic,
        &cancel
    ));
}

#[test]
fn signature_substitution_combines_specialized_receivers_and_shared_method_binders() {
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
        Ty::Struct(NominalTy {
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
                return_type: Ty::Tuple(vec![
                    receiver_parameter.as_type(),
                    first.as_type(),
                    second.as_type(),
                ]),
            },
        }),
    };
    for specialized in [0, 1, 3] {
        let concrete = [
            Ty::Builtin(BuiltinType::I32),
            Ty::Builtin(BuiltinType::I64),
            Ty::Builtin(BuiltinType::Bool),
        ];
        let binders = (0..3 - specialized)
            .map(|position| GenericParam {
                owner: (&method).into(),
                position,
            })
            .collect::<Vec<_>>();
        let identity = ConcreteFunctionIdentity {
            generated: None,
            declaration: method.clone(),
            arguments: concrete[..specialized].to_vec(),
        };
        let arguments = identity
            .arguments
            .iter()
            .cloned()
            .chain(binders.iter().map(GenericParam::as_type))
            .collect::<Vec<_>>();
        let semantic = SemanticSlots {
            generic: (!binders.is_empty()).then(|| GenericBody {
                parameters: binders,
                bounds: vec![],
            }),
            params: [
                (0, receiver(arguments[0].clone())),
                (1, arguments[1].clone()),
                (2, arguments[2].clone()),
            ]
            .into(),
            result: Some(Ty::Tuple(arguments.clone())),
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
        assert!(matches(&semantic), "specialized prefix {specialized}");

        let mut wrong_receiver = semantic.clone();
        wrong_receiver
            .params
            .insert(0, receiver(Ty::Builtin(BuiltinType::U32)));
        assert!(!matches(&wrong_receiver));
        let mut wrong_result = semantic.clone();
        wrong_result.result = Some(Ty::Builtin(BuiltinType::Unit));
        assert!(!matches(&wrong_result));
        let mut missing_slot = semantic.clone();
        missing_slot.params.remove(&1);
        missing_slot.params.insert(3, arguments[1].clone());
        assert!(!matches(&missing_slot));

        let mut extra_identity_argument = identity.clone();
        extra_identity_argument
            .arguments
            .push(Ty::Builtin(BuiltinType::Bool));
        assert!(!signature_matches(
            SignatureScope::Local,
            slice::from_ref(&record),
            &extra_identity_argument,
            &semantic,
            &Default::default()
        ));
        if specialized == 3 {
            continue;
        }
        // Shared entry symbols are owned/numbered by the body, not by their
        // ordinal position after the specialized prefix or by the receiver impl.
        let mut wrong_owner = semantic.clone();
        wrong_owner.params.insert(1, receiver_parameter.as_type());
        assert!(!matches(&wrong_owner));
        let mut wrong_position = semantic.clone();
        wrong_position.params.insert(
            1,
            Ty::Parameter {
                owner: (&method).into(),
                position: 9,
            },
        );
        assert!(!matches(&wrong_position));
        let mut missing_binder = semantic.clone();
        missing_binder.generic.as_mut().unwrap().parameters.pop();
        assert!(!matches(&missing_binder));
        let mut reordered_binders = semantic.clone();
        reordered_binders
            .generic
            .as_mut()
            .unwrap()
            .parameters
            .swap(0, 1);
        assert!(!matches(&reordered_binders));
    }
}
