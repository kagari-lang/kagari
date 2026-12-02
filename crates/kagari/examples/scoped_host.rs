//! Runtime-owned Opaque payloads use checked Rust loans and retain shared identity.
#[path = "support/authored.rs"]
mod authored;

use kagari::{
    context::ExecutionContext,
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source_bindings::{NativeBindings, NativeCallableContract, NativeTarget},
    },
};
use kagari_common::identity::metadata::DefinitionMetadata;
use kagari_runtime::{
    error::RuntimeError,
    native::{
        assembly::authoring::PendingBinding,
        payload::Opaque,
        storage::NativeStorage,
        typed::{NativeContext, loans::LoanContext},
    },
};
use kagari_source::package::PackageEnvironment;
use kagari_types::reference::ReferenceAccess;

kagari_runtime::native_data! { struct Player { hp: i32 } }

fn bind_actors(declaration: &ModuleDecl) -> NativeBindings<'_> {
    let mut bindings = NativeBindings::new(declaration);
    bindings
        .bind_storage("Player", NativeStorage::data::<Player>())
        .unwrap();
    let heal = PendingBinding::implementation(
        |cx: &mut LoanContext<'_>, (player, amount): (&mut Player, i32)| {
            cx.poll()?;
            player.hp += amount;
            Ok(player.hp)
        },
    );
    let inspect =
        PendingBinding::implementation(|_: &mut LoanContext<'_>, (player,): (&Player,)| {
            Ok(player.hp)
        });
    for (method, receiver_access, adapter) in [
        ("heal", ReferenceAccess::Mutable, heal),
        ("inspect", ReferenceAccess::Shared, inspect),
    ] {
        bindings
            .bind_contract(
                NativeTarget::ImplMethod {
                    header: "impl Player",
                    method,
                },
                move |signature, _| {
                    DefinitionMetadata::checked(
                        signature.definitions().clone(),
                        NativeCallableContract {
                            receiver_access: Some(receiver_access),
                            ..Default::default()
                        },
                        &Default::default(),
                    )
                    .map_err(|error| RuntimeError::metadata_conflict(error.to_string()))
                },
                adapter,
            )
            .unwrap();
    }
    bindings
}

fn main() {
    let cancel = Default::default();
    let actors = authored::module("game", &["actors"]);
    let declarations =
        [
            ModuleDecl::from_source(actors.clone(), include_str!("scoped_host/actors.kgr"))
                .unwrap(),
        ];
    let mut builder = KagariEngine::builder().unwrap();
    builder
        .install_standard_and_providers(
            None,
            &declarations,
            PackageEnvironment::new([(actors.package().clone(), Default::default())].into())
                .unwrap(),
            vec![bind_actors(&declarations[0])],
            Default::default(),
            &cancel,
        )
        .unwrap();
    let engine = builder.build().unwrap();
    let client = authored::module("scoped-host-client", &[]);
    let packages = PackageEnvironment::new(
        [
            (actors.package().clone(), Default::default()),
            (
                client.package().clone(),
                authored::depends_on([("game", actors.package())]),
            ),
        ]
        .into(),
    )
    .unwrap();
    let (source, file) = authored::capture(
        &client,
        include_str!("../../../examples/scoped-host.kgr"),
        &declarations,
        packages,
        &cancel,
    )
    .unwrap();
    let source = engine
        .prepare_snapshot(source, [client.package()], &cancel)
        .unwrap();
    let checked = engine.compile_snapshot(source, file, &cancel).unwrap();
    let program = engine.prepare(&checked, Default::default()).unwrap();

    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded = runtime
        .load_program(program.program(), Default::default())
        .unwrap();
    let selected = runtime.select_program(&loaded).unwrap();
    let provider = engine
        .native_installation()
        .executable_modules()
        .iter()
        .find(|module| module.records().identity == actors)
        .unwrap();
    let player = provider
        .records()
        .native_storage
        .iter()
        .find(|entry| entry.definition.name == "Player")
        .unwrap();
    let descriptor = runtime
        .bind_native_type_declaration::<Player>(
            &loaded.root(),
            player.declaration,
            provider.definitions(),
            &[],
        )
        .unwrap();
    let owned: Opaque<Player> = descriptor
        .create(
            &mut NativeContext::new(&mut runtime, &selected).unwrap(),
            Player { hp: 60 },
        )
        .unwrap();
    let owned_hp: i32 = runtime
        .execute_typed(&loaded, "owned", (owned.clone(),), &context)
        .unwrap();
    assert_eq!(owned_hp, 70);
    let alias = owned.clone();
    {
        let mut cx = NativeContext::new(&mut runtime, &selected).unwrap();
        assert_eq!(owned.read(&mut cx, |player| Ok(player.hp)).unwrap(), 70);
        owned
            .edit(&mut cx, |player| {
                player.hp += 1;
                Ok(())
            })
            .unwrap();
    }
    let alias_hp: i32 = runtime
        .execute_typed(&loaded, "inspect", (alias,), &context)
        .unwrap();
    assert_eq!(alias_hp, 71);
    println!("opaque hp after script heal={owned_hp}");
    println!("opaque alias hp after Rust edit={alias_hp}");
}
