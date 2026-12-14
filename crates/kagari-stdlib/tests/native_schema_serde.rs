//! Serde executes its representation against admitted source-free DTO schemas.

mod snapshot;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_derive::KagariSchema;
use kagari_runtime::{
    compact::{
        ConversionLimits, DtoDecode, DtoEncode, DtoRoot, DtoSchema, Program, RuntimeLimits,
        SerdeDto,
    },
    error::RuntimeErrorKind,
};
use serde::{Deserialize, Serialize, Serializer, ser::SerializeStruct};

use super::{declaration, install, product};

const PROVIDER: &str = include_str!("fixtures/native/serde-provider.kgr");

#[derive(Default, Debug, PartialEq)]
struct LocalState;

#[derive(Debug, PartialEq, Serialize, Deserialize, KagariSchema)]
#[serde(rename = "Request", rename_all = "camelCase")]
struct Input {
    target_id: i64,
    #[serde(rename = "power")]
    damage: i32,
    nested: (Choice, Choice, Choice, Choice, Choice),
    maybe: Option<String>,
    result: Result<(bool, usize, isize), String>,
    #[serde(skip)]
    local: LocalState,
    #[serde(default)]
    label: String,
}

#[derive(Debug, PartialEq, Serialize, Deserialize, KagariSchema)]
#[serde(rename_all = "snake_case")]
enum Choice {
    NoData,
    OneValue(i16),
    PairValues(String, u32),
    SkippedPayload(#[serde(skip)] LocalState),
    PartialPayload(i8, #[serde(skip)] LocalState, f32),
}

struct InputSchema;

impl DtoSchema for InputSchema {
    fn declaration() -> DefinitionId {
        declaration("serde", DefinitionKind::Struct, "Request")
    }
}

#[derive(Deserialize, KagariSchema)]
struct Transformed {
    value: i32,
}

impl Serialize for Transformed {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut record = serializer.serialize_struct("Transformed", 1)?;
        record.serialize_field("value", &(self.value * 2))?;
        record.end()
    }
}

struct TransformSchema;

impl DtoSchema for TransformSchema {
    fn declaration() -> DefinitionId {
        declaration("serde", DefinitionKind::Struct, "Transformed")
    }
}

fn fixture(cancel: &CancellationToken) -> Program {
    let engine = install(None, cancel, |package| {
        package.bind_derived_dto::<InputSchema, Input>()?;
        package.bind_derived_dto::<TransformSchema, Transformed>()?;
        package.bind_derived_dto::<CharSchema, Chars>()
    })
    .unwrap();
    let client = include_str!("fixtures/native/serde_request.kgr");
    engine
        .link(product("serde", PROVIDER, client, None, cancel), cancel)
        .unwrap()
}

fn request(
    maybe: Option<String>,
    result: Result<(bool, usize, isize), String>,
    nested: (Choice, Choice, Choice, Choice, Choice),
) -> Input {
    Input {
        target_id: 8,
        damage: 20,
        nested,
        maybe,
        result,
        local: LocalState,
        label: "label".into(),
    }
}

fn variants() -> (Choice, Choice, Choice, Choice, Choice) {
    (
        Choice::NoData,
        Choice::OneValue(-9),
        Choice::PairValues("pair".into(), u32::MAX),
        Choice::SkippedPayload(LocalState),
        Choice::PartialPayload(7, LocalState, 3.5),
    )
}

#[test]
fn serde_checks_renamed_fields_skipped_members_and_all_variant_shapes() {
    type Value = SerdeDto<InputSchema, Input>;

    let cancel = CancellationToken::default();
    let program = fixture(&cancel);
    let inspect = program.bind::<(DtoRoot<Value>,), i32>("inspect").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 4096,
        ..Default::default()
    });
    for input in [
        request(
            Some("target".into()),
            Ok((true, usize::MAX, isize::MIN)),
            variants(),
        ),
        request(
            None,
            Err("business failure".into()),
            (
                Choice::NoData,
                Choice::NoData,
                Choice::NoData,
                Choice::NoData,
                Choice::NoData,
            ),
        ),
    ] {
        let root = actor
            .encode_dto(Value::new(input), Default::default(), &cancel)
            .unwrap();
        let decoded = actor
            .decode_dto(&root, Default::default(), &cancel)
            .unwrap()
            .0;
        assert_eq!(
            actor.call_with_cancel(inspect, (&root,), &cancel).unwrap(),
            20
        );
        assert_eq!(decoded.target_id, 8);
        assert_eq!(decoded.damage, 20);
        assert_eq!(decoded.local, LocalState);
        let copy = actor
            .encode_dto(Value::new(decoded), Default::default(), &cancel)
            .unwrap();
        let original = actor
            .decode_dto(&root, Default::default(), &cancel)
            .unwrap()
            .0;
        let copied = actor
            .decode_dto(&copy, Default::default(), &cancel)
            .unwrap()
            .0;
        assert_eq!(original, copied);
    }

    let root = actor
        .encode_dto(
            SerdeDto::<TransformSchema, _>::new(Transformed { value: 7 }),
            Default::default(),
            &cancel,
        )
        .unwrap();
    assert_eq!(
        actor
            .decode_dto(&root, Default::default(), &cancel)
            .unwrap()
            .0
            .value,
        14
    );
}

