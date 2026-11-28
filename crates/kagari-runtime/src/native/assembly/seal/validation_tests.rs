//! Both publication paths reject the same malformed semantic records, before bindings.
use super::seal;
use crate::{
    error::{RuntimeError, reason::ErrorReason},
    native::{assembly::draft::DraftState, catalog::DeclarationCatalog, module::NativeModule},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity, map::DefinitionContext, metadata::DefinitionMetadata,
        table::DefinitionId,
    },
};
use kagari_types::{
    declaration::{
        TypeDef, TypeDefKind, VariantDef, VariantShape,
        module::{ImplDecl, ModuleDecl},
        names::{ExportName, NameNamespace},
        native::NativeTypeConstructor,
    },
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty},
};
use std::collections::BTreeMap;

fn fixture() -> (DefinitionContext, DraftState, DefinitionId) {
    let context = DefinitionContext::new().unwrap();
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
    let definitions = draft.declaration.collect_definitions(&context).unwrap();
    let id = draft
        .declaration
        .definition(DefinitionKind::Enum, "Choice", &definitions)
        .unwrap();
    (context, draft, id)
}

fn assert_rejected(context: &DefinitionContext, draft: DraftState, message: &str) {
    assert_rejected_with_providers(context, draft, &[], message);
}

fn assert_rejected_with_providers(
    context: &DefinitionContext,
    draft: DraftState,
    modules: &[ModuleDecl],
    message: &str,
) {
    let (native, catalog, sealed) = rejection_errors(context, draft, modules);
    for error in [Some(native), catalog, Some(sealed)].into_iter().flatten() {
        assert!(error.to_string().contains(message), "{error}");
    }
}

fn rejection_errors(
    context: &DefinitionContext,
    draft: DraftState,
    modules: &[ModuleDecl],
) -> (RuntimeError, Option<RuntimeError>, RuntimeError) {
    let providers = DeclarationCatalog::declared(modules, context).unwrap();
    let native = NativeModule::checked(
        draft.declaration.clone(),
        vec![],
        BTreeMap::new(),
        vec![],
        Default::default(),
        &providers,
    )
    .expect_err("native preparation must reject the semantic record");

    let metadata = DefinitionMetadata::checked(
        context.snapshot(),
        draft.declaration.clone(),
        &CancellationToken::default(),
    );
    let catalog = metadata.ok().map(|metadata| {
        let mut inputs = modules
            .iter()
            .map(|module| {
                DefinitionMetadata::checked(
                    context.snapshot(),
                    module.clone(),
                    &CancellationToken::default(),
                )
                .unwrap()
            })
            .collect::<Vec<_>>();
        inputs.push(metadata);
        DeclarationCatalog::from_declarations(&inputs)
            .expect_err("declaration catalog must reject the semantic record")
    });
    let sealed = seal(context, &providers, &mut [draft])
        .expect_err("declaration sealing must reject the semantic record");
    (native, catalog, sealed)
}

