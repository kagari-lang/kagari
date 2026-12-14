mod pairs;

use std::sync::Arc;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_core_source::include_foundation;
use kagari_exec::declarations::{
    FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
    callable::CallableImplementation, executable::ExecutableModule, native::NativeStorageLayout,
};
use kagari_sema::{compile_input::provider::project_provider_modules, db::SemanticDb};
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::ty::{Ty, TyKind};

use crate::{
    api::{
        engine::Engine,
        program::Program,
        value::{FutureRoot, StringRoot, TaskScopeRoot},
    },
    code::{Bindings, LinkError},
    error::{RuntimeError, RuntimeErrorKind},
    native::binding::NativeLinkFault,
    task::scope::TASK_MODULE,
    vm::{Fault, RuntimeLimits, driver::DriveStatus},
};

use super::CompactProviders;

const PROVIDER: &str = include_str!("../../../tests/fixtures/compact-kernel-task-provider.kgr");
const APPLICATION: &str = include_str!("../../../tests/fixtures/compact-kernel-task-spawn.kgr");

fn load(cancel: &CancellationToken) -> Program {
    let (bindings, product) =
        authored_product("compact-kernel-task-spawn.kgr", APPLICATION, cancel);
    Engine::new(bindings).link(product, cancel).unwrap()
}

