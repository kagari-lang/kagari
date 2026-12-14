//! Runtime-owned Native data with typed Rust loans and shared identity.
use kagari::{
    HostPackage,
    engine::source::{SourceSession, prepare},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::declarations::{
    FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
    callable::{CallableImplementation, MethodPolicy},
    executable::ExecutableModule,
    native::NativeStorageLayout,
    reference::ReferenceAccess,
};
use kagari_runtime::{
    compact::{
        CompactProviders, ManagedType, MutableReceiver, NativeFault, NativeLoanFn, NativeRoot,
        NativeTarget, Parameter, SharedReceiver,
    },
    native_data,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::Ty,
};
use std::{slice, sync::Arc};

native_data! { struct Player { hp: i32 } }

impl ManagedType for Player {
    const TARGET: NativeTarget = NativeTarget::new("game", &["actors"], "Player");
}

struct Heal;

impl NativeLoanFn for Heal {
    type Receiver = MutableReceiver<Player>;
    type Args = (i32,);
    type Output = i32;

    fn call(
        cancel: &CancellationToken,
        player: &mut Player,
        (amount,): (i32,),
    ) -> Result<i32, NativeFault> {
        if cancel.check().is_err() {
            return Err(NativeFault::Failed("heal cancelled"));
        }
        player.hp = player
            .hp
            .checked_add(amount)
            .ok_or(NativeFault::Failed("health overflow"))?;
        Ok(player.hp)
    }
}

struct Inspect;

impl NativeLoanFn for Inspect {
    type Receiver = SharedReceiver<Player>;
    type Args = ();
    type Output = i32;

    fn call(_: &CancellationToken, player: &Player, (): ()) -> Result<i32, NativeFault> {
        Ok(player.hp)
    }
}

fn declarations(identity: ModuleIdentity) -> ExecutableModule {
    let root = DefinitionId::root(identity.clone()).unwrap();
    let player = root.child(DefinitionKind::NativeType, "Player", 0).unwrap();
    let methods = root.child(DefinitionKind::Impl, "", 0).unwrap();
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let method = |name: &str, access: ReferenceAccess, argument: Option<Param>| {
        let id = methods.child(DefinitionKind::Method, name, 0).unwrap();
        let receiver = Param {
            name: "self".into(),
            ty: NativeRoot::<Player>::ty(),
            mutable: false,
        };
        NativeDeclaration {
            declaration: id.clone(),
            function: FnDecl {
                signature: FnSignatureCore {
                    name: name.into(),
                    params: [receiver].into_iter().chain(argument).collect(),
                    generic_params: vec![],
                    bounds: vec![],
                    return_type: i32_ty.clone(),
                },
                implementation: CallableImplementation::Native(id),
                method_policy: MethodPolicy {
                    receiver_access: Some(access),
                },
                host_policy: None,
            },
            concrete_result: None,
            callable_requirements: vec![],
        }
    };
    ExecutableModule {
        identity,
        native_declarations: vec![
            method(
                "heal",
                ReferenceAccess::Mutable,
                Some(Param {
                    name: "amount".into(),
                    ty: i32_ty.clone(),
                    mutable: false,
                }),
            ),
            method("inspect", ReferenceAccess::Shared, None),
        ],
        native_storage: vec![TypeDeclaration {
            declaration: player,
            definition: TypeDef {
                name: "Player".into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        host_schemas: vec![],
        host_fields: vec![],
    }
}

fn main() {
    let cancel = CancellationToken::default();
    let owner = ModuleIdentity::new("game", ["actors"]).unwrap();
    let app = ModuleIdentity::root("scoped-host-client");
    let scopes = PackageEnvironment::new(
        [
            (owner.package().clone(), PackageScope::default()),
            (
                app.package().clone(),
                PackageScope {
                    dependency_aliases: [("game".into(), owner.package().clone())].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let provider_source = SourceFile::new_in_module(
        "memory://game/actors.kgr",
        include_str!("scoped_host/actors.kgr"),
        owner.clone(),
    )
    .unwrap();
    let provider_source =
        SourceSnapshot::single_file(Arc::new(provider_source)).with_packages(scopes.clone());
    let provider = declarations(owner);
    let source = SourceSession::core(None, &cancel)
        .unwrap()
        .with_providers(provider_source, vec![provider.clone()], &cancel)
        .unwrap();
    let client = SourceFile::new_in_module(
        "memory://scoped-host.kgr",
        include_str!("../../../examples/scoped-host.kgr"),
        app,
    )
    .unwrap();
    let entry = client.id();
    let client = SourceSnapshot::single_file(Arc::new(client)).with_packages(scopes);
    let checked = source.compile_snapshot(client, entry, &cancel).unwrap();
    let verified = prepare(&checked, &Default::default()).unwrap();
    let core = CompactProviders::core(&cancel).unwrap();
    let (engine, ()) =
        HostPackage::install_with_providers(core, slice::from_ref(&provider), &cancel, |package| {
            package.bind_native_storage::<Player>(&provider.native_storage[0].declaration)?;
            package.bind_native_loan::<Heal>(&provider.native_declarations[0].declaration)?;
            package.bind_native_loan::<Inspect>(&provider.native_declarations[1].declaration)
        })
        .unwrap();

    let program = engine.link(verified, &cancel).unwrap();
    let heal = program.bind::<(NativeRoot<Player>,), i32>("owned").unwrap();
    let inspect = program
        .bind::<(NativeRoot<Player>,), i32>("inspect")
        .unwrap();
    let mut actor = program.runtime(Default::default());
    let player = actor.root_native(Player { hp: 60 }, &cancel).unwrap();
    let owned_hp = actor.call_with_cancel(heal, (&player,), &cancel).unwrap();
    assert_eq!(owned_hp, 70);
    assert_eq!(actor.read_native(&player, |data| data.hp).unwrap(), 70);
    actor.edit_native(&player, |data| data.hp += 1).unwrap();
    let alias_hp = actor
        .call_with_cancel(inspect, (&player,), &cancel)
        .unwrap();
    assert_eq!(alias_hp, 71);
    println!("opaque hp after script heal={owned_hp}");
    println!("opaque hp after Rust edit={alias_hp}");
}
