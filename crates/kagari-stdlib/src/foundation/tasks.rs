//! Task storage, fluent methods and callbacks share the canonical core::task owner.
mod composition;
use crate::{
    foundation::{
        enumeration,
        enumerations::value::{self as enums, EnumSymbols},
        type_docs,
    },
    namespaces,
};
use kagari_runtime::{
    native::{
        assembly::{
            authoring::{PendingBinding, SealedPreparation},
            draft::ModuleDraft,
        },
        binding::{Codec, NativeBinding, NativeResult},
        context::NativeCall,
        declarations::MethodDecl,
        storage::NativeStorage,
        types::Type,
    },
    task::SpawnError,
    value::view::ValueView,
};
use kagari_types::declaration::{TypeDefKind, VariantDef, native::NativeStorageLayout};

/// Ordinary Kagari declarations for `core::task`.
pub const SOURCE: &str = include_str!("tasks/task.kgr");

/// Return the deferred native binding for `TaskScope::spawn`.
pub fn spawn_binding() -> PendingBinding {
    pending_spawn()
}

/// Return the deferred native binding for `Task::cancel`.
pub fn cancel_binding() -> PendingBinding {
    pending_cancel()
}

/// Return the deferred native binding for `try_join` if fallible, or `join` otherwise.
pub fn join_binding(fallible: bool) -> PendingBinding {
    composition::pending(fallible)
}

pub(super) const MODULE_DOCS: (&str, &str) = (
    "Scope-owned asynchronous jobs with retained terminal results and host-controlled scheduling.",
    "fn retain(value: Task<i32>) -> core::task::Task<i32> { value }",
);

const SPAWN_ERROR_VARIANTS: &[&str] = &["ScopeClosed", "CapacityExceeded", "DispatchUnavailable"];

pub(super) fn declare(module: &mut ModuleDraft<'_>) -> NativeResult<()> {
    composition::declare(module)?;
    let task = module.define_type(
        "Task",
        TypeDefKind::NativeStorage(NativeStorageLayout::Task),
        1,
        |_, _| Ok(()),
    )?;
    module.bind_storage(&task, NativeStorage::task())?;
    type_docs(
        module,
        &task,
        "Task",
        (
            "A scope-owned execution handle. Dropping a handle does not cancel the task. Completed values are retained by live handles and pending host reports.",
            MODULE_DOCS.1,
        ),
        &[],
    )?;
    let scope = module.define_type(
        "TaskScope",
        TypeDefKind::NativeStorage(NativeStorageLayout::TaskScope),
        0,
        |_, _| Ok(()),
    )?;
    module.bind_storage(&scope, NativeStorage::task_scope())?;
    type_docs(
        module,
        &scope,
        "TaskScope",
        (
            "A host-created capability for admitting independent tasks into one host-owned scope. Only the host owner controls driving and scope closure.",
            "fn retain(value: TaskScope) -> core::task::TaskScope { value }",
        ),
        &[],
    )?;
    let error = module.define_type("SpawnError", TypeDefKind::Enum, 0, |record, _| {
        record.variants = SPAWN_ERROR_VARIANTS
            .iter()
            .map(|name| VariantDef {
                name: (*name).into(),
                payload: vec![],
                reports_failure: false,
                shape: Default::default(),
            })
            .collect();
        Ok(())
    })?;
    type_docs(
        module,
        &error,
        "SpawnError",
        (
            "A failed Task admission: ScopeClosed, CapacityExceeded or DispatchUnavailable. No task is admitted on Err. Failures after successful admission belong to the Task outcome.",
            "fn closed() -> SpawnError { SpawnError::ScopeClosed }",
        ),
        SPAWN_ERROR_VARIANTS,
    )?;
    let future = module.reference_type(&namespaces::type_owner("Future"), "Future")?;
    let result = enumeration(module, "Result")?;
    let spawned = task.clone();
    module.inherent(scope.apply([])?, |methods| {
        methods.define(MethodDecl::instance("spawn")
            .documentation("Admit a zero-argument factory returning Future<T>. The factory runs once on the first host drive, after admission. Closures and checked Fn implementations use ordinary callable coercion. Admission failures return SpawnError; execution failures terminate the Task.\n\n# Examples\n\n```kgr\nasync fn answer() -> i32 { 42 }\nfn submit(scope: TaskScope) -> Result<Task<i32>, SpawnError> { scope.spawn(|| answer()) }\n```")
            .configure(move |function| {
                let output = function.type_parameter("T")?.ty();
                function.parameter("arg1", Type::function([], future.apply([output.clone()])?)?)?;
                function.returns(result.apply([spawned.apply([output])?, error.apply([])?])?)?;
                Ok(())
            })
            .implementation_with_send(spawn_callback))
    })?;
    module.inherent_generic(&task, |_, methods| {
        methods.define(MethodDecl::instance("cancel").returns(Type::unit())
            .documentation("Request cooperative cancellation of this Task. Completed Tasks are unchanged. Cancelling a waiting Task detaches its wait without cancelling the dependency.\n\n# Examples\n\n```kgr\nfn stop<T>(task: Task<T>) { task.cancel(); }\n```")
            .implementation_send(cancel_callback()))?;
        Ok(())
    })
}

pub(crate) fn pending_spawn() -> PendingBinding {
    PendingBinding::implementation_with_send(spawn_callback)
}

fn spawn_callback(preparation: &SealedPreparation<'_>) -> NativeResult<NativeBinding> {
    let symbols = EnumSymbols::new(
        preparation.catalog(),
        &[enums::RESULT, ("SpawnError", SPAWN_ERROR_VARIANTS)],
    )?;
    Ok(NativeBinding::new(
        vec![Codec::Value; 2],
        Codec::Value,
        move |cx| spawn(&symbols, cx),
    ))
}

pub(crate) fn pending_cancel() -> PendingBinding {
    PendingBinding::implementation_send(cancel_callback())
}

fn cancel_callback() -> NativeBinding {
    NativeBinding::new(vec![Codec::Value], Codec::Value, cancel)
}

fn spawn<'call>(
    symbols: &EnumSymbols,
    cx: &mut NativeCall<'call>,
) -> NativeResult<ValueView<'call>> {
    let scope = cx.argument(0)?;
    let factory = cx.argument(1)?;
    let result = cx.result_type_argument()?;
    match cx.spawn_task(&scope, &factory)? {
        Ok(task) => enums::allocate(symbols, cx, &result, "Result", "Ok", &[task]),
        Err(error) => {
            let ty = cx.type_parameter(&result, 1)?;
            let member = match error {
                SpawnError::ScopeClosed => "ScopeClosed",
                SpawnError::CapacityExceeded => "CapacityExceeded",
                SpawnError::DispatchUnavailable => "DispatchUnavailable",
            };
            let value = enums::allocate(symbols, cx, &ty, "SpawnError", member, &[])?;
            enums::allocate(symbols, cx, &result, "Result", "Err", &[value])
        }
    }
}

fn cancel<'call>(cx: &mut NativeCall<'call>) -> NativeResult<ValueView<'call>> {
    let task = cx.argument(0)?;
    cx.cancel_task(&task)?;
    Ok(ValueView::unit())
}
