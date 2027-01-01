use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_derive::KagariValue;
use kagari_source::source::SourceFile;
use kagari_types::ty::TyKind;

use crate::{
    api::{
        compact_fixture::compile_fixture,
        program::{BindError, Program, StructBindError},
        tests::stripped,
        value::StringRoot,
    },
    compact::{ConversionLimits, ConversionStage, HostPackage, RecordSchema, Root},
    error::RuntimeErrorKind,
    heap::GcError,
    native::bundled::CompactProviders,
    vm::Fault,
};

const URI: &str = "compact-kernel-struct-calls.kgr";
const SOURCE: &str = include_str!("../../../../../tests/fixtures/compact-kernel-struct-calls.kgr");

#[derive(KagariValue)]
struct Adjustment {
    delta: i32,
}

impl RecordSchema for Adjustment {
    fn declaration() -> DefinitionId {
        DefinitionId::root(ModuleIdentity::single_file(URI))
            .unwrap()
            .child(DefinitionKind::Struct, "Adjustment", 0)
            .unwrap()
    }
}

type Inputs = (Vec<i32>, String, Adjustment);

fn program(cancel: &CancellationToken) -> Program {
    let draft = compile_fixture(SourceFile::new(URI, SOURCE), None, &[], cancel);
    let providers = CompactProviders::core(cancel).unwrap();
    let (engine, ()) = HostPackage::install_with_providers(providers, &[], cancel, |package| {
        package.bind_derived_record::<Adjustment, Adjustment>()
    })
    .unwrap();
    engine.link(stripped(draft, cancel), cancel).unwrap()
}

#[test]
fn inferred_layout_requires_a_public_path_to_the_exact_application() {
    let program = program(&CancellationToken::default());
    let pair = program.bind_struct::<()>("api::pair").unwrap();
    let right = program
        .bind_struct_field::<i32>("api::Pair", &[], "right")
        .unwrap();
    let mut actor = program.runtime(Default::default());
    let root = actor.call_struct(&pair, ()).unwrap();
    assert!(matches!(
        actor.reflect_type_of(&root).unwrap().kind(),
        TyKind::ValueStruct(_)
    ));
    assert_eq!(actor.get(&root, &right).unwrap(), 30);

    // Only Cell<i32> has a public path, via api::Total in another module.
    assert!(matches!(
        program.bind_struct::<()>("flag"),
        Err(StructBindError::Function(BindError::Signature))
    ));
    assert!(matches!(
        program.bind_struct::<(Vec<u32>, String, Adjustment)>("total"),
        Err(StructBindError::Function(BindError::Signature))
    ));
    let total = program.bind_struct::<Inputs>("total").unwrap();
    let shared = program.into_shared();
    let explicit = shared
        .bind_struct_as::<Inputs>("total", "api::Total", &[])
        .unwrap();
    let item = shared
        .bind_struct_field::<i32>("api::Total", &[], "item")
        .unwrap();
    for function in [&total, &explicit] {
        let root = actor
            .call_struct(
                function,
                (vec![3, 35], "sum".into(), Adjustment { delta: 7 }),
            )
            .unwrap();
        assert_eq!(actor.get(&root, &item).unwrap(), 42);
        let label = root.bind_field::<StringRoot>("label").unwrap();
        let text = actor.get(&root, &label).unwrap();
        assert_eq!(actor.borrow(&text).unwrap(), "sum");
    }
}

#[test]
fn struct_admission_precedes_owned_conversion_and_actor_root_checks() {
    let cancel = CancellationToken::default();
    let shared = program(&cancel).into_shared();
    let total = shared.bind_struct::<Inputs>("total").unwrap();
    let mut actor = shared
        .runtime(Default::default())
        .with_conversion_limits(ConversionLimits {
            max_string_bytes: 3,
            ..Default::default()
        });
    let oversized = || (vec![0, 1], "long".into(), Adjustment { delta: 2 });
    let stopped = CancellationToken::default();
    stopped.cancel();
    let error = actor
        .call_struct_with_cancel(&total, oversized(), &stopped)
        .unwrap_err();
    assert!(matches!(error.fault, Fault::Cancelled));
    actor.arm_watchdog().expire();
    let error = actor.call_struct(&total, oversized()).unwrap_err();
    assert!(matches!(error.fault, Fault::Cancelled));
    let error = actor.call_struct(&total, oversized()).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(
        error.conversion_stage(),
        Some(ConversionStage::Input { index: 1 })
    );

    let rooted = shared
        .bind_struct::<(Root<Vec<i32>>, String, Adjustment)>("total")
        .unwrap();
    let mut sibling = shared.runtime(Default::default());
    let values = sibling.root(vec![0, 1]).unwrap();
    let error = actor
        .call_struct(&rooted, (&values, "ok".into(), Adjustment { delta: 2 }))
        .unwrap_err();
    assert!(matches!(error.fault, Fault::Heap(GcError::InvalidSlot)));
    let root = sibling
        .call_struct_with_cancel(
            &rooted,
            (&values, "ok".into(), Adjustment { delta: 2 }),
            &cancel,
        )
        .unwrap();
    let item = root.bind_field::<i32>("item").unwrap();
    assert_eq!(sibling.get(&root, &item).unwrap(), 3);
}
