//! A fixed nominal DTO crosses the SDK boundary; the map stays in script.
use kagari::engine::source::{SourceSession, export};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_derive::KagariSchema;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::{
    compact::{
        DtoRoot, DtoSchema, ExecutionError, HostPackage, Program, ReflectionAccessError, Runtime,
        SerdeDto,
    },
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;
use serde::{Deserialize, Serialize, Serializer, ser::SerializeStruct};

const URI: &str = "memory://compact-map-entry-dto.kgr";

#[derive(Debug, PartialEq, Serialize, Deserialize, KagariSchema)]
struct MapEntry {
    key: i32,
    value: String,
}

struct EntrySchema;

type OptionalEntry = DtoRoot<Option<SerdeDto<EntrySchema, MapEntry>>>;

impl DtoSchema for EntrySchema {
    fn declaration() -> DefinitionId {
        DefinitionId::root(ModuleIdentity::single_file(URI))
            .unwrap()
            .child(DefinitionKind::Struct, "MapEntry", 0)
            .unwrap()
    }
}

#[derive(Serialize)]
struct MalformedEntry {
    key: i32,
    #[serde(rename = "unexpected")]
    value: &'static str,
}

struct CancelledEntry {
    key: i32,
    cancel: CancellationToken,
}

impl Serialize for CancelledEntry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut entry = serializer.serialize_struct("MapEntry", 2)?;
        entry.serialize_field("key", &self.key)?;
        // Cancel after the first valid member, without relying on thread timing.
        self.cancel.cancel();
        entry.serialize_field("value", "cancelled update")?;
        entry.end()
    }
}

fn write_entry<T: Serialize + 'static>(
    program: &Program,
    actor: &mut Runtime,
    entry: T,
    cancel: &CancellationToken,
) -> Result<(), ExecutionError> {
    let write = program
        .bind::<(DtoRoot<SerdeDto<EntrySchema, T>>,), ()>("write_entry")
        .unwrap();
    let entry = actor.encode_dto(SerdeDto::new(entry), Default::default(), cancel)?;
    actor.call_with_cancel(write, (&entry,), cancel)
}

#[test]
fn single_map_entry_roundtrips_as_a_checked_dto_without_source() {
    let cancel = CancellationToken::default();
    let bytes = {
        let session = SourceSession::standard(None, &cancel).unwrap();
        let checked = session
            .compile_source(SourceFile::new(
                URI,
                include_str!("../fixtures/compact-map-entry-dto.kgr"),
            ))
            .unwrap();
        export(&checked, Default::default())
            .unwrap()
            .to_bytes(&cancel)
            .unwrap()
    };
    let (product, source) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let providers = portable::installation(Default::default(), &cancel).unwrap();
    let (engine, ()) = HostPackage::install_with_providers(providers, &[], &cancel, |package| {
        package.bind_derived_dto::<EntrySchema, MapEntry>()
    })
    .unwrap();
    let program = engine.link(product, &cancel).unwrap();
    let read = program.bind::<(i32,), OptionalEntry>("read_entry").unwrap();
    let count = program.bind::<(), u64>("entry_count").unwrap();
    let mut actor = program.runtime(Default::default());

    const KEY: i32 = 7;
    let expected = || MapEntry {
        key: KEY,
        value: "original".into(),
    };
    let assert_contents = |actor: &mut Runtime| {
        assert_eq!(actor.call_with_cancel(count, (), &cancel).unwrap(), 1);
        let entry = actor.call_with_cancel(read, (KEY,), &cancel).unwrap();
        let entry = actor
            .decode_dto(&entry, Default::default(), &cancel)
            .unwrap();
        assert_eq!(entry.map(|entry| entry.0), Some(expected()));
    };

    write_entry(&program, &mut actor, expected(), &cancel).unwrap();
    assert_contents(&mut actor);

    // A direct carrier may share the payload pointer. Reflection must still
    // require the declared enum and keep the payload rooted through the field.
    let make = program
        .bind_struct::<()>("empty_slot", "Slot", &[])
        .unwrap();
    let slot = actor.call_struct(&make, (), &cancel).unwrap();
    let entry = actor.call_with_cancel(read, (KEY,), &cancel).unwrap();
    actor
        .reflect_set_field::<OptionalEntry>(&slot, "current", &entry, &cancel)
        .unwrap();
    drop(entry);
    assert!(matches!(
        actor.reflect_get_field::<DtoRoot<SerdeDto<EntrySchema, MapEntry>>>(
            &slot, "current", &cancel
        ),
        Err(ReflectionAccessError::Type)
    ));
    let value = actor
        .reflect_get_field::<OptionalEntry>(&slot, "current", &cancel)
        .unwrap();
    drop(slot);
    let decoded = actor
        .decode_dto(&value, Default::default(), &cancel)
        .unwrap();
    assert_eq!(decoded.map(|entry| entry.0), Some(expected()));

    let error = write_entry(
        &program,
        &mut actor,
        MalformedEntry {
            key: KEY,
            value: "malformed update",
        },
        &cancel,
    )
    .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
    assert!(
        error.to_string().contains("unknown struct field"),
        "{error}"
    );
    assert_contents(&mut actor);

    let cancelled = CancellationToken::default();
    let result = actor.encode_dto(
        SerdeDto::<EntrySchema, _>::new(CancelledEntry {
            key: KEY,
            cancel: cancelled.clone(),
        }),
        Default::default(),
        &cancelled,
    );
    assert_contents(&mut actor);
    if EXECUTION_CANCELLATION {
        assert_eq!(
            result
                .err()
                .expect("cancelled encoding produced a DTO root")
                .kind(),
            RuntimeErrorKind::Cancelled
        );
    } else {
        let entry = result.expect("disabled cancellation must allow the finite encoding");
        let write = program
            .bind::<(DtoRoot<SerdeDto<EntrySchema, CancelledEntry>>,), ()>("write_entry")
            .unwrap();
        actor.call_with_cancel(write, (&entry,), &cancel).unwrap();
        let entry = actor.call_with_cancel(read, (KEY,), &cancel).unwrap();
        let entry = actor
            .decode_dto(&entry, Default::default(), &cancel)
            .unwrap();
        assert_eq!(
            entry.map(|entry| entry.0),
            Some(MapEntry {
                key: KEY,
                value: "cancelled update".into()
            })
        );
    }
    assert!(cancelled.check().is_err());
}
