#![cfg(feature = "source")]
use super::providers::{check, declaration, provider_engine};
#[path = "../../../../tests/support/provider_contracts.rs"]
mod contracts;
mod external;
// The source emitter and standalone artifact consumer share the reviewed provider.
mod library;
#[path = "../../../../tests/support/native_provider.rs"]
mod provider;
use crate::{
    context::ExecutionContext,
    engine::{
        EngineConfig, KagariEngine,
        source_bindings::{NativeBindings, NativeTarget},
    },
    program::Program,
    test_support::cancellation::CancelAt,
};
use contracts::alter_bindings;
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_bytecode::{
    artifact::{ArtifactValidationError, KbcArtifact},
    program::updates,
    verifier::BytecodeVerificationError,
};
use kagari_exec::{
    declarations::FnDecl,
    exec_types::{PublicItem, named::NamedContract},
};
use kagari_gc::heap::HeapStats;
use kagari_runtime::{
    Runtime,
    error::RuntimeErrorKind,
    module::{InstalledProgram, entry::ProgramEntry},
    native::{binding::NativeResult, context::NativeCall},
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

fn engine(config: EngineConfig) -> KagariEngine {
    let decl = declaration(
        "external",
        &["fixture"],
        include_str!("../../../../tests/fixtures/feature_providers/fixture.kgr"),
    );
    let mut bindings = NativeBindings::new(&decl);
    bindings
        .bind_storage("Handler", provider::handler_storage())
        .unwrap();
    bindings
        .bind(NativeTarget::Function { name: "from_fn" }, provider::fill)
        .unwrap();
    bindings
        .bind(
            NativeTarget::Function { name: "hold" },
            provider::hold_binding(Default::default()),
        )
        .unwrap();
    bindings
        .bind(
            NativeTarget::ImplMethod {
                header: "impl<T> Handler<T>",
                method: "apply",
            },
            provider::apply,
        )
        .unwrap();
    provider_engine(config, vec![bindings], Default::default(), true)
}

fn artifact(source: &str) -> KbcArtifact {
    let engine = engine(EngineConfig::default());
    let checked = check(
        &engine,
        "external",
        "memory://provider-reset.kgr",
        &format!("use external::fixture as provider;\n{source}"),
    )
    .unwrap();
    engine.emit_artifact(&checked, Default::default()).unwrap()
}

/// Retire warmed publication preparation before comparing the cold provider graph.
fn assert_provider_released(
    runtime: &mut Runtime,
    program: &Program,
    loaded: &InstalledProgram,
    baseline: HeapStats,
) {
    runtime.collect_garbage().unwrap();
    assert_eq!(
        runtime.gc_stats().root_registrations,
        baseline.root_registrations
    );
    let replacement = runtime
        .program(loaded)
        .unwrap()
        .prepare_replacement(program, &Default::default())
        .unwrap();
    runtime
        .replace_program(loaded, &replacement, Default::default())
        .unwrap();
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.gc_stats().objects, baseline.objects);
    assert_eq!(runtime.gc_stats().provider_units, baseline.provider_units);
    assert_eq!(
        runtime.gc_stats().root_registrations,
        baseline.root_registrations
    );
}

fn execute(source: &str) {
    let artifact = artifact(source);
    let bytes = artifact.to_bytes().unwrap();
    let program = Program::from_artifact(
        KbcArtifact::from_bytes(&bytes).unwrap(),
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    let context = ExecutionContext::default();
    let mut config = EngineConfig::default();
    config.default_runtime.gc.collection_threshold = Some(1);
    let mut runtime = engine(config).runtime(context.clone());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    runtime.collect_garbage().unwrap();
    let baseline = runtime.gc_stats();
    for _ in 0..3 {
        assert_eq!(
            runtime
                .execute(&loaded, ProgramEntry::Main, &[], &context)
                .unwrap()
                .return_value
                .as_i32()
                .unwrap(),
            42
        );
        assert_eq!(runtime.resources().counters().current_call_depth, 0);
        assert_provider_released(&mut runtime, &program, &loaded, baseline);
    }
}

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn minimal_array_provider_executes_from_serialized_artifact() {
    execute(
        "fn main() -> i32 { val a: Vec<i32> = Vec::new(); a.push(20); a.push(22); if a.len() == 2u64 { a[0u64] + a[1u64] } else { 0 } }",
    );
}
*/

#[test]
fn provider_callback_retains_captures_partial_output_and_heap_results() {
    execute(
        r#"fn main() -> i32 {
        val count = [18];
        val arrays = provider::from_fn(2u64, |index| {
            count[0u64] = count[0u64] + 2;
            [count[0u64]]
        });
        arrays[0u64][0u64] + arrays[1u64][0u64]
    }"#,
    );
}

