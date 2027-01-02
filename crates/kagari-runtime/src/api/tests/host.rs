#[cfg(all(feature = "debugger", not(target_family = "wasm")))]
mod debugger;
mod sdk;

use std::{slice, sync::Arc};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_exec::declarations::{
    FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
    executable::ExecutableModule,
    host::{
        HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
    },
};
use kagari_source::source::SourceFile;
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};

use crate::{
    api::{
        engine::registration::{HostPackage, InstallError},
        program::BindError,
        value::{Declared, HostRoot},
    },
    code::reflection::TypeMetadataError,
    host::{HostFault, HostFieldBinding},
    native::{binding::host::HostDeclaration, bundled::CompactProviders},
    vm::{Fault, RuntimeLimits, driver::DriveStatus},
};

use super::{compile_fixture, stripped};

const URI: &str = "compact-kernel-host.kgr";
const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-host.kgr");

#[test]
fn scoped_host_can_dispatch_through_a_box_but_cannot_cross_lineages() {
    let cancel = CancellationToken::default();
    let file = SourceFile::new(URI, SOURCE);
    let (provider, field) = player_provider(file.module_identity());
    let (engine, player) = HostPackage::install(slice::from_ref(&provider), &cancel, |package| {
        let player = package.bind_type::<i32>(field.owner())?;
        package.bind_field(&field, hp_adapter())?;
        Ok(player)
    })
    .unwrap();

    // Link the product compiled with Hidden against the Metadata installation.
    // Binding must use the installed schema, and public script struct reflection
    // must not expose the Host payload as a script struct.
    let mut different = provider.clone();
    let TypeDefKind::Host(policy) = &mut different.host_schemas[0].definition.kind else {
        unreachable!();
    };
    policy.reflection = HostReflectionPolicy::Hidden;
    let draft = compile_fixture(SourceFile::new(URI, SOURCE), Some(&different), &[], &cancel);
    let claimed = CompactArtifact::from_verified(stripped(draft, &cancel), &cancel).unwrap();

    let draft = compile_fixture(file, Some(&provider), &[], &cancel);
    let plain = CompactArtifact::from_verified(stripped(draft, &cancel), &cancel).unwrap();
    assert_eq!(
        claimed.executable_fingerprint(&cancel).unwrap(),
        plain.executable_fingerprint(&cancel).unwrap()
    );
    let initial = engine.link(claimed.into_parts().0, &cancel).unwrap();
    let unrelated = engine.link(plain.into_parts().0, &cancel).unwrap();
    drop(engine);
    let update = initial
        .bind_scoped_from_signature::<i32, (i32, i32), i32>("update")
        .unwrap();
    assert!(Arc::ptr_eq(&update.schema, &player));
    assert_eq!(
        initial.public_type("Player", &[]),
        Err(TypeMetadataError::NotStruct)
    );
    assert!(matches!(
        initial.bind_scoped_from_signature::<u32, (i32, i32), i32>("update"),
        Err(BindError::Host(HostFault::WrongRustType))
    ));
    let (_, impostor) = HostPackage::install(slice::from_ref(&provider), &cancel, |package| {
        let player = package.bind_type::<i32>(field.owner())?;
        package.bind_field(&field, hp_adapter())?;
        Ok(player)
    })
    .unwrap();
    assert!(matches!(
        initial.bind_scoped::<i32, (i32, i32), i32>("update", &impostor),
        Err(BindError::Host(HostFault::RegistryMismatch))
    ));

    let mut hp = 3;
    let mut foreign = unrelated.runtime(RuntimeLimits::default());
    assert!(matches!(
        foreign.scope_host_with_cancel(&update, &mut hp, (7, 8), &cancel),
        Err(error) if matches!(error.fault, Fault::InvalidHandle) && error.location.is_none()
    ));
    assert_eq!(hp, 3);

    let shared = initial.into_shared();
    let mut runtime = shared.runtime(RuntimeLimits::default());
    assert_eq!(
        runtime
            .scope_host_with_cancel(&update, &mut hp, (7, 8), &cancel)
            .unwrap(),
        8
    );
    assert_eq!(hp, 8);

    let boxed = shared
        .bind_scoped::<i32, (), i32>("read_boxed", &player)
        .unwrap();
    assert_eq!(
        runtime
            .scope_host_with_cancel(&boxed, &mut hp, (), &cancel)
            .unwrap(),
        8
    );
    assert_eq!(hp, 8);
    assert_eq!(
        runtime
            .scope_host_with_cancel(&update, &mut hp, (11, 12), &cancel)
            .unwrap(),
        12
    );
    assert_eq!(hp, 12);
}

