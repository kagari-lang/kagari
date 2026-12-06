//! Both publication paths reject the same malformed semantic records, before bindings.
use super::seal;
use crate::{
    error::{RuntimeError, reason::ErrorReason},
    native::{assembly::draft::DraftState, catalog::DeclarationCatalog, module::NativeModule},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::declarations::{
    TypeDef, TypeDefKind,
    module::{ImplDecl, ModuleDecl},
    names::ExportName,
};
use kagari_types::{
    declaration::VariantDef,
    language::constructors::NativeTypeConstructor,
    names::NameNamespace,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty},
    variant::VariantShape,
};
use std::collections::BTreeMap;

fn fixture() -> (DraftState, DefinitionId) {
    let mut draft = DraftState::new(ModuleIdentity::single_file("semantic-validation"));
    draft.declaration.types.push(TypeDef {
        name: "Choice".into(),
        kind: TypeDefKind::Enum,
        generic_params: vec![],
        bounds: vec![],
        fields: vec![],
        variants: vec![VariantDef {
            name: "Item".into(),
            payload: vec![],
            reports_failure: false,
            shape: Default::default(),
        }],
    });

    let id = draft
        .declaration
        .definition(DefinitionKind::Enum, "Choice")
        .unwrap();
    (draft, id)
}

fn assert_rejected(draft: DraftState, message: &str) {
    assert_rejected_with_providers(draft, &[], message);
}

fn assert_rejected_with_providers(draft: DraftState, modules: &[ModuleDecl], message: &str) {
    let (native, catalog, sealed) = rejection_errors(draft, modules);
    for error in [Some(native), catalog, Some(sealed)].into_iter().flatten() {
        assert!(error.to_string().contains(message), "{error}");
    }
}

fn rejection_errors(
    draft: DraftState,
    modules: &[ModuleDecl],
) -> (RuntimeError, Option<RuntimeError>, RuntimeError) {
    let providers = DeclarationCatalog::declared(modules).unwrap();
    let native = NativeModule::checked(
        draft.declaration.clone(),
        vec![],
        BTreeMap::new(),
        vec![],
        Default::default(),
        &providers,
    )
    .expect_err("native preparation must reject the semantic record");

    let mut inputs = modules.iter().collect::<Vec<_>>();
    inputs.push(&draft.declaration);
    let catalog = Some(
        DeclarationCatalog::from_declarations(inputs)
            .expect_err("declaration catalog must reject the semantic record"),
    );
    let sealed = seal(&providers, &mut [draft])
        .expect_err("declaration sealing must reject the semantic record");
    (native, catalog, sealed)
}

#[test]
fn constructor_tag_cannot_install_a_foreign_string_owner() {
    let (mut draft, _) = fixture();
    draft.declaration.types.push(TypeDef {
        name: "String".into(),
        kind: TypeDefKind::Native(NativeTypeConstructor::String),
        generic_params: vec![],
        bounds: vec![],
        fields: vec![],
        variants: vec![],
    });

    assert_rejected(draft, "invalid native constructor declaration");
}

#[test]
fn registered_payload_labels_must_be_source_identifiers() {
    for label in [
        "bad-label",
        "where",
        "false",
        "Self",
        "2nd",
        "café",
        "host",
        "_x2",
    ] {
        let (mut draft, _) = fixture();
        let variant = &mut draft.declaration.types[0].variants[0];
        variant.payload.push(Ty::builtin(BuiltinType::I32));
        variant.shape = VariantShape::Named(vec![label.into()]);
        if matches!(label, "host" | "_x2") {
            let providers = DeclarationCatalog::declared(&[]).unwrap();
            seal(&providers, &mut [draft]).unwrap();
        } else {
            let (native, catalog, sealed) = rejection_errors(draft, &[]);
            let catalog = catalog.expect("payload spelling does not invalidate identity metadata");
            let expected = ErrorReason::MetadataConflict(format!(
                "native API: invalid declaration identifier {label:?}"
            ));
            for error in [native, catalog, sealed] {
                assert_eq!(error.reason(), &expected);
            }
        }
    }
}

#[test]
fn registration_cannot_mark_an_unrelated_payload_as_a_failure() {
    let (mut draft, _) = fixture();
    draft.declaration.types[0].variants[0]
        .payload
        .push(Ty::builtin(BuiltinType::I32));
    draft.declaration.validate(&|_| None).unwrap();
    draft.declaration.types[0].variants[0].reports_failure = true;
    assert_rejected(draft, "invalid or unsupported native declaration");
}

