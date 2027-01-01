//! Standalone consumer: a stripped Compact artifact is the only program input.
use kagari::{Engine, Program, ValType, Value};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact,
    patch::{Function, Part, Patch},
};
use std::{collections::HashSet, env, fs};

fn load(artifact_env: &str) -> (Program, CompactArtifact) {
    let cancel = CancellationToken::default();
    let path = env::var_os(artifact_env).expect("run check_features.py --core-only");
    let bytes = fs::read(path).unwrap();
    let artifact = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    assert!(artifact.source_package().is_none());
    let program = Engine::builder()
        .build()
        .unwrap()
        .load_bytes(&bytes)
        .unwrap();
    (program, artifact)
}

fn run_core_fixture(artifact_env: &str) -> Option<bool> {
    load(artifact_env)
        .0
        .actor()
        .run_entry()
        .unwrap()
        .scalar::<bool>()
}

#[test]
fn dynamic_and_typed_calls_use_the_same_stripped_public_entry() -> kagari::Result<()> {
    let (program, package) = load("KAGARI_DYNAMIC_ARTIFACT");
    let mut actor = program.actor();
    let step = program.function("step")?;
    assert_eq!(step.params(), &[ValType::I32, ValType::I32]);
    assert_eq!(step.return_type(), &ValType::I32);
    assert!(matches!(
        actor.call_dynamic(&step, &[Value::I32(39), Value::I32(3)])?,
        Value::I32(42)
    ));
    // Repack the verified graph and publish it with no compiler linked.
    let typed = program.bind::<(i32, i32), i32>("step")?;
    let cancel = CancellationToken::default();
    let application = package.to_application_bytes(&cancel)?;
    let deployed = Engine::builder().build()?.load_bytes(&application)?;
    assert_eq!(
        deployed
            .actor()
            .run_entry_with_cancel(&cancel)?
            .scalar::<i32>(),
        Some(42)
    );
    let mut step = package
        .program()
        .program()
        .functions
        .iter()
        .find(|f| f.identity.declaration.name() == Some("step"))
        .unwrap()
        .clone();
    step.debug = Default::default();
    let owner = step.identity.module().clone();
    let patch = Patch {
        modules: vec![Part::new(owner.clone())],
        functions: vec![Function::Replace(step)],
        ..Default::default()
    };
    let bytes = patch
        .encode(program.patch_predecessor().unwrap(), &cancel)
        .unwrap();
    program.publish(program.prepare_patch(&bytes, &HashSet::from([owner]), &cancel)?)?;
    assert_eq!(actor.call(typed, (39, 3))?, 42);
    assert_eq!(
        actor.run_entry_with_cancel(&cancel)?.scalar::<i32>(),
        Some(42)
    );
    let mixed = program.function("other_scalars")?;
    assert!(matches!(
        actor.call_dynamic(
            &mixed,
            &[
                Value::Bool(true),
                Value::I64(0),
                Value::F64(1.25),
                Value::Unit
            ]
        )?,
        Value::F64(2.5)
    ));
    Ok(())
}

#[test]
fn authored_point_compares_without_optional_providers() {
    assert_eq!(run_core_fixture("KAGARI_POINT_ARTIFACT"), Some(true));
}

#[test]
fn string_expansion_works_without_source_or_stdlib() {
    assert_eq!(run_core_fixture("KAGARI_CORE_STRING_ARTIFACT"), Some(true));
}

#[test]
fn integer_powers_run_without_source_or_stdlib() {
    assert_eq!(run_core_fixture("KAGARI_CORE_POWERS_ARTIFACT"), Some(true));
}
