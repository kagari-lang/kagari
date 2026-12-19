use crate::declarations::{FnDecl, callable::CallableImplementation};
use crate::{
    exec_types::{
        ConcreteFunctionIdentity,
        named::{NamedContract, NamedDeclaration, verify::signature_matches},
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
fn applied_projection_preserves_the_other_tuple_fields() {
    let root = DefinitionId::root(ModuleIdentity::single_file("projection-signature")).unwrap();
    let function = root.child(DefinitionKind::Function, "read", 0).unwrap();
    let interface = root.child(DefinitionKind::Trait, "Read", 0).unwrap();
    let output = interface
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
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
        contract: NamedContract::Function(FnDecl {
            implementation: CallableImplementation::Script,
            host_policy: None,
            method_policy: Default::default(),
            signature: FnSignatureCore {
                name: "read".into(),
                generic_params: vec![parameter.clone()],
                bounds: vec![],
                params: vec![],
                return_type: Ty::tuple(vec![
                    Ty::new(TyKind::Projection {
                        receiver: Box::new(parameter.as_type()),
                        interface: Box::new(nominal),
                        member: output,
                        arguments: vec![],
                    }),
                    Ty::builtin(BuiltinType::Bool),
                ]),
            },
        }),
    };
    let identity = ConcreteFunctionIdentity {
        generated: None,
        declaration: function,
        arguments: vec![Ty::builtin(BuiltinType::I32)],
    };
    let cancel = Default::default();
    let matches = |second| {
        let semantic = SemanticSlots {
            result: Some(Ty::tuple(vec![
                Ty::builtin(BuiltinType::I32),
                Ty::builtin(second),
            ])),
            ..Default::default()
        };
        signature_matches(slice::from_ref(&record), &identity, &semantic, &cancel)
    };
    assert!(matches(BuiltinType::Bool));
    assert!(!matches(BuiltinType::I32));
}
