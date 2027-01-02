use kagari::advanced::{StructBindError, StructFieldBindError, TypeMetadataError};
use kagari::{
    Engine, Error, ModuleBuilder, RuntimeErrorKind,
    advanced::{
        BindError, CancellationToken, ConversionLimits, ConversionStage, ReflectionAccessError,
        StringRoot, Ty,
    },
};
use kagari_derive::KagariValue;
use kagari_exec::exports::path::PublicPathError;
use kagari_types::{scalar::BuiltinType, ty::TyKind};

const PATHS: &str = include_str!("../fixtures/sdk/struct-paths.kgr");

#[track_caller]
fn assert_signature_mismatch<T>(binding: kagari::Result<T>) {
    let Err(error) = binding else {
        panic!("unexpectedly bound an incompatible struct factory");
    };
    assert!(
        matches!(
            error,
            Error::Struct(StructBindError::Function(BindError::Signature))
        ),
        "{error:?}"
    );
}

#[test]
fn optional_hooks_reject_invalid_paths_and_non_functions() -> kagari::Result<()> {
    let engine = Engine::builder().build()?;
    let program = engine.load_bytes(&engine.export_bytes(PATHS)?)?;
    for (path, expected) in [
        ("absent::", PublicPathError::InvalidPath),
        ("api", PublicPathError::WrongTargetKind),
        ("api::Entry", PublicPathError::WrongTargetKind),
    ] {
        assert!(
            matches!(program.try_function(path), Err(Error::Bind(BindError::Path(error))) if error == expected)
        );
        assert!(
            matches!(program.try_bind::<(), ()>(path), Err(Error::Bind(BindError::Path(error))) if error == expected)
        );
    }
    Ok(())
}

#[test]
fn inferred_and_explicit_bindings_require_the_exact_public_application() -> kagari::Result<()> {
    let engine = Engine::builder().build()?;
    let program = engine.load_bytes(&engine.export_bytes(PATHS)?)?;
    let ints = [Ty::builtin(BuiltinType::I32)];
    let bools = [Ty::builtin(BuiltinType::Bool)];
    let number = program.bind_struct::<()>("api::number")?;
    let flag = program.bind_struct_as::<()>("api::flag", "api::Entry", &bools)?;
    let value = program.bind_struct_field_with_types::<i32>("api::Entry", &ints, "value")?;
    let id = program.bind_struct_field_with_types::<i32>("api::Entry", &ints, "id")?;
    assert_signature_mismatch(program.bind_struct_as::<()>("api::number", "api::Entry", &bools));
    assert!(matches!(
        program.bind_struct_field::<i32>("api::Entry", "value"),
        Err(Error::StructField(StructFieldBindError::Type(
            TypeMetadataError::Arity {
                expected: 1,
                actual: 0
            }
        )))
    ));
    assert!(matches!(
        program.bind_struct_field_with_types::<i32>("api::Entry", &bools, "value"),
        Err(Error::StructField(StructFieldBindError::Signature))
    ));

    let mut actor = program.actor();
    let number = actor.call_struct(&number, ())?;
    let flag = actor.call_struct(&flag, ())?;
    assert!(matches!(
        actor.reflect_type_of(&number)?.kind(),
        TyKind::Struct(_)
    ));
    assert_eq!(actor.get(&number, &id)?, 1);
    assert!(matches!(
        actor.get(&flag, &id),
        Err(ReflectionAccessError::Type)
    ));
    assert!(actor.get(&flag, &flag.bind_field::<bool>("value")?)?);
    assert!(value.is_mutable());
    assert_eq!(actor.get(&number, &value)?, 7);
    actor.set(&number, &value, 42)?;
    assert_eq!(actor.get(&number, &number.bind_field::<i32>("value")?)?, 42);
    Ok(())
}

#[test]
fn closed_alias_exposes_only_its_target_not_other_private_results() -> kagari::Result<()> {
    let program = Engine::builder().build()?.compile(PATHS)?;
    let count = program.bind_struct::<()>("count")?;
    let value = program.bind_struct_field::<i32>("api::Count", "value")?;
    let mut actor = program.actor();
    let root = actor.call_struct(&count, ())?;
    assert_eq!(
        actor.reflect_type_of(&root)?,
        &program.public_type("api::Count", &[]).unwrap().ty
    );
    assert_eq!(actor.get(&root, &value)?, 19);

    for name in ["hidden_flag", "private_value"] {
        let signature = program.function_metadata(name).unwrap().signature;
        assert!(signature.params.is_empty());
        assert!(matches!(signature.result.kind(), TyKind::Struct(_)));
        assert_signature_mismatch(program.bind_struct::<()>(name));
    }
    assert!(matches!(
        program.bind_struct::<()>("missing"),
        Err(Error::Struct(StructBindError::Function(BindError::Missing)))
    ));
    Ok(())
}