#[derive(Debug, PartialEq, Serialize, Deserialize, KagariSchema)]
struct Chars {
    raw: char,
    nested: (char, char, char),
    maybe: Option<char>,
}

struct CharSchema;

impl DtoSchema for CharSchema {
    fn declaration() -> DefinitionId {
        declaration("serde", DefinitionKind::Struct, "Chars")
    }
}

#[derive(Serialize)]
struct WrongChars {
    raw: u32,
    nested: (char, char, char),
    maybe: Option<char>,
}

#[test]
fn serde_char_roundtrips_scalar_domains_in_nested_values() {
    let cancel = CancellationToken::default();
    let mut actor = fixture(&cancel).runtime(Default::default());
    for character in ['\0', '\'', 'é', '🙂', char::MAX] {
        let expected = Chars {
            raw: character,
            nested: ('\0', 'é', '🙂'),
            maybe: Some('a'),
        };
        let root = actor
            .encode_dto(
                SerdeDto::<CharSchema, _>::new(Chars {
                    raw: character,
                    nested: expected.nested,
                    maybe: expected.maybe,
                }),
                Default::default(),
                &cancel,
            )
            .unwrap();
        assert_eq!(
            actor
                .decode_dto(&root, Default::default(), &cancel)
                .unwrap()
                .0,
            expected
        );
        let wrong = WrongChars {
            raw: u32::from(character),
            nested: expected.nested,
            maybe: expected.maybe,
        };
        let rejected = actor
            .encode_dto(
                SerdeDto::<CharSchema, _>::new(wrong),
                Default::default(),
                &cancel,
            )
            .err()
            .unwrap();
        assert!(rejected.to_string().contains("field raw"));
    }
}

#[test]
fn serde_reports_nested_limits_without_recharging_completed_children() {
    let cancel = CancellationToken::default();
    let mut actor = fixture(&cancel).runtime(Default::default());
    let value = SerdeDto::<InputSchema, _>::new(request(None, Ok((false, 0, 0)), variants()));
    let error = actor
        .encode_dto(
            value,
            ConversionLimits {
                max_string_bytes: 2,
                ..Default::default()
            },
            &cancel,
        )
        .err()
        .unwrap();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    let message = error.to_string();
    assert!(message.contains("field nested"), "{message}");
    assert!(message.contains("element 2"), "{message}");

    let value = || SerdeDto::<TransformSchema, _>::new(Transformed { value: 2 });
    let at_limit = ConversionLimits {
        max_nodes: 2,
        ..Default::default()
    };
    let encoded = actor.encode_dto(value(), at_limit, &cancel).unwrap();
    assert_eq!(
        actor
            .decode_dto(&encoded, at_limit, &cancel)
            .unwrap()
            .0
            .value,
        4
    );
    let fewer = ConversionLimits {
        max_nodes: 1,
        ..Default::default()
    };
    let error = actor.encode_dto(value(), fewer, &cancel).err().unwrap();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert!(error.to_string().contains("field value"));
}

#[derive(Serialize, KagariSchema)]
#[serde(rename = "Transformed")]
struct OutputOnly {
    value: i32,
}

#[derive(Deserialize, KagariSchema)]
#[serde(rename = "Transformed")]
struct InputOnly {
    value: i32,
}

#[test]
fn serde_capabilities_are_directional() {
    fn outbound<T: DtoEncode>() {}

    fn inbound<T: DtoDecode>() {}

    outbound::<SerdeDto<TransformSchema, OutputOnly>>();
    inbound::<SerdeDto<TransformSchema, InputOnly>>();
    assert_eq!(InputOnly { value: 4 }.value, 4);
}