#[test]
fn zero_length_initialization_does_not_call_the_callback() {
    execute(
        r#"use core::array as _;
    fn main() -> i32 {
        val count = [42];
        val a = provider::from_fn(0u64, |index| { count[0u64] = 0; 1 });
        if a.len() == 0u64 { count[0u64] } else { 0 }
    }"#,
    );
}

#[test]
fn readonly_interfaces_expose_reads_and_hide_mutators_without_native_access_flags() {
    execute(
        "use core::array as _; fn main() -> i32 { val a = [20, 22]; val view: [i32] = a; if view.len() == 2u64 { view[0u64] + view[1u64] } else { 0 } }",
    );
}

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn readonly_list_methods_observe_mutation_through_a_concrete_alias() {
    execute(
        r#"use std::collections::{List};
fn main() -> i32 {
            val storage = Vec::from([20]);
            val view: List<i32> = storage;
            storage.push(22);
            match view.get(1u64) {
                Some(value) => view[0u64] + value,
                None => 0,
            }
        }"#,
    );
}
*/

#[test]
fn native_bindings_require_a_declared_name_and_the_exact_installed_contract() {
    let baseline = artifact("fn main() -> i32 { provider::from_fn(1u64, |i| { 42 }); 42 }");
    let owner = DefinitionId::root(ModuleIdentity::new("external", ["fixture"]).unwrap()).unwrap();
    let function = |name| owner.child(DefinitionKind::Function, name, 0).unwrap();
    let from_fn = function("from_fn");
    let forge = |binding: DefinitionId| {
        let mut forged = baseline.clone();
        alter_bindings(&mut forged, |id| {
            if *id == from_fn {
                *id = binding.clone();
            }
        });
        KbcArtifact::from_program(forged.program, Default::default(), &Default::default())
    };

    let foreign = DefinitionId::root(ModuleIdentity::root("unprovided"))
        .unwrap()
        .child(DefinitionKind::Function, "from_fn", 0)
        .unwrap();
    assert!(matches!(
        forge(foreign),
        Err(ArtifactValidationError::Bytecode(
            BytecodeVerificationError::InvalidPublicAbi
        ))
    ));

    // The provider record can claim a same-owner binding name. Runtime must still
    // check that the name is installed with the exact template for `from_fn`.
    let engine = engine(EngineConfig::default());
    for name in ["unknown", "hold"] {
        let forged = forge(function(name)).unwrap();
        let program =
            Program::from_artifact(forged, &Default::default(), &Default::default()).unwrap();
        let mut runtime = engine.runtime(Default::default());
        let error = runtime
            .load_program(&program, Default::default())
            .unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
        assert!(
            error
                .to_string()
                .contains("native declaration differs from its installed contract"),
            "{name}: {error}"
        );
        runtime.collect_garbage().unwrap();
        assert_eq!(runtime.gc_stats().root_registrations, 0);
        assert_eq!(runtime.resources().counters().current_call_depth, 0);
    }
}

#[test]
fn a_forged_source_signature_cannot_change_the_installed_native_signature() {
    fn change_result(function: &mut FnDecl) {
        let signature = &mut function.signature;
        if matches!(signature.name.as_str(), "number" | "main")
            && signature.return_type == Ty::builtin(BuiltinType::U8)
        {
            signature.return_type = Ty::builtin(BuiltinType::U16);
        }
    }
    let decl = declaration(
        "fixture",
        &[],
        include_str!("../../../../tests/fixtures/embedding/host/number-provider.kgr"),
    );
    let mut binding = NativeBindings::new(&decl);
    binding
        .bind(
            NativeTarget::Function { name: "number" },
            |_: &mut NativeCall<'_>| -> NativeResult<u8> { Ok(0) },
        )
        .unwrap();
    let engine = provider_engine(Default::default(), vec![binding], Default::default(), false);
    let checked = check(
        &engine,
        "fixture",
        "forged-signature.kgr",
        "fn main() -> u8 { fixture::number() }",
    )
    .unwrap();
    let mut original = engine.emit_artifact(&checked, Default::default()).unwrap();
    for module in &mut original.program.modules {
        for import in &mut module.native_imports {
            if import.instance.declaration.name() == Some("number")
                && import.signature.result == Ty::builtin(BuiltinType::U8)
            {
                import.signature.result = Ty::builtin(BuiltinType::U16);
            }
        }
        for declaration in &mut module.native_declarations {
            change_result(&mut declaration.function);
        }
        for contract in &mut module.trait_contracts {
            for method in &mut contract.abi.methods {
                change_result(method);
            }
        }
        for record in &mut module.named_declarations {
            if let NamedContract::Function(function) = &mut record.contract {
                change_result(function);
            }
        }
        for item in &mut module.public_items {
            match item {
                PublicItem::Function(function) => change_result(function),
                PublicItem::Trait(record) => {
                    for method in &mut record.methods {
                        change_result(method);
                    }
                }
                PublicItem::InherentTable(table) => {
                    for method in &mut table.methods {
                        change_result(method);
                    }
                }
                PublicItem::InterfaceTable(table) => {
                    for method in &mut table.methods {
                        change_result(method);
                    }
                }
                _ => {}
            }
        }
        for function in &mut module.functions {
            if !function.identity.as_ref().is_some_and(|identity| {
                matches!(identity.declaration.name(), Some("number" | "main"))
            }) {
                continue;
            }
            let semantic = &mut function.metadata.semantic;
            if semantic.result == Some(Ty::builtin(BuiltinType::U8)) {
                semantic.result = Some(Ty::builtin(BuiltinType::U16));
            }
            for ty in semantic.slots.values_mut() {
                if *ty == Ty::builtin(BuiltinType::U8) {
                    *ty = Ty::builtin(BuiltinType::U16);
                }
            }
        }
    }
    let previous = &original.program.update_evidence;
    let mut evidence = updates::build(
        &original.program.modules,
        updates::EvidenceInputs {
            sources: previous.sources.clone(),
            initializers: previous.initializers.clone(),
            selections: previous.selections.clone(),
            classifications: previous
                .bodies
                .iter()
                .map(|body| (body.requirement.origin.clone(), body.classification.clone()))
                .collect(),
        },
        &Default::default(),
    )
    .unwrap();
    evidence.source_manifest = previous.source_manifest.clone();
    original.program.update_evidence = evidence;
    // Alter only the native result and its caller, leaving the binding identity intact.
    // u8 and u16 share a representation: portable checks accept the forgery,
    // but installation must check the source ABI.
    let forged =
        KbcArtifact::from_program(original.program, Default::default(), &Default::default())
            .unwrap();
    let program = Program::from_artifact(forged, &Default::default(), &Default::default()).unwrap();
    let mut runtime = engine.runtime(Default::default());
    assert!(runtime.load_program(&program, Default::default()).is_err());
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.gc_stats().root_registrations, 0);
}

