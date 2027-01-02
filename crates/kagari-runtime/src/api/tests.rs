#[cfg(all(feature = "debugger", not(target_family = "wasm")))]
mod debugger;
mod entry;
mod host;
mod wake;
#[cfg(not(target_family = "wasm"))]
mod watchdog;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    patch::{Error as PatchError, Function, Part, Patch},
    program::{
        CompactProgram,
        contract::{Export, ExportTarget},
    },
    verify::{Rule, VerifiedCompactProgram, VerifyError},
    word::{Opcode, Operands},
};
use kagari_exec::{
    abi::representation::SlotType, exports::path::PublicPathError, ids::FunctionRef,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    arithmetic::OverflowPolicy, scalar::BuiltinType, ty::Ty, visibility::Visibility,
};

use crate::{
    code::{
        Bindings, LinkError,
        tests::{add_body, calling_product, emit, i32_constant, patch, wire_draft},
    },
    compact::{
        ConversionLimits, ConversionStage, Root, SharedProgram, Update, ValType, Value,
        patch::Error as PreparationError,
    },
    error::RuntimeErrorKind,
    heap::GcError,
    native::bundled::CompactProviders,
    vm::{Fault, RuntimeLimits},
};

use super::{
    compact_fixture::{compile_fixture, stripped_product},
    engine::Engine,
    program::BindError,
    value::StringRoot,
};

const INTERPOLATION: &str =
    include_str!("../../../kagari-compiler/tests/fixtures/compact-interpolation.kgr");

#[test]
fn frozen_and_shared_actors_use_one_lineage_without_accepting_foreign_handles() {
    let cancel = CancellationToken::default();
    let draft = aliased_entry(-7);
    let owner = draft.modules[0].identity.clone();
    let helper = draft.functions[1].clone();
    let alternate = draft.functions[2].identity.clone();
    let engine = Engine::new(Bindings::default());
    let program = engine
        .link(stripped(draft.clone(), &cancel), &cancel)
        .unwrap();
    let unrelated = engine.link(stripped(draft, &cancel), &cancel).unwrap();
    drop(engine);

    assert!(matches!(
        program.bind::<(), u32>("status"),
        Err(BindError::Signature)
    ));
    assert!(matches!(
        program.bind::<(), i32>("helper"),
        Err(BindError::Missing)
    ));
    assert!(matches!(
        program.bind::<(), ()>("main"),
        Err(BindError::Missing)
    ));
    assert!(matches!(
        program.bind::<(), i32>("status::"),
        Err(BindError::Path(PublicPathError::InvalidPath))
    ));
    let dynamic = program.function("status").unwrap();
    let read = program.bind::<(), i32>("status").unwrap();
    let mut frozen = program.runtime(RuntimeLimits::default());
    assert_eq!(program.overflow_policy(), OverflowPolicy::Checked);
    let shared = program.into_shared();
    let mut first = shared.runtime(RuntimeLimits::default());
    let mut sibling = shared.runtime(RuntimeLimits::default());
    let mut foreign = unrelated.runtime(RuntimeLimits::default());
    assert_eq!(first.call_with_cancel(read, (), &cancel).unwrap(), -7);
    assert!(
        matches!(foreign.call_with_cancel(read, (), &cancel), Err(error) if matches!(error.fault, Fault::InvalidHandle))
    );

    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(matches!(
        first
            .call_dynamic_with_cancel(&dynamic, &[], &cancelled)
            .unwrap_err()
            .fault,
        Fault::Cancelled
    ));
    assert!(matches!(
        foreign
            .call_dynamic(&dynamic, &[Value::Bool(true)])
            .unwrap_err()
            .fault,
        Fault::InvalidHandle
    ));
    let base = shared.patch_base().0;
    let replacement = |value| {
        let mut part = Part::new(owner.clone());
        part.module.constants.push(i32_constant(value));
        Patch {
            modules: vec![part],
            functions: vec![Function::Replace(helper.clone())],
            ..Patch::default()
        }
    };
    assert!(matches!(
        patch::prepare(&base, &replacement(-11), &cancelled),
        Err(PreparationError::Link(LinkError::Cancelled))
    ));
    let winner = Update(patch::prepare(&base, &replacement(-19), &cancel).unwrap());
    let mut retarget = replacement(-23);
    retarget.functions.push(Function::Reference(alternate));
    retarget.modules[0].module.exports.push(Export {
        name: "status".into(),
        target: ExportTarget::Function(FunctionRef::new(1)),
    });
    assert_export_collision(&shared, &retarget, &cancel);
    assert_eq!(first.call_with_cancel(read, (), &cancel).unwrap(), -7);
    let stale = Update(patch::prepare(&base, &replacement(-21), &cancel).unwrap());
    shared.publish(winner).unwrap();
    assert!(
        matches!(shared.publish(stale), Err(error) if matches!(error.fault, Fault::StaleImage))
    );
    assert_eq!(first.call_with_cancel(read, (), &cancel).unwrap(), -19);
    assert_eq!(sibling.call_with_cancel(read, (), &cancel).unwrap(), -19);
    assert_eq!(frozen.call_with_cancel(read, (), &cancel).unwrap(), -7);
    assert!(matches!(
        first.call_dynamic(&dynamic, &[]).unwrap(),
        Value::I32(-19)
    ));
    let latest = shared.bind::<(), i32>("status").unwrap();
    assert_eq!(sibling.call_with_cancel(latest, (), &cancel).unwrap(), -19);
    assert_eq!(shared.overflow_policy(), OverflowPolicy::Checked);
}

