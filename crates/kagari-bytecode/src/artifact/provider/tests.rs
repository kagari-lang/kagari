use super::{ProviderEvidenceError, project};
use crate::{
    program::ModuleRef,
    program::{CompactModule, CompactProgram},
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    declarations::{
        FieldDef, FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation,
        host::{
            HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
        },
        native::NativeStorageLayout,
    },
    exec_types::{ConcreteFunctionIdentity, PublicItem},
    native_import::NativeImport,
    updates::UpdateEvidence,
};
use kagari_types::{
    callable::Signature,
    declaration::FnSignatureCore,
    language::binding::future_declaration,
    scalar::BuiltinType,
    ty::{GenericParam, Ty},
    visibility::Visibility,
};
use std::{iter, slice};

#[test]
fn source_free_verification_rejects_unused_open_providers_before_projection() {
    let cancel = CancellationToken::default();
    let verified = fixture(&cancel);
    let mut program = verified.program().clone();
    let unused = &mut program.modules[0].contract.native_declarations[0];
    unused.function.signature.generic_params.push(GenericParam {
        owner: (&unused.declaration).into(),
        position: 0,
    });
    assert_eq!(
        VerifiedCompactProgram::new(program, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("linked type proofs")
    );

    let mut program = verified.program().clone();
    let storage = &mut program.modules[1].contract.private_types[0];
    storage.definition.generic_params.push(GenericParam {
        owner: (&storage.declaration).into(),
        position: 0,
    });
    assert_eq!(
        VerifiedCompactProgram::new(program, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("declarations or layout")
    );
}

#[test]
fn source_free_projection_keeps_only_exact_provider_contracts() {
    let cancel = CancellationToken::default();
    let verified = fixture(&cancel);
    let [importer, owner, engine] = verified.program().modules.as_slice() else {
        panic!("expected the two providers and the engine-owned Future module");
    };
    assert!(verified.program().source_manifest.is_none());

    let evidence = project(
        &verified,
        [&engine.identity, &owner.identity, &importer.identity],
        &cancel,
    )
    .unwrap();
    let [client, provider] = evidence.as_slice() else {
        panic!("only the two selected nonempty owners contribute evidence");
    };
    assert_eq!(client.identity, importer.identity);
    assert_eq!(
        client.native_declarations,
        importer.contract.native_declarations[..1]
    );
    assert!(client.host_schemas.is_empty() && client.host_fields.is_empty());
    assert!(client.native_storage.is_empty());

    assert_eq!(provider.identity, owner.identity);
    assert_eq!(
        provider.native_declarations,
        owner.contract.native_declarations
    );
    let (public_storage, host) = match owner.contract.public_items.as_slice() {
        [PublicItem::Type(storage), PublicItem::Type(host)] => (storage, host),
        _ => panic!("expected the authored public storage and Host schema"),
    };
    assert_eq!(
        provider.native_storage,
        [
            TypeDeclaration {
                declaration: item_id(&owner.identity, DefinitionKind::NativeType, "Buffer"),
                definition: public_storage.clone(),
            },
            // An unrelated type spelled Future is ordinary provider storage.
            owner.contract.private_types[0].clone(),
        ]
    );
    assert_eq!(
        provider.host_schemas,
        [TypeDeclaration {
            declaration: item_id(&owner.identity, DefinitionKind::HostType, "Player"),
            definition: host.clone(),
        }]
    );
    assert_eq!(provider.host_fields, slice::from_ref(&owner.host_fields[0]));
    provider.validate_host_fields(&cancel).unwrap();

    let owner_only = project(&verified, [&owner.identity], &cancel).unwrap();
    assert_eq!(owner_only.len(), 1);
    assert_eq!(owner_only[0].identity, owner.identity);
}

#[test]
fn owner_selection_is_exact_unique_and_cancellable() {
    let cancel = CancellationToken::default();
    let verified = fixture(&cancel);
    let owner = &verified.program().modules[1].identity;
    let engine = &verified.program().modules[2].identity;
    let missing = ModuleIdentity::new("elsewhere", [owner.last_segment().unwrap()]).unwrap();
    assert_eq!(
        project(&verified, [owner, &missing], &cancel).unwrap_err(),
        ProviderEvidenceError::MissingOwner(missing)
    );
    assert_eq!(
        project(&verified, [owner, engine, engine], &cancel).unwrap_err(),
        ProviderEvidenceError::DuplicateOwner(engine.clone())
    );

    let interrupted = iter::once(owner).chain(iter::from_fn(|| {
        cancel.cancel();
        Some(engine)
    }));
    assert_eq!(
        project(&verified, interrupted, &cancel).unwrap_err(),
        ProviderEvidenceError::Cancelled
    );
    assert_eq!(
        project(&verified, [], &cancel).unwrap_err(),
        ProviderEvidenceError::Cancelled
    );
}

fn fixture(cancel: &CancellationToken) -> VerifiedCompactProgram {
    let future = future_declaration();
    let mut engine = module(future.module().clone());
    let mut future_ty = storage(future.clone()).definition;
    future_ty.generic_params.push(GenericParam {
        owner: (&future).into(),
        position: 0,
    });
    engine
        .contract
        .public_items
        .push(PublicItem::Type(future_ty));

    let mut owner = module(ModuleIdentity::new("providers", ["owner"]).unwrap());
    let supplied = native(&owner.identity, "run");
    owner.contract.native_declarations.push(supplied.clone());
    let buffer = storage(item_id(
        &owner.identity,
        DefinitionKind::NativeType,
        "Buffer",
    ));
    owner
        .contract
        .public_items
        .push(PublicItem::Type(buffer.definition));
    owner.contract.private_types.push(storage(item_id(
        &owner.identity,
        DefinitionKind::NativeType,
        "Future",
    )));
    let host = host_schema(&owner.identity);
    owner
        .contract
        .public_items
        .push(PublicItem::Type(host.definition.clone()));
    let field = |name| {
        HostFieldRef::new(
            host.declaration
                .child(DefinitionKind::Field, name, 0)
                .unwrap(),
        )
        .unwrap()
    };
    owner.external_types.push(host.clone());
    owner.host_fields.push(field("health"));

    let mut importer = module(ModuleIdentity::single_file("importer"));
    importer
        .dependencies
        .extend([ModuleRef::new(1), ModuleRef::new(2)]);
    let same_name = native(&importer.identity, "run");
    let mut placement = native(&importer.identity, "placed");
    placement.function.implementation = supplied.function.implementation.clone();
    importer
        .contract
        .native_declarations
        .extend([same_name, placement]);
    importer.native_imports.push(NativeImport {
        instance: ConcreteFunctionIdentity {
            declaration: supplied.declaration.clone(),
            arguments: vec![],
            generated: None,
        },
        binding: supplied.declaration,
        signature: Signature {
            params: vec![],
            result: Ty::builtin(BuiltinType::Unit),
        },
        receiver_access: None,
        result_adapter: None,
        requirements: vec![],
        callables: vec![],
    });
    importer
        .host_fields
        .extend([field("health"), field("foreign_only")]);
    importer.external_types.push(host);
    let program = CompactProgram {
        overflow: Default::default(),
        root: ModuleRef::new(0),
        modules: vec![importer, owner, engine],
        functions: vec![],
        exports: Default::default(),
        source_manifest: None,
        update_evidence: UpdateEvidence {
            source_manifest: None,
            sources: vec![],
            bodies: vec![],
            initializers: vec![],
            targets: vec![],
            selections: vec![],
        },
    };
    let bytes = wire::encode(&program, cancel).unwrap();
    VerifiedCompactProgram::new(wire::decode(&bytes, cancel).unwrap(), cancel).unwrap()
}

fn item_id(owner: &ModuleIdentity, kind: DefinitionKind, name: &str) -> DefinitionId {
    DefinitionId::root(owner.clone())
        .unwrap()
        .child(kind, name, 0)
        .unwrap()
}

fn module(identity: ModuleIdentity) -> CompactModule {
    CompactModule {
        identity,
        dependencies: vec![],
        contract: Default::default(),
        external_types: vec![],
        structures: vec![],
        enumerations: vec![],
        constants: vec![],
        statics: vec![],
        vtables: vec![],
        native_imports: vec![],
        host_fields: vec![],
    }
}

fn host_schema(owner: &ModuleIdentity) -> TypeDeclaration {
    TypeDeclaration {
        declaration: item_id(owner, DefinitionKind::HostType, "Player"),
        definition: TypeDef {
            name: "Player".into(),
            kind: TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::HostRoot,
                reflection: HostReflectionPolicy::Hidden,
            }),
            generic_params: vec![],
            bounds: vec![],
            fields: ["health", "foreign_only"]
                .map(|name| FieldDef {
                    host_policy: Some(HostFieldPolicy { readable: true }),
                    visibility: Visibility::Public,
                    name: name.into(),
                    ty: Ty::builtin(BuiltinType::I32),
                    mutable: false,
                })
                .into(),
            variants: vec![],
        },
    }
}

fn storage(declaration: DefinitionId) -> TypeDeclaration {
    TypeDeclaration {
        definition: TypeDef {
            name: declaration.name().unwrap().into(),
            kind: TypeDefKind::NativeStorage(NativeStorageLayout::from_definition(&declaration)),
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        },
        declaration,
    }
}

fn native(owner: &ModuleIdentity, name: &str) -> NativeDeclaration {
    let declaration = item_id(owner, DefinitionKind::Function, name);
    NativeDeclaration {
        function: FnDecl {
            implementation: CallableImplementation::Native(declaration.clone()),
            host_policy: None,
            method_policy: Default::default(),
            signature: FnSignatureCore {
                name: name.into(),
                params: vec![],
                generic_params: vec![],
                bounds: vec![],
                return_type: Ty::builtin(BuiltinType::Unit),
            },
        },
        declaration,
        concrete_result: None,
        callable_requirements: vec![],
    }
}
