use super::{ProviderModule, project_provider_modules};
use crate::{
    compile_input::{native::checked_native_signature, program::SourceInputError},
    db::{ProjectView, SemanticDb},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_source::{
    diagnostic::DiagnosticKind,
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase, SourceLayer},
};
use kagari_types::{
    callable::CallableKind,
    declaration::TypeKind,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};

fn i32_ty() -> Ty {
    Ty::builtin(BuiltinType::I32)
}
const API: &str = include_str!("../../../tests/fixtures/analysis/external/equivalent_api.kgr");
const SUPPORT: &str =
    include_str!("../../../tests/fixtures/analysis/external/equivalent_support.kgr");

fn identity(package: &str) -> ModuleIdentity {
    ModuleIdentity::root(package)
}

fn local(module: &ProviderModule, kind: DefinitionKind, name: &str) -> DefinitionId {
    DefinitionId::root(module.identity.clone())
        .unwrap()
        .child(kind, name, 0)
        .unwrap()
}

fn single(text: &str) -> (ProjectView, FileId) {
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("provider.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let signatures = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    (signatures, id)
}

#[test]
fn native_eligibility_is_checked_before_provider_projection_or_specialization() {
    let cancel = CancellationToken::default();
    let text = include_str!("../../../tests/fixtures/native/open_providers.kgr");
    let (snapshot, file) = single(text);
    let diagnostics = snapshot
        .module(file)
        .unwrap()
        .signature_diagnostics(&cancel)
        .unwrap();
    let mut rejected = diagnostics
        .iter()
        .map(|error| {
            let DiagnosticKind::InvalidNativeSignature { function, .. } = &error.kind else {
                panic!("unexpected diagnostic: {error:?}");
            };
            let span = error.span.unwrap();
            (function.as_str(), &text[span.start..span.end])
        })
        .collect::<Vec<_>>();
    rejected.sort_unstable();
    assert_eq!(
        rejected,
        [
            ("defaulted", "defaulted"),
            ("implicit", "implicit"),
            ("inherited", "T"),
            ("specialized", "T"),
            ("unused", "T")
        ]
    );
    assert!(snapshot.check_program(file, &cancel).is_err());
    assert_eq!(
        project_provider_modules(&snapshot, [file], &cancel).unwrap_err(),
        SourceInputError::InvalidModule("provider source has signature diagnostics")
    );

    let (snapshot, file) = single(include_str!(
        "../../../tests/fixtures/native/closed_providers.kgr"
    ));
    snapshot.check_program(file, &cancel).unwrap();
    let modules = project_provider_modules(&snapshot, [file], &cancel).unwrap();
    assert_eq!(modules[0].native_signatures.len(), 2);
    for (_, function) in &modules[0].native_signatures {
        assert!(function.signature.generic_params.is_empty());
        assert!(
            function
                .signature
                .params
                .iter()
                .all(|param| param.ty.is_concrete())
        );
    }
}

#[test]
fn projects_dependency_types_and_explicit_methods_at_their_owners() {
    let api = identity("api");
    let support = identity("support");
    let packages = PackageEnvironment::new(
        [
            (
                api.package().clone(),
                PackageScope {
                    dependency_aliases: [("support".into(), support.package().clone())].into(),
                    ..Default::default()
                },
            ),
            (support.package().clone(), PackageScope::default()),
        ]
        .into(),
    )
    .unwrap();
    let mut sources = SourceDatabase::default();
    let cancel = CancellationToken::default();
    let input = sources
        .replace_captured(
            [
                (api.clone(), "api.kgr", API),
                (support.clone(), "support.kgr", SUPPORT),
            ]
            .into_iter()
            .map(|(module, name, text)| CapturedSource {
                key: name.into(),
                display_name: name.into(),
                module,
                text: text.into(),
            })
            .collect(),
            packages,
            &cancel,
        )
        .unwrap();
    let ids = [
        input.module(&api).unwrap().id(),
        input.module(&support).unwrap().id(),
    ];
    let snapshot = SemanticDb::default().snapshot(input, &cancel).unwrap();
    let [api, support]: [_; 2] = project_provider_modules(&snapshot, ids, &cancel)
        .unwrap()
        .try_into()
        .unwrap();

    let read = local(&support, DefinitionKind::Trait, "Read");
    let child = local(&support, DefinitionKind::Struct, "Child");
    let [counter] = api.types.as_slice() else {
        panic!("expected only the local Native type")
    };
    assert_eq!(counter.kind, TypeKind::NativeStorage);
    let [value, member, secret] = counter.fields.as_slice() else {
        panic!("expected checked fields")
    };
    assert!(value.mutable);
    assert_eq!(secret.visibility, Visibility::Private);
    assert!(matches!((member.ty).kind(), TyKind::Struct(ty) if ty.declaration == child));
    assert_eq!(support.types[0].fields[0].ty, i32_ty());

    let [(inherent_id, inherent), (override_id, implementation)] = api.implementations.as_slice()
    else {
        panic!("expected both authored impls")
    };
    assert_ne!(inherent_id, override_id);
    assert!(inherent.trait_type.is_none());
    assert_eq!(
        inherent
            .methods
            .iter()
            .map(|m| m.signature.name.as_str())
            .collect::<Vec<_>>(),
        ["new", "echo"]
    );
    assert_eq!(
        implementation.trait_type.as_ref().unwrap().declaration,
        read
    );
    let [method] = implementation.methods.as_slice() else {
        panic!("inherited Script default was projected as an override")
    };
    let native_id = override_id
        .child(DefinitionKind::Method, "read", 0)
        .unwrap();
    assert_eq!(method.kind, CallableKind::Native);
    let declarations = &api.native_signatures;
    assert_eq!(declarations.len(), 5);
    assert!(
        declarations
            .iter()
            .any(|(id, signature)| id == &native_id && signature == method)
    );
    let bounded_id = local(&api, DefinitionKind::Function, "bounded");
    let (_, bounded) = declarations
        .iter()
        .find(|(id, _)| id == &bounded_id)
        .unwrap();
    let bounded = &bounded.signature;
    assert!(bounded.generic_params.is_empty() && bounded.bounds.is_empty());
    assert!(matches!(bounded.params[0].ty.kind(), TyKind::Struct(ty) if ty.declaration == child));
    assert_eq!(bounded.params[0].ty, bounded.return_type);
    assert!(support.native_signatures.is_empty());

    let contract = support
        .traits
        .iter()
        .find(|item| item.name == "Operation")
        .unwrap();
    let operation = local(&support, DefinitionKind::Trait, "Operation");
    assert_eq!(
        contract.generic_params[0].owner.authored(),
        Some(&operation)
    );
    let output = operation
        .child(DefinitionKind::AssociatedType, "Output", 0)
        .unwrap();
    assert_eq!(contract.associated_types[0].declaration, output);
    let [apply, again] = contract.methods.as_slice() else {
        panic!("expected both required methods")
    };
    for (name, method) in [("apply", apply), ("again", again)] {
        let owner = operation.child(DefinitionKind::Method, name, 0).unwrap();
        let signature = &method.signature;
        assert_eq!(method.kind, CallableKind::Required);
        assert_eq!(signature.name, name);
        assert_eq!(signature.generic_params.len(), 1);
        assert_eq!(signature.generic_params[0].owner.authored(), Some(&owner));
        assert_eq!(signature.params[0].ty, Ty::self_type(operation.clone()));
        assert_eq!(signature.params[1].ty, contract.generic_params[0].as_type());
        assert_eq!(
            signature.params[2].ty,
            signature.generic_params[0].as_type()
        );
        assert_eq!(signature.return_type, signature.generic_params[0].as_type());
    }
    let [operation_impl] = support.implementations.as_slice() else {
        panic!("expected Script implementation")
    };
    let applied = operation_impl.1.trait_type.as_ref().unwrap();
    assert_eq!(applied.arguments, [i32_ty()]);
    assert_eq!(applied.associated_types[&output], i32_ty());
    assert_eq!(operation_impl.1.methods[0].kind, CallableKind::Script);
}

#[test]
fn script_binders_are_not_projected_as_native_templates() {
    let (snapshot, id) = single(include_str!(
        "../../../tests/fixtures/native/provider_scope.kgr"
    ));
    let cancel = CancellationToken::default();
    let modules = project_provider_modules(&snapshot, [id], &cancel).unwrap_or_else(|error| {
        panic!(
            "{error:?}: {:?}",
            snapshot
                .module(id)
                .unwrap()
                .signature_diagnostics(&Default::default())
                .unwrap()
        );
    });
    let module = &modules[0];
    let read = local(module, DefinitionKind::Trait, "Read");
    let contract = module
        .traits
        .iter()
        .find(|item| item.name == "Read")
        .unwrap();
    let mark = local(module, DefinitionKind::Trait, "Mark");
    let marker = module
        .traits
        .iter()
        .find(|item| item.name == "Mark")
        .unwrap();
    let [level] = marker.associated_consts.as_slice() else {
        panic!("expected the required associated constant")
    };
    assert_eq!(
        level.declaration,
        mark.child(DefinitionKind::Const, "LEVEL", 0).unwrap()
    );
    assert_eq!(level.ty, i32_ty());

    let default = read.child(DefinitionKind::Method, "read", 0).unwrap();
    let method = &contract.methods[0];
    assert_eq!(method.kind, CallableKind::Script);
    let method = &method.signature;
    assert_eq!(method.name, "read");
    assert_eq!(method.params[0].ty, Ty::self_type(read.clone()));
    assert_eq!(method.params[1].ty, contract.generic_params[0].as_type());
    assert_eq!(contract.generic_params[0].owner.authored(), Some(&read));
    assert_eq!(contract.bounds[0].ty, contract.generic_params[0].as_type());
    assert_eq!(contract.bounds[0].constraints[0].declaration, mark);
    assert_eq!(method.generic_params.len(), 1);
    assert_eq!(method.generic_params[0].owner.authored(), Some(&default));
    assert_eq!(method.bounds.len(), 1);
    assert_eq!(method.bounds[0].ty, method.generic_params[0].as_type());
    assert_eq!(method.bounds[0].constraints[0].declaration, mark);
    assert_eq!(method.return_type, method.generic_params[0].as_type());

    let [(inherited_id, inherited), (inherent_id, inherent)] = module.implementations.as_slice()
    else {
        panic!("expected both authored impls")
    };
    assert!(inherited.methods.is_empty());
    assert_eq!(
        inherited.generic_params[0].owner.authored(),
        Some(inherited_id)
    );
    assert_eq!(
        inherited.bounds[0].ty,
        inherited.generic_params[0].as_type()
    );
    let echo = &inherent.methods[0];
    let echo_id = inherent_id
        .child(DefinitionKind::Method, "echo", 0)
        .unwrap();
    assert_eq!(echo.kind, CallableKind::Script);
    assert_eq!(
        echo.signature.generic_params[0].owner.authored(),
        Some(inherent_id)
    );
    assert_eq!(
        echo.signature.generic_params[1].owner.authored(),
        Some(&echo_id)
    );
    assert_eq!(echo.signature.bounds, inherent.bounds);
    assert_eq!(
        echo.signature.return_type,
        echo.signature.generic_params[1].as_type()
    );
    assert_eq!(module.native_signatures.len(), 1);

    let host = module
        .types
        .iter()
        .find(|item| item.name == "Player")
        .unwrap();
    assert_eq!(host.kind, TypeKind::Host);
    assert_eq!(host.fields[0].ty, i32_ty());
    assert!(host.fields[0].mutable);
    assert_eq!(host.fields[0].visibility, Visibility::Public);
    let hp = local(module, DefinitionKind::Function, "hp");
    let player = local(module, DefinitionKind::HostType, "Player");
    let (_, read_hp) = module
        .native_signatures
        .iter()
        .find(|(id, _)| id == &hp)
        .unwrap();
    assert_eq!(read_hp.kind, CallableKind::Native);
    assert_eq!(
        *read_hp,
        checked_native_signature(snapshot.module(id).unwrap(), &hp, &cancel).unwrap()
    );
    assert_eq!(read_hp.signature.params[0].ty, Ty::host(player));
    assert_eq!(read_hp.signature.return_type, i32_ty());

    let envelope = module
        .types
        .iter()
        .find(|item| item.name == "Envelope")
        .unwrap();
    assert_eq!(envelope.variants[0].shape.labels().unwrap(), ["value"]);
    assert_eq!(
        envelope.variants[0].payload,
        [envelope.generic_params[0].as_type()]
    );
}

#[test]
fn rejects_unavailable_associated_constant_defaults_and_cancelled_requests() {
    let (snapshot, id) = single("trait Limit { const VALUE: i32 = 10; }");
    let cancel = CancellationToken::default();
    assert_eq!(
        project_provider_modules(&snapshot, [id], &cancel).unwrap_err(),
        SourceInputError::InvalidModule(
            "provider signature projection does not evaluate associated constant defaults"
        )
    );
    cancel.cancel();
    assert_eq!(
        project_provider_modules(&snapshot, [id], &cancel).unwrap_err(),
        SourceInputError::Cancelled
    );
}
