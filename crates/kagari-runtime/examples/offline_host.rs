//! Cold common declarations link before execution and retain session/reload behavior.
//! Run with `cargo run -p kagari-runtime --example offline_host`.
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_bytecode::{
    artifact::{ArtifactBuildOptions, KbcArtifact},
    instruction::NativeImportId,
    module::{BytecodeModule, CallableTarget},
    program::{
        BytecodeProgram, ModuleRef,
        updates::{self, EvidenceInputs},
    },
};
use kagari_exec::{
    declarations::{
        FnDecl,
        callable::{CallableImplementation, MethodPolicy},
        host::{HostCallPolicy, HostFunctionEffects},
        module::ModuleDecl,
    },
    exec_types::{
        ConcreteFunctionIdentity, PublicItem,
        named::{NamedContract, NamedDeclaration},
    },
    native_import::NativeImport,
    updates::SourceRecord,
};
use kagari_runtime::module::VerifiedProgram;
use kagari_runtime::{
    Runtime,
    frame::driver::ReturnAction,
    host::HostCallContext,
    module::ExecutableModule,
    native::{
        binding::NativeResult, builder::ModuleBuilder, catalog::DeclarationCatalog,
        conversion::context::ConversionContext, host::callback,
    },
    session::TraceValue,
    value::{carriers::RootedValue, view::ValueView},
};
use kagari_types::declaration::FnSignatureCore;
use kagari_types::{callable::Signature, scalar::BuiltinType, ty::Ty, visibility::Visibility};
use std::{collections::BTreeMap, error::Error};

fn cold_declarations() -> Result<ModuleDecl, Box<dyn Error>> {
    let identity = ModuleIdentity::root("demo");
    let root = DefinitionId::root((identity).clone())?;
    let limit = (root).child(DefinitionKind::Function, "limit", 0)?;
    let mut declarations = ModuleDecl::new(identity);
    declarations.functions.push(FnDecl {
        implementation: CallableImplementation::Native(limit.clone()),
        host_policy: Some(HostCallPolicy {
            passing: vec![],
            effects: HostFunctionEffects {
                may_read_immutable_configuration: true,
                ..Default::default()
            },
        }),
        method_policy: MethodPolicy::default(),
        signature: FnSignatureCore {
            name: "limit".into(),
            generic_params: vec![],
            bounds: vec![],
            params: vec![],
            return_type: Ty::Builtin(BuiltinType::I32),
        },
    });
    declarations
        .documentation
        .insert(limit, "Read the immutable request limit snapshot.".into());
    Ok(declarations)
}

fn invoke_limit(runtime: &mut Runtime, owner: &ExecutableModule) -> NativeResult<RootedValue> {
    let mut conversion = ConversionContext::new(runtime, owner)?;
    let arguments = conversion.argument_values(&[])?;
    let mut stack_activation = conversion.runtime_mut().enter_execution_stack(owner)?;
    stack_activation.with(|runtime, stack| {
        stack.push_callable(
            runtime,
            owner.clone(),
            CallableTarget::Native(NativeImportId::new(0)),
            arguments,
            None,
        )?;
        stack.start_native_entry(runtime, |_, _, _, _, _| {
            unreachable!("limit never calls script")
        })?;
        let ReturnAction::Complete(value) = stack.finish_native_return(runtime)? else {
            panic!("root native return");
        };
        stack.retain_result(runtime, value)
    })
}

