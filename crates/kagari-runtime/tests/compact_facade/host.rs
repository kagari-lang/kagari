use std::{
    pin::pin,
    slice,
    sync::Arc,
    task::{Context, Poll, Waker},
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_derive::HostType;
use kagari_exec::declarations::{
    FieldDef, FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
    callable::CallableImplementation,
    executable::ExecutableModule,
    host::{
        HostCallPolicy, HostFieldPolicy, HostFieldRef, HostFunctionEffects, HostPassingStyle,
        HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
    },
};
use kagari_runtime::compact::{
    BindError, CompactProviders, Declared, DriveStatus, FutureRoot, Host, HostCtx, HostDeclaration,
    HostFault, HostFn, HostOutput, HostPackage, HostRoot, HostSchema, HostType, InstallError,
    NativeFault, NativeRef, Program, RuntimeLimits, StringRoot,
};
use kagari_runtime::error::RuntimeErrorKind;
use kagari_source::source::SourceFile;
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::Ty,
    visibility::Visibility,
};

use crate::compact_fixture::{compile_fixture, stripped_product};

type HitPoints = i32;
type PlayerRoot = HostRoot<Player, Declared>;

#[derive(HostType)]
#[kagari(name = "Player")]
struct RustPlayer {
    #[kagari(readonly)]
    label: String,
    #[kagari(skip)]
    internal: Vec<u8>,
    hp: HitPoints,
}

const DERIVED_URI: &str = "compact-kernel-host-derive.kgr";
const DERIVED_SOURCE: &str = include_str!("../fixtures/compact-kernel-host-derive.kgr");

struct Player;

impl HostDeclaration for Player {
    fn declaration() -> DefinitionId {
        DefinitionId::root(SourceFile::new(DERIVED_URI, "").module_identity().clone())
            .unwrap()
            .child(DefinitionKind::HostType, "Player", 0)
            .unwrap()
    }
}

struct Forward;

impl HostFn for Forward {
    type Args = (Host<Player>,);
    type Output = HostOutput<Player>;

    fn call<'call>(
        cx: &mut HostCtx<'_, 'call, '_>,
        (player,): (NativeRef<'call, Host<Player>>,),
    ) -> Result<Self::Output, NativeFault> {
        cx.forward(&player)
    }
}

