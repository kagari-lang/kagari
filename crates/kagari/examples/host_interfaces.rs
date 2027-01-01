//! Pin a public script trait and link a separate Host provider to stripped code.
//! Run with `cargo run -p kagari --example host_interfaces --features stdlib`.
#[path = "support/authored.rs"]
mod authored;

use kagari::{
    HostPackage,
    declaration_export::ModuleDecl,
    engine::source::{SourceSession, export},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    artifact::{CompactArtifact, PackageBytes},
    program::contract::View,
};
use kagari_exec::declarations::{
    FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
    callable::CallableImplementation,
    executable::ExecutableModule,
    host::{
        HostCallPolicy, HostPassingStyle, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
    },
};
use kagari_runtime::{
    compact::{
        Declared, Host, HostCtx, HostDeclaration, HostFn, HostOutput, HostRoot, LinkError,
        NativeFault, NativeRef, SharedHost,
    },
    error::RuntimeErrorKind,
};
use kagari_source::{
    package::PackageEnvironment, source::SourceFile, source_database::SourceSnapshot,
};
use kagari_stdlib::portable;
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::Ty,
};
use std::{slice, sync::Arc};

const READER: &str = include_str!("host_interfaces/reader.kgr");

struct Counter;

impl HostDeclaration for Counter {
    fn declaration() -> DefinitionId {
        DefinitionId::root(authored::module("demo", &[]))
            .unwrap()
            .child(DefinitionKind::HostType, "Counter", 0)
            .unwrap()
    }
}

struct Read;

impl HostFn for Read {
    type Args = (SharedHost<Counter, i32>, i32);
    type Output = i32;

    fn call<'call>(
        ctx: &mut HostCtx<'_, 'call, '_>,
        (receiver, amount): (NativeRef<'call, SharedHost<Counter, i32>>, i32),
    ) -> Result<i32, NativeFault> {
        ctx.read(&receiver, |base| base.checked_add(amount))?
            .ok_or(NativeFault::Failed("counter overflow"))
    }
}

struct Forward;

impl HostFn for Forward {
    type Args = (Host<Counter>,);
    type Output = HostOutput<Counter>;

    fn call<'call>(
        ctx: &mut HostCtx<'_, 'call, '_>,
        (receiver,): (NativeRef<'call, Host<Counter>>,),
    ) -> Result<HostOutput<Counter>, NativeFault> {
        ctx.forward(&receiver)
    }
}

