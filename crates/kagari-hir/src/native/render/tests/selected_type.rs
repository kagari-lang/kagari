use super::package;
use crate::{
    analysis::{
        AnalysisDatabase, AnalysisSnapshot, declarations::DeclarationSnapshot, error::AnalysisError,
    },
    declarations::DeclarationId,
    native::render::{DeclarationExport, declaration_source_with_core},
    program::ProgramCheckError,
    types::TypeId,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity, PackageDependency, PackageId, map::DefinitionContext,
        metadata::DefinitionMetadata,
    },
};
use kagari_runtime::native::types::TypeRef;
use kagari_source::{
    diagnostic::{DiagnosticKind, TypePosition},
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    callable::CallableImplementation,
    declaration::{FnDecl, TypeDef, TypeDefKind, module::ModuleDecl},
};
use std::sync::Arc;

#[test]
fn independent_signature_binds_the_importers_name_and_rejects_a_reselected_kind() {
    let cancel = CancellationToken::default();
    let owner = ModuleIdentity {
        package: PackageId("inventory".into()),
        path: vec!["api".into()],
    };
    let shop = ModuleIdentity {
        package: PackageId("shop".into()),
        path: vec![],
    };
    let inventory = |kind| {
        let context = DefinitionContext::new().unwrap();
        let mut module = ModuleDecl::new(owner.clone());
        module.package_alias = Some("producer".into());
        module.types.push(TypeDef {
            name: "Token".into(),
            kind,
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        });
        DefinitionMetadata::checked(
            module.collect_definitions(&context).unwrap(),
            module,
            &cancel,
        )
        .unwrap()
    };
    let original = inventory(TypeDefKind::Struct);
    let context = DefinitionContext::new().unwrap();
    let token = TypeRef::from_module(&original, "Token")
        .unwrap()
        .apply([])
        .unwrap();
    let root = context.intern_root(&shop).unwrap();
    let id = context
        .intern_child(root, DefinitionKind::Function, "get", 0)
        .unwrap();
    let mut module = ModuleDecl::new(shop.clone());
    module.functions.push(FnDecl {
        name: "get".into(),
        implementation: CallableImplementation::Native(id),
        generic_params: vec![],
        bounds: vec![],
        method_policy: Default::default(),
        host_policy: None,
        params: vec![],
        return_type: token.in_context(&context).unwrap().into_records(),
    });
    let shop_record = Arc::new(
        DefinitionMetadata::checked(
            module.collect_definitions(&context).unwrap(),
            module,
            &cancel,
        )
        .unwrap(),
    );
    let batch = |selected: &DefinitionMetadata<ModuleDecl>, dependencies| {
        DeclarationExport::assemble(
            &[
                package(&owner.package, vec![selected], vec![]),
                package(&shop.package, vec![&shop_record], dependencies),
            ],
            &cancel,
        )
    };
    let names = || {
        vec![PackageDependency {
            name: "items".into(),
            target: owner.package.clone(),
        }]
    };
    let view = batch(&original, names())
        .unwrap()
        .render(&shop, &cancel)
        .unwrap();
    assert!(
        view.text.contains("use items::api as __kagari_export_0;"),
        "{}",
        view.text
    );
    assert!(view.text.contains("-> __kagari_export_0::Token"));
    assert!(
        batch(&original, vec![])
            .unwrap()
            .render(&shop, &cancel)
            .unwrap_err()
            .0
            .contains("no dependency name")
    );
    let replacement = inventory(TypeDefKind::Enum);
    assert!(
        batch(&replacement, names())
            .err()
            .unwrap()
            .0
            .contains("signature does not match")
    );

    let mut db = AnalysisDatabase::default();
    db.set_native_modules(vec![shop_record.clone()]);
    let path = "inventory.kgr";
    let original_source = "pub struct Token {}";
    let mut sources = SourceDatabase::default();
    sources.bind_module(path, owner).unwrap();
    let provider = sources
        .set(path, original_source.into(), SourceLayer::Base)
        .unwrap();
    let initial = sources.snapshot();
    let revision = initial.file(provider).unwrap().revision();
    let accepted = db.snapshot(initial, &cancel).unwrap();
    let registered = accepted
        .declaration_snapshot()
        .files()
        .find(|f| f.source().module_identity() == &shop)
        .unwrap()
        .source()
        .id();
    let token_id = |snapshot: &DeclarationSnapshot| {
        let token = snapshot
            .file(provider)
            .unwrap()
            .declarations()
            .iter()
            .find(|item| item.name == "Token")
            .unwrap();
        let DeclarationId::Definition(id) = &token.id else {
            panic!("expected a nominal declaration");
        };
        let definitions = snapshot
            .file(provider)
            .unwrap()
            .declarations()
            .definitions();
        (*id, definitions.resolve(*id).unwrap().last().unwrap().kind)
    };
    let (token, kind) = token_id(accepted.declaration_snapshot());
    assert_eq!(kind, DefinitionKind::Struct);
    let assert_accepted = |snapshot: &AnalysisSnapshot| {
        let file = snapshot.signature_snapshot().file(registered).unwrap();
        assert!(file.diagnostics().is_empty(), "{:?}", file.diagnostics());
        let [get] = file.signatures().facts().functions() else {
            panic!("expected the registered get signature");
        };
        assert_eq!(get.name, "get");
        assert!(matches!(&get.return_type, TypeId::Struct(ty)
            if ty.declaration == token && ty.arguments.is_empty()));
        let declarations = snapshot.declaration_snapshot();
        assert_eq!(
            declarations.source(provider).unwrap().text(),
            original_source
        );
        let document = declarations
            .render_native_document(&shop_record, &cancel)
            .unwrap();
        assert!(
            document
                .text
                .contains("pub native fn get() -> inventory::api::Token;"),
            "{}",
            document.text
        );
        snapshot.check_program(registered, &cancel).unwrap();
    };
    assert_accepted(&accepted);

    let expected = DiagnosticKind::UnknownType {
        type_name: "inventory::api::Token".into(),
        function_name: "get".into(),
        position: TypePosition::Return,
    };
    for (text, kind) in [
        ("pub native host type Token;", DefinitionKind::HostType),
        ("pub native type Token;", DefinitionKind::NativeType),
        ("pub struct Token<T> {}", DefinitionKind::Struct),
    ] {
        sources
            .set(path, text.into(), SourceLayer::Overlay)
            .unwrap();
        let inputs = sources.snapshot();
        let rejected = db.snapshot(inputs.clone(), &cancel).unwrap();
        let declarations = rejected.declaration_snapshot();
        // A same-name replacement has a new identity; an arity edit does not.
        let (selected, actual) = token_id(declarations);
        assert_eq!(actual, kind);
        assert_eq!(selected == token, kind == DefinitionKind::Struct);
        assert_ne!(declarations.source(provider).unwrap().revision(), revision);
        let signatures = rejected.signature_snapshot();
        let provider_diagnostics = signatures.file(provider).unwrap().diagnostics();
        assert!(
            provider_diagnostics.is_empty(),
            "{text}: {provider_diagnostics:?}"
        );
        let declared = declarations.file(registered).unwrap();
        assert!(
            declared.diagnostics().is_empty(),
            "{:?}",
            declared.diagnostics()
        );
        let file = signatures.file(registered).unwrap();
        let diagnostics = file.signatures().diagnostics();
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.kind == expected),
            "{text}: {diagnostics:?}"
        );
        let [get] = file.signatures().facts().functions() else {
            panic!("expected a recovered get signature");
        };
        assert_eq!(get.return_type, TypeId::Error);

        let publication = declarations.render_native_document(&shop_record, &cancel);
        let reason = if kind == DefinitionKind::Struct {
            "signature check failed"
        } else {
            "no accessible source spelling"
        };
        assert!(
            matches!(&publication, Err(AnalysisError::NativeApi(error)) if error.0.contains(reason)),
            "{text}: {publication:?}"
        );
        let Err(ProgramCheckError::Diagnostics(errors)) =
            rejected.check_program(registered, &cancel)
        else {
            panic!("{text}: expected checked-program rejection from signature diagnostics");
        };
        assert!(
            errors
                .iter()
                .any(|error| error.file == registered && error.diagnostic.kind == expected),
            "{text}: {errors:?}"
        );

        let docs = inputs.files().cloned().collect::<Vec<_>>();
        let error = declaration_source_with_core(&shop_record, &[], &docs).unwrap_err();
        assert!(error.0.contains("signature does not match"), "{error}");
    }

    sources.close_overlay(path).unwrap();
    let restored = db.snapshot(sources.snapshot(), &cancel).unwrap();
    assert_accepted(&restored);
    assert_accepted(&accepted);
    assert_eq!(
        accepted
            .declaration_snapshot()
            .source(provider)
            .unwrap()
            .revision(),
        revision
    );
}
