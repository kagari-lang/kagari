#![cfg(feature = "source")]

use kagari::{
    context::{ExecutionContext, JitPolicy},
    engine::KagariEngine,
    program::Program,
};
use kagari_abi::representation::ValueType;
use kagari_bytecode::{
    artifact::KbcArtifact,
    instruction::{BytecodeInstruction, CallTarget, ConstantId, ConstantOperand, Slot},
    module::{
        BytecodeFunction, BytecodeModule, CallableTarget, FunctionMetadata, FunctionRecord,
        InstructionOrigin,
    },
    program::{
        BytecodeProgram, ModuleRef,
        updates::{self, EvidenceInputs},
    },
};
use kagari_common::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_compiler::{
    bytecode::lower_program_to_bytecode,
    source::{
        admission::CheckedCompilation, program::lower_program_to_mir,
        source_package::build_source_package,
    },
};
use kagari_contract::declarations::{
    FnDecl, TypeDef, TypeDefKind, callable::CallableImplementation,
};
use kagari_contract::{
    callable::{generic::GenericBody, shared::SharedCall},
    ids::FunctionRef,
    source::ExecutableOrigin,
    types::{
        ConcreteFunctionIdentity, PublicItem,
        named::{NamedContract, NamedDeclaration},
    },
    updates::{BodyClassification, SourceRecord},
};
use kagari_core_source::include_foundation;
use kagari_hir::analysis::AnalysisDatabase;
use kagari_runtime::{
    Runtime,
    error::{RuntimeError, RuntimeErrorKind},
    frame::ExecutionFrame,
    module::dispatch::CallRouteKind,
    native::{function_handle::Function, interfaces::Interface, objects::Object},
    reload::ReloadValidationError,
    session::{ExecutionEvent, ExecutionObserver},
    source::{SourceQuery, SourceUnavailableReason},
};
use kagari_source::{
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::declaration::FnSignatureCore;
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty},
    visibility::Visibility,
};

use std::{
    future::Future,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll, Waker},
};

fn prepare_typed_program(source: &str) -> Program {
    // Retain source observations using only the script and packaged core.
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("typed-calls.kgr", source.into(), SourceLayer::Base)
        .unwrap();
    let cancel = Default::default();
    let source = include_foundation(sources.snapshot(), &cancel).unwrap();
    let snapshot = AnalysisDatabase::default()
        .snapshot(source, &cancel)
        .unwrap();
    let checked = snapshot.check_program(root, &Default::default()).unwrap();
    let mir = lower_program_to_mir(
        &CheckedCompilation::from_program(&checked, &Default::default()).unwrap(),
        &Default::default(),
    )
    .unwrap();
    let bytecode = lower_program_to_bytecode(&mir, &Default::default()).unwrap();
    let package = build_source_package(
        &CheckedCompilation::from_program(&checked, &Default::default()).unwrap(),
        &bytecode,
        &Default::default(),
    )
    .unwrap();
    let artifact =
        KbcArtifact::from_verified(bytecode, Default::default(), &Default::default()).unwrap();
    let artifact =
        KbcArtifact::with_source_package(artifact, &package, &Default::default()).unwrap();
    Program::from_artifact(artifact, &Default::default(), &Default::default()).unwrap()
}

