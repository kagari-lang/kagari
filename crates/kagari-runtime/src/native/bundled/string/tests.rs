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
    heap::GcError,
    native::{
        binding::{NativeNominalSchema, NativeStruct, ReferenceType},
        bundled::CompactProviders,
    },
    vm::{
        Fault, RuntimeLimits,
        conversion::{
            element::{Resolve, Types},
            types::{Codec, Reference},
        },
    },
};

// Retain an exact Script object between calls without decoding its private fields.
pub(super) struct TextObject<S>(PhantomData<S>);

impl<S: NativeNominalSchema> Reference for TextObject<S> {}

impl<S: NativeNominalSchema> Resolve for TextObject<S> {
    fn resolve(_: Types<'_>) -> Option<Ty> {
        Some(Self::ty())
    }
}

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
    let mut actor = program.runtime(RuntimeLimits::default());

    let Err(error) = actor.call_with_cancel(slice, (2, 3), &cancel) else {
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
    let site = error.location.unwrap();
    assert!(site.origin.is_some());
    let mut bounded = program.runtime(RuntimeLimits {
        max_heap_bytes: 0,
        ..RuntimeLimits::default()
    });
    let Err(error) = bounded.call_with_cancel(slice, (1, 3), &cancel) else {
        panic!("a two-byte scalar still requires a heap allocation")
    };
    assert!(matches!(error.fault, Fault::Heap(GcError::LimitExceeded)));
    let denied = error.location.unwrap();
    assert_eq!((denied.body, denied.pc), (site.body, site.pc));
    for runtime in [&mut actor, &mut bounded] {
        for (range, expected) in [((0, 0), ""), ((8, 8), ""), ((0, 1), "a"), ((7, 8), "z")] {
            let value = runtime.call_with_cancel(slice, range, &cancel).unwrap();
            assert_eq!(runtime.borrow(&value).unwrap(), expected);
        }
        for (start, end) in [(1, 2), (4, 4), (7, 3), (u64::MAX, 0), (0, u64::MAX)] {
            let Err(error) = runtime.call_with_cancel(slice, (start, end), &cancel) else {
                panic!("invalid byte range")
            };
            assert!(matches!(
                error.fault,
                Fault::StringSliceOutOfBounds { start: a, end: b } if (a, b) == (start, end)
            ));
            let failed = error.location.unwrap();
            assert_eq!((failed.body, failed.pc), (site.body, site.pc));
        }
    }
    let valid = actor.call_with_cancel(slice, (1, 7), &cancel).unwrap();
    assert_eq!(actor.borrow(&valid).unwrap(), "é🙂");

    let compare = program.bind::<(u64, u64), i32>("compare_slice").unwrap();
    // get_slice uses the full Native adapter. Only its Some wrapper needs a slot.
    let mut wrapper_only = program.runtime(RuntimeLimits {
        max_heap_bytes: 16,
        ..RuntimeLimits::default()
    });
    for range in [(0, 0), (0, 1)] {
        assert_eq!(wrapper_only.call(compare, range).unwrap(), 13);
    }
    assert!(matches!(
        wrapper_only.call(compare, (1, 3)).unwrap_err().fault,
        Fault::Heap(GcError::LimitExceeded)
    ));
    // The tens digit is cmp, the units digit is partial_cmp in reverse order.
    for (range, expected) in [((0, 1), 13), ((1, 3), 22), ((3, 7), 31), ((2, 3), -1)] {
        assert_eq!(
            actor.call_with_cancel(compare, range, &cancel).unwrap(),
            expected
        );
    }
    assert_eq!(actor.borrow(&valid).unwrap(), "é🙂");
}