#[test]
fn constructor_tag_cannot_install_a_foreign_string_owner() {
    let (context, mut draft, _) = fixture();
    draft.declaration.types.push(TypeDef {
        name: "String".into(),
        kind: TypeDefKind::Native(NativeTypeConstructor::String),
        generic_params: vec![],
        bounds: vec![],
        fields: vec![],
        variants: vec![],
    });
    draft.declaration.collect_definitions(&context).unwrap();
    assert_rejected(&context, draft, "invalid native constructor declaration");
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
        let (context, mut draft, _) = fixture();
        let variant = &mut draft.declaration.types[0].variants[0];
        variant.payload.push(Ty::Builtin(BuiltinType::I32));
        variant.shape = VariantShape::Named(vec![label.into()]);
        if matches!(label, "host" | "_x2") {
            let providers = DeclarationCatalog::declared(&[], &context).unwrap();
            seal(&context, &providers, &mut [draft]).unwrap();
        } else {
            let (native, catalog, sealed) = rejection_errors(&context, draft, &[]);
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
    let (context, mut draft, _) = fixture();
    draft.declaration.types[0].variants[0]
        .payload
        .push(Ty::Builtin(BuiltinType::I32));
    draft
        .declaration
        .validate(&|_| None, &context.snapshot())
        .unwrap();
    draft.declaration.types[0].variants[0].reports_failure = true;
    assert_rejected(&context, draft, "invalid or unsupported native declaration");
}

#[test]
fn export_paths_must_resolve_to_real_declarations_and_variants() {
    for variant in [false, true] {
        let (context, provider, choice) = fixture();
        let mut draft = DraftState::new(ModuleIdentity::single_file("export-consumer"));
        let target = if variant {
            context
                .intern_child(choice, DefinitionKind::Variant, "Absent", 0)
                .unwrap()
        } else {
            let root = context.intern_root(&provider.declaration.identity).unwrap();
            context
                .intern_child(root, DefinitionKind::Enum, "Absent", 0)
                .unwrap()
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
            &context,
            draft,
            &[provider.declaration],
            "re-export target is not declared by an available provider",
        );
    }
}

#[test]
fn exports_preserve_namespace_and_scope_checks() {
    let (context, provider, choice) = fixture();
    let mut draft = DraftState::new(ModuleIdentity::single_file("export-consumer"));
    let variant = context
        .intern_child(choice, DefinitionKind::Variant, "Item", 0)
        .unwrap();
    draft.declaration.exports.insert(
        ExportName::new(NameNamespace::Type, "WrongNamespace"),
        variant,
    );
    assert_rejected_with_providers(&context, draft, &[provider.declaration], "native API:");

    let (context, mut draft, _) = fixture();
    let foreign = DefinitionContext::new().unwrap();
    let root = foreign.intern_root(&draft.declaration.identity).unwrap();
    let target = foreign
        .intern_child(root, DefinitionKind::Enum, "Choice", 0)
        .unwrap();
    draft
        .declaration
        .exports
        .insert(ExportName::new(NameNamespace::Type, "Foreign"), target);
    assert_rejected(&context, draft, "invalid native identities");
}

#[test]
fn real_type_and_variant_exports_survive_both_projections() {
    let (context, provider, choice) = fixture();
    let mut draft = DraftState::new(ModuleIdentity::single_file("export-consumer"));
    let variant = context
        .intern_child(choice, DefinitionKind::Variant, "Item", 0)
        .unwrap();
    draft
        .declaration
        .exports
        .insert(ExportName::new(NameNamespace::Type, "Alias"), choice);
    draft
        .declaration
        .exports
        .insert(ExportName::new(NameNamespace::Value, "Alias"), variant);
    let providers = DeclarationCatalog::declared([&provider.declaration], &context).unwrap();
    let native = NativeModule::checked(
        draft.declaration.clone(),
        vec![],
        BTreeMap::new(),
        vec![],
        Default::default(),
        &providers,
    )
    .unwrap();
    let sealed = seal(&context, &providers, &mut [draft]).unwrap();
    let declaration = &sealed.modules()[0];
    assert_eq!(declaration.records().exports, native.declaration().exports);
    assert_eq!(
        declaration
            .records()
            .compiler_input_bytes(declaration.definitions(), &CancellationToken::default())
            .unwrap(),
        native
            .declaration()
            .compiler_input_bytes(native.definitions(), &CancellationToken::default())
            .unwrap()
    );
}

#[test]
fn complete_catalog_checks_nominal_arity_before_binding_preparation() {
    let (context, mut draft, choice) = fixture();
    draft.declaration.types[0]
        .generic_params
        .push(GenericParam {
            owner: choice,
            position: 0,
        });
    let mut container = draft.declaration.types[0].clone();
    container.name = "Container".into();
    container.generic_params.clear();
    container.variants[0].payload.push(Ty::Enum(NominalTy {
        declaration: choice,
        arguments: vec![],
        associated_types: BTreeMap::new(),
    }));
    draft.declaration.types.push(container);
    draft.declaration.collect_definitions(&context).unwrap();
    assert_rejected(&context, draft, "type applications:");
}

#[test]
fn local_shape_and_foreign_inherent_ownership_are_not_weakened() {
    let (context, mut draft, _) = fixture();
    draft
        .declaration
        .types
        .push(draft.declaration.types[0].clone());
    assert_rejected(&context, draft, "invalid or unsupported native declaration");

    let (context, mut draft, _) = fixture();
    let root = context
        .intern_root(&ModuleIdentity::single_file("foreign-owner"))
        .unwrap();
    let foreign = context
        .intern_child(root, DefinitionKind::Enum, "Choice", 0)
        .unwrap();
    draft.declaration.implementations.push(ImplDecl {
        generic_params: vec![],
        bounds: vec![],
        trait_type: None,
        for_type: Ty::Enum(NominalTy {
            declaration: foreign,
            arguments: vec![],
            associated_types: BTreeMap::new(),
        }),
        methods: vec![],
    });
    draft.declaration.collect_definitions(&context).unwrap();
    assert_rejected(&context, draft, "native API:");
}
