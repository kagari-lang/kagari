use super::*;
use kagari_common::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_contract::declarations::{TraitDef, callable::CallableImplementation};
use kagari_types::declaration::FnSignatureCore;
use kagari_types::{
    declaration::Param,
    scalar::BuiltinType::{self, I8, I32, I64, U8},
    ty::{GenericBound, GenericParam},
};

#[test]
fn optimized_from_requires_the_proven_conversion_not_just_a_scalar_result() {
    let root = DefinitionId::root(Protocol::From.module().clone()).unwrap();
    let owner = root.child(DefinitionKind::Trait, "From", 0).unwrap();
    let member = owner.child(DefinitionKind::Method, "from", 0).unwrap();
    let parameter = GenericParam {
        owner: (&owner).into(),
        position: 0,
    };
    let contract = TraitDef {
        name: "From".into(),
        generic_params: vec![parameter.clone()],
        bounds: vec![],
        supertraits: vec![],
        associated_consts: vec![],
        associated_types: vec![],
        conversion_adapter: None,
        methods: vec![FnDecl {
            implementation: CallableImplementation::Required,
            host_policy: None,
            method_policy: Default::default(),
            signature: FnSignatureCore {
                name: "from".into(),
                generic_params: vec![],
                bounds: vec![],
                params: vec![Param {
                    name: "value".into(),
                    ty: parameter.as_type(),
                    mutable: false,
                }],
                return_type: Ty::SelfType(owner.clone()),
            },
        }],
    };
    let catalog = ProofCatalog::new(
        vec![],
        [],
        [(owner.clone(), &contract)],
        [],
        &Default::default(),
    )
    .unwrap();
    let check = |source, target, actual_source, callee, entry| {
        let method = QualifiedMethod {
            receiver: Ty::Builtin(target),
            member: member.clone(),
            interface: NominalTy {
                declaration: owner.clone(),
                arguments: vec![Ty::Builtin(source)],
                associated_types: Default::default(),
            },
        };
        method.check_target(
            &catalog,
            vec![],
            &AppliedCall {
                callee,
                entry,
                arguments: vec![Value::Parameter(0)],
                types: vec![],
                result: Value::Result(0),
                signature: Signature {
                    params: vec![Ty::Builtin(actual_source)],
                    result: Ty::Builtin(target),
                },
            },
        )
    };

    check(U8, I64, U8, Value::Convert, None).unwrap();
    for error in [
        check(U8, I64, I8, Value::Convert, None), // different extension
        check(I32, I8, I32, Value::Convert, None), // legal cast, not a From
        check(
            U8,
            I64,
            U8,
            Value::Definition(member.clone()),
            Some(CallableImplementation::Script),
        ), // no selected Script impl
    ] {
        assert_eq!(error.unwrap_err().reason(), invalid().reason());
    }
}

#[test]
fn checked_generic_slot_still_has_to_use_the_installed_receiver_and_method_arguments() {
    let identity = ModuleIdentity::single_file("forward.kgr");
    let root = DefinitionId::root(identity.clone()).unwrap();
    let owner = root.child(DefinitionKind::Trait, "Read", 0).unwrap();
    let member = owner.child(DefinitionKind::Method, "read", 0).unwrap();
    let caller = root.child(DefinitionKind::Function, "forward", 0).unwrap();
    let parameters = |owner: DefinitionId| {
        [0, 1].map(|position| GenericParam {
            owner: (&owner).into(),
            position,
        })
    };
    let interface = NominalTy {
        declaration: owner.clone(),
        arguments: vec![],
        associated_types: Default::default(),
    };
    let contract = TraitDef {
        name: "Read".into(),
        generic_params: vec![],
        methods: vec![FnDecl {
            implementation: CallableImplementation::Required,
            host_policy: None,
            method_policy: Default::default(),
            signature: FnSignatureCore {
                name: "read".into(),
                generic_params: parameters(member.clone()).into(),
                bounds: vec![],
                params: vec![],
                return_type: Ty::Builtin(BuiltinType::I32),
            },
        }],
        bounds: vec![],
        supertraits: vec![],
        associated_consts: vec![],
        associated_types: vec![],
        conversion_adapter: None,
    };
    let module = BytecodeModule {
        identity,
        public_items: vec![PublicItem::Trait(contract.clone())],
        ..Default::default()
    };
    let cancel = CancellationToken::default();
    let catalog = ProofCatalog::new(vec![], [], [(owner, &contract)], [], &cancel).unwrap();
    let scope = parameters(caller);
    let assumptions = scope.each_ref().map(|p| GenericBound {
        ty: p.as_type(),
        constraints: vec![interface.clone()],
    });
    let expected = QualifiedMethod {
        receiver: scope[0].as_type(),
        interface: interface.clone(),
        member,
    };
    let arguments = scope.each_ref().map(GenericParam::as_type);
    let check = |receiver: Ty, types: Vec<Ty>| {
        let slot = InterfaceCallContract {
            receiver: Some(receiver),
            interface: interface.clone(),
            method_slot: 0,
            arguments: types.clone(),
            constructions: vec![],
            operations: vec![],
            normalizations: vec![],
        };
        // All three operations are admitted under the same bounds and have the same
        // signature. Only the installed expression distinguishes them.
        assert!(
            slot.check(&contract, &catalog, &scope, &assumptions, &cancel)
                .unwrap()
        );
        let (selected, signature) = QualifiedMethod::checked_slot(&slot, &module).unwrap();
        assert_eq!(
            signature,
            Signature {
                params: vec![],
                result: Ty::Builtin(BuiltinType::I32)
            }
        );
        expected.check_target(
            &catalog,
            arguments.to_vec(),
            &AppliedCall {
                callee: Value::TraitMethod(Box::new(selected)),
                entry: None,
                types,
                arguments: vec![],
                result: Value::Result(0),
                signature,
            },
        )
    };
    check(scope[0].as_type(), arguments.to_vec()).unwrap();
    assert_eq!(
        check(scope[1].as_type(), arguments.to_vec())
            .unwrap_err()
            .reason(),
        invalid().reason()
    );
    assert_eq!(
        check(
            scope[0].as_type(),
            arguments.iter().rev().cloned().collect()
        )
        .unwrap_err()
        .reason(),
        invalid().reason()
    );
}
