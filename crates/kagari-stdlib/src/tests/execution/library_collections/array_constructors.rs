use super::{cold_compact_artifact, compile_compact};
use crate::{authored_standard, io, portable};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_exec::abi::representation::SlotBank;
use kagari_runtime::{
    compact::{RuntimeLimits, ValueRoot},
    error::RuntimeErrorKind,
};
use kagari_types::ty::TyKind;

const NAME: &str = "array-constructors.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/collections/array-constructors.kgr");

#[test]
fn nc04b_array_constructors_run_directly_from_source_and_stripped_bytecode() {
    let cancel = CancellationToken::default();
    let (source, root) = authored_standard::capture(NAME, SOURCE, true);
    let compiled = compile_compact(source, root, true, &cancel);
    let cold = VerifiedCompactProgram::new(compiled.program().clone(), &cancel).unwrap();
    let cold = cold_compact_artifact(cold, &cancel);
    let engine = portable::installation(
        portable::InstallationOptions {
            output: Some(io::bindings(|_, _| Ok(()))),
            ..Default::default()
        },
        &cancel,
    )
    .unwrap()
    .into_engine();
    for product in [compiled, cold] {
        for (owner, family, module) in [("Vec", "sequence", "vec"), ("HashSet", "hash", "set")] {
            let implementation =
                ModuleIdentity::new("kagari-std", ["collections", family, module]).unwrap();
            for reference in [false, true] {
                assert!(
                    product.program().functions.iter().any(|body| {
                        let [source] = body.signature.params.as_slice() else {
                            return false;
                        };
                        let (TyKind::Array(element), TyKind::Struct(result)) =
                            (source.kind(), body.signature.result.kind())
                        else {
                            return false;
                        };
                        body.identity.module() == &implementation
                            && body.identity.declaration.name() == Some("from")
                            && result.declaration.module() == &implementation
                            && result.declaration.name() == Some(owner)
                            && element.is_concrete()
                            && result.single_argument() == Some(element.as_ref())
                            && (SlotBank::for_value(element) == SlotBank::Ref) == reference
                    }),
                    "missing concrete Script {owner}::from (reference element: {reference})"
                );
            }
        }
        let program = engine.link(product, &cancel).unwrap();
        let routes = program.bind::<(), bool>("routes").unwrap();
        let live = program
            .bind::<(), ValueRoot<(bool, i32, i32)>>("live")
            .unwrap();
        let mut actor = program.runtime(RuntimeLimits {
            max_heap_bytes: 8192,
            ..Default::default()
        });
        assert!(actor.call_with_cancel(routes, (), &cancel).unwrap());
        let snapshot = actor.call_with_cancel(live, (), &cancel).unwrap();
        assert_eq!(
            actor
                .decode_value(&snapshot, Default::default(), &cancel)
                .unwrap(),
            (true, 528, 9)
        );
    }
}

#[test]
fn nc04b_array_constructors_bound_quota_and_apply_callback_cancellation_policy() {
    let cancel = CancellationToken::default();
    let interrupt = CancellationToken::default();
    let stop = interrupt.clone();
    let output = io::bindings(move |text, suffix| {
        assert_eq!((text, suffix), ("cancel set from array", ""));
        stop.cancel();
        Ok(())
    });
    let (source, root) = authored_standard::capture(NAME, SOURCE, true);
    let product = cold_compact_artifact(compile_compact(source, root, true, &cancel), &cancel);
    let program = portable::installation(
        portable::InstallationOptions {
            output: Some(output),
            ..Default::default()
        },
        &cancel,
    )
    .unwrap()
    .into_engine()
    .link(product, &cancel)
    .unwrap();
    let set = program.bind::<(u64, bool), u64>("build_set").unwrap();
    let vec = program.bind::<(u64,), u64>("build_vec").unwrap();
    let keys = program.bind::<(i32,), u64>("build_keys").unwrap();

    let mut limited = program.runtime(RuntimeLimits {
        max_heap_bytes: 12 * 1024,
        ..Default::default()
    });
    for _ in 0..2 {
        assert_eq!(
            limited
                .call_with_cancel(set, (1024, false), &cancel)
                .unwrap(),
            1
        );
        for error in [
            limited
                .call_with_cancel(set, (1024, true), &cancel)
                .unwrap_err(),
            limited.call_with_cancel(vec, (1024,), &cancel).unwrap_err(),
        ] {
            assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
            assert_eq!(error.to_string(), "actor managed heap limit exceeded");
        }
    }
    assert_eq!(
        limited.call_with_cancel(set, (12, true), &cancel).unwrap(),
        12
    );
    assert_eq!(limited.call_with_cancel(vec, (12,), &cancel).unwrap(), 12);

    let result = limited.call_with_cancel(keys, (3,), &interrupt);
    assert!(interrupt.check().is_err());
    #[cfg(feature = "cancellation")]
    {
        let error = result.unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
    }
    #[cfg(not(feature = "cancellation"))]
    assert_eq!(result.unwrap(), 7);
    // Reuse the actor without requesting cancellation, including the duplicate key.
    assert_eq!(limited.call_with_cancel(keys, (0,), &cancel).unwrap(), 7);
}
