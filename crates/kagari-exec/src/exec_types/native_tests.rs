use crate::declarations::{TypeDef, native::NativeStorageLayout};
use crate::layout::{EnumLayout, EnumVariantLayout, local_enum_abi_matches, validate_enum_layouts};
use crate::{
    declarations::{FieldDef, TypeDefKind},
    exec_types::{PublicItem, verify},
};
use kagari_base::identity::definition::DefinitionId;
use kagari_base::identity::{DefinitionKind, ModuleIdentity};
use kagari_types::{
    declaration::VariantDef,
    language::{binding, constructors::NativeTypeConstructor},
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty},
    variant::VariantShape,
    visibility::Visibility,
};

#[test]
fn string_requires_its_exact_owner_and_native_shape() {
    let kind = NativeTypeConstructor::String;
    let declaration = kind.declaration();
    assert_eq!(declaration.depth(), 1);
    assert_eq!(declaration.kind(), Some(DefinitionKind::NativeType));
    let ty = TypeDef {
        name: "String".into(),
        kind: TypeDefKind::Native(kind),
        generic_params: vec![],
        bounds: vec![],
        fields: vec![],
        variants: vec![],
    };
    let valid = |ty: TypeDef| {
        verify::validate(
            &[PublicItem::Type(ty)],
            declaration.module(),
            &Default::default(),
        )
        .is_ok()
    };
    assert!(valid(ty.clone()));
    let other = ModuleIdentity::single_file("other.kgr");
    assert!(
        verify::validate(&[PublicItem::Type(ty.clone())], &other, &Default::default()).is_err(),
        "correct shape, foreign owner"
    );
    let mut ordinary = ty.clone();
    ordinary.kind = TypeDefKind::NativeStorage(NativeStorageLayout::Opaque);
    assert!(
        !valid(ordinary),
        "canonical definition cannot claim opaque storage"
    );
    let mut wrong = ty.clone();
    wrong.fields.push(FieldDef {
        host_policy: None,
        visibility: Visibility::Public,
        name: "injected".into(),
        ty: Ty::builtin(BuiltinType::I32),
        mutable: false,
    });
    assert!(!valid(wrong), "fields cannot replace native storage");
    let mut wrong = ty.clone();
    wrong.variants.push(VariantDef {
        shape: Default::default(),
        name: "extra".into(),
        payload: vec![],
    });
    assert!(!valid(wrong), "unexpected variant");
    let mut wrong = ty;
    wrong.generic_params.push(GenericParam {
        owner: (&declaration).into(),
        position: 0,
    });
    assert!(!valid(wrong), "unexpected generic argument");
}

#[test]
fn result_layouts_validate_ordered_positional_payloads() {
    let name = binding::result_declaration();
    let module = name.module().clone();
    let owner = name.clone();
    let parameters = [0, 1].map(|position| GenericParam {
        owner: (&owner).into(),
        position,
    });
    let root = DefinitionId::root(module.clone()).unwrap();
    let payload = root
        .child(DefinitionKind::NativeType, "Payload", 0)
        .unwrap();
    let wrong_kind = root.child(DefinitionKind::HostType, "Payload", 0).unwrap();
    let native_payload = |declaration| {
        Ty::native_object(NominalTy {
            declaration,
            arguments: vec![],
            associated_types: Default::default(),
        })
    };
    let arguments = [native_payload(payload), Ty::builtin(BuiltinType::String)];
    let declaration = TypeDef {
        name: "Result".into(),
        kind: TypeDefKind::Enum,
        generic_params: parameters.to_vec(),
        bounds: vec![],
        fields: vec![],
        variants: ["Ok", "Err"]
            .into_iter()
            .enumerate()
            .map(|(slot, name)| VariantDef {
                shape: Default::default(),
                name: name.into(),
                payload: vec![parameters[slot].as_type()],
            })
            .collect(),
    };
    let layout = EnumLayout {
        declaration: owner.clone(),
        arguments: arguments.to_vec(),
        variants: ["Ok", "Err"]
            .into_iter()
            .enumerate()
            .map(|(slot, name)| EnumVariantLayout {
                shape: Default::default(),
                declaration: owner.child(DefinitionKind::Variant, name, 0).unwrap(),
                payload: vec![arguments[slot].clone()],
            })
            .collect(),
    };
    // Only the canonical Result requires positional payloads.
    let other = DefinitionId::root(ModuleIdentity::single_file("lookalike"))
        .unwrap()
        .child(DefinitionKind::Enum, "Result", 0)
        .unwrap();
    let mut lookalike = layout.clone();
    lookalike.declaration = other.clone();
    for (variant, name) in lookalike.variants.iter_mut().zip(["Ok", "Err"]) {
        variant.declaration = other.child(DefinitionKind::Variant, name, 0).unwrap();
    }
    let items = vec![PublicItem::Type(declaration)];
    let cancel = Default::default();
    assert!(verify::validate(&items, &module, &cancel).is_ok());
    let matches = |layout: &EnumLayout| {
        local_enum_abi_matches(std::slice::from_ref(layout), &module, &items, &cancel).unwrap()
    };
    let valid = |layout: &EnumLayout| {
        validate_enum_layouts(std::slice::from_ref(layout), &Default::default(), &cancel).is_ok()
    };
    assert!(matches(&layout) && valid(&layout));
    let mut wrong = layout.clone();
    wrong.arguments[0] = native_payload(wrong_kind);
    wrong.variants[0].payload[0] = wrong.arguments[0].clone();
    assert!(
        matches(&wrong),
        "payload still agrees with the enum template"
    );
    assert!(
        !valid(&wrong),
        "NativeObject must not use a Host declaration"
    );
    assert!(valid(&lookalike));
    lookalike.variants[1].shape = VariantShape::Named(vec!["error".into()]);
    assert!(valid(&lookalike));
    for case in 0..5 {
        let mut wrong = layout.clone();
        match case {
            0 => wrong.arguments.clear(),
            1 => wrong.variants[1].payload.clear(),
            2 => wrong.variants[1].payload[0] = arguments[0].clone(),
            3 => wrong.variants[1].shape = lookalike.variants[1].shape.clone(),
            _ => wrong.variants.swap(0, 1),
        }
        assert!(!matches(&wrong), "ABI case {case}");
        assert!(!valid(&wrong), "standalone layout case {case}");
    }
}