#[test]
fn existing_typed_handles_select_current_implementations_and_keep_closure_bodies() {
    let source = include_str!("../fixtures/embedding/typed/current-handles-v1.kgr");
    let first = prepare_typed_program(source);
    let second = prepare_typed_program(include_str!(
        "../fixtures/embedding/typed/current-handles-v2.kgr"
    ));
    let mut runtime = {
        let mut runtime = Runtime::default();
        runtime.set_default_context(Default::default());
        runtime
    };
    let program = runtime.load_program(&first, Default::default()).unwrap();
    let function = runtime
        .bind_function::<(), i32>(&program.root(), "selected")
        .unwrap();
    let named_factory = runtime
        .bind_function::<(), Function<(), i32>>(&program.root(), "named")
        .unwrap();
    let closure_factory = runtime
        .bind_function::<(), Function<(), i32>>(&program.root(), "closure")
        .unwrap();
    let make = runtime
        .bind_function::<(), Object>(&program.root(), "make")
        .unwrap();
    let view = runtime
        .bind_function::<(), Interface>(&program.root(), "view")
        .unwrap();
    let named = runtime.call(&named_factory, ()).unwrap();
    assert!(named.call_route().is_some());
    let closure = runtime.call(&closure_factory, ()).unwrap();
    let object = runtime.call(&make, ()).unwrap();
    let interface = runtime.call(&view, ()).unwrap();
    let method = runtime
        .bind_method::<(), i32>(object.object_type(), "read")
        .unwrap();
    let interface_method = interface
        .member(&mut runtime, "read")
        .and_then(|member| runtime.bind_interface_method::<(), i32>(&member))
        .unwrap();
    assert_eq!(runtime.call(&function, ()).unwrap(), 10);
    runtime
        .program(&program)
        .map_err(ReloadValidationError::Runtime)
        .and_then(|base| base.prepare_replacement(&second, &Default::default()))
        .and_then(|candidate| runtime.replace_program(&program, &candidate, Default::default()))
        .unwrap();
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.call(&function, ()).unwrap(), 20);
    let rebound = runtime
        .bind_function::<(), i32>(&program.root(), "selected")
        .unwrap();
    assert_eq!(runtime.call(&rebound, ()).unwrap(), 7);
    assert_eq!(runtime.call(&named, ()).unwrap(), 20);
    assert_eq!(runtime.call(&closure, ()).unwrap(), 120);
    let fresh_closure = runtime.call(&closure_factory, ()).unwrap();
    assert_eq!(runtime.call(&fresh_closure, ()).unwrap(), 220);
    let current = runtime.select_program(&program).unwrap();
    runtime
        .with_context(&current, &Default::default(), |cx| {
            assert_eq!(object.call(cx, &method, ())?, 21);
            assert_eq!(interface.call(cx, &interface_method, ())?, 21);
            Ok(())
        })
        .unwrap();
    let fresh = runtime.call(&make, ()).unwrap();
    runtime
        .with_context(&current, &Default::default(), |cx| {
            assert_eq!(fresh.call(cx, &method, ())?, 21);
            Ok(())
        })
        .unwrap();
    let mut foreign = {
        let mut runtime = Runtime::default();
        runtime.set_default_context(Default::default());
        runtime
    };
    let foreign_program = foreign.load_program(&first, Default::default()).unwrap();
    let foreign_function = foreign
        .bind_function::<(), i32>(&foreign_program.root(), "selected")
        .unwrap();
    assert_eq!(foreign.call(&foreign_function, ()).unwrap(), 10);
    assert_eq!(
        foreign.call(&function, ()).unwrap_err().kind(),
        RuntimeErrorKind::ModuleValidation
    );
}

