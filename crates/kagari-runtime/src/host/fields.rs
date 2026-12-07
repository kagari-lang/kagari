//! Direct Host field callbacks operate on live root capabilities, never Rust references.
use crate::{
    Runtime,
    error::RuntimeError,
    execution::roots::ExecutionRoots,
    frame::types::compatibility::TypeView,
    host::{HostBorrowKind, HostCallContext, HostError, HostRootHandle},
    metadata::TypeId,
    module::ExecutableModule,
    resource::native_stack::NativeStackMark,
    value::{host_values::HostRootObject, kind::ObjectKind, view::ValueView},
    value_check::scoped,
};
use kagari_exec::declarations::FieldDef;
use kagari_gc::error::GcError;
use kagari_types::ty::Ty;
use std::{fmt, sync::Arc};

type Getter = dyn for<'call> Fn(
        &mut HostCallContext<'call>,
        HostRootHandle,
    ) -> Result<ValueView<'call>, HostError>
    + Send
    + Sync;

type Setter = dyn for<'call> Fn(
        &mut HostCallContext<'call>,
        HostRootHandle,
        ValueView<'call>,
    ) -> Result<PreparedHostFieldWrite, HostError>
    + Send
    + Sync;

/// An infallible update prepared without changing the target. The commit must
/// only publish prepared Host state, without reentry or fallible work.
#[must_use = "return the prepared write to the runtime or drop it to release reservations"]
pub struct PreparedHostFieldWrite(Box<dyn FnOnce()>);

impl PreparedHostFieldWrite {
    pub fn new(commit: impl FnOnce() + 'static) -> Self {
        Self(Box::new(commit))
    }

    fn commit(self) {
        (self.0)();
    }
}

/// Installed read and optional write callbacks for one declared Host field.
#[derive(Clone)]
pub struct HostFieldBinding {
    get: Arc<Getter>,
    prepare_set: Option<Arc<Setter>>,
}

impl HostFieldBinding {
    /// Install a getter. The runtime holds a shared borrow of the live receiver
    /// throughout the call and checks the result against the field declaration.
    pub fn new(
        get: impl for<'call> Fn(
            &mut HostCallContext<'call>,
            HostRootHandle,
        ) -> Result<ValueView<'call>, HostError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            get: Arc::new(get),
            prepare_set: None,
        }
    }

    /// Install write preparation. It receives the checked new value under a
    /// unique borrow, without calling the getter. Target changes must be deferred
    /// until commit; the runtime can discard the prepared action after reentry.
    pub fn with_setter(
        mut self,
        prepare_set: impl for<'call> Fn(
            &mut HostCallContext<'call>,
            HostRootHandle,
            ValueView<'call>,
        ) -> Result<PreparedHostFieldWrite, HostError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.prepare_set = Some(Arc::new(prepare_set));
        self
    }

    /// Reject nonreadable Host declarations and missing or surplus setters.
    /// The caller checks field identity, ownership and visibility separately.
    pub fn check_schema(&self, field: &FieldDef) -> Result<(), RuntimeError> {
        if !field.host_policy.is_some_and(|policy| policy.readable) {
            return Err(RuntimeError::module_validation(format!(
                "Host field `{}` is not declared readable",
                field.name
            )));
        }
        if field.mutable != self.prepare_set.is_some() {
            return Err(RuntimeError::module_validation(format!(
                "Host field `{}` setter does not match declared writability",
                field.name
            )));
        }
        Ok(())
    }
}

impl fmt::Debug for HostFieldBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostFieldBinding")
            .field("has_setter", &self.prepare_set.is_some())
            .finish_non_exhaustive()
    }
}

/// One field-table entry for the executable using the installed Host schema.
#[derive(Debug, Clone)]
pub(crate) struct BoundHostField {
    binding: HostFieldBinding,
    owner_type: TypeId,
    ty: Ty,
}

