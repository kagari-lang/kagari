use std::{cell::Cell, sync::Arc};

use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation, executable::ExecutableModule,
        native::NativeStorageLayout,
    },
    native_import::binding_id,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    ty::{GenericParam, NominalTy, Ty, TyKind},
};

use crate::{
    kernel::{
        api::compact_fixture::{compile_fixture, stripped_product},
        code::{Bindings, StagedProgram},
        heap::{
            GcError,
            storage::native::{NativeEdge, NativeEdges, NativePayload},
        },
        native::binding::{
            Managed, ManagedOutput, NativeArray, NativeBindings, NativeFault, NativeFn, NativeRef,
            ReferenceType, Script,
        },
        vm::{
            Argument, Fault, Limits, TypedRoot, Value, Vm, native::NativeCtx,
            publication::SharedProgram, tests::function,
        },
    },
    native::managed::{ManagedType, NativeTarget},
};

const URI: &str = "traced-storage.kgr";
const SOURCE: &str = include_str!("../../../../../tests/fixtures/providers/traced-storage.kgr");
const TARGET: NativeTarget = NativeTarget::new("traced-storage", &[], "Handler");

thread_local! {
    static DROPS: Cell<usize> = const { Cell::new(0) };
}

struct Handler {
    value: NativeEdge,
    callback: NativeEdge,
}

impl ManagedType for Handler {
    const TARGET: NativeTarget = TARGET;

    fn type_arguments() -> Vec<Ty> {
        vec![Values::ty()]
    }
}

// SAFETY: both indexed edges belong to this payload and the trace visits both.
// Drop only updates a Rust counter and has no access to the owning actor.
unsafe impl NativePayload for Handler {
    const EDGES: Option<NativeEdges<Self>> = Some(NativeEdges {
        trace: |handler, visit| {
            visit(&handler.value)?;
            visit(&handler.callback)
        },
        field: |handler, index| match index {
            0 => Some(&mut handler.value),
            1 => Some(&mut handler.callback),
            _ => None,
        },
    });
}

impl Drop for Handler {
    fn drop(&mut self) {
        DROPS.set(DROPS.get() + 1);
    }
}

type Values = NativeArray<i32>;
type Callback = Script<(Managed<Values>,), ManagedOutput<Values>>;

struct Hold;

impl NativeFn for Hold {
    type Args = (Managed<Values>, Callback);
    type Output = ManagedOutput<Handler>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (value, callback): (
            NativeRef<'call, Managed<Values>>,
            NativeRef<'call, Callback>,
        ),
    ) -> Result<Self::Output, NativeFault> {
        let value = cx.root_argument(&value)?;
        let callback = cx.root_script(&callback)?;
        cx.alloc_traced(
            Handler {
                value: NativeEdge::EMPTY,
                callback: NativeEdge::EMPTY,
            },
            [value.root(), &callback],
        )
    }
}

struct Apply;

impl NativeFn for Apply {
    type Args = (Managed<Handler>,);
    type Output = ManagedOutput<Values>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (handler,): (NativeRef<'call, Managed<Handler>>,),
    ) -> Result<Self::Output, NativeFault> {
        let value = TypedRoot {
            ty: Values::ty(),
            root: cx.root_traced(&handler, 0)?,
        };
        let callback = cx.root_traced(&handler, 1)?;
        let execution = &mut cx.execution;
        // SAFETY: outgoing banks and the two local roots protect all live operands.
        unsafe { execution.heap.collect(&execution.scratch.refs) }.map_err(Fault::from)?;
        // SAFETY: Hold is the only constructor. It stored a checked function
        // taking and returning this exact array type.
        let Value::Ref(result) =
            (unsafe { cx.call_traced_script(&callback, &[Argument::Ref(&value)]) })?
        else {
            return Err(Fault::InvalidAggregateLayout.into());
        };
        ManagedOutput::new(result).ok_or(Fault::InvalidAggregateLayout.into())
    }
}