#[test]
fn typed_shared_handle_uses_the_client_witness_after_provider_reload() {
    let (first, declaration, payload) = shared_entry_program(10);
    let (second, _, _) = shared_entry_program(20);
    let mut runtime = Runtime::default();
    runtime.set_default_context(Default::default());
    let installed = runtime.load_program(&first, Default::default()).unwrap();
    let old = runtime.select_program(&installed).unwrap();
    let old_token = runtime.publication_token(&installed).unwrap();
    let args = runtime.resolve_type_arguments(&old, &[payload]).unwrap();
    let function = runtime
        .bind_function_application_declaration::<(), i32>(&installed.root(), &declaration, &args)
        .unwrap();
    assert_eq!(function.call_route().unwrap().kind(), CallRouteKind::Shared);
    let pinned = function.prepare_call(&mut runtime).unwrap();
    assert_eq!(pinned.owner().publication_token(), old_token);
    assert_eq!(pinned.owner().bytecode.identity, *declaration.module());
    assert_ne!(pinned.owner().slot(), old.slot());
    assert!(pinned.owner().bytecode.dependencies.is_empty());
    assert_eq!(runtime.call(&function, ()).unwrap(), 10);

    let replacement = runtime
        .program(&installed)
        .unwrap()
        .prepare_replacement(&second, &Default::default())
        .unwrap();
    runtime
        .replace_program(&installed, &replacement, Default::default())
        .unwrap();
    let current = runtime.select_program(&installed).unwrap();
    assert_ne!(current.publication_token(), old_token);
    assert_eq!(
        function
            .prepare_call(&mut runtime)
            .unwrap()
            .owner()
            .publication_token(),
        current.publication_token()
    );
    runtime
        .with_context(&current, &Default::default(), |cx| {
            assert_eq!(pinned.call_with_options(cx, (), Default::default())?, 10);
            Ok(())
        })
        .unwrap();
    drop(pinned);
    runtime.collect_garbage().unwrap();
    assert_eq!(
        runtime.validate_executable_module(&old).unwrap_err().kind(),
        RuntimeErrorKind::StaleHandle
    );
    assert_eq!(runtime.call(&function, ()).unwrap(), 20);
}

// A checked shared witness is authored directly so concrete specialization cannot
// relocate the provider or make its lexical scope depend on the client.
fn shared_entry_program(answer: i32) -> (Program, DefinitionId, Ty) {
    let client = ModuleIdentity::single_file("shared-client.kgr");
    let provider = ModuleIdentity::single_file("shared-provider.kgr");
    let child = |module: &ModuleIdentity, kind, name| {
        DefinitionId::root(module.clone())
            .unwrap()
            .child(kind, name, 0)
            .unwrap()
    };
    let declaration = child(&provider, DefinitionKind::Function, "read");
    let witness = child(&client, DefinitionKind::Function, "witness");
    let payload = child(&client, DefinitionKind::Struct, "Payload");
    let ty = Ty::Struct(NominalTy {
        declaration: payload,
        arguments: vec![],
        associated_types: Default::default(),
    });
    let parameter = GenericParam {
        owner: (&declaration).into(),
        position: 0,
    };
    let scalar = Ty::Builtin(BuiltinType::I32);
    let (read, mut provider) = shared_entry_member(
        declaration.clone(),
        vec![parameter],
        Visibility::Public,
        BytecodeInstruction::LoadConst {
            dst: Slot::new(0),
            constant: ConstantId::new(0),
        },
    );
    provider.constants.push(ConstantOperand::I32(answer));
    let (witness, mut client) = shared_entry_member(
        witness,
        vec![],
        Visibility::Private,
        BytecodeInstruction::Call {
            dst: Some(Slot::new(0)),
            callee: CallTarget::Shared {
                module: ModuleRef::new(1),
                target: CallableTarget::Script(FunctionRef::new(0)),
                contract: Box::new(SharedCall {
                    instance: read.clone(),
                    implementation: CallableImplementation::Script,
                    arguments: vec![ty.clone()],
                    signature: Signature {
                        params: vec![],
                        result: scalar,
                    },
                    operations: vec![],
                    constructions: vec![],
                    receiver_access: None,
                }),
            },
            args: vec![],
        },
    );
    client.dependencies.push(ModuleRef::new(1));
    client.public_items.push(PublicItem::Type(TypeDef {
        name: "Payload".into(),
        kind: TypeDefKind::Struct,
        generic_params: vec![],
        bounds: vec![],
        fields: vec![],
        variants: vec![],
    }));

    let modules = vec![client, provider];
    let inputs = EvidenceInputs {
        sources: [(&witness, &modules[0]), (&read, &modules[1])]
            .into_iter()
            .map(|(identity, module)| SourceRecord {
                declaration: identity.declaration.clone(),
                generic: module.functions[0].metadata.semantic.generic.clone(),
                tokens: vec![],
                inputs: vec![],
                calls: vec![],
                bodies: vec![],
            })
            .collect(),
        classifications: [witness, read]
            .into_iter()
            .map(|identity| {
                let classification = BodyClassification::Named(identity.declaration.clone());
                (identity, classification)
            })
            .collect(),
        initializers: vec![],
        selections: vec![],
    };
    let cancel = Default::default();
    let update_evidence = updates::build(&modules, inputs, &cancel).unwrap();
    let bytecode = BytecodeProgram {
        root: ModuleRef::new(0),
        modules,
        exports: Default::default(),
        update_evidence,
    };
    let artifact = KbcArtifact::from_program(bytecode, Default::default(), &cancel).unwrap();
    (
        Program::from_artifact(artifact, &Default::default(), &cancel).unwrap(),
        declaration,
        ty,
    )
}