#[test]
fn callbacks_abort_without_retaining_native_state_or_partial_arrays() {
    let original = artifact(
        "fn main() -> i32 { val values = provider::from_fn(3u64, |i| { if i == 1u64 { 1 / 0 } else { 20 } }); values[0u64] }",
    );
    let program =
        Program::from_artifact(original, &Default::default(), &Default::default()).unwrap();
    let context = ExecutionContext::default();
    let mut runtime = engine(EngineConfig::default()).runtime(context.clone());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    runtime.collect_garbage().unwrap();
    let baseline = runtime.gc_stats();
    assert!(
        runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .is_err()
    );
    assert_eq!(runtime.resources().counters().current_call_depth, 0);
    assert_provider_released(&mut runtime, &program, &loaded, baseline);
    assert!(!runtime.is_quarantined());
}

#[test]
fn cancellation_boundaries_unwind_nested_provider_callbacks() {
    let program = Program::from_artifact(
        artifact("fn main() -> i32 { val values = provider::from_fn(2u64, |i| { provider::from_fn(1u64, |j| { [21] }) }); values[0u64][0u64][0u64] + values[1u64][0u64][0u64] }"),
        &Default::default(), &Default::default(),
    ).unwrap();
    let mut cancelled = 0;
    let mut finished = false;
    let mut config = EngineConfig::default();
    config.default_runtime.gc.collection_threshold = Some(1);
    // This scenario calls only the stateless from_fn callback. Each attempt still
    // gets fresh runtime state, heap, cancellation token and observer.
    let engine = engine(config);
    for at in 0..200 {
        let context = ExecutionContext::default();
        let mut runtime = engine.runtime(context.clone());
        let loaded = runtime.load_program(&program, Default::default()).unwrap();
        runtime.collect_garbage().unwrap();
        let baseline = runtime.gc_stats();
        let _selected_loaded = runtime.select_program(&loaded).unwrap();
        let options = kagari_runtime::session::ExecutionOptions {
            cancellation: context.cancellation.clone(),
            ..Default::default()
        };
        runtime
            .set_execution_observer(CancelAt {
                seen: Default::default(),
                at,
                token: context.cancellation.clone(),
            })
            .unwrap();
        let mut session = runtime.begin_execution(&_selected_loaded, options).unwrap();
        session.runtime().attach_execution_observer().unwrap();
        match session
            .runtime_mut()
            .execute(&loaded, ProgramEntry::Main, &[], &context)
        {
            Ok(report) => {
                assert_eq!(report.return_value.as_i32().unwrap(), 42);
                finished = true;
            }
            Err(error) => {
                assert_eq!(error.code(), "KG_RUNTIME_CANCELLED");
                cancelled += 1;
            }
        }
        assert_eq!(
            session.runtime().resources().counters().current_call_depth,
            0
        );
        drop(session);
        assert_provider_released(&mut runtime, &program, &loaded, baseline);
        assert!(!runtime.is_quarantined());
        if finished {
            break;
        }
    }
    assert!(finished);
    assert!(cancelled > 20);
}