fn main() -> Result<(), Box<dyn Error>> {
    // A separate tool can author and encode this contract without Rust implementations.
    let cold = cold_declarations()?;
    let records = &cold;
    let required = records.native_declarations()?;
    let limit = &required[0];
    let CallableImplementation::Native(binding) = &limit.function.implementation else {
        unreachable!("authored native entry")
    };
    let import = NativeImport {
        receiver_access: None,
        result_adapter: None,
        generic: None,
        instance: ConcreteFunctionIdentity {
            generated: None,
            declaration: limit.declaration.clone(),
            arguments: vec![],
        },
        binding: binding.clone(),
        signature: Signature {
            params: vec![],
            result: limit.function.signature.return_type.clone(),
        },
        requirements: vec![],
        callables: vec![],
    };
    let named = NamedDeclaration {
        declaration: limit.declaration.clone(),
        visibility: Visibility::Public,
        ambiguous_local_body: None,
        contract: NamedContract::Function(limit.function.clone()),
    };
    let source = SourceRecord {
        declaration: limit.declaration.clone(),
        generic: None,
        tokens: vec![],
        inputs: vec![],
        calls: vec![],
        bodies: vec![],
    };
    let modules = vec![BytecodeModule {
        identity: records.identity.clone(),
        source_name: "offline-demo".into(),
        public_items: vec![PublicItem::Function(limit.function.clone())],
        named_declarations: vec![named],
        native_declarations: required,
        native_imports: vec![import],
        ..Default::default()
    }];
    let update_evidence = updates::build(
        &modules,
        EvidenceInputs {
            sources: vec![source],
            initializers: vec![],
            selections: vec![],
            classifications: Default::default(),
        },
        &Default::default(),
    )?;
    let artifact = KbcArtifact::from_program(
        BytecodeProgram {
            exports: Default::default(),
            root: ModuleRef::new(0),
            modules,
            update_evidence,
        },
        ArtifactBuildOptions::default(),
        &Default::default(),
    )?;
    let bytes = artifact.to_bytes()?;
    let decoded = KbcArtifact::from_bytes(&bytes)?;

    let mut builder =
        ModuleBuilder::from_declaration(cold, &DeclarationCatalog::default(), BTreeMap::new())?;
    let function = builder.declared_function("limit")?;
    let immutable_limit = 42;
    builder.bind(
        function,
        callback(
            HostCallPolicy {
                passing: vec![],
                effects: HostFunctionEffects {
                    may_read_immutable_configuration: true,
                    ..Default::default()
                },
            },
            move |_: &mut HostCallContext<'_>, _: &[ValueView<'_>]| {
                Ok(ValueView::from(immutable_limit))
            },
        ),
    )?;
    let installed = builder.finish()?;
    let mut runtime = Runtime::default();
    installed.install(&mut runtime)?;
    decoded.validate_for_loader(&Default::default(), &Default::default())?;
    let loaded_program = runtime.load_verified_program(
        "offline-demo",
        VerifiedProgram::new(decoded.program, &Default::default())?,
    )?;
    let loaded = runtime.select_program(&loaded_program)?;
    runtime.collect_garbage()?;
    let root_baseline = runtime.gc_stats().root_registrations;
    let mut options = runtime.execution_options();
    options.record_host_calls = true;
    options.inputs.unix_time_millis = 1_000;
    let mut session = runtime.begin_execution(&loaded, options)?;
    assert_eq!(
        invoke_limit(session.runtime_mut(), &loaded)?.as_i32(),
        Some(42)
    );
    let trace = session.trace().expect("recording was enabled");
    assert_eq!(trace.code_fingerprint, loaded.program_fingerprint());
    assert_eq!(trace.inputs.unix_time_millis, 1_000);
    assert_eq!(trace.host_calls.len(), 1);
    assert_eq!(trace.host_calls[0].symbol, "demo::limit");
    assert_eq!(trace.host_calls[0].outcome, Some(Ok(TraceValue::I32(42))));
    drop(session);
    let module = loaded.to_unverified();
    let candidate = runtime.stage_reload_program(
        &loaded_program,
        None,
        BytecodeProgram {
            exports: Default::default(),
            root: ModuleRef::new(0),
            modules: vec![module],
            // No records changed; retain their exact certificate in the same scope.
            // Raw reload still verifies it independently before admission.
            update_evidence: loaded.verified_program().update_evidence().clone(),
        },
    )?;
    let mut initialization = runtime.begin_candidate_initialization(&candidate)?;
    assert_eq!(
        invoke_limit(initialization.runtime_mut(), candidate.module())?.as_i32(),
        Some(42)
    );
    drop(initialization);
    runtime.publish_staged_reload(candidate)?;
    runtime.collect_garbage()?;
    assert_eq!(runtime.gc_stats().root_registrations, root_baseline);
    assert!(runtime.execution_id().is_none());
    assert_eq!(runtime.resources().counters().current_call_depth, 0);
    println!(
        "common offline contract: {} bytes; immutable configuration returned 42",
        bytes.len()
    );
    Ok(())
}