fn shared_entry_member(
    declaration: DefinitionId,
    parameters: Vec<GenericParam>,
    visibility: Visibility,
    instruction: BytecodeInstruction,
) -> (ConcreteFunctionIdentity, BytecodeModule) {
    let result = Ty::Builtin(BuiltinType::I32);
    let id = FunctionRef::new(0);
    let name = declaration.name().unwrap().to_owned();
    let instance = ConcreteFunctionIdentity {
        generated: None,
        declaration: declaration.clone(),
        arguments: vec![],
    };
    let mut metadata = FunctionMetadata {
        return_type: ValueType::I32,
        slots: vec![ValueType::I32],
        origins: (0..2)
            .map(|instruction| InstructionOrigin {
                instruction,
                span: Default::default(),
                line: None,
                column: None,
            })
            .collect(),
        ..Default::default()
    };
    metadata.semantic.generic = (!parameters.is_empty()).then(|| GenericBody {
        parameters: parameters.clone(),
        bounds: vec![],
    });
    metadata.semantic.slots.insert(0, result.clone());
    metadata.semantic.result = Some(result.clone());
    let abi = FnDecl {
        implementation: CallableImplementation::Script,
        host_policy: None,
        method_policy: Default::default(),
        signature: FnSignatureCore {
            name: name.clone(),
            generic_params: parameters,
            bounds: vec![],
            params: vec![],
            return_type: result,
        },
    };
    let module = BytecodeModule {
        identity: declaration.module().clone(),
        types: vec![ValueType::I32],
        functions: vec![BytecodeFunction {
            id,
            identity: Some(instance.clone()),
            name: name.clone(),
            parameter_count: 0,
            slot_count: 1,
            instructions: vec![instruction, BytecodeInstruction::Return(Some(Slot::new(0)))],
            metadata,
        }],
        function_table: vec![FunctionRecord {
            id,
            identity: Some(instance.clone()),
            name,
            params: vec![],
            return_type: ValueType::I32,
            effects: Default::default(),
        }],
        public_items: (visibility == Visibility::Public)
            .then(|| PublicItem::Function(abi.clone()))
            .into_iter()
            .collect(),
        named_declarations: vec![NamedDeclaration {
            declaration,
            visibility,
            ambiguous_local_body: None,
            contract: NamedContract::Function(abi),
        }],
        ..Default::default()
    };
    (instance, module)
}

