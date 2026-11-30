use crate::{
    BytecodeArtifact,
    context::ExecutionContext,
    declaration_export::ModuleDecl,
    engine::source_bindings::{NativeBindings, NativeCallableContract, NativeTarget},
    error::EmbeddingError,
    program::Program,
    runtime::tests::language::library_namespaces::{check_with_provider, install_provider},
};
use kagari_common::identity::{ModuleIdentity, PackageId, metadata::DefinitionMetadata};
use kagari_runtime::{
    host::HostError,
    module::entry::ProgramEntry,
    native::{assembly::authoring::PendingBinding, host},
    value::carriers::RootedValue,
};

use kagari_types::{
    declaration::host::{HostCallPolicy, HostFunctionEffects},
    scalar::BuiltinType,
    ty::Ty,
};

#[test]
fn host_results_preserve_builtin_array_shape_through_artifacts_and_binding_checks() {
    let package = PackageId("demo".into());
    let module = |source| {
        let declaration = ModuleDecl::from_source(
            ModuleIdentity {
                package: package.clone(),
                path: vec![],
            },
            source,
        )
        .unwrap();
        let mut bindings = NativeBindings::new(&declaration);
        let values_policy = HostCallPolicy {
            passing: vec![],
            effects: HostFunctionEffects {
                may_allocate: true,
                ..Default::default()
            },
        };
        let policy = values_policy.clone();
        bindings
            .bind_contract(
                NativeTarget::Function { name: "values" },
                move |signature, _| {
                    Ok(DefinitionMetadata::checked(
                        signature.definitions().clone(),
                        NativeCallableContract {
                            host_policy: Some(policy),
                            ..Default::default()
                        },
                        &Default::default(),
                    )
                    .unwrap())
                },
                PendingBinding::implementation(host::callback(values_policy, |context, _| {
                    let owner = context.runtime().execution_root().unwrap();
                    let root = context
                        .runtime_mut()
                        .alloc_array(
                            &owner,
                            Ty::Builtin(BuiltinType::I32),
                            &[RootedValue::from(40_i32)],
                        )
                        .unwrap();
                    context
                        .import(&root)
                        .map_err(|error| HostError::new(error.to_string()))
                })),
            )
            .unwrap();
        install_provider(Default::default(), bindings)
    };
    let engine = module(include_str!(
        "../../../../../tests/fixtures/language/collection_access/host_array_provider.kgr"
    ));

    assert!(matches!(
        check_with_provider(
            &engine,
            &package,
            "host-negative.kgr",
            "use demo; fn main() { demo::values().push(1); }"
        ),
        Err(EmbeddingError::Diagnostics { .. })
    ));
    let checked = check_with_provider(
        &engine,
        &package,
        "host-readonly.kgr",
        include_str!(
            "../../../../../tests/fixtures/language/collection_access/host_array_caller.kgr"
        ),
    )
    .unwrap();
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    let artifact =
        BytecodeArtifact::from_bytes(&artifact.records().to_bytes(artifact.definitions()).unwrap())
            .unwrap();
    let context = ExecutionContext {
        ..Default::default()
    };

    let mut runtime = engine.runtime(context.clone());
    let loaded_program =
        Program::from_artifact(artifact.clone(), &Default::default(), &Default::default()).unwrap();
    let loaded = runtime
        .load_program(&loaded_program, Default::default())
        .unwrap();
    assert_eq!(
        runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        42
    );
    let changed = module(include_str!(
        "../../../../../tests/fixtures/language/collection_access/host_tuple_provider.kgr"
    ));
    let mut mismatched = changed.runtime(context);
    assert!(
        mismatched
            .load_program(
                &Program::from_artifact(artifact, &Default::default(), &Default::default())
                    .unwrap(),
                Default::default()
            )
            .is_err()
    );
}
