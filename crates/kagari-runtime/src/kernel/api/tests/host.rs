use std::sync::Arc;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::declarations::{
    FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
    executable::ExecutableModule,
    host::{
        HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
    },
};
use kagari_source::source::SourceFile;
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};

use crate::kernel::{
    api::{engine::Engine, program::BindError},
    code::Bindings,
    host::{HostBindings, HostFault, HostFieldBinding},
    vm::{Fault, Limits},
};

use super::{compile_fixture, stripped};

const URI: &str = "compact-kernel-host.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-host.kgr");

#[test]
fn scoped_host_uses_bound_authority_and_cannot_be_boxed_or_cross_lineages() {
    let cancel = CancellationToken::default();
    let file = SourceFile::new(URI, SOURCE);
    let (provider, field) = player_provider(file.module_identity());
    let declaration = &provider.host_schemas[0];
    let draft = compile_fixture(file, Some(&provider), &cancel);

    let mut bindings = HostBindings::default();
    let player = bindings.install_type::<i32>(declaration.clone()).unwrap();
    bindings
        .bind_field(
            &field,
            HostFieldBinding::new(|hp: &i32| Ok(*hp))
                .with_setter(|_: &i32, next| Ok(move |hp: &mut i32| *hp = next)),
        )
        .unwrap();
    let engine = Engine::new(Bindings {
        host: Some(Arc::new(bindings)),
        ..Bindings::default()
    });
    let initial = engine
        .link(stripped(draft.clone(), &cancel), &cancel)
        .unwrap();
    let unrelated = engine.link(stripped(draft, &cancel), &cancel).unwrap();
    let update = initial
        .bind_scoped::<i32, (i32, i32), i32>("update", &player)
        .unwrap();
    assert!(matches!(
        initial.bind_scoped::<u32, (i32, i32), i32>("update", &player),
        Err(BindError::Host(HostFault::WrongRustType))
    ));
    let impostor = HostBindings::default()
        .install_type::<i32>(declaration.clone())
        .unwrap();
    assert!(matches!(
        initial.bind_scoped::<i32, (i32, i32), i32>("update", &impostor),
        Err(BindError::Host(HostFault::RegistryMismatch))
    ));

    let mut hp = 3;
    let mut foreign = unrelated.runtime(Limits::default());
    assert!(matches!(
        foreign.scope_host(&update, &mut hp, (7, 8), &cancel),
        Err(error) if matches!(error.fault, Fault::InvalidEntry) && error.location.is_none()
    ));
    assert_eq!(hp, 3);

    let shared = initial.into_shared();
    let mut runtime = shared.runtime(Limits::default());
    assert_eq!(
        runtime
            .scope_host(&update, &mut hp, (7, 8), &cancel)
            .unwrap(),
        8
    );
    assert_eq!(hp, 8);
    // The entry returns a scalar. Its intermediate interface must still reject
    // the scoped capability at boxing, rather than letting it escape to GC.
    let boxed = shared
        .bind_scoped::<i32, (), i32>("read_boxed", &player)
        .unwrap();
    let error = runtime
        .scope_host(&boxed, &mut hp, (), &cancel)
        .unwrap_err();
    assert!(matches!(
        error.fault,
        Fault::Host(HostFault::ScopedRetention)
    ));
    assert!(error.location.is_some());
    assert_eq!(hp, 8);
    assert_eq!(
        runtime
            .scope_host(&update, &mut hp, (11, 12), &cancel)
            .unwrap(),
        12
    );
    assert_eq!(hp, 12);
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