#[test]
fn async_typed_admission_retains_selected_factory_before_any_poll() {
    let source = include_str!("../fixtures/embedding/typed/async-admission-v1.kgr");
    let first = prepare_typed_program(source);
    let second = prepare_typed_program(include_str!(
        "../fixtures/embedding/typed/async-admission-v2.kgr"
    ));
    let mut runtime = Runtime::default();
    runtime.set_default_context(Default::default());
    let program = runtime.load_program(&first, Default::default()).unwrap();
    let function = runtime
        .bind_async_function::<(), i32>(&program.root(), "run")
        .unwrap();
    let mut admitted = runtime.submit_async(&function, ()).unwrap();
    runtime
        .program(&program)
        .map_err(ReloadValidationError::Runtime)
        .and_then(|base| base.prepare_replacement(&second, &Default::default()))
        .and_then(|candidate| runtime.replace_program(&program, &candidate, Default::default()))
        .unwrap();
    runtime.collect_garbage().unwrap();
    let mut current = runtime.submit_async(&function, ()).unwrap();
    let mut cx = Context::from_waker(Waker::noop());
    let mut results = (None, None);
    for _ in 0..100 {
        let _ = runtime.poll(&mut cx);
        if results.0.is_none()
            && let Poll::Ready(result) = Pin::new(&mut admitted).poll(&mut cx)
        {
            results.0 = Some(result.unwrap());
        }
        if results.1.is_none()
            && let Poll::Ready(result) = Pin::new(&mut current).poll(&mut cx)
        {
            results.1 = Some(result.unwrap());
        }
        if results.0.is_some() && results.1.is_some() {
            break;
        }
    }
    assert_eq!(results, (Some(12), Some(102)));
}

#[test]
fn interface_source_targets_distinguish_unbound_members_from_observed_implementations() {
    let source = include_str!("../fixtures/embedding/typed/interface-source-v1.kgr");
    let first = prepare_typed_program(source);
    let second = prepare_typed_program(include_str!(
        "../fixtures/embedding/typed/interface-source-v2.kgr"
    ));
    let mut runtime = Runtime::default();
    runtime.set_default_context(Default::default());
    let program = runtime.load_program(&first, Default::default()).unwrap();
    let old_module = runtime.select_program(&program).unwrap();
    let integer = runtime
        .bind_function::<(), Interface>(&program.root(), "integer")
        .unwrap();
    let boolean = runtime
        .bind_function::<(), Interface>(&program.root(), "boolean")
        .unwrap();
    let integer = runtime.call(&integer, ()).unwrap();
    let boolean = runtime.call(&boolean, ()).unwrap();
    let method = integer
        .member(&mut runtime, "read")
        .and_then(|member| runtime.bind_interface_method::<(), i32>(&member))
        .unwrap();
    let later = integer
        .member(&mut runtime, "later")
        .and_then(|member| runtime.bind_async_interface_method::<(), i32>(&member))
        .unwrap();
    let unbound = method.source_target();
    let unbound_async = later.source_target();
    for (target, name) in [(&unbound, "read"), (&unbound_async, "later")] {
        let SourceQuery::Unavailable(info) = runtime.function_source(target).unwrap() else {
            panic!("an unbound member must not claim a default or concrete implementation");
        };
        assert_eq!(info.reason, SourceUnavailableReason::NoObservedBody);
        let declaration = info.declaration.unwrap();
        let names: Vec<_> = declaration
            .segments()
            .into_iter()
            .map(|segment| segment.name)
            .collect();
        assert_eq!(names, ["Inspect", name]);
        assert!(info.application.is_none());
        assert!(info.target.is_none());
        assert!(info.executable.is_none());
    }
    let rooted = integer.prepare_call(&mut runtime, &method).unwrap();
    let target = rooted.source_target(&mut runtime).unwrap();
    let other = boolean.prepare_call(&mut runtime, &method).unwrap();
    let other_target = other.source_target(&mut runtime).unwrap();
    let history = runtime.source_snapshot(&program).unwrap();
    let SourceQuery::Available(old) = runtime.function_source(&target).unwrap() else {
        panic!("retained source package must identify the selected implementation");
    };
    assert_eq!(old.text, "fn read(self) -> i32 { 7 }");
    let SourceQuery::Available(other_source) = runtime.function_source(&other_target).unwrap()
    else {
        panic!("second receiver implementation source");
    };
    assert_eq!(other_source.text, "fn read(self) -> i32 { 9 }");
    assert_ne!(old.target, other_source.target);
    runtime
        .program(&program)
        .map_err(ReloadValidationError::Runtime)
        .and_then(|base| base.prepare_replacement(&second, &Default::default()))
        .and_then(|candidate| runtime.replace_program(&program, &candidate, Default::default()))
        .unwrap();
    let SourceQuery::Available(current) = runtime.function_source(&target).unwrap() else {
        panic!("retained ordinary method target must observe current code");
    };
    assert_eq!(current.text, "fn read(self) -> i32 { 17 }");
    assert_ne!(current.publication, old.publication);
    drop((rooted, other, integer, boolean, method, later));
    runtime.collect_garbage().unwrap();
    assert_eq!(
        runtime
            .validate_executable_module(&old_module)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::StaleHandle
    );
    let SourceQuery::Available(after_release) = runtime.function_source(&target).unwrap() else {
        panic!("current route must not require its original receiver or executable");
    };
    assert_eq!(after_release.text, current.text);
    assert_eq!(after_release.publication, current.publication);
    let SourceQuery::Available(other_current) = runtime.function_source(&other_target).unwrap()
    else {
        panic!("route must preserve the originally bound receiver's implementation");
    };
    assert_eq!(other_current.text, other_source.text);
    assert_eq!(other_current.publication, current.publication);
    let SourceQuery::Available(historical) = history.function(&old.declaration) else {
        panic!("explicit source snapshot must preserve history after executable reclamation");
    };
    assert_eq!(historical.text, old.text);
    assert_eq!(historical.publication, old.publication);
    assert!(
        matches!(runtime.function_source(&unbound).unwrap(), SourceQuery::Unavailable(info)
        if info.reason == SourceUnavailableReason::NoObservedBody && info.declaration.is_some())
    );
    assert!(Runtime::default().function_source(&target).is_err());
    assert!(Runtime::default().function_source(&unbound_async).is_err());
}