// Publication compares live owner placement and the actual installed callback pair.
impl PartialEq for BoundHostField {
    fn eq(&self, other: &Self) -> bool {
        self.owner_type == other.owner_type
            && self.ty == other.ty
            && Arc::ptr_eq(&self.binding.get, &other.binding.get)
            && match (&self.binding.prepare_set, &other.binding.prepare_set) {
                (Some(left), Some(right)) => Arc::ptr_eq(left, right),
                (None, None) => true,
                _ => false,
            }
    }
}

impl BoundHostField {
    pub(crate) fn new(
        binding: HostFieldBinding,
        owner_type: TypeId,
        field: &FieldDef,
    ) -> Result<Self, RuntimeError> {
        binding.check_schema(field)?;
        Ok(Self {
            binding,
            owner_type,
            ty: field.ty.clone(),
        })
    }

    pub(crate) fn read<'call>(
        &self,
        call: &mut HostCallContext<'call>,
        owner: &ExecutableModule,
        receiver: &ValueView<'_>,
    ) -> Result<ValueView<'call>, RuntimeError> {
        let receiver = call.protect(receiver)?;
        let root = self.receiver(call.runtime_mut(), &receiver)?;
        call.borrow_root(root, HostBorrowKind::Shared)?;
        let result = invoke_callback(call, |call| (self.binding.get)(call, root))?;
        let result = call.protect(&result)?;
        self.check_value(
            call.runtime_mut(),
            owner,
            &result,
            "Host field getter result differs from the declared type",
        )?;
        Ok(result)
    }

    pub(crate) fn write<'call>(
        &self,
        call: &mut HostCallContext<'call>,
        owner: &ExecutableModule,
        receiver: &ValueView<'_>,
        value: &ValueView<'_>,
    ) -> Result<(), RuntimeError> {
        // Snapshot both original coordinates before growing the source, and keep
        // those copies protected through preparation and any synchronous reentry.
        let inputs = call.retain_temporaries(&[receiver.reborrow(), value.reborrow()])?;
        let receiver = call.scope.argument(inputs, 0)?;
        let value = call.scope.argument(inputs, 1)?;
        let root = self.receiver(call.runtime_mut(), &receiver)?;
        let prepare = self
            .binding
            .prepare_set
            .as_ref()
            .ok_or_else(|| RuntimeError::host_call_failure("Host field is not writable"))?;
        self.check_value(
            call.runtime_mut(),
            owner,
            &value,
            "Host field write input differs from the declared type",
        )?;
        call.borrow_root(root, HostBorrowKind::Unique)?;
        let prepared = invoke_callback(call, |call| prepare(call, root, value))?;
        let runtime = call.runtime();
        if !runtime.host.matches_root(root) {
            return Err(RuntimeError::host_call_failure(
                "Host field receiver changed during write preparation",
            ));
        }
        runtime
            .resources
            .commit_host_write(move || prepared.commit())
    }

    fn receiver(
        &self,
        runtime: &mut Runtime,
        value: &ValueView<'_>,
    ) -> Result<HostRootHandle, RuntimeError> {
        let root = runtime
            .memory
            .scope(&runtime.resources, |cx, roots| {
                ExecutionRoots::with(roots, cx, |slots| {
                    let value = value.get(slots)?;
                    if value.kind() != Some(ObjectKind::HostRoot) {
                        return Ok(None);
                    }
                    let cx = slots.scope();
                    let object = cx.downcast::<HostRootObject>(
                        value.object().ok_or(GcError::Representation)?,
                    )?;
                    Ok(Some(cx.read(object, HostRootObject::handle)))
                })
            })
            .map_err(|error| runtime.managed_memory_error(error))?;
        root.filter(|root| root.type_id() == self.owner_type)
            .ok_or_else(|| {
                RuntimeError::host_call_failure(
                    "Host field receiver is not a direct handle of the declared owner type",
                )
            })
    }

    fn check_value(
        &self,
        runtime: &mut Runtime,
        owner: &ExecutableModule,
        value: &ValueView<'_>,
        mismatch: &'static str,
    ) -> Result<(), RuntimeError> {
        // The consuming executable owns lexical type authority, including for
        // nominal fields. The linked Ty needs no new reified argument or owner pin.
        let expected = TypeView::new(&self.ty, owner, None);
        let Runtime {
            memory,
            host,
            resources,
            ..
        } = runtime;
        let result = memory.scope(resources, |cx, roots| {
            ExecutionRoots::with(roots, cx, |slots| {
                let value = value.get(slots)?;
                Ok(scoped::matches(
                    slots.scope(),
                    value,
                    expected,
                    host,
                    resources,
                ))
            })
        });
        let matched = result
            .map_err(|error| runtime.managed_memory_error(error))?
            .map_err(|error| {
                let error = error.into_runtime(runtime);
                runtime.resources.admit_execution_error(error)
            })?;
        if matched {
            Ok(())
        } else {
            Err(RuntimeError::host_call_failure(mismatch))
        }
    }
}