#[test]
fn export_paths_must_resolve_to_real_declarations_and_variants() {
    for variant in [false, true] {
        let (provider, choice) = fixture();
        let mut draft = DraftState::new(ModuleIdentity::single_file("export-consumer"));
        let target = if variant {
            choice.child(DefinitionKind::Variant, "Absent", 0).unwrap()
        } else {
            let root = DefinitionId::root(provider.declaration.identity.clone()).unwrap();
            root.child(DefinitionKind::Enum, "Absent", 0).unwrap()
        };
        let namespace = if variant {
            NameNamespace::Value
        } else {
            NameNamespace::Type
        };
        draft
            .declaration
            .exports
            .insert(ExportName::new(namespace, "Alias"), target);
        assert_rejected_with_providers(
            draft,
            &[provider.declaration],
            "re-export target is not declared by an available provider",
        );
    }
}

#[test]
fn exports_preserve_namespace_and_declared_membership() {
    let (provider, choice) = fixture();
    let mut draft = DraftState::new(ModuleIdentity::single_file("export-consumer"));
    let variant = choice.child(DefinitionKind::Variant, "Item", 0).unwrap();
    draft.declaration.exports.insert(
        ExportName::new(NameNamespace::Type, "WrongNamespace"),
        variant,
    );
    assert_rejected_with_providers(draft, &[provider.declaration], "native API:");

    let (mut draft, _) = fixture();

    let root = DefinitionId::root(draft.declaration.identity.clone()).unwrap();
    let target = root.child(DefinitionKind::Enum, "Undeclared", 0).unwrap();
    draft
        .declaration
        .exports
        .insert(ExportName::new(NameNamespace::Type, "Foreign"), target);
    assert_rejected(draft, "invalid native identities");
}

#[test]
fn real_type_and_variant_exports_survive_both_projections() {
    let (provider, choice) = fixture();
    let mut draft = DraftState::new(ModuleIdentity::single_file("export-consumer"));
    let variant = choice.child(DefinitionKind::Variant, "Item", 0).unwrap();
    draft
        .declaration
        .exports
        .insert(ExportName::new(NameNamespace::Type, "Alias"), choice);
    draft
        .declaration
        .exports
        .insert(ExportName::new(NameNamespace::Value, "Alias"), variant);
    let providers = DeclarationCatalog::declared([&provider.declaration]).unwrap();
    let native = NativeModule::checked(
        draft.declaration.clone(),
        vec![],
        BTreeMap::new(),
        vec![],
        Default::default(),
        &providers,
    )
    .unwrap();
    let sealed = seal(&providers, &mut [draft]).unwrap();
    let declaration = &sealed.modules()[0];
    assert_eq!(declaration.exports, native.declaration().exports);
    assert_eq!(
        declaration
            .compiler_input_bytes(&CancellationToken::default())
            .unwrap(),
        native
            .declaration()
            .compiler_input_bytes(&CancellationToken::default())
            .unwrap()
    );
}

#[test]
fn complete_catalog_checks_nominal_arity_before_binding_preparation() {
    let (mut draft, choice) = fixture();
    draft.declaration.types[0]
        .generic_params
        .push(GenericParam {
            owner: (&choice).into(),
            position: 0,
        });
    let mut container = draft.declaration.types[0].clone();
    container.name = "Container".into();
    container.generic_params.clear();
    container.variants[0]
        .payload
        .push(Ty::enumeration(NominalTy {
            declaration: choice,
            arguments: vec![],
            associated_types: BTreeMap::new(),
        }));
    draft.declaration.types.push(container);

    assert_rejected(draft, "type applications:");
}

#[test]
fn local_shape_and_foreign_inherent_ownership_are_not_weakened() {
    let (mut draft, _) = fixture();
    draft
        .declaration
        .types
        .push(draft.declaration.types[0].clone());
    assert_rejected(draft, "invalid or unsupported native declaration");

    let (mut draft, _) = fixture();
    let root = DefinitionId::root(ModuleIdentity::single_file("foreign-owner").clone()).unwrap();
    let foreign = root.child(DefinitionKind::Enum, "Undeclared", 0).unwrap();
    draft.declaration.implementations.push(ImplDecl {
        generic_params: vec![],
        bounds: vec![],
        trait_type: None,
        for_type: Ty::enumeration(NominalTy {
            declaration: foreign,
            arguments: vec![],
            associated_types: BTreeMap::new(),
        }),
        methods: vec![],
    });

    assert_rejected(draft, "native API:");
}