#[test]
fn interface_source_targets_intrinsic_bridges_survive_executable_reclamation() {
    let source = include_str!("../fixtures/embedding/typed/intrinsic-source-v1.kgr");
    let first = prepare_typed_program(source);
    let second = prepare_typed_program(include_str!(
        "../fixtures/embedding/typed/intrinsic-source-v2.kgr"
    ));
    let mut runtime = Runtime::default();
    runtime.set_default_context(Default::default());
    let program = runtime.load_program(&first, Default::default()).unwrap();
    let old_module = runtime.select_program(&program).unwrap();
    let mut observations = Vec::new();
    for name in ["primitive", "tuple"] {
        let factory = runtime
            .bind_function::<(), Interface>(&program.root(), name)
            .unwrap();
        let receiver = runtime.call(&factory, ()).unwrap();
        let method = receiver
            .member(&mut runtime, "hash")
            .and_then(|member| runtime.bind_interface_method::<(), i64>(&member))
            .unwrap();
        let rooted = receiver.prepare_call(&mut runtime, &method).unwrap();
        let target = rooted.source_target(&mut runtime).unwrap();
        let SourceQuery::Unavailable(before) = runtime.function_source(&target).unwrap() else {
            panic!("intrinsic bridge must not fabricate authored text");
        };
        assert_eq!(before.reason, SourceUnavailableReason::NativeOrigin);
        assert_eq!(
            before.executable.as_ref().unwrap().origin,
            ExecutableOrigin::Intrinsic
        );
        assert!(before.application.is_some());
        assert!(before.target.is_some());
        assert!(before.native_binding.is_none());
        observations.push((target, before));
    }
    runtime
        .program(&program)
        .map_err(ReloadValidationError::Runtime)
        .and_then(|base| base.prepare_replacement(&second, &Default::default()))
        .and_then(|candidate| runtime.replace_program(&program, &candidate, Default::default()))
        .unwrap();
    runtime.collect_garbage().unwrap();
    assert_eq!(
        runtime
            .validate_executable_module(&old_module)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::StaleHandle
    );
    for (target, before) in observations {
        let SourceQuery::Unavailable(after) = runtime.function_source(&target).unwrap() else {
            panic!("intrinsic bridge diagnostic must survive executable reclamation");
        };
        assert_eq!(after.reason, SourceUnavailableReason::NativeOrigin);
        assert_eq!(after.publication, before.publication);
        assert_eq!(after.target, before.target);
        assert_eq!(after.application, before.application);
        assert_eq!(after.executable, before.executable);
        assert_eq!(after.native_binding, before.native_binding);
    }
}

