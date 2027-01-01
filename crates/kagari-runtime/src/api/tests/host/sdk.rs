use std::sync::Arc;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_derive::HostType;
use kagari_source::source::SourceFile;

use crate::{
    api::{
        engine::registration::{HostPackage, InstallError},
        program::BindError,
        runtime::conversion::Output,
        value::{Declared, HostRoot},
    },
    heap::GcError,
    host::{HostFault, HostType},
    native::binding::host::HostDeclaration,
    vm::{Fault, RuntimeLimits, Value, Vm},
};

use super::{SOURCE, URI, compile_fixture, player_provider, stripped};

#[derive(HostType)]
struct Player {
    hp: i32,
}

impl HostDeclaration for Player {
    fn declaration() -> DefinitionId {
        player_provider(&ModuleIdentity::root("other"))
            .1
            .owner()
            .clone()
    }
}

#[test]
fn sdk_identity_is_independent_of_declared_and_low_level_payload_bindings() {
    let cancel = CancellationToken::default();
    let file = SourceFile::new(URI, SOURCE);
    let (sdk, field) = player_provider(file.module_identity());
    let (other, other_field) = player_provider(Player::declaration().module());
    let (mut raw, raw_field) = player_provider(&ModuleIdentity::root("raw"));
    raw.host_fields.clear();
    let modules = [sdk, other, raw];
    let (engine, declared) = HostPackage::install(&modules, &cancel, |package| {
        package.bind_type::<Player>(raw_field.owner())?;
        package.bind_sdk_host_fields(field.owner(), Player::host_fields())?;
        package.bind_derived::<Player>(other_field.owner())
    })
    .unwrap();
    let draft = compile_fixture(file, Some(&modules[0]), &[], &cancel);
    let shared = engine
        .link(stripped(draft, &cancel), &cancel)
        .unwrap()
        .into_shared();
    let read = shared.bind::<(HostRoot<Player>,), i32>("read").unwrap();
    assert!(matches!(
        shared.bind::<(HostRoot<Player, Declared>,), i32>("read"),
        Err(BindError::Signature)
    ));
    let mut actor = shared.runtime(RuntimeLimits::default());
    let registration = actor.register_host(Player { hp: 19 }).unwrap();
    let player = actor.root_host(&registration).unwrap();
    assert_eq!(actor.call(read, (&player,)).unwrap(), 19);
    let other = actor
        .register_host_as::<Player, _>(&declared, Player { hp: 27 })
        .unwrap();
    let other_root: HostRoot<Player, Declared> = actor.root_host(&other).unwrap();
    assert_eq!(other_root.root.ty(), declared.ty());
    actor.remove_host(&other).unwrap();

    let image = shared.patch_base().0.revision;
    let sdk = image
        .host_bindings()
        .unwrap()
        .sdk_schema::<Player>()
        .unwrap();
    assert_eq!(player.root.ty(), sdk.ty());
    let owners = Arc::strong_count(sdk);
    actor
        .edit_host(&registration, |p| {
            assert_eq!(Arc::strong_count(sdk), owners);
            p.hp += 1;
        })
        .unwrap();
    assert_eq!(
        actor
            .read_host(&registration, |p| (p.hp, Arc::strong_count(sdk)))
            .unwrap(),
        (20, owners)
    );

    // Even a rooted proxy with the same Rust payload cannot substitute another
    // declaration, and a valid read-only alias cannot become a writable SDK root.
    let mut vm = Vm::dedicated(image.clone(), RuntimeLimits::default());
    let handle = vm.insert_host(&declared, Player { hp: 2 }).unwrap();
    let wrong = vm.host_root(handle, declared.ty()).unwrap();
    assert!(matches!(
        HostRoot::<Player>::finish(Value::Ref(wrong), &mut vm, &cancel),
        Err(Fault::Host(HostFault::SchemaMismatch))
    ));
    let schema = vm.sdk_host_schema::<Player>().unwrap().clone();
    let handle = vm.insert_host(&schema, Player { hp: 3 }).unwrap();
    let readonly = vm.host_root(handle.readonly(), schema.ty()).unwrap();
    assert!(matches!(
        HostRoot::<Player>::finish(Value::Ref(readonly), &mut vm, &cancel),
        Err(Fault::Host(HostFault::Readonly))
    ));
    let value = Value::Ref(vm.host_root(handle, schema.ty()).unwrap());
    let mut sibling = Vm::dedicated(image, RuntimeLimits::default());
    assert!(matches!(
        HostRoot::<Player>::finish(value.clone(), &mut sibling, &cancel),
        Err(Fault::Heap(GcError::InvalidSlot))
    ));
    vm.remove_host(handle).unwrap();
    assert!(matches!(
        HostRoot::<Player>::finish(value, &mut vm, &cancel),
        Err(Fault::Host(HostFault::StaleHandle))
    ));
}

#[test]
fn duplicate_sdk_payload_does_not_install_the_rejected_declaration() {
    let cancel = CancellationToken::default();
    let (first, a) = player_provider(&ModuleIdentity::root("first"));
    let (second, b) = player_provider(&ModuleIdentity::root("second"));
    let result = HostPackage::install(&[first, second], &cancel, |package| {
        package.bind_sdk_host_fields(a.owner(), Player::host_fields())?;
        assert!(matches!(
            package.bind_sdk_host_fields(b.owner(), Player::host_fields()),
            Err(InstallError::Host { declaration, source: HostFault::DuplicateSchema })
                if &declaration == b.owner()
        ));
        Ok(())
    });
    assert!(matches!(
        result,
        Err(InstallError::Host { declaration, source: HostFault::MissingSchema })
            if &declaration == b.owner()
    ));
}