struct CallbackStack<'scope, 'call> {
    call: &'scope mut HostCallContext<'call>,
    mark: Option<NativeStackMark>,
}

impl Drop for CallbackStack<'_, '_> {
    fn drop(&mut self) {
        if let Some(mark) = self.mark.take() {
            self.call.runtime().resources.leave_native_stack(mark);
        }
    }
}

fn invoke_callback<'call, T>(
    call: &mut HostCallContext<'call>,
    callback: impl FnOnce(&mut HostCallContext<'call>) -> Result<T, HostError>,
) -> Result<T, RuntimeError> {
    let mark = call.runtime().resources.enter_native_stack()?;
    let stack = CallbackStack {
        call,
        mark: Some(mark),
    };
    let result = callback(stack.call);
    drop(stack);
    // Callback errors cannot hide cancellation, sticky reentry termination or
    // quarantine. Poll before publishing a getter result or committing a write.
    call.runtime().resources.poll_execution()?;
    result.map_err(RuntimeError::from_host)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        error::RuntimeErrorKind,
        host::{HostObjectId, HostSchemaEpoch},
        native::builder::ModuleBuilder,
        test_support::{bytecode::load_bytecode, native::program::ProgramFixture},
        value::carriers::RootedValue,
    };
    use kagari_bytecode::{module::BytecodeModule, program::ModuleRef};
    use kagari_exec::declarations::host::{
        HostFieldPolicy, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
    };
    use kagari_types::{scalar::BuiltinType, visibility::Visibility};
    use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

    fn schema() -> FieldDef {
        FieldDef {
            host_policy: Some(HostFieldPolicy { readable: true }),
            visibility: Visibility::Public,
            name: "hp".into(),
            ty: Ty::builtin(BuiltinType::I32),
            mutable: true,
        }
    }

    #[test]
    fn binding_requires_exact_read_and_write_availability() {
        let mut field = schema();
        let getter = HostFieldBinding::new(|_, _| Ok(ValueView::from(1_i32)));
        let getter_and_setter = getter
            .clone()
            .with_setter(|_, _, _| Ok(PreparedHostFieldWrite::new(|| {})));
        assert_eq!(
            getter.check_schema(&field).unwrap_err().kind(),
            RuntimeErrorKind::ModuleValidation
        );
        getter_and_setter.check_schema(&field).unwrap();
        field.mutable = false;
        getter.check_schema(&field).unwrap();
        assert_eq!(
            getter_and_setter.check_schema(&field).unwrap_err().kind(),
            RuntimeErrorKind::ModuleValidation
        );
        field.host_policy.as_mut().unwrap().readable = false;
        assert_eq!(
            getter.check_schema(&field).unwrap_err().kind(),
            RuntimeErrorKind::ModuleValidation
        );
    }

    #[test]
    fn direct_set_checks_input_and_authority_before_preparing_without_a_read() {
        let mut runtime = Runtime::new(Default::default());
        let mut module = ModuleBuilder::new("field-test", &Default::default()).unwrap();
        let mut player = module.define_type("Player").unwrap();
        player
            .external(HostTypePolicy {
                ownership: HostTypeOwnership::HostRoot,
                reflection: HostReflectionPolicy::Hidden,
            })
            .unwrap();
        player.finish().unwrap();
        module.finish().unwrap().install(&mut runtime).unwrap();
        let ty = runtime
            .types()
            .get_by_name("field-test::Player")
            .unwrap()
            .id;
        let root = runtime
            .register_host_root(HostObjectId(1), ty, HostSchemaEpoch::new(0))
            .unwrap();
        let receiver = runtime.host_root_value(root).unwrap();
        let readonly = runtime.host_root_value(root.readonly()).unwrap();
        let program = load_bytecode(
            &mut runtime,
            "field-test-caller",
            ProgramFixture {
                exports: Default::default(),
                root: ModuleRef::new(0),
                modules: vec![BytecodeModule::default()],
            }
            .build(),
        )
        .unwrap();
        let owner = runtime.select_program(&program).unwrap();

        let hp = Arc::new(AtomicI32::new(7));
        let reads = Arc::new(AtomicUsize::new(0));
        let writes = Arc::new(AtomicUsize::new(0));
        let read_hp = hp.clone();
        let read_count = reads.clone();
        let write_hp = hp.clone();
        let write_count = writes.clone();
        let binding = HostFieldBinding::new(move |_, receiver| {
            assert!(receiver.is_readonly());
            read_count.fetch_add(1, Ordering::Relaxed);
            Ok(ValueView::from(read_hp.load(Ordering::Relaxed)))
        })
        .with_setter(move |call, receiver, input| {
            write_count.fetch_add(1, Ordering::Relaxed);
            assert_eq!(receiver, root);
            let nested = HostCallContext::new(call.runtime_mut(), &[]).unwrap();
            assert_eq!(
                nested
                    .borrow_root(receiver, HostBorrowKind::Shared)
                    .unwrap_err()
                    .kind(),
                RuntimeErrorKind::HostBorrowConflict
            );
            let value = input.as_i32().unwrap();
            let hp = write_hp.clone();
            Ok(PreparedHostFieldWrite::new(move || {
                hp.store(value, Ordering::Relaxed)
            }))
        });
        let field = BoundHostField::new(binding, ty, &schema()).unwrap();
        let set = |runtime: &mut Runtime, receiver: &RootedValue, value: ValueView<'_>| {
            let mut call = HostCallContext::new(runtime, &[])?;
            let receiver = call.import(receiver)?;
            field.write(&mut call, &owner, &receiver, &value)
        };
        assert_eq!(
            set(&mut runtime, &receiver, ValueView::from(42_i64))
                .unwrap_err()
                .kind(),
            RuntimeErrorKind::HostCallFailure
        );
        assert_eq!(
            set(&mut runtime, &readonly, ValueView::from(42_i32))
                .unwrap_err()
                .kind(),
            RuntimeErrorKind::HostCallFailure
        );
        assert_eq!(writes.load(Ordering::Relaxed), 0);
        assert_eq!(hp.load(Ordering::Relaxed), 7);
        set(&mut runtime, &receiver, ValueView::from(42_i32)).unwrap();
        assert_eq!(writes.load(Ordering::Relaxed), 1);
        assert_eq!(reads.load(Ordering::Relaxed), 0);
        assert!(!runtime.resources.native_stack_active());
        {
            let mut call = HostCallContext::new(&mut runtime, &[]).unwrap();
            let receiver = call.import(&readonly).unwrap();
            assert_eq!(
                field.read(&mut call, &owner, &receiver).unwrap().as_i32(),
                Some(42)
            );
        }
        assert_eq!(reads.load(Ordering::Relaxed), 1);

        let mut read_only_schema = schema();
        read_only_schema.mutable = false;
        let bad_getter = HostFieldBinding::new(|_, _| Ok(ValueView::from(42_i64)));
        let bad_field = BoundHostField::new(bad_getter, ty, &read_only_schema).unwrap();
        let mut call = HostCallContext::new(&mut runtime, &[]).unwrap();
        let receiver = call.import(&readonly).unwrap();
        assert_eq!(
            bad_field
                .read(&mut call, &owner, &receiver)
                .unwrap_err()
                .kind(),
            RuntimeErrorKind::HostCallFailure
        );
    }
}