#[test]
fn host_outcome_validates_at_publication_not_when_cloning_the_lease() {
    const FILE: &str = "compact-kernel-host-retention.kgr";

    struct Player;

    type PlayerRoot = HostRoot<Player, Declared>;

    impl HostDeclaration for Player {
        fn declaration() -> DefinitionId {
            DefinitionId::root(SourceFile::new(FILE, "").module_identity().clone())
                .unwrap()
                .child(DefinitionKind::HostType, "Player", 0)
                .unwrap()
        }
    }

    let cancel = CancellationToken::default();
    let file = SourceFile::new(
        FILE,
        include_str!("../../../tests/fixtures/compact-kernel-host-retention.kgr"),
    );
    let (provider, field) = player_provider(file.module_identity());
    let (engine, schema) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        slice::from_ref(&provider),
        &cancel,
        |package| {
            let schema = package.bind_type::<i32>(field.owner())?;
            package.bind_field(&field, hp_adapter())?;
            Ok(schema)
        },
    )
    .unwrap();
    let draft = compile_fixture(file, Some(&provider), &[], &cancel);
    let program = engine.link(stripped(draft, &cancel), &cancel).unwrap();
    let bind = || {
        program
            .bind_async::<(PlayerRoot,), PlayerRoot>("return_player")
            .unwrap()
    };
    let mut actor = program.runtime(RuntimeLimits::default());
    let registration = actor
        .register_host_as::<Player, _>(&schema, 11_i32)
        .unwrap();
    let root = actor.root_host(&registration).unwrap();
    let first = actor.submit(bind(), (&root,)).unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    let cached = first.outcome().unwrap();
    let alias = cached.result().unwrap();
    let second = actor.submit(bind(), (&alias,)).unwrap();
    actor.remove_host(&registration).unwrap();
    actor.collect_idle().unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert!(matches!(second.outcome().unwrap().result(), Err(error)
        if matches!(error.fault, Fault::Host(HostFault::StaleHandle)) && error.location.is_some()));
    let stale = cached.result().unwrap();
    assert!(matches!(actor.submit(bind(), (&stale,)), Err(error)
        if matches!(error.fault, Fault::Host(HostFault::StaleHandle))));
}

#[test]
fn package_requires_the_authorized_host_field_slots_to_be_filled() {
    let cancel = CancellationToken::default();
    let file = SourceFile::new(URI, SOURCE);
    let (mut provider, field) = player_provider(file.module_identity());
    assert!(matches!(
        HostPackage::install(slice::from_ref(&provider), &cancel, |package| {
            package.bind_type::<i32>(field.owner())?;
            Ok(())
        }),
        Err(InstallError::Host { declaration, source: HostFault::MissingFieldBinding })
            if &declaration == field.field()
    ));

    // A readable field still exists in the authorized schema, but without a
    // binding slot registration must not turn it into an executable field.
    provider.host_fields.clear();
    assert!(matches!(
        HostPackage::install(slice::from_ref(&provider), &cancel, |package| {
            package.bind_type::<i32>(field.owner())?;
            package.bind_field(&field, hp_adapter())
        }),
        Err(InstallError::Undeclared(declaration)) if &declaration == field.field()
    ));
}

fn hp_adapter() -> HostFieldBinding<i32, i32> {
    HostFieldBinding::new(|hp: &i32| Ok(*hp))
        .with_setter(|_, next| Ok(move |hp: &mut i32| *hp = next))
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