#[test]
fn inferred_value_struct_preserves_field_visibility_and_readonly_access() -> kagari::Result<()> {
    let program = Engine::builder()
        .build()?
        .compile(include_str!("../fixtures/sdk/values/reading.kgr"))?;
    let snapshot = program.bind_struct::<()>("snapshot")?;
    let count = program.bind_struct_field::<i32>("Reading", "count")?;
    let total = program.bind_method::<(), i32>("Reading", "total")?;
    assert_signature_mismatch(program.bind_struct::<(i32,)>("snapshot"));
    assert_signature_mismatch(program.bind_struct::<(i32,)>("advance"));
    assert!(matches!(
        program.bind_struct_field::<i32>("Reading", "bias"),
        Err(Error::StructField(StructFieldBindError::Missing))
    ));
    let mut actor = program.actor();
    let root = actor.call_struct(&snapshot, ())?;
    assert!(matches!(
        actor.reflect_type_of(&root)?.kind(),
        TyKind::ValueStruct(_)
    ));
    assert!(!count.is_mutable());
    assert!(matches!(
        actor.set(&root, &count, 0),
        Err(ReflectionAccessError::ReadOnly)
    ));
    assert_eq!(actor.get(&root, &count)?, 40);
    assert_eq!(actor.call_method(&root, &total, ())?, 42);
    Ok(())
}

#[derive(KagariValue)]
struct Bonus {
    points: i32,
}

type Inputs = (String, Vec<i32>, Bonus);

fn inputs(label: &str) -> Inputs {
    (label.to_owned(), vec![12, 23], Bonus { points: 7 })
}

#[test]
fn struct_calls_convert_owned_inputs_only_after_selecting_a_local_target() -> kagari::Result<()> {
    let engine = Engine::builder()
        .module("game", ModuleBuilder::value_type::<Bonus>)?
        .with_conversion_limits(ConversionLimits {
            max_string_bytes: 4,
            ..ConversionLimits::default()
        })
        .build()?;
    let source = include_str!("../fixtures/sdk/struct-inputs.kgr");
    let program = engine.compile(source)?;
    let summarize = program.bind_struct::<Inputs>("summarize")?;
    let explicit = program.bind_struct_as::<Inputs>("summarize", "Summary", &[])?;
    let calls = program.bind::<(), i32>("calls")?;
    let label = program.bind_struct_field::<StringRoot>("Summary", "label")?;
    let score = program.bind_struct_field::<i32>("Summary", "score")?;
    let other_program = engine.compile(source)?;
    let mut foreign = other_program.actor();
    assert!(
        foreign
            .call_struct(&summarize, inputs("too long"))
            .is_err_and(|e| e.kind() == RuntimeErrorKind::InvalidHandle)
    );
    assert_eq!(
        foreign.call(other_program.bind::<(), i32>("calls")?, ())?,
        0
    );

    let mut actor = program.actor();
    assert!(
        actor
            .call_struct(&summarize, inputs("too long"))
            .is_err_and(|e| {
                e.kind() == RuntimeErrorKind::ResourceLimitExceeded
                    && e.conversion_stage() == Some(ConversionStage::Input { index: 0 })
            })
    );
    if cfg!(feature = "cancellation") {
        let cancel = CancellationToken::default();
        cancel.cancel();
        assert!(
            actor
                .call_struct_with_cancel(&summarize, inputs("skip"), &cancel)
                .is_err_and(|e| e.kind() == RuntimeErrorKind::Cancelled)
        );
    }
    assert_eq!(actor.call(calls, ())?, 0);
    let root = actor.call_struct(&summarize, inputs("win"))?;
    let text = actor.get(&root, &label)?;
    assert_eq!(actor.borrow(&text)?, "win");
    assert_eq!(actor.get(&root, &score)?, 42);
    assert_eq!(actor.call(calls, ())?, 1);

    let mut sibling = program.actor();
    let other = sibling.call_struct_with_cancel(
        &explicit,
        inputs("peer"),
        &CancellationToken::default(),
    )?;
    assert!(matches!(
        sibling.set(&root, &score, 0),
        Err(ReflectionAccessError::Fault(e)) if e.kind() == RuntimeErrorKind::StaleHandle
    ));
    assert_eq!(sibling.get(&other, &score)?, 42);
    assert_eq!(actor.get(&root, &score)?, 42);
    Ok(())
}