fn derived_program(
    cancel: &CancellationToken,
    bind: impl FnOnce(&mut HostPackage<'_>, &DefinitionId) -> Result<Arc<HostSchema>, InstallError>,
) -> (Program, Arc<HostSchema>) {
    let file = SourceFile::new(DERIVED_URI, DERIVED_SOURCE);
    let (provider, hp, _) = derived_provider(file.module_identity());
    let (engine, schema) = HostPackage::install_with_providers(
        CompactProviders::core(cancel).unwrap(),
        slice::from_ref(&provider),
        cancel,
        |package| {
            let schema = bind(package, hp.owner())?;
            package.bind_host_native::<Forward>(&provider.native_declarations[0].declaration)?;
            Ok(schema)
        },
    )
    .unwrap();
    let draft = compile_fixture(file, Some(&provider), &[], cancel);
    let program = engine
        .link(stripped_product(draft, cancel), cancel)
        .unwrap();
    (program, schema)
}

#[test]
fn derived_host_fields_execute_through_the_compact_package() {
    let cancel = CancellationToken::default();
    let (program, schema) = derived_program(&cancel, |package, id| {
        package.bind_derived::<RustPlayer>(id)
    });
    let read = program
        .bind_scoped::<RustPlayer, (), StringRoot>("label", &schema)
        .unwrap();
    let shared = program.into_shared();
    let update = shared
        .bind_scoped::<RustPlayer, (i32,), i32>("update", &schema)
        .unwrap();
    let mut runtime = shared.runtime(RuntimeLimits::default());
    let mut player = RustPlayer {
        label: "keeper 🦀".into(),
        internal: vec![1, 2],
        hp: 3,
    };

    let label = runtime
        .scope_host_with_cancel(&read, &mut player, (), &cancel)
        .unwrap();
    assert_eq!(runtime.borrow(&label).unwrap(), "keeper 🦀");
    assert_eq!(
        runtime
            .scope_host_with_cancel(&update, &mut player, (-17,), &cancel)
            .unwrap(),
        -17
    );
    assert_eq!(player.hp, -17);
    assert_eq!(player.internal, [1, 2]);

    assert!(matches!(
        shared.bind::<(HostRoot<RustPlayer>, i32), i32>("update"),
        Err(BindError::Signature)
    ));
    let root = runtime
        .register_host_as::<Player, RustPlayer>(&schema, player)
        .unwrap();
    let _output = HostOutput::<Player>::registered(&root);
    let set = shared.bind::<(PlayerRoot, i32), i32>("update").unwrap();
    let old = runtime.root_host(&root).unwrap();
    let retained = shared
        .bind::<(PlayerRoot,), PlayerRoot>("retained")
        .unwrap();
    let alias = runtime
        .call_with_cancel(retained, (&old,), &cancel)
        .unwrap();
    assert_eq!(
        runtime
            .call_with_cancel(set, (&alias, 42), &cancel)
            .unwrap(),
        42
    );
    let mut sibling = shared.runtime(RuntimeLimits::default());
    let Err(error) = sibling.root_host(&root) else {
        panic!("another actor rooted the registered payload");
    };
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(error.to_string().contains("different actor"), "{error}");

    runtime.remove_host(&root).unwrap();
    let replacement = runtime
        .register_host_as::<Player, _>(
            &schema,
            RustPlayer {
                hp: 0,
                label: "replacement".into(),
                internal: vec![],
            },
        )
        .unwrap();
    let error = runtime
        .call_with_cancel(set, (&old, 17), &cancel)
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(
        error.to_string().contains("stale Host capability"),
        "{error}"
    );
    let current = runtime.root_host(&replacement).unwrap();
    assert_eq!(
        runtime
            .call_with_cancel(set, (&current, 2), &cancel)
            .unwrap(),
        2
    );
}

#[test]
fn declared_async_result_retains_a_revoked_proxy_without_access_to_its_replacement() {
    let cancel = CancellationToken::default();
    let (program, schema) = derived_program(&cancel, |package, id| {
        package.bind_derived::<RustPlayer>(id)
    });
    let wait = program
        .bind_async::<(PlayerRoot, FutureRoot<i32>), PlayerRoot>("after_wait")
        .unwrap();
    let label = program.bind::<(PlayerRoot,), StringRoot>("label").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let player = |label: &str| RustPlayer {
        label: label.into(),
        internal: vec![],
        hp: 0,
    };
    let original = actor
        .register_host_as::<Player, _>(&schema, player("original"))
        .unwrap();
    let root = actor.root_host(&original).unwrap();
    let (input, complete) = actor.pending::<i32>().unwrap();
    let task = actor.submit(wait, (&root, &input)).unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    actor.remove_host(&original).unwrap();
    let replacement = actor
        .register_host_as::<Player, _>(&schema, player("replacement"))
        .unwrap();
    assert!(complete.complete(1).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);

    // Declared returns an opaque proxy. Unlike SDK readback, it defers liveness checks to use.
    let outcome = task.outcome().unwrap();
    for revoked in [
        outcome.result().unwrap(),
        actor.read_outcome(&outcome).unwrap(),
    ] {
        let error = actor.call(label, (&revoked,)).err().expect("revoked proxy");
        assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
        assert!(
            error.to_string().contains("stale Host capability"),
            "{error}"
        );
    }
    let current = actor.root_host(&replacement).unwrap();
    let name = actor.call(label, (&current,)).unwrap();
    assert_eq!(actor.borrow(&name).unwrap(), "replacement");
}

#[test]
fn sdk_host_roots_recheck_authority_on_every_async_read() {
    type Root = HostRoot<RustPlayer>;
    let cancel = CancellationToken::default();
    let (program, schema) = derived_program(&cancel, |package, id| {
        package.bind_sdk_host_fields(id, RustPlayer::host_fields())
    });
    let echo = program.bind::<(Root,), Root>("identity").unwrap();
    let update = program.bind::<(Root, i32), i32>("update").unwrap();
    let escape = program
        .bind_scoped::<RustPlayer, (), Root>("identity", &schema)
        .unwrap();
    let wait = program
        .bind_async::<(Root, FutureRoot<i32>), Root>("after_wait")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let mut sibling = program.runtime(RuntimeLimits::default());
    let mut payload = RustPlayer {
        hp: 3,
        internal: vec![],
        label: "original".into(),
    };
    let error = actor.scope_host(&escape, &mut payload, ()).err().unwrap();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(
        error.to_string().contains("scoped Host capability"),
        "{error}"
    );
    let registration = actor.register_host(payload).unwrap();
    let root = actor.root_host(&registration).unwrap();
    let alias = actor.call(echo, (&root,)).unwrap();
    assert_eq!(actor.call(update, (&alias, 11)).unwrap(), 11);
    assert_eq!(
        actor
            .edit_host(&registration, |p| {
                p.hp += 1;
                p.hp
            })
            .unwrap(),
        12
    );
    assert_eq!(actor.read_host(&registration, |p| p.hp).unwrap(), 12);
    assert_eq!(
        sibling.read_host(&registration, |_| ()).unwrap_err().kind(),
        RuntimeErrorKind::HostCallFailure
    );

    let (input, complete) = actor.pending::<i32>().unwrap();
    assert!(complete.complete(1).unwrap());
    let returned = {
        let mut call = pin!(actor.call_async(wait, (&alias, &input)));
        let Poll::Ready(result) = call.as_mut().poll(&mut Context::from_waker(Waker::noop()))
        else {
            panic!("the input is already complete");
        };
        result.unwrap()
    };
    let (input, complete) = actor.pending::<i32>().unwrap();
    let future = actor
        .create_future(wait, (&returned, &input), &cancel)
        .unwrap();
    let scope = actor.task_scope();
    let task = scope.spawn(&mut actor, &future).unwrap();
    drop((future, returned, alias, root));
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    actor.collect_idle().unwrap();
    assert!(complete.complete(2).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    let cached = task.outcome().unwrap();
    drop(task);
    scope.close(&mut actor).unwrap();
    assert_eq!(
        sibling.read_outcome(&cached).err().unwrap().kind(),
        RuntimeErrorKind::StaleHandle
    );
    let returned = actor.read_outcome(&cached).unwrap();
    assert_eq!(actor.call(update, (&returned, 42)).unwrap(), 42);
    assert_eq!(actor.read_host(&registration, |p| p.hp).unwrap(), 42);

    let (input, complete) = actor.pending::<i32>().unwrap();
    let task = actor.submit(wait, (&returned, &input)).unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    actor.remove_host(&registration).unwrap();
    let replacement = actor
        .register_host(RustPlayer {
            hp: 7,
            internal: vec![],
            label: "replacement".into(),
        })
        .unwrap();
    assert!(complete.complete(3).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    for outcome in [cached, task.outcome().unwrap()] {
        let error = actor.read_outcome(&outcome).err().expect("revoked proxy");
        assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
        assert!(
            error.to_string().contains("stale Host capability"),
            "{error}"
        );
        assert!(
            error.location().is_none(),
            "rejected at readback, not in the script"
        );
    }
    for error in [
        actor.remove_host(&registration).unwrap_err(),
        actor.edit_host(&registration, |p| p.hp = 0).unwrap_err(),
        actor.read_host(&registration, |p| p.hp).unwrap_err(),
        actor.root_host(&registration).err().unwrap(),
        actor.call(update, (&returned, 0)).unwrap_err(),
    ] {
        assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
        assert!(
            error.to_string().contains("stale Host capability"),
            "{error}"
        );
    }
    assert_eq!(actor.read_host(&replacement, |p| p.hp).unwrap(), 7);
}

#[test]
fn derived_host_fields_reject_mismatched_or_unauthorized_slots() {
    let cancel = CancellationToken::default();
    let file = SourceFile::new(DERIVED_URI, DERIVED_SOURCE);
    let (provider, hp, label) = derived_provider(file.module_identity());
    let install = |provider: &ExecutableModule| {
        HostPackage::install(slice::from_ref(provider), &cancel, |package| {
            package.bind_derived::<RustPlayer>(hp.owner())
        })
    };

    let mut wrong_type = provider.clone();
    wrong_type.host_schemas[0].definition.fields[0].ty = Ty::builtin(BuiltinType::U32);
    assert!(matches!(
        install(&wrong_type),
        Err(InstallError::Host { declaration, source: HostFault::FieldBindingMismatch })
            if &declaration == hp.field()
    ));

    let mut wrong_access = provider.clone();
    wrong_access.host_schemas[0].definition.fields[1].mutable = true;
    assert!(matches!(
        install(&wrong_access),
        Err(InstallError::Host { declaration, source: HostFault::FieldBindingMismatch })
            if &declaration == label.field()
    ));

    let mut unauthorized = provider;
    unauthorized.host_fields.retain(|field| field != &label);
    assert!(matches!(
        install(&unauthorized),
        Err(InstallError::Undeclared(declaration)) if &declaration == label.field()
    ));
}

fn derived_provider(identity: &ModuleIdentity) -> (ExecutableModule, HostFieldRef, HostFieldRef) {
    let (mut provider, hp) = player_provider(identity);
    let label =
        HostFieldRef::new(hp.owner().child(DefinitionKind::Field, "label", 0).unwrap()).unwrap();
    provider.host_schemas[0].definition.fields.push(FieldDef {
        name: "label".into(),
        ty: Ty::builtin(BuiltinType::String),
        visibility: Visibility::Public,
        mutable: false,
        host_policy: Some(HostFieldPolicy { readable: true }),
    });
    provider.host_fields.push(label.clone());
    let id = DefinitionId::root(identity.clone())
        .unwrap()
        .child(DefinitionKind::Function, "forward", 0)
        .unwrap();
    let player = Ty::host(hp.owner().clone());
    provider.native_declarations.push(NativeDeclaration {
        declaration: id.clone(),
        function: FnDecl {
            signature: FnSignatureCore {
                name: "forward".into(),
                params: vec![Param {
                    name: "player".into(),
                    ty: player.clone(),
                    mutable: false,
                }],
                generic_params: vec![],
                bounds: vec![],
                return_type: player,
            },
            implementation: CallableImplementation::Native(id),
            method_policy: Default::default(),
            host_policy: Some(HostCallPolicy {
                passing: vec![HostPassingStyle::Owned],
                effects: HostFunctionEffects {
                    may_trap: true,
                    ..Default::default()
                },
            }),
        },
        concrete_result: None,
        callable_requirements: vec![],
    });
    (provider, hp, label)
}

fn player_provider(identity: &ModuleIdentity) -> (ExecutableModule, HostFieldRef) {
    let player = DefinitionId::root(identity.clone())
        .unwrap()
        .child(DefinitionKind::HostType, "Player", 0)
        .unwrap();
    let field = HostFieldRef::new(player.child(DefinitionKind::Field, "hp", 0).unwrap()).unwrap();
    let schema = TypeDeclaration {
        declaration: player,
        definition: TypeDef {
            name: "Player".into(),
            kind: TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::HostRoot,
                reflection: HostReflectionPolicy::Metadata,
            }),
            generic_params: vec![],
            bounds: vec![],
            fields: vec![FieldDef {
                name: "hp".into(),
                ty: Ty::builtin(BuiltinType::I32),
                visibility: Visibility::Public,
                mutable: true,
                host_policy: Some(HostFieldPolicy { readable: true }),
            }],
            variants: vec![],
        },
    };
    let provider = ExecutableModule {
        identity: identity.clone(),
        native_declarations: vec![],
        native_storage: vec![],
        host_schemas: vec![schema],
        host_fields: vec![field.clone()],
    };
    (provider, field)
}