#[derive(Debug)]
struct Observer(Arc<AtomicUsize>);

impl ExecutionObserver for Observer {
    fn observe(
        &mut self,
        _: &Runtime,
        _: ExecutionEvent,
        _: &[ExecutionFrame],
    ) -> Result<(), RuntimeError> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

#[test]
fn bound_calls_use_the_sdk_execution_context_and_return_retained_values() {
    let engine = KagariEngine::default();
    let artifact = engine
        .compile_to_artifact(
            SourceFile::new(
                "memory://calls.kgr",
                include_str!("../fixtures/embedding/typed/bound-execution-context.kgr"),
            ),
            Default::default(),
        )
        .unwrap();
    let program =
        Program::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    runtime.collect_garbage().unwrap();
    let baseline = runtime.gc_stats();
    let _selected_loaded = runtime.select_program(&loaded).unwrap();
    let make = runtime
        .bind_function::<(), Object>(&loaded.root(), "make")
        .unwrap();
    let make_callback = runtime
        .bind_function::<(), Function<(), i32>>(&loaded.root(), "make_callback")
        .unwrap();
    assert_eq!(
        runtime
            .bind_function::<(), bool>(&loaded.root(), "make")
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::ModuleValidation,
    );
    let player = runtime.call_with_context(&make, (), &context).unwrap();
    let callback = runtime
        .call_with_context(&make_callback, (), &context)
        .unwrap();
    runtime.collect_garbage().unwrap();
    assert_eq!(
        runtime.call_with_context(&callback, (), &context).unwrap(),
        42
    );
    let hp = runtime
        .bind_field::<i32>(player.object_type(), "hp")
        .unwrap();
    let damage = runtime
        .bind_method::<(i32,), i32>(player.object_type(), "damage")
        .unwrap();
    let observations = Arc::new(AtomicUsize::new(0));
    runtime
        .set_execution_observer(Observer(observations.clone()))
        .unwrap();
    let remaining = runtime
        .with_context(&_selected_loaded, &context, |cx| {
            assert_eq!(player.get(cx, &hp)?, 42);
            player.set(cx, &hp, 100)?;
            player.call(cx, &damage, (10,))
        })
        .unwrap();
    assert_eq!(remaining, 90);
    assert!(observations.load(Ordering::Relaxed) > 0);
    let cancelled = ExecutionContext::default();
    cancelled.cancellation.cancel();
    assert!(runtime.call_with_context(&make, (), &cancelled).is_err());
    assert!(
        runtime
            .with_context(&_selected_loaded, &cancelled, |cx| player.set(cx, &hp, 0))
            .is_err()
    );
    assert_eq!(
        runtime
            .with_context(&_selected_loaded, &context, |cx| player.get(cx, &hp))
            .unwrap(),
        90
    );
    let unsupported = ExecutionContext {
        jit_policy: JitPolicy::Enabled,
        ..Default::default()
    };
    assert!(
        runtime
            .call_with_context(&callback, (), &unsupported)
            .is_err()
    );
    assert_eq!(
        runtime.call_with_context(&callback, (), &context).unwrap(),
        42
    );
    drop((callback, player, hp, damage, make, make_callback));
    let replacement = runtime
        .program(&loaded)
        .unwrap()
        .prepare_replacement(&program, &Default::default())
        .unwrap();
    runtime
        .replace_program(&loaded, &replacement, Default::default())
        .unwrap();
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.gc_stats().objects, baseline.objects);
    assert_eq!(
        runtime.gc_stats().root_registrations,
        baseline.root_registrations
    );
}
