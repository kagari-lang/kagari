//! Derived records treat opaque Native handles as identity-preserving fields.

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_derive::KagariValue;
use kagari_exec::declarations::{
    TypeDeclaration, TypeDef, TypeDefKind, executable::ExecutableModule,
    native::NativeStorageLayout,
};
use kagari_runtime::compact::{
    InstallError, ManagedType, NamedRecord, NativeRoot, NativeTarget, Parameter, RecordSchema,
    RuntimeLimits, StringRoot, ValueRoot,
};

use super::{declaration, install, product};

kagari_runtime::native_data! { struct GameConfig { power: i32 } }
kagari_runtime::native_data! { struct WrongConfig { power: i32 } }

impl ManagedType for GameConfig {
    const TARGET: NativeTarget = NativeTarget::new("game", &["mixed"], "GameConfig");
}

impl ManagedType for WrongConfig {
    const TARGET: NativeTarget = NativeTarget::new("game", &["mixed"], "WrongConfig");
}

#[derive(KagariValue)]
#[kagari(name = "Input")]
struct BattleInput {
    label: String,
    config: NativeRoot<GameConfig>,
}

struct InputSchema;

impl RecordSchema for InputSchema {
    fn declaration() -> DefinitionId {
        declaration("mixed", DefinitionKind::Struct, "Input")
    }
}

fn provider() -> ExecutableModule {
    let declaration = declaration("mixed", DefinitionKind::NativeType, "GameConfig");
    ExecutableModule {
        identity: declaration.module().clone(),
        native_declarations: Vec::new(),
        host_schemas: Vec::new(),
        host_fields: Vec::new(),
        native_storage: vec![TypeDeclaration {
            declaration,
            definition: TypeDef {
                name: "GameConfig".into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: Vec::new(),
                bounds: Vec::new(),
                fields: Vec::new(),
                variants: Vec::new(),
            },
        }],
    }
}

#[test]
fn derived_mixed_record_keeps_opaque_identity_and_owned_data_capabilities() {
    let cancel = CancellationToken::default();
    let provider = provider();
    let engine = install(Some(&provider), &cancel, |package| {
        package.bind_native_storage::<GameConfig>(&provider.native_storage[0].declaration)?;
        package.bind_derived_record::<InputSchema, BattleInput>()
    })
    .unwrap();
    let verified = product(
        "mixed",
        include_str!("fixtures/native/schema-mixed-provider.kgr"),
        include_str!("fixtures/native/schema_mixed.kgr"),
        Some(&provider),
        &cancel,
    );
    let program = engine.link(verified, &cancel).unwrap();
    let inspect = program
        .bind::<(ValueRoot<NamedRecord<InputSchema, BattleInput>>,), StringRoot>("inspect")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 4096,
        ..Default::default()
    });
    let config = actor.root_native(GameConfig { power: 7 }).unwrap();
    let root = actor
        .encode_value(
            NamedRecord::new(BattleInput {
                label: "initial".into(),
                config,
            }),
            Default::default(),
            &cancel,
        )
        .unwrap();
    let mut decoded = actor
        .decode_value(&root, Default::default(), &cancel)
        .unwrap()
        .0;
    decoded.label = "Rust snapshot".into();
    actor
        .edit_native(&decoded.config, |config| config.power = 12)
        .unwrap();
    for _ in 0..256 {
        actor
            .root_string_with_cancel("force the managed heap to collect", &cancel)
            .unwrap();
    }
    let again = actor
        .decode_value(&root, Default::default(), &cancel)
        .unwrap()
        .0;
    let script = actor.call_with_cancel(inspect, (&root,), &cancel).unwrap();
    assert_eq!(actor.borrow(&script).unwrap(), "initial");
    assert_eq!(again.label, "initial");
    assert_eq!(
        actor
            .read_native(&again.config, |config| config.power)
            .unwrap(),
        12
    );
}

#[test]
fn mismatched_native_storage_identity_does_not_publish_a_registration() {
    let cancel = CancellationToken::default();
    let provider = provider();
    let id = &provider.native_storage[0].declaration;
    assert_ne!(
        NativeRoot::<WrongConfig>::ty(),
        NativeRoot::<GameConfig>::ty()
    );
    let result = install(Some(&provider), &cancel, |package| {
        package.bind_native_storage::<WrongConfig>(id)
    });
    assert!(
        matches!(result, Err(InstallError::NativeStorage { declaration, .. }) if declaration == *id)
    );
    assert!(
        install(Some(&provider), &cancel, |package| package
            .bind_native_storage::<GameConfig>(id))
        .is_ok()
    );
}
