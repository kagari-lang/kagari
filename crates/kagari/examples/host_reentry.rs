//! A Host callback reenters its linked script and retains the returned array.
use kagari::{
    HostPackage, TypedFunc,
    engine::source::{SourceSession, export},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation,
        executable::ExecutableModule,
        host::{
            HostCallPolicy, HostFunctionEffects, HostPassingStyle, HostReflectionPolicy,
            HostTypeOwnership, HostTypePolicy,
        },
    },
    native_import::binding_id,
};
use kagari_runtime::compact::{
    ArrayRoot, CompactProviders, Declared, HostCtx, HostDeclaration, HostFn, HostRoot, IndexedRoot,
    NativeFault, NativeRef, Parameter, RuntimeLimits, SharedHost,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use kagari_types::declaration::{FnSignatureCore, Param};
use std::{
    slice,
    sync::{Arc, Mutex},
};

struct Channel;

impl HostDeclaration for Channel {
    fn declaration() -> DefinitionId {
        DefinitionId::root(ModuleIdentity::new("example", ["reentry"]).unwrap())
            .unwrap()
            .child(DefinitionKind::HostType, "Channel", 0)
            .unwrap()
    }
}

struct State {
    make: TypedFunc<(), ArrayRoot<i32>>,
    retained: Arc<Mutex<Option<ArrayRoot<i32>>>>,
}

struct Notify;

impl HostFn for Notify {
    type Args = (SharedHost<Channel, State>,);
    type Output = ();

    const REENTRANT: bool = true;

    fn call<'call>(
        cx: &mut HostCtx<'_, 'call, '_>,
        (channel,): (NativeRef<'call, SharedHost<Channel, State>>,),
    ) -> Result<(), NativeFault> {
        let make = cx.read(&channel, |state| state.make)?;
        let values = cx.reenter(make, ())?;
        cx.read(&channel, |state| {
            *state.retained.lock().unwrap() = Some(values);
        })?;
        Ok(())
    }
}

fn contract() -> ExecutableModule {
    let channel = Channel::declaration();
    let owner = channel.module().clone();
    let binding = binding_id(&owner, "notify").unwrap();
    ExecutableModule {
        identity: owner,
        native_declarations: vec![NativeDeclaration {
            declaration: binding.clone(),
            function: FnDecl {
                signature: FnSignatureCore {
                    name: "notify".into(),
                    params: vec![Param {
                        name: "channel".into(),
                        ty: HostRoot::<Channel, Declared>::ty(),
                        mutable: false,
                    }],
                    generic_params: vec![],
                    bounds: vec![],
                    return_type: <()>::ty(),
                },
                implementation: CallableImplementation::Native(binding),
                host_policy: Some(HostCallPolicy {
                    passing: vec![HostPassingStyle::SharedBorrow],
                    effects: HostFunctionEffects {
                        may_allocate: true,
                        may_trap: true,
                        may_call_host_services: true,
                        may_mutate_host_state: true,
                        ..Default::default()
                    },
                }),
                method_policy: Default::default(),
            },
            concrete_result: None,
            callable_requirements: vec![],
        }],
        host_schemas: vec![TypeDeclaration {
            declaration: channel,
            definition: TypeDef {
                name: "Channel".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::HostRoot,
                    reflection: HostReflectionPolicy::Metadata,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        host_fields: vec![],
        native_storage: vec![],
    }
}

fn main() {
    let cancel = CancellationToken::default();
    let provider = contract();
    let owner = &provider.identity;
    let client = ModuleIdentity::root("reentry-client");
    let packages = PackageEnvironment::new(
        [
            (owner.package().clone(), PackageScope::default()),
            (
                client.package().clone(),
                PackageScope {
                    dependency_aliases: [("example".into(), owner.package().clone())].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let capture = |uri: &str, identity, text: &str| {
        let file = SourceFile::new_in_module(uri, text, identity).unwrap();
        SourceSnapshot::single_file(Arc::new(file)).with_packages(packages.clone())
    };
    let documents = capture(
        "memory://example/reentry.kgr",
        owner.clone(),
        include_str!("host_reentry/reentry.kgr"),
    );
    let script = capture(
        "memory://host-reentry.kgr",
        client.clone(),
        include_str!("../../../examples/host-reentry.kgr"),
    );
    let entry = script.module(&client).unwrap().id();
    let session = SourceSession::core(None, &cancel)
        .unwrap()
        .with_providers(documents, vec![provider.clone()], &cancel)
        .unwrap();
    let checked = session.compile_snapshot(script, entry, &cancel).unwrap();
    let bytes = export(&checked, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    drop(checked);
    drop(session);

    let (engine, schema) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        slice::from_ref(&provider),
        &cancel,
        |package| {
            let schema = package.bind_type::<State>(&Channel::declaration())?;
            package.bind_host_native::<Notify>(&provider.native_declarations[0].declaration)?;
            Ok(schema)
        },
    )
    .unwrap();
    let (product, source) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let program = engine.link(product, &cancel).unwrap();
    let make = program.bind::<(), ArrayRoot<i32>>("make").unwrap();
    let run = program
        .bind::<(HostRoot<Channel, Declared>,), i32>("run")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 4096,
        ..RuntimeLimits::default()
    });
    let retained = Arc::new(Mutex::new(None));
    let channel = actor
        .register_host_as::<Channel, _>(
            &schema,
            State {
                make,
                retained: retained.clone(),
            },
        )
        .unwrap();
    let channel = actor.root_host(&channel).unwrap();
    assert_eq!(
        actor.call_with_cancel(run, (&channel,), &cancel).unwrap(),
        42
    );
    let first = IndexedRoot::from(retained.lock().unwrap().take().unwrap());
    // Repeated calls on the bounded actor force collection while `first` is live.
    for _ in 0..128 {
        assert_eq!(
            actor.call_with_cancel(run, (&channel,), &cancel).unwrap(),
            42
        );
    }
    assert_eq!(
        actor.reflect_get_index::<i32>(&first, 0, &cancel).unwrap(),
        7
    );
    assert_eq!(
        actor.reflect_get_index::<i32>(&first, 1, &cancel).unwrap(),
        8
    );
    println!("host reentry returned an array; its explicit root survived collection");
}
