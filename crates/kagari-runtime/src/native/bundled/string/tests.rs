mod composition;

use std::marker::PhantomData;

use kagari_base::cancellation::CancellationToken;
use kagari_source::source::SourceFile;
use kagari_types::ty::Ty;

use crate::{
    api::{
        compact_fixture::{compile_fixture, stripped_product},
        value::StringRoot,
    },
    native::{
        binding::{NativeNominalSchema, NativeStruct, ReferenceType},
        bundled::CompactProviders,
    },
    vm::{
        Fault, Limits,
        dto::types::{Codec, Reference},
    },
};

// Retain an exact Script object between calls without decoding its private fields.
pub(super) struct TextObject<S>(PhantomData<S>);

impl<S: NativeNominalSchema> Reference for TextObject<S> {}

impl<S: NativeNominalSchema> Codec for TextObject<S> {
    fn ty() -> Ty {
        NativeStruct::<S>::ty()
    }
}

const URI: &str = "compact-kernel-string-slice.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-string-slice.kgr");

#[test]
fn string_slice_traps_at_the_native_call_and_the_same_actor_can_run_again() {
    let cancel = CancellationToken::default();
    let fixture = SourceFile::new(URI, SOURCE);
    let product = stripped_product(compile_fixture(fixture, None, &[], &cancel), &cancel);
    let program = CompactProviders::core(&cancel)
        .unwrap()
        .into_engine()
        .link(product, &cancel)
        .unwrap();
    let slice = program
        .bind::<(u64, u64), StringRoot>("slice_bytes")
        .unwrap();
    let mut actor = program.runtime(Limits::default());

    let Err(error) = actor.call(slice, (2, 3), &cancel) else {
        panic!("a slice inside a UTF-8 scalar must trap");
    };
    assert!(matches!(
        error.fault,
        Fault::StringSliceOutOfBounds { start: 2, end: 3 }
    ));
    assert_eq!(
        error.fault.to_string(),
        "String slice 2..3 requires ordered byte offsets within bounds and on UTF-8 boundaries"
    );
    assert!(error.location.unwrap().origin.is_some());
    let valid = actor.call(slice, (1, 7), &cancel).unwrap();
    assert_eq!(actor.string(&valid).unwrap(), "é🙂");
}
