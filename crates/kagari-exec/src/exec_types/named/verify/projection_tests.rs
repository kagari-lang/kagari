use crate::declarations::{FnDecl, callable::CallableImplementation};
use crate::{
    exec_types::{
        ConcreteFunctionIdentity, InterfaceTable,
        named::{
            NamedContract, NamedDeclaration,
            verify::{SignatureScope, signature_matches},
        },
        proofs::ProofCatalog,
    },
    slots::SemanticSlots,
};
use kagari_base::identity::definition::DefinitionId;
use kagari_base::identity::{DefinitionKind, ModuleIdentity};
use kagari_types::{
    declaration::FnSignatureCore,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, TyKind},
    visibility::Visibility,
};
use std::slice;

#[test]
fn applied_named_projection_requires_the_callers_linked_proof() {
    let root = DefinitionId::root(ModuleIdentity::single_file("projection-signature")).unwrap();
    let function = root.child(DefinitionKind::Function, "read", 0).unwrap();
    let interface = root.child(DefinitionKind::Trait, "Read", 0).unwrap();
    let output = interface
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let selected = root.child(DefinitionKind::Impl, "", 0).unwrap();
    let nominal = NominalTy {
        declaration: interface,
        arguments: vec![],
        associated_types: Default::default(),
    };
    let parameter = GenericParam {
        owner: (&function).into(),
        position: 0,
    };
    let record = NamedDeclaration {
        declaration: function.clone(),
        visibility: Visibility::Private,
        ambiguous_local_body: None,
        contract: NamedContract::Function(FnDecl {
            implementation: CallableImplementation::Script,
            host_policy: None,
            method_policy: Default::default(),
            signature: FnSignatureCore {
                name: "read".into(),
                generic_params: vec![parameter.clone()],
                bounds: vec![],
                params: vec![],
                return_type: Ty::new(TyKind::Projection {
                    receiver: Box::new(parameter.as_type()),
                    interface: Box::new(nominal.clone()),
                    member: output.clone(),
                    arguments: vec![],
                }),
            },
        }),
    };
    let mut applied = nominal;
    applied
        .associated_types
        .insert(output, Ty::builtin(BuiltinType::I32));
    let implementation = InterfaceTable {
        method_origins: Vec::new(),
        key: selected.into(),
        name: "Read for i32".into(),
        generic_params: vec![],
        bounds: vec![],
        trait_type: Ty::interface(applied),
        for_type: Ty::builtin(BuiltinType::I32),
        methods: vec![],
        associated_consts: vec![],
        associated_type_families: vec![],
    };
    let identity = ConcreteFunctionIdentity {
        generated: None,
        declaration: function,
        arguments: vec![Ty::builtin(BuiltinType::I32)],
    };
    let cancel = Default::default();
    let catalog = ProofCatalog::new(vec![(&implementation).into()], [], [], [], &cancel).unwrap();
    let unavailable = ProofCatalog::new(vec![], [], [], [], &cancel).unwrap();
    let mut semantic = SemanticSlots {
        result: Some(Ty::builtin(BuiltinType::I32)),
        ..Default::default()
    };
    let matches = |scope, semantic: &SemanticSlots| {
        signature_matches(
            scope,
            slice::from_ref(&record),
            &identity,
            semantic,
            &cancel,
        )
    };
    assert!(matches(SignatureScope::Local, &semantic));
    assert!(matches(SignatureScope::Linked(&catalog), &semantic));
    assert!(!matches(SignatureScope::Linked(&unavailable), &semantic));
    semantic.result = Some(Ty::builtin(BuiltinType::Bool));
    assert!(matches(SignatureScope::Local, &semantic));
    assert!(!matches(SignatureScope::Linked(&catalog), &semantic));
}
