use crate::declarations::{FnDecl, callable::CallableImplementation};
use crate::{
    call_contracts::generic::GenericBody,
    exec_types::{
        ConcreteFunctionIdentity, GeneratedEntry,
        named::{
            FunctionOrigin, ImplementationContract, NamedContract, NamedDeclaration, origins,
            verify::{SignatureScope, signature_matches, validate},
        },
        proofs::ProofCatalog,
    },
    layout::LayoutValidationError,
    slots::SemanticSlots,
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_types::declaration::FnSignatureCore;
use kagari_types::{
    declaration::Param,
    scalar::BuiltinType,
    ty::{
        GenericBound, GenericParam, NominalTy, Ty,
        binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
    },
    visibility::Visibility,
};
use std::slice;

fn bound(ty: Ty, declaration: DefinitionId) -> GenericBound {
    GenericBound {
        ty,
        constraints: vec![NominalTy {
            declaration,
            arguments: vec![],
            associated_types: Default::default(),
        }],
    }
}

fn function(
    declaration: DefinitionId,
    name: &str,
    parameters: Vec<GenericParam>,
    bounds: Vec<GenericBound>,
) -> NamedDeclaration {
    NamedDeclaration {
        declaration,
        visibility: Visibility::Private,
        ambiguous_local_body: None,
        contract: NamedContract::Function(FnDecl {
            implementation: CallableImplementation::Script,
            host_policy: None,
            method_policy: Default::default(),
            signature: FnSignatureCore {
                name: name.into(),
                params: vec![Param {
                    name: "inputs".into(),
                    ty: Ty::Tuple(parameters.iter().map(GenericParam::as_type).collect()),
                    mutable: false,
                }],
                return_type: Ty::Builtin(BuiltinType::I32),
                generic_params: parameters,
                bounds,
            },
        }),
    }
}

#[test]
fn authored_function_rejects_even_an_unused_tuple_binder() {
    let module = ModuleIdentity::single_file("authored-bound-scopes");
    let declaration = DefinitionId::root(module.clone())
        .unwrap()
        .child(DefinitionKind::Function, "run", 0)
        .unwrap();
    let parameter = GenericParam {
        owner: (&declaration).into(),
        position: 0,
    };
    let mut record = function(declaration, "run", vec![parameter], vec![]);
    let NamedContract::Function(signature) = &mut record.contract else {
        unreachable!()
    };
    signature.signature.params.clear();
    let cancel = Default::default();
    validate(slice::from_ref(&record), &[], &module, &cancel).unwrap();

    let NamedContract::Function(signature) = &mut record.contract else {
        unreachable!()
    };
    let owner = BinderOwner::Tuple(Box::new(TupleBinder {
        module: module.clone(),
        protocol: TupleProtocol::PartialEq,
        arity: 1,
        role: TupleBinderRole::Helper,
    }));
    assert!(owner.within_limits());
    signature.signature.generic_params[0].owner = owner;
    assert_eq!(
        validate(&[record], &[], &module, &cancel),
        Err(LayoutValidationError::Invalid)
    );
}

struct Fixture {
    records: Vec<NamedDeclaration>,
    identity: ConcreteFunctionIdentity,
    semantic: SemanticSlots,
}

fn fixture(nested: bool) -> Fixture {
    let root = DefinitionId::root(ModuleIdentity::single_file("authored-bound-scopes")).unwrap();
    let implementation = root.child(DefinitionKind::Impl, "", 0).unwrap();
    let method = implementation
        .child(DefinitionKind::Method, "method", 0)
        .unwrap();
    let local = method.child(DefinitionKind::Function, "local", 0).unwrap();
    let read = root.child(DefinitionKind::Trait, "Read", 0).unwrap();
    let write = root.child(DefinitionKind::Trait, "Write", 0).unwrap();
    let receiver_parameter = GenericParam {
        owner: (&implementation).into(),
        position: 0,
    };
    let method_parameter = GenericParam {
        owner: (&method).into(),
        position: 0,
    };
    let local_parameter = GenericParam {
        owner: (&local).into(),
        position: 0,
    };
    let mut records = vec![
        NamedDeclaration {
            declaration: implementation,
            visibility: Visibility::Private,
            ambiguous_local_body: None,
            contract: NamedContract::Implementation(ImplementationContract {
                generic_params: vec![receiver_parameter.clone()],
                receiver: Ty::Tuple(vec![receiver_parameter.as_type()]),
                trait_type: None,
                bounds: vec![bound(receiver_parameter.as_type(), read.clone())],
            }),
        },
        function(
            method.clone(),
            "method",
            vec![receiver_parameter.clone(), method_parameter.clone()],
            vec![bound(method_parameter.as_type(), write.clone())],
        ),
    ];
    let mut identity = ConcreteFunctionIdentity {
        generated: None,
        declaration: method,
        arguments: vec![Ty::Builtin(BuiltinType::I64)],
    };
    let mut arguments = vec![Ty::Builtin(BuiltinType::I64), method_parameter.as_type()];
    let mut parameters = vec![method_parameter.clone()];
    let mut bounds = vec![
        bound(Ty::Builtin(BuiltinType::I64), read.clone()),
        bound(method_parameter.as_type(), write.clone()),
    ];
    if nested {
        records.push(function(
            local.clone(),
            "local",
            vec![
                receiver_parameter,
                method_parameter,
                local_parameter.clone(),
            ],
            vec![bound(local_parameter.as_type(), read.clone())],
        ));
        identity = ConcreteFunctionIdentity {
            generated: None,
            declaration: local,
            arguments: vec![
                Ty::Builtin(BuiltinType::I64),
                Ty::Builtin(BuiltinType::Bool),
            ],
        };
        arguments = vec![
            Ty::Builtin(BuiltinType::I64),
            Ty::Builtin(BuiltinType::Bool),
            local_parameter.as_type(),
        ];
        parameters = vec![local_parameter.clone()];
        bounds = vec![
            bound(Ty::Builtin(BuiltinType::I64), read.clone()),
            bound(Ty::Builtin(BuiltinType::Bool), write),
            bound(local_parameter.as_type(), read),
        ];
    }
    let bounds = GenericBound::normalize(bounds, &Default::default()).unwrap();
    let semantic = SemanticSlots {
        generic: Some(GenericBody { parameters, bounds }),
        params: [(0, Ty::Tuple(arguments))].into(),
        result: Some(Ty::Builtin(BuiltinType::I32)),
        ..Default::default()
    };
    assert!(semantic.types_valid(Some(&identity), &Default::default()));
    Fixture {
        records,
        identity,
        semantic,
    }
}

#[test]
fn executable_bounds_use_exact_ancestor_contracts_and_specialized_binders() {
    for nested in [false, true] {
        let fixture = fixture(nested);
        let root =
            DefinitionId::root(ModuleIdentity::single_file("authored-bound-scopes")).unwrap();
        let unrelated_impl = root.child(DefinitionKind::Impl, "", 1).unwrap();
        let matches = |records: &[NamedDeclaration], semantic: &SemanticSlots| {
            signature_matches(
                SignatureScope::Local,
                records,
                &fixture.identity,
                semantic,
                &Default::default(),
            )
        };
        assert!(matches(&fixture.records, &fixture.semantic));
        let mut simplified = fixture.semantic.clone();
        simplified.generic.as_mut().unwrap().bounds.reverse();
        simplified.generic.as_mut().unwrap().bounds.pop();
        assert!(matches(&fixture.records, &simplified));
        assert!(!matches(&fixture.records[1..], &fixture.semantic));
        let mut forged = fixture.semantic.clone();
        forged
            .generic
            .as_mut()
            .unwrap()
            .bounds
            .iter_mut()
            .find(|bound| bound.ty == Ty::Builtin(BuiltinType::I64))
            .unwrap()
            .ty = Ty::Builtin(BuiltinType::U32);
        assert!(!matches(&fixture.records, &forged));
        let mut forged = fixture.semantic.clone();
        forged
            .generic
            .as_mut()
            .unwrap()
            .bounds
            .iter_mut()
            .find(|bound| {
                bound.ty == fixture.semantic.generic.as_ref().unwrap().parameters[0].as_type()
            })
            .unwrap()
            .ty = Ty::Parameter {
            owner: (&fixture.identity.declaration).into(),
            position: 1,
        };
        assert!(!matches(&fixture.records, &forged));
        let mut unrelated = fixture.records.clone();
        unrelated[0].declaration = unrelated_impl.clone();
        let NamedContract::Implementation(header) = &mut unrelated[0].contract else {
            unreachable!()
        };
        header.generic_params[0].owner = unrelated_impl.into();
        header.receiver = Ty::Tuple(vec![header.generic_params[0].as_type()]);
        header.bounds[0].ty = Ty::Builtin(BuiltinType::I64);
        assert!(!matches(&unrelated, &fixture.semantic));
        if nested {
            let mut missing_outer = fixture.records.clone();
            missing_outer.remove(1);
            assert!(!matches(&missing_outer, &fixture.semantic));
        }
    }
}

#[test]
fn imported_local_signature_resolves_authored_ancestors_not_placement_scope() {
    let mut fixture = fixture(true);
    let authored = fixture.identity.declaration;
    let module = ModuleIdentity::single_file("placement");
    let identity = ConcreteFunctionIdentity {
        generated: Some(
            GeneratedEntry::RelocatedLocal {
                authored: authored.clone(),
            }
            .into(),
        ),
        declaration: DefinitionId::root(module.clone()).unwrap(),
        arguments: vec![],
    };
    let mut semantic = fixture.semantic;
    let body = semantic.generic.as_mut().unwrap();
    let parameter = body.parameters[0].as_type();
    let concrete = Ty::Builtin(BuiltinType::I64);
    // Keep an independent concrete ancestor bound, but import no ancestor arguments.
    let NamedContract::Implementation(implementation) = &mut fixture.records[0].contract else {
        unreachable!()
    };
    implementation.bounds[0].ty = concrete.clone();
    let NamedContract::Function(local) = &mut fixture.records[2].contract else {
        unreachable!()
    };
    local.signature.generic_params = body.parameters.clone();
    local.signature.params[0].ty = Ty::Tuple(vec![parameter.clone()]);
    semantic
        .params
        .insert(0, local.signature.params[0].ty.clone());
    body.bounds
        .retain(|bound| bound.ty == concrete || bound.ty == parameter);
    assert_eq!(body.bounds.len(), 2);
    assert!(semantic.types_valid(Some(&identity), &Default::default()));
    let origin = FunctionOrigin {
        placement: identity.clone(),
        authored,
    };
    let catalog = ProofCatalog::new(vec![], [], [], [], &Default::default()).unwrap();
    let validate = |records: &[NamedDeclaration]| {
        origins::validate(
            &catalog,
            std::slice::from_ref(&origin),
            &module,
            &Default::default(),
            [(&identity, &semantic)],
            |id| records.iter().find(|record| record.declaration == id),
        )
    };
    assert!(validate(&fixture.records).is_ok());
    assert!(validate(&fixture.records[1..]).is_err());
}