#[test]
fn rooted_results_survive_collection_and_cannot_enter_a_sibling_heap() {
    let cancel = CancellationToken::default();
    let draft = compile("compact-interpolation.kgr", INTERPOLATION, &cancel);
    let shared = CompactProviders::core(&cancel)
        .unwrap()
        .into_engine()
        .link(stripped(draft, &cancel), &cancel)
        .unwrap()
        .into_shared();
    let render = shared
        .bind::<(StringRoot, StringRoot), StringRoot>("render")
        .unwrap();
    let mut first = shared.runtime(RuntimeLimits {
        max_heap_bytes: 48 * 1024,
        ..RuntimeLimits::default()
    });
    let mut sibling = shared.runtime(RuntimeLimits::default());
    let dynamic = shared.function("render").unwrap();
    let mut bounded = shared
        .runtime(RuntimeLimits::default())
        .with_conversion_limits(ConversionLimits {
            max_string_bytes: 4,
            ..ConversionLimits::default()
        });
    assert_eq!(
        bounded.call_dynamic(&dynamic, &[]).unwrap_err().kind(),
        RuntimeErrorKind::ArgumentCountMismatch {
            expected: 2,
            actual: 0
        }
    );
    let wrong = [Value::String("12345".into()), Value::Bool(true)];
    assert_eq!(
        bounded.call_dynamic(&dynamic, &wrong).unwrap_err().kind(),
        RuntimeErrorKind::ArgumentTypeMismatch {
            index: 1,
            expected: ValType::String,
            actual: ValType::Bool
        }
    );
    let input = [Value::String("a".into()), Value::String("12345".into())];
    let error = bounded.call_dynamic(&dynamic, &input).unwrap_err();
    assert_eq!(
        error.conversion_stage(),
        Some(ConversionStage::Input { index: 1 })
    );
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    let short = [Value::String("a".into()), Value::String("b".into())];
    let Value::StringRoot(text) = bounded
        .call_dynamic_rooted_with_cancel(&dynamic, &short, &cancel)
        .unwrap()
    else {
        panic!("expected string lease")
    };
    assert_eq!(bounded.borrow(&text).unwrap(), "«a|b|a»");
    let error = bounded.call_dynamic(&dynamic, &short).unwrap_err();
    assert_eq!(error.conversion_stage(), Some(ConversionStage::Output));
    assert!(
        matches!(first.call_dynamic(&dynamic, &short).unwrap(), Value::String(s) if s == "«a|b|a»")
    );
    // Only the second input needs the space occupied by this dropped
    // value. Admission must collect while the first argument is leased.
    drop(
        first
            .root_string_with_cancel(&" ".repeat(32 * 1024), &cancel)
            .unwrap(),
    );
    let keep = shared
        .bind::<(String, String), Root<String>>("render")
        .unwrap();
    let reuse = shared
        .bind::<(Root<String>, String), String>("render")
        .unwrap();
    let large = "x".repeat(16 * 1024);
    let kept = first.call(keep, ("first".into(), large.clone())).unwrap();
    let expected = format!("«first|{large}|first»");
    first.collect_idle().unwrap();
    assert_eq!(first.snapshot(&kept).unwrap(), expected);
    assert_eq!(
        sibling.snapshot(&kept).unwrap_err().kind(),
        RuntimeErrorKind::StaleHandle
    );
    assert_eq!(
        sibling.call(reuse, (&kept, "b".into())).unwrap_err().kind(),
        RuntimeErrorKind::StaleHandle
    );
    let small = first.root("a".to_owned()).unwrap();
    assert_eq!(first.call(reuse, (&small, "b".into())).unwrap(), "«a|b|a»");
    let over = bounded
        .call(keep, ("a".into(), "12345".into()))
        .unwrap_err();
    assert_eq!(
        over.conversion_stage(),
        Some(ConversionStage::Input { index: 1 })
    );
    let held = bounded.call(keep, ("a".into(), "b".into())).unwrap();
    assert_eq!(
        bounded.snapshot(&held).unwrap_err().conversion_stage(),
        Some(ConversionStage::Output)
    );
    let text = "a".repeat(4094) + "🦀";
    let left = first.root_string_with_cancel(&text, &cancel).unwrap();
    assert_eq!(first.borrow(&left).unwrap(), text);
    let right = first.root_string_with_cancel("κ", &cancel).unwrap();
    let result = first
        .call_with_cancel(render, (&left, &right), &cancel)
        .unwrap();
    drop((left, right));

    // The kept result (16 KiB), left input (4 KiB), new result (8 KiB)
    // and request exceed 48 KiB. Reclaim left and retain both results.
    drop(
        first
            .root_string_with_cancel(&" ".repeat(22 * 1024), &cancel)
            .unwrap(),
    );
    assert_eq!(first.snapshot(&kept).unwrap(), expected);
    assert_eq!(first.borrow(&result).unwrap(), format!("«{text}|κ|{text}»"));
    let other = sibling.root_string_with_cancel("sibling", &cancel).unwrap();
    assert!(matches!(
        sibling.borrow(&result),
        Err(error) if matches!(error.fault, Fault::Heap(GcError::InvalidSlot))
    ));
    assert!(matches!(
        sibling.call_with_cancel(render, (&result, &other), &cancel),
        Err(error) if matches!(error.fault, Fault::Heap(GcError::InvalidSlot))
    ));
    let ok = sibling
        .call_with_cancel(render, (&other, &other), &cancel)
        .unwrap();
    assert_eq!(sibling.borrow(&ok).unwrap(), "«sibling|sibling|sibling»");
}