fn authored_product(
    uri: &str,
    application: &str,
    cancel: &CancellationToken,
) -> (Bindings, VerifiedCompactProgram) {
    let (provider, evidence) = task_provider(cancel);
    let installed = CompactProviders::core(cancel).unwrap();
    assert_eq!(evidence.native_declarations.len(), 4);

    let app = Arc::new(SourceFile::new(uri, application));
    let sources = candidate_sources(SourceSnapshot::single_file(app.clone()), &provider, cancel);
    let verified = compile(&sources, &app, &evidence, cancel);
    let bytes = CompactArtifact::from_verified(verified, cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap();
    drop((sources, provider, app));
    let (product, source) = CompactArtifact::from_bytes(&bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let uninstalled = CompactArtifact::from_bytes(&bytes, cancel)
        .unwrap()
        .into_parts()
        .0;
    assert!(matches!(
        Engine::default().link(uninstalled, cancel),
        Err(LinkError::NativeImport {
            source: NativeLinkFault::Missing,
            ..
        })
    ));
    let bindings = Bindings {
        native: Some(Arc::new(installed.into_native())),
        ..Bindings::default()
    };
    (bindings, product)
}

fn task_provider(cancel: &CancellationToken) -> (Arc<SourceFile>, ExecutableModule) {
    let provider = Arc::new(
        SourceFile::new_in_module("memory:///task.kgr", PROVIDER, TASK_MODULE.clone()).unwrap(),
    );
    let providers = candidate_sources(SourceSnapshot::default(), &provider, cancel);

    // Seal the declaration owner before seeing the application. Only the
    // authored candidate replaces Core task syntax, in this memory snapshot.
    let snapshot = SemanticDb::default()
        .snapshot(providers.clone(), cancel)
        .unwrap();
    let [owner] = project_provider_modules(&snapshot, [provider.id()], cancel)
        .unwrap()
        .try_into()
        .ok()
        .unwrap();
    let evidence = ExecutableModule {
        identity: owner.identity,
        native_declarations: owner
            .native_signatures
            .into_iter()
            .map(|(id, function)| NativeDeclaration {
                declaration: id.clone(),
                function: FnDecl {
                    signature: function.signature,
                    implementation: CallableImplementation::Native(id),
                    method_policy: Default::default(),
                    host_policy: None,
                },
                callable_requirements: vec![],
                concrete_result: None,
            })
            .collect(),
        native_storage: owner
            .types
            .into_iter()
            .filter(|ty| matches!(ty.name.as_str(), "Task" | "TaskScope"))
            .map(|ty| {
                assert!(ty.fields.is_empty());
                let id = DefinitionId::root(TASK_MODULE.clone())
                    .unwrap()
                    .child(DefinitionKind::NativeType, &ty.name, 0)
                    .unwrap();
                TypeDeclaration {
                    definition: TypeDef {
                        name: ty.name,
                        kind: TypeDefKind::NativeStorage(NativeStorageLayout::from_definition(&id)),
                        generic_params: ty.generic_params,
                        bounds: ty.bounds,
                        fields: vec![],
                        variants: ty.variants,
                    },
                    declaration: id,
                }
            })
            .collect(),
        host_schemas: vec![],
        host_fields: vec![],
    };
    (provider, evidence)
}

#[test]
fn task_spawn_rejects_a_callable_instead_of_a_future() {
    let (_, evidence) = task_provider(&CancellationToken::default());
    let mut wrong_carrier = evidence
        .native_declarations
        .iter()
        .find(|decl| decl.declaration.name() == Some("spawn"))
        .unwrap()
        .clone();
    CompactProviders::default()
        .install_task(wrong_carrier.clone())
        .unwrap();
    let future = &mut wrong_carrier.function.signature.params[1].ty;
    // Keep the owner, binder and result: only a callable in place of the Future is wrong.
    *future = Ty::new(TyKind::Function {
        params: vec![],
        result: Box::new(future.clone()),
    });
    let error = CompactProviders::default()
        .install_task(wrong_carrier)
        .unwrap_err();
    assert_eq!(
        error,
        RuntimeError::MetadataConflict(NativeLinkFault::Mismatch.to_string())
    );
}

fn candidate_sources(
    base: SourceSnapshot,
    provider: &Arc<SourceFile>,
    cancel: &CancellationToken,
) -> SourceSnapshot {
    let foundation = include_foundation(base, cancel).unwrap();
    foundation
        .project_modules(
            |file| {
                (file.module_identity() != &*TASK_MODULE).then(|| file.module_identity().clone())
            },
            foundation.packages().clone(),
            cancel,
        )
        .unwrap()
        .include_files([provider.clone()], cancel)
        .unwrap()
}

fn compile(
    sources: &SourceSnapshot,
    root: &SourceFile,
    evidence: &ExecutableModule,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let checked = SemanticDb::default()
        .snapshot(sources.clone(), cancel)
        .unwrap()
        .check_program(root.id(), cancel)
        .unwrap();
    // The execution fixtures also use Alloc's real String provider declarations.
    let mut foundation: Vec<_> = kagari_core_image::evidence()
        .unwrap()
        .iter()
        .filter(|record| {
            record.identity != evidence.identity && checked.dependencies(&record.identity).is_some()
        })
        .cloned()
        .collect();
    foundation.push(evidence.clone());
    let input = CheckedCompilation::from_core_image_source(&checked, &foundation, cancel).unwrap();
    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    VerifiedCompactProgram::new(compact_emit::emit(&mir, cancel).unwrap(), cancel).unwrap()
}

#[test]
fn compact_task_natives_spawn_from_a_running_task_and_cancel_only_the_selected_task() {
    let cancel = CancellationToken::default();
    let program = load(&cancel);
    let wait = program
        .bind_async::<(TaskScopeRoot, FutureRoot<i32>), i32>("spawn_and_wait")
        .unwrap();
    let stop = program
        .bind_async::<(TaskScopeRoot, FutureRoot<i32>), i32>("spawn_and_cancel")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let scope = actor.task_scope();
    let handle = scope.handle(&mut actor).unwrap();
    let (gate, complete) = actor.pending_scalar::<i32>().unwrap();
    let (other_gate, other_complete) = actor.pending_scalar::<i32>().unwrap();
    let observer = actor
        .submit_with_cancel(wait, (&handle, &gate), &cancel)
        .unwrap();
    let stopped = actor
        .submit_with_cancel(stop, (&handle, &other_gate), &cancel)
        .unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    let outcome = stopped.outcome().unwrap();
    let stopped = outcome.result().unwrap_err();
    assert_eq!(stopped.kind(), RuntimeErrorKind::Cancelled);
    assert!(matches!(&stopped.fault,
        Fault::TaskDependency(cause) if matches!(cause.original.fault, Fault::Cancelled)));
    assert!(observer.outcome().is_none());
    assert!(complete.complete(41).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(observer.outcome().unwrap().result().unwrap(), 42);
    drop(other_complete);

    let managed = program
        .bind_async::<(TaskScopeRoot, StringRoot), StringRoot>("spawn_managed")
        .unwrap();
    let input = actor.root_string("managed 🦀", &cancel).unwrap();
    let result = actor
        .submit_with_cancel(managed, (&handle, &input), &cancel)
        .unwrap();
    drop(input);
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    let output = result.outcome().unwrap().result().unwrap();
    assert_eq!(actor.string(&output).unwrap(), "managed 🦀");
}

#[test]
fn compact_spawn_transfers_an_external_future_and_cancel_retires_its_wait() {
    let cancel = CancellationToken::default();
    let program = load(&cancel);
    let endpoint = program
        .bind_async::<(TaskScopeRoot, FutureRoot<i32>, FutureRoot<bool>), i32>("spawn_endpoint")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let scope = actor.task_scope();
    let handle = scope.handle(&mut actor).unwrap();
    for stop in [false, true] {
        let (gate, complete) = actor.pending_scalar::<i32>().unwrap();
        let (trigger, release) = actor.pending_scalar::<bool>().unwrap();
        let waiter = actor
            .submit_with_cancel(endpoint, (&handle, &gate, &trigger), &cancel)
            .unwrap();
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
        assert!(release.complete(stop).unwrap());
        if stop {
            assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
            assert!(!complete.complete(42).unwrap());
            assert!(
                matches!(&waiter.outcome().unwrap().result().unwrap_err().fault,
                Fault::TaskDependency(cause) if matches!(cause.original.fault, Fault::Cancelled))
            );
        } else {
            assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
            assert!(complete.complete(42).unwrap());
            assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
            assert_eq!(waiter.outcome().unwrap().result().unwrap(), 42);
        }
    }
}

#[test]
fn compact_spawn_checks_actor_evaluation_order_and_leaves_rejected_futures_cold() {
    let cancel = CancellationToken::default();
    let program = load(&cancel);
    let start = program
        .bind::<(TaskScopeRoot, FutureRoot<i32>), i32>("admission")
        .unwrap();
    let ordering = program
        .bind::<(TaskScopeRoot, i32), i32>("closed_order")
        .unwrap();
    let ready = program.bind_async::<(i32,), i32>("ready").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let scope = actor.task_scope();
    let handle = scope.handle(&mut actor).unwrap();
    let mut sibling = program.runtime(RuntimeLimits::default());
    assert!(matches!(
        scope.handle(&mut sibling),
        Err(error) if matches!(error.fault, Fault::InvalidEntry)
    ));
    assert!(
        matches!(sibling.call_with_cancel(ordering, (&handle, 8), &cancel), Err(error) if matches!(error.fault, Fault::Heap(_)))
    );

    let mut rejected = None;
    for n in 0..512 {
        let future = actor.create_future(ready, (n,), &cancel).unwrap();
        let status = actor
            .call_with_cancel(start, (&handle, &future), &cancel)
            .unwrap();
        if status != 0 {
            assert_eq!(status, 2);
            assert!(n > 0);
            rejected = Some(future);
            break;
        }
        assert!(
            matches!(actor.call_with_cancel(start, (&handle, &future), &cancel), Err(error) if matches!(error.fault, Fault::FutureClaimed))
        );
    }
    let rejected = rejected.expect("bounded queue rejects excess work");
    scope.close(&mut actor).unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(
        actor
            .call_with_cancel(ordering, (&handle, 8), &cancel)
            .unwrap(),
        91
    );
    assert_eq!(
        actor
            .call_with_cancel(start, (&handle, &rejected), &cancel)
            .unwrap(),
        1
    );
    let next_scope = actor.task_scope();
    let next = next_scope.handle(&mut actor).unwrap();
    assert_eq!(
        actor
            .call_with_cancel(start, (&next, &rejected), &cancel)
            .unwrap(),
        0
    );
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert!(
        matches!(actor.call_with_cancel(start, (&next, &rejected), &cancel), Err(error) if matches!(error.fault, Fault::FutureClaimed))
    );
    drop(next_scope);
    assert_eq!(
        actor
            .call_with_cancel(ordering, (&next, 4), &cancel)
            .unwrap(),
        51
    );
    assert!(
        matches!(actor.call_with_cancel(start, (&next, &rejected), &cancel), Err(error) if matches!(error.fault, Fault::FutureClaimed))
    );
}