fn bindings(owner: ModuleIdentity) -> ExecutableModule {
    let root = DefinitionId::root(owner.clone()).unwrap();
    let counter = Counter::declaration();
    let host = Ty::host(counter.clone());
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let param = |name: &str, ty| Param {
        name: name.into(),
        ty,
        mutable: false,
    };
    let native = |id: DefinitionId, name: &str, params, result, passing| NativeDeclaration {
        declaration: id.clone(),
        function: FnDecl {
            signature: FnSignatureCore {
                name: name.into(),
                params,
                return_type: result,
                generic_params: vec![],
                bounds: vec![],
            },
            implementation: CallableImplementation::Native(id),
            method_policy: Default::default(),
            host_policy: Some(HostCallPolicy {
                passing,
                effects: Default::default(),
            }),
        },
        concrete_result: None,
        callable_requirements: vec![],
    };
    let read = root
        .child(DefinitionKind::Impl, "", 0)
        .and_then(|implementation| implementation.child(DefinitionKind::Method, "read", 0))
        .unwrap();
    let forward = root.child(DefinitionKind::Function, "forward", 0).unwrap();
    ExecutableModule {
        identity: owner,
        native_declarations: vec![
            native(
                read,
                "read",
                vec![param("self", host.clone()), param("amount", i32_ty.clone())],
                i32_ty,
                vec![HostPassingStyle::SharedBorrow, HostPassingStyle::Owned],
            ),
            native(
                forward,
                "forward",
                vec![param("value", host.clone())],
                host,
                vec![HostPassingStyle::Owned],
            ),
        ],
        native_storage: vec![],
        host_schemas: vec![TypeDeclaration {
            declaration: counter,
            definition: TypeDef {
                name: "Counter".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::HostRoot,
                    reflection: HostReflectionPolicy::Hidden,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        host_fields: vec![],
    }
}

fn emit(
    session: &SourceSession,
    root: &ModuleIdentity,
    script: &str,
    packages: PackageEnvironment,
    cancel: &CancellationToken,
) -> Vec<PackageBytes> {
    let file = SourceFile::new_in_module(
        format!("memory://host-interfaces/{root}.kgr"),
        script,
        root.clone(),
    )
    .unwrap();
    let entry = file.id();
    let source = SourceSnapshot::single_file(Arc::new(file)).with_packages(packages);
    let checked = session.compile_snapshot(source, entry, cancel).unwrap();
    export(&checked, Default::default())
        .unwrap()
        .to_packages(cancel)
        .unwrap()
}

fn decode(files: &[PackageBytes], cancel: &CancellationToken) -> CompactArtifact {
    let (root, rest) = files.split_first().unwrap();
    let dependencies: Vec<_> = rest.iter().map(|file| file.bytes.as_slice()).collect();
    let artifact =
        CompactArtifact::from_bytes_with_dependencies(&root.bytes, &dependencies, cancel).unwrap();
    assert!(artifact.source_package().is_none());
    artifact
}

fn reader_contract<'a>(artifact: &'a CompactArtifact, owner: &ModuleIdentity) -> &'a View {
    artifact
        .program()
        .program()
        .modules
        .iter()
        .find(|module| &module.identity == owner)
        .unwrap()
        .interfaces
        .iter()
        .find(|v| v.interface.declaration.name() == Some("Reader"))
        .unwrap()
}

fn main() {
    let cancel = CancellationToken::default();
    let reader = authored::module("interfaces", &[]);
    let demo = authored::module("demo", &[]);
    let client = authored::module("host-interfaces-client", &[]);
    let provider = bindings(demo.clone());
    let declaration =
        ModuleDecl::from_source(demo.clone(), include_str!("host_interfaces/provider.kgr"))
            .unwrap();
    let packages = PackageEnvironment::new(
        [
            (reader.package().clone(), Default::default()),
            (
                demo.package().clone(),
                authored::depends_on([("interfaces", reader.package())]),
            ),
            (
                client.package().clone(),
                authored::depends_on([("interfaces", reader.package()), ("demo", demo.package())]),
            ),
        ]
        .into(),
    )
    .unwrap();
    let (pinned, bytes) = {
        // Pin the closed Reader<Item = i32> view before providing any Host declaration.
        let author = SourceSession::standard(None, &cancel).unwrap();
        let pinned = emit(
            &author,
            &reader,
            READER,
            PackageEnvironment::new([(reader.package().clone(), Default::default())].into())
                .unwrap(),
            &cancel,
        );
        let (provider_sources, _) = authored::capture(
            &reader,
            READER,
            slice::from_ref(&declaration),
            packages.clone(),
            &cancel,
        )
        .unwrap();
        let author = author
            .with_providers(provider_sources, vec![provider.clone()], &cancel)
            .unwrap();
        let bytes = emit(
            &author,
            &client,
            include_str!("host_interfaces/script.kgr"),
            packages,
            &cancel,
        );
        (pinned, bytes)
    };

    let artifact = decode(&bytes, &cancel);
    assert_eq!(
        reader_contract(&artifact, &reader),
        reader_contract(&decode(&pinned, &cancel), &reader),
    );
    let missing = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    assert!(matches!(
        missing.link(artifact.into_parts().0, &cancel),
        Err(LinkError::HostSchema { declaration, .. }) if declaration == Counter::declaration()
    ));
    let (engine, schema) = HostPackage::install_with_providers(
        portable::installation(Default::default(), &cancel).unwrap(),
        slice::from_ref(&provider),
        &cancel,
        |package| {
            let schema = package.bind_type::<i32>(&Counter::declaration())?;
            package.bind_host_native::<Read>(&provider.native_declarations[0].declaration)?;
            package.bind_host_native::<Forward>(&provider.native_declarations[1].declaration)?;
            Ok(schema)
        },
    )
    .unwrap();
    let program = engine
        .link(decode(&bytes, &cancel).into_parts().0, &cancel)
        .unwrap();
    let run = program
        .bind::<(HostRoot<Counter, Declared>,), i32>("run")
        .unwrap();
    let durable_read = program
        .bind::<(HostRoot<Counter, Declared>,), i32>("read_boxed")
        .unwrap();
    let projected = program
        .bind_scoped::<i32, (), i32>("projected", &schema)
        .unwrap();
    let boxed = program
        .bind_scoped::<i32, (), i32>("read_boxed", &schema)
        .unwrap();

    let mut actor = program.runtime(Default::default());
    let registration = actor
        .register_host_as::<Counter, _>(&schema, 0_i32)
        .unwrap();
    let durable = actor.root_host(&registration).unwrap();
    let value = actor.call_with_cancel(run, (&durable,), &cancel).unwrap();
    assert_eq!(value, 42);
    assert_eq!(
        actor
            .call_with_cancel(durable_read, (&durable,), &cancel)
            .unwrap(),
        0
    );

    let mut temporary = 17_i32;
    assert_eq!(
        actor
            .scope_host_with_cancel(&projected, &mut temporary, (), &cancel)
            .unwrap(),
        17
    );
    let error = actor
        .scope_host_with_cancel(&boxed, &mut temporary, (), &cancel)
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure, "{error}");
    assert!(
        error.to_string().contains("scoped") && error.to_string().contains("retain"),
        "{error}"
    );
    assert_eq!(
        error.location().unwrap().function().declaration.name(),
        Some("read_boxed")
    );
    assert_eq!(temporary, 17);
    assert_eq!(
        actor
            .scope_host_with_cancel(&projected, &mut temporary, (), &cancel)
            .unwrap(),
        17
    );
    println!("static + dynamic host interface result: {value}");
}