#[test]
fn heap_limit_collects_before_rejecting_and_does_not_affect_sibling_actors() {
    let cancel = CancellationToken::default();
    let draft = compile("compact-interpolation.kgr", INTERPOLATION, &cancel);
    let shared = CompactProviders::core(&cancel)
        .unwrap()
        .into_engine()
        .link(stripped(draft, &cancel), &cancel)
        .unwrap()
        .into_shared();
    let render = shared
        .bind::<(StringRoot, StringRoot), StringRoot>("render")
        .unwrap();
    let mut limited = shared.runtime(RuntimeLimits {
        max_heap_bytes: 9000,
        ..RuntimeLimits::default()
    });
    let mut sibling = shared.runtime(RuntimeLimits::default());
    let input = "x".repeat(1500);
    let left = limited.root_string_with_cancel(&input, &cancel).unwrap();
    let right = limited.root_string_with_cancel("|", &cancel).unwrap();
    // The rooted input, ballast and result exceed the quota even before
    // counting heap headers or temporary allocations.
    let ballast = limited
        .root_string_with_cancel(&"b".repeat(5000), &cancel)
        .unwrap();

    let Err(error) = limited.call_with_cancel(render, (&left, &right), &cancel) else {
        panic!("the live roots plus the pending result exceed this actor's limit");
    };
    assert!(matches!(error.fault, Fault::Heap(GcError::LimitExceeded)));
    assert!(
        error
            .location
            .and_then(|location| location.origin)
            .is_some()
    );
    let other_left = sibling.root_string_with_cancel(&input, &cancel).unwrap();
    let other_right = sibling.root_string_with_cancel("|", &cancel).unwrap();
    let other_result = sibling
        .call_with_cancel(render, (&other_left, &other_right), &cancel)
        .unwrap();
    assert_eq!(
        sibling.borrow(&other_result).unwrap(),
        format!("«{input}|||{input}»")
    );

    // The old failure must not quarantine the actor. The next call needs a
    // collection to reclaim the dropped ballast before allocating its result.
    drop(ballast);
    let result = limited
        .call_with_cancel(render, (&left, &right), &cancel)
        .unwrap();
    assert_eq!(
        limited.borrow(&result).unwrap(),
        sibling.borrow(&other_result).unwrap()
    );
}

pub(super) fn stripped(
    draft: CompactProgram,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    stripped_product(wire_draft(draft), cancel)
}

pub(super) fn assert_export_collision(
    shared: &SharedProgram,
    patch: &Patch,
    cancel: &CancellationToken,
) {
    let result = patch::prepare(&shared.patch_base().0, patch, cancel);
    assert!(
        matches!(
            result,
            Err(PreparationError::Patch(PatchError::Verify(
                VerifyError::InvalidProduct {
                    rule: Rule::Update,
                    reason: "installed export collision",
                    ..
                }
            )))
        ),
        "{:?}",
        result.err()
    );
}

fn aliased_entry(value: i32) -> CompactProgram {
    let mut draft = calling_product(i32_constant(value), false);
    let helper = 1;
    let ty = Ty::builtin(BuiltinType::I32);
    let alternate = add_body(&mut draft, "alternate", ty.clone());
    let body = &mut draft.functions[alternate];
    body.scalars.push(SlotType::Value(ty));
    emit(body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm: 77 });
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    let module = &mut draft.modules[0];
    for index in [helper, alternate] {
        draft.functions[index].access = Visibility::Public;
    }
    module.exports.push(Export {
        name: "status".into(),
        target: ExportTarget::Function(FunctionRef::new(helper)),
    });
    draft
}

fn compile(uri: &str, source: &str, cancel: &CancellationToken) -> CompactProgram {
    compile_fixture(SourceFile::new(uri, source), None, &[], cancel)
}