fn provider() -> ExecutableModule {
    let definition = TARGET.declaration();
    let owner = definition.module();
    let declarations = ["hold", "apply"].map(|name| {
        let id = binding_id(owner, name).unwrap();
        let parameter = GenericParam {
            owner: id.clone().into(),
            position: 0,
        };
        let item = parameter.as_type();
        let handler = Ty::native_object(NominalTy {
            declaration: definition.clone(),
            arguments: vec![item.clone()],
            associated_types: Default::default(),
        });
        let (params, result) = if name == "hold" {
            let function = Ty::new(TyKind::Function {
                params: vec![item.clone()],
                result: Box::new(item.clone()),
            });
            (vec![("value", item), ("callback", function)], handler)
        } else {
            (vec![("handler", handler)], item)
        };
        NativeDeclaration {
            declaration: id.clone(),
            function: FnDecl {
                signature: FnSignatureCore {
                    name: name.into(),
                    params: params
                        .into_iter()
                        .map(|(name, ty)| Param {
                            name: name.into(),
                            ty,
                            mutable: false,
                        })
                        .collect(),
                    generic_params: vec![parameter],
                    bounds: vec![],
                    return_type: result,
                },
                implementation: CallableImplementation::Native(id),
                host_policy: None,
                method_policy: Default::default(),
            },
            callable_requirements: vec![],
            concrete_result: None,
        }
    });
    ExecutableModule {
        identity: owner.clone(),
        native_declarations: declarations.into(),
        native_storage: vec![TypeDeclaration {
            declaration: definition.clone(),
            definition: TypeDef {
                name: "Handler".into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: vec![GenericParam {
                    owner: definition.into(),
                    position: 0,
                }],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        host_schemas: vec![],
        host_fields: vec![],
    }
}

#[test]
fn traced_native_payload_preserves_array_and_callback_across_collection_and_publication() {
    DROPS.set(0);
    let cancel = CancellationToken::default();
    let contract = provider();
    let compile = |text| {
        let file =
            SourceFile::new_in_module(URI, text, ModuleIdentity::root("traced-storage")).unwrap();
        stripped_product(
            compile_fixture(file, Some(&contract), &[], &cancel),
            &cancel,
        )
    };
    let first = compile(SOURCE.to_owned());
    let mut bindings = NativeBindings::default();
    bindings
        .bind_storage::<Handler>(&contract.native_storage[0])
        .unwrap();
    bindings
        .bind::<Hold>(contract.native_declarations[0].clone())
        .unwrap();
    bindings
        .bind::<Apply>(contract.native_declarations[1].clone())
        .unwrap();
    let exports =
        ["retain", "use_retained", "read", "fresh", "update"].map(|name| function(&first, name).1);
    let first = StagedProgram::link_with_bindings(
        first,
        Bindings {
            native: Some(Arc::new(bindings)),
            ..Default::default()
        },
        &cancel,
    )
    .unwrap();
    let [retain, use_retained, read, fresh, update] =
        exports.map(|export| first.bind_named(&export).unwrap());
    let shared = Arc::new(SharedProgram::new(first));
    let mut actor = Vm::actor(shared.clone(), Limits::default());
    for round in 1..=3 {
        let Value::Ref(handler) = actor.run_named(&retain, &[], &cancel).unwrap() else {
            panic!("retain must return the exact traced payload root");
        };
        // SAFETY: the actor is idle, and the returned root is the only owner of its graph.
        unsafe { actor.heap.collect(&[]) }.unwrap();
        assert_eq!(DROPS.get(), round - 1);
        assert!(matches!(
            actor.run_named(&use_retained, &[Argument::Ref(&handler)], &cancel),
            Ok(Value::Scalar(42))
        ));
        drop(handler);
        // SAFETY: the actor is idle, and the handler graph has no remaining roots.
        unsafe { actor.heap.collect(&[]) }.unwrap();
        assert_eq!(DROPS.get(), round);
        assert_eq!(actor.heap.live_bytes(), 0);
    }
    assert!(matches!(
        actor.run_named(&read, &[], &cancel),
        Ok(Value::Scalar(13))
    ));
    let successor = compile(SOURCE.replace("    10\n", "    20\n"));
    let successor = shared
        .prepare(&cancel, |_| Ok(successor.program().clone()))
        .unwrap();
    shared.publish(successor).unwrap();
    assert!(matches!(
        actor.run_named(&update, &[], &cancel),
        Ok(Value::Unit)
    ));
    for entry in [&read, &fresh] {
        assert!(matches!(
            actor.run_named(entry, &[], &cancel),
            Ok(Value::Scalar(27))
        ));
    }
    // SAFETY: the actor is idle. Collect the temporary owner created by fresh.
    unsafe { actor.heap.collect(&[]) }.unwrap();
    let Value::Ref(handler) = actor.run_named(&retain, &[], &cancel).unwrap() else {
        panic!("retain must return the exact traced payload root");
    };
    let mut sibling = Vm::actor(shared, Limits::default());
    let baseline = DROPS.get();
    drop(actor);
    assert_eq!(
        DROPS.get(),
        baseline + 2,
        "actor shutdown finalizes the static and retained owners"
    );
    assert!(matches!(
        sibling.run_named(&use_retained, &[Argument::Ref(&handler)], &cancel),
        Err(error) if matches!(error.fault, Fault::Heap(GcError::InvalidSlot))
    ));
    let finalized = DROPS.get();
    drop(handler);
    assert_eq!(DROPS.get(), finalized);
}
