use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    native_import::binding_id,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::{GenericParam, Ty, TyKind},
};
use std::sync::Arc;

use crate::{
    api::compact_fixture::{compile_fixture, stripped_product},
    code::{Bindings, StagedProgram},
    native::binding::{
        ManagedOutput, NativeBindings, NativeFault, NativeFn, NativeRef, ReferenceType, Script,
        typed,
    },
    vm::{Argument, Fault, Limits, TypedRoot, Value, Vm, native::NativeCtx, tests::function},
};

struct Row;

impl ReferenceType for Row {
    fn ty() -> Ty {
        Ty::array(Box::new(Ty::builtin(BuiltinType::I32)))
    }
}

struct Rows;

impl ReferenceType for Rows {
    fn ty() -> Ty {
        Ty::array(Box::new(Row::ty()))
    }
}

type Callback = Script<(u64,), ManagedOutput<Row>>;

struct Fill;

impl NativeFn for Fill {
    type Args = (u64, Callback);
    type Output = ManagedOutput<Rows>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (count, callback): (u64, NativeRef<'call, Callback>),
    ) -> Result<Self::Output, NativeFault> {
        let count = u32::try_from(count).map_err(|_| Fault::ArrayTooLong)? as usize;
        let mut rows = Vec::new();
        rows.try_reserve_exact(count)
            .map_err(|_| Fault::AllocationFailure)?;
        for index in 0..count {
            let value = cx
                .call_script(&callback, &[Argument::Scalar(index as u64)])
                .map_err(|error| NativeFault::Execution(Arc::new(error)))?;
            let Value::Ref(row) = value else {
                return Err(Fault::InvalidAggregateLayout.into());
            };
            rows.push(row);
            let execution = &mut cx.execution;
            // SAFETY: active banks still root the callback and its captures.
            // All rows already produced have their own roots in `rows`.
            unsafe { execution.heap.collect(&execution.scratch.refs) }.map_err(Fault::from)?;
        }
        let execution = &mut cx.execution;
        let mut refs = Vec::new();
        refs.try_reserve_exact(count)
            .map_err(|_| Fault::AllocationFailure)?;
        for row in &rows {
            refs.push(execution.heap.root_slot(row.root()).map_err(Fault::from)?);
        }
        execution.poll_tail([count, 0])?;
        // SAFETY: the child roots remain live across allocation. The new array
        // gets its own root before the child roots are released.
        let root = unsafe {
            let array = execution.heap.alloc(0, &refs, &[]).map_err(Fault::from)?;
            execution.heap.root(array).map_err(Fault::from)?
        };
        ManagedOutput::new(TypedRoot {
            ty: Rows::ty(),
            root,
        })
        .ok_or(Fault::InvalidAggregateLayout.into())
    }
}

#[test]
fn independently_installed_provider_retains_array_results_across_callbacks_and_collection() {
    let cancel = CancellationToken::default();
    let file = SourceFile::new(
        "array-callbacks.kgr",
        include_str!("../../../../tests/fixtures/providers/array-callbacks.kgr"),
    );
    let owner = file.module_identity().clone();
    let id = binding_id(&owner, "from_fn").unwrap();
    let parameter = GenericParam {
        owner: id.clone().into(),
        position: 0,
    };
    let element = Ty::new(TyKind::Parameter(parameter.clone()));
    let u64_ty = Ty::builtin(BuiltinType::U64);
    let provider = NativeDeclaration {
        declaration: id.clone(),
        function: FnDecl {
            signature: FnSignatureCore {
                name: "from_fn".into(),
                params: vec![
                    Param {
                        name: "count".into(),
                        ty: u64_ty.clone(),
                        mutable: false,
                    },
                    Param {
                        name: "callback".into(),
                        ty: Ty::new(TyKind::Function {
                            params: vec![u64_ty],
                            result: Box::new(element.clone()),
                        }),
                        mutable: false,
                    },
                ],
                generic_params: vec![parameter],
                bounds: vec![],
                return_type: Ty::array(Box::new(element)),
            },
            implementation: CallableImplementation::Native(id),
            host_policy: None,
            method_policy: Default::default(),
        },
        callable_requirements: vec![],
        concrete_result: None,
    };
    let evidence = ExecutableModule {
        identity: owner,
        native_declarations: vec![provider.clone()],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let product = stripped_product(
        compile_fixture(file, Some(&evidence), &[], &cancel),
        &cancel,
    );
    let (_, main) = function(&product, "main");
    let mut native = NativeBindings::default();
    native.bind_operation(provider, typed::<Fill>()).unwrap();
    let image = StagedProgram::link_with_bindings(
        product,
        Bindings {
            native: Some(Arc::new(native)),
            ..Default::default()
        },
        &cancel,
    )
    .unwrap();
    let entry = image.bind_named(&main).unwrap();
    let mut vm = Vm::dedicated(image.image.clone(), Limits::default());
    for _ in 0..3 {
        assert!(matches!(
            vm.run_named(&entry, &[], &cancel),
            Ok(Value::Scalar(42))
        ));
        // SAFETY: the actor is idle and the scalar result owns no roots.
        unsafe { vm.heap.collect(&[]) }.unwrap();
        assert_eq!(vm.heap.live_bytes(), 0);
    }
}
