use super::{ProviderModule, project_provider_modules};
use crate::{
    analysis::{AnalysisDatabase, signatures::SignatureSnapshot},
    compile_input::{native::checked_native_signature, program::AdmissionError},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, PackageId, table::DefinitionId},
};
use kagari_source::{
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase, SourceLayer},
};
use kagari_types::{
    callable::CallableImplementation,
    declaration::{TypeDefKind, native::NativeStorageLayout, verify::trait_valid},
    scalar::BuiltinType,
    ty::Ty,
    visibility::Visibility,
};

const I32: Ty = Ty::Builtin(BuiltinType::I32);
const API: &str = include_str!("../../../tests/fixtures/analysis/external/equivalent_api.kgr");
const SUPPORT: &str =
    include_str!("../../../tests/fixtures/analysis/external/equivalent_support.kgr");

fn identity(package: &str) -> ModuleIdentity {
    ModuleIdentity {
        package: PackageId(package.into()),
        path: vec![],
    }
}

fn local(module: &ProviderModule<'_>, kind: DefinitionKind, name: &str) -> DefinitionId {
    let definitions = module.definitions;
    let root = definitions.lookup_root(&module.identity).unwrap();
    definitions.lookup_child(root, kind, name, 0).unwrap()
}

fn single(text: &str) -> (SignatureSnapshot, FileId) {
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("provider.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let signatures = AnalysisDatabase::default()
        .signatures(sources.snapshot(), &Default::default())
        .unwrap();
    (signatures, id)
}

#[test]
fn projects_dependency_types_and_explicit_methods_at_their_owners() {
    let api = identity("api");
    let support = identity("support");
    let packages = PackageEnvironment::new(
        [
            (
                api.package.clone(),
                PackageScope {
                    dependency_aliases: [("support".into(), support.package.clone())].into(),
                    ..Default::default()
                },
            ),
            (support.package.clone(), PackageScope::default()),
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
    let snapshot = AnalysisDatabase::default()
        .signatures(input, &cancel)
        .unwrap();
    let [api, support]: [_; 2] = project_provider_modules(&snapshot, ids, &cancel)
        .unwrap()
        .try_into()
        .unwrap();

    let read = local(&support, DefinitionKind::Trait, "Read");
    let child = local(&support, DefinitionKind::Struct, "Child");
    let [counter] = api.types.as_slice() else {
        panic!("expected only the local Native type")
    };
    assert_eq!(
        counter.kind,
        TypeDefKind::NativeStorage(NativeStorageLayout::Opaque)
    );
    let [value, member, secret] = counter.fields.as_slice() else {
        panic!("expected checked fields")
    };
    assert!(value.mutable);
    assert_eq!(secret.visibility, Visibility::Private);
    assert!(matches!(&member.ty, Ty::Struct(ty) if ty.declaration == child));
    assert_eq!(support.types[0].fields[0].ty, I32);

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
            .map(|m| m.name.as_str())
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
    let native_id = api
        .definitions
        .lookup_child(*override_id, DefinitionKind::Method, "read", 0)
        .unwrap();
    assert_eq!(
        method.implementation,
        CallableImplementation::Native(native_id)
    );
    let declarations = &api.native_signatures;
    assert_eq!(declarations.len(), 5);
    assert!(declarations.contains(method));
    let bounded = declarations.iter().find(|f| f.name == "bounded").unwrap();
    assert_eq!(bounded.bounds[0].constraints[0].declaration, read);
    assert_eq!(bounded.params[0].ty, bounded.generic_params[0].as_type());
    assert!(support.native_signatures.is_empty());

    let contract = support
        .traits
        .iter()
        .find(|item| item.name == "Operation")
        .unwrap();
    let operation = local(&support, DefinitionKind::Trait, "Operation");
    assert!(trait_valid(
        contract,
        operation,
        &cancel,
        support.definitions
    ));
    let [operation_impl] = support.implementations.as_slice() else {
        panic!("expected Script implementation")
    };
    let applied = operation_impl.1.trait_type.as_ref().unwrap();
    assert_eq!(applied.arguments, [I32]);
    assert_eq!(
        applied.associated_types[&contract.associated_types[0].declaration],
        I32
    );
    assert_eq!(
        operation_impl.1.methods[0].implementation,
        CallableImplementation::Script
    );
}

#[test]
fn native_defaults_are_local_templates_not_inherited_placements() {
    let (snapshot, id) = single(concat!(
        "pub native host type Player { pub var hp: i32 }\n",
        "trait Mark {}\n",
        "trait Read<T: Mark> { native fn read<U: Mark>(self, value: T, extra: U) -> U; }\n",
        "struct Cell<T: Mark> {}\n",
        "impl<T: Mark> Read<T> for Cell<T> {}\n",
        "impl<T: Mark> Cell<T> { native fn echo<U>(self, extra: U) -> U; }\n",
        "enum Envelope<T> { Named { value: T }, Positional(T) }\n",
    ));
    let cancel = CancellationToken::default();
    let modules = project_provider_modules(&snapshot, [id], &cancel).unwrap_or_else(|error| {
        panic!("{error:?}: {:?}", snapshot.file(id).unwrap().diagnostics());
    });
    let module = &modules[0];
    let read = local(module, DefinitionKind::Trait, "Read");
    let contract = module
        .traits
        .iter()
        .find(|item| item.name == "Read")
        .unwrap();
    assert!(trait_valid(contract, read, &cancel, module.definitions));
    let default = module
        .definitions
        .lookup_child(read, DefinitionKind::Method, "read", 0)
        .unwrap();
    let method = &contract.methods[0];
    assert_eq!(
        method.implementation,
        CallableImplementation::Native(default)
    );
    assert_eq!(method.params[0].ty, Ty::SelfType(read));
    assert_eq!(method.generic_params.len(), 1);
    assert_eq!(method.bounds.len(), 1);
    assert_eq!(method.bounds[0].ty, method.generic_params[0].as_type());

    let [(inherited_id, inherited), (inherent_id, inherent)] = module.implementations.as_slice()
    else {
        panic!("expected both authored impls")
    };
    assert!(inherited.methods.is_empty());
    assert_eq!(inherited.generic_params[0].owner, *inherited_id);
    assert_eq!(
        inherited.bounds[0].ty,
        inherited.generic_params[0].as_type()
    );
    let echo = &inherent.methods[0];
    assert_eq!(echo.generic_params[0].owner, *inherent_id);
    assert_eq!(echo.bounds, inherent.bounds);
    assert_eq!(echo.return_type, echo.generic_params[1].as_type());
    assert_eq!(module.native_signatures.len(), 2);
    let native = module
        .native_signatures
        .iter()
        .find(|f| f.name == "read")
        .unwrap();
    assert_eq!(
        *native,
        checked_native_signature(snapshot.file(id).unwrap(), default, &cancel)
            .unwrap()
            .into_records()
    );
    assert_eq!(native.generic_params.len(), 2);
    assert_eq!(native.bounds.len(), 2);
    assert!(module.native_signatures.contains(echo));

    let host = module
        .types
        .iter()
        .find(|item| item.name == "Player")
        .unwrap();
    assert!(matches!(host.kind, TypeDefKind::Host(_)));
    assert_eq!(host.fields[0].ty, I32);
    assert!(host.fields[0].mutable);
    assert!(host.fields[0].host_policy.is_none());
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
        AdmissionError::InvalidModule(
            "provider signature projection does not evaluate associated constant defaults"
        )
    );
    cancel.cancel();
    assert_eq!(
        project_provider_modules(&snapshot, [id], &cancel).unwrap_err(),
        AdmissionError::Cancelled
    );
}
