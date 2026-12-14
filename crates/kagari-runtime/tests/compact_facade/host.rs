use std::slice;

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
    CompactProviders, Host, HostCtx, HostDeclaration, HostFault, HostFn, HostOutput, HostPackage,
    HostRoot, InstallError, NativeFault, NativeRef, RuntimeLimits, StringRoot,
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

#[derive(HostType)]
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

#[test]
fn derived_host_fields_execute_through_the_compact_package() {
    let cancel = CancellationToken::default();
    let file = SourceFile::new(DERIVED_URI, DERIVED_SOURCE);
    let (provider, hp, _) = derived_provider(file.module_identity());
    let (engine, schema) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        slice::from_ref(&provider),
        &cancel,
        |package| {
            let schema = package.bind_derived::<RustPlayer>(hp.owner())?;
            package.bind_host_native::<Forward>(&provider.native_declarations[0].declaration)?;
            Ok(schema)
        },
    )
    .unwrap();
    let draft = compile_fixture(file, Some(&provider), &[], &cancel);
    let program = engine
        .link(stripped_product(draft, &cancel), &cancel)
        .unwrap();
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
    assert_eq!(runtime.string(&label).unwrap(), "keeper 🦀");
    assert_eq!(
        runtime
            .scope_host_with_cancel(&update, &mut player, (-17,), &cancel)
            .unwrap(),
        -17
    );
    assert_eq!(player.hp, -17);
    assert_eq!(player.internal, [1, 2]);

    let root = runtime.register_host::<Player, _>(&schema, player).unwrap();
    let set = shared
        .bind::<(HostRoot<Player>, i32), i32>("update")
        .unwrap();
    let old = runtime.root_host(&root).unwrap();
    let retained = shared
        .bind::<(HostRoot<Player>,), HostRoot<Player>>("retained")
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
        .register_host::<Player, _>(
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
