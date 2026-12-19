use std::{cell::Cell, sync::Arc};

use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    patch::{Function, Part, Patch},
    verify::VerifiedCompactProgram,
};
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
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    api::compact_fixture::{compile_fixture, stripped_product},
    code::{
        Bindings, StagedProgram,
        tests::{patch, verify},
    },
    heap::{
        GcError,
        storage::native::{NativeEdge, NativeEdges, NativePayload},
    },
    native::binding::{
        Managed, ManagedOutput, NativeArray, NativeBindings, NativeFault, NativeFn, NativeRef,
        Operation, ReferenceType, Script, storage::StorageType, typed,
    },
    native::managed::{ManagedType, NativeTarget},
    vm::{
        Argument, Fault, RuntimeLimits, TypedRoot, Value, Vm,
        native::{NativeCtx, traced::typed::TracedNative},
        publication::SharedProgram,
    },
};

const URI: &str = "traced-storage.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/providers/traced-storage.kgr");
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
}

impl StorageType for Handler {}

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
        let callback = cx.root_argument(&callback)?;
        cx.alloc_traced(
            Handler {
                value: NativeEdge::EMPTY,
                callback: NativeEdge::EMPTY,
            },
            [&value, &callback],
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
            root: cx.root_traced(&handler, 0)?.0,
        };
        let (callback, _) = cx.root_traced(&handler, 1)?;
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
        assert_eq!(result.ty(), &Values::ty());
        Ok(ManagedOutput::new(result))
    }
}

fn provider() -> ExecutableModule {
    let definition = TARGET.declaration();
    let owner = definition.module();
    let declarations = ["hold", "apply"].map(|name| {
        let id = binding_id(owner, name).unwrap();
        let item = Values::ty();
        let handler = Handler::ty();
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
                    generic_params: vec![],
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
            declaration: definition,
            definition: TypeDef {
                name: "Handler".into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        host_schemas: vec![],
        host_fields: vec![],
    }
}

fn compile(
    text: String,
    contract: &ExecutableModule,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let file =
        SourceFile::new_in_module(URI, text, ModuleIdentity::root("traced-storage")).unwrap();
    stripped_product(compile_fixture(file, Some(contract), &[], cancel), cancel)
}

fn link<T: StorageType>(
    product: VerifiedCompactProgram,
    contract: &ExecutableModule,
    operations: [Operation; 2],
    cancel: &CancellationToken,
) -> StagedProgram {
    let mut bindings = NativeBindings::default();
    bindings
        .bind_storage::<T>(&contract.native_storage[0])
        .unwrap();
    for (decl, op) in contract.native_declarations.iter().zip(operations) {
        bindings.bind_operation(decl.clone(), op).unwrap();
    }
    StagedProgram::link_with_bindings(
        product,
        Bindings {
            native: Some(Arc::new(bindings)),
            ..Default::default()
        },
        cancel,
    )
    .unwrap()
}

// Replace only the chosen leaf. Its native operands address the same
// importer, and neither initializer is writable through this input.
fn replace(
    base: &StagedProgram,
    product: &VerifiedCompactProgram,
    name: &str,
    cancel: &CancellationToken,
) -> StagedProgram {
    let program = product.program();
    let module = &program.modules[program.root.index()];
    let body = program
        .functions
        .iter()
        .find(|body| {
            body.identity.module() == &module.identity
                && body.identity.declaration.name() == Some(name)
        })
        .unwrap();
    let mut part = Part::new(module.identity.clone());
    part.module.constants = module.constants.clone();
    part.import_refs = module
        .native_imports
        .iter()
        .map(|import| import.instance.clone())
        .collect();
    let change = Patch {
        modules: vec![part],
        functions: vec![Function::Replace(body.clone())],
        source_manifest: program.source_manifest.clone(),
        ..Patch::default()
    };
    patch::prepare(base, &change, cancel).unwrap()
}

#[test]
fn traced_native_payload_preserves_array_and_callback_across_collection_and_publication() {
    DROPS.set(0);
    let cancel = CancellationToken::default();
    let contract = provider();
    let first = link::<Handler>(
        compile(SOURCE.to_owned(), &contract, &cancel),
        &contract,
        [typed::<Hold>(), typed::<Apply>()],
        &cancel,
    );
    let [retain, use_retained, read, fresh, update] =
        ["retain", "use_retained", "read", "fresh", "update"]
            .map(|name| first.bind_export(name).unwrap());
    let shared = Arc::new(SharedProgram::new(first));
    let mut actor = Vm::actor(shared.clone(), RuntimeLimits::default());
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
    let successor = compile(SOURCE.replace("    10\n", "    20\n"), &contract, &cancel);
    let successor = replace(&shared.committed(), &successor, "version", &cancel);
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
    let mut sibling = Vm::actor(shared, RuntimeLimits::default());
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

// Simulate a provider whose marker chooses another reference type after installation.
thread_local! {
    static STRING_FIELD: Cell<bool> = const { Cell::new(false) };
}

struct Selected;

impl ReferenceType for Selected {
    fn ty() -> Ty {
        if STRING_FIELD.get() {
            Ty::builtin(BuiltinType::String)
        } else {
            Values::ty()
        }
    }
}

type Fixed = TracedNative<Handler, Selected>;

struct SaveField;

impl NativeFn for SaveField {
    type Args = (Managed<Selected>, Callback);
    type Output = ManagedOutput<Fixed>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (value, _): (
            NativeRef<'call, Managed<Selected>>,
            NativeRef<'call, Callback>,
        ),
    ) -> Result<Self::Output, NativeFault> {
        cx.alloc_traced_field(&value)
    }
}

struct ReadField;

impl NativeFn for ReadField {
    type Args = (Managed<Fixed>,);
    type Output = ManagedOutput<Selected>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (owner,): (NativeRef<'call, Managed<Fixed>>,),
    ) -> Result<Self::Output, NativeFault> {
        cx.return_traced_field(&owner)
    }
}

#[test]
fn traced_child_type_stays_bound_to_its_registration() {
    let cancel = CancellationToken::default();
    let contract = provider();
    let product = compile(SOURCE.to_owned(), &contract, &cancel);
    let install = |string_field| {
        // The two function signatures always use the array type.
        STRING_FIELD.set(false);
        let operations = [typed::<SaveField>(), typed::<ReadField>()];
        STRING_FIELD.set(string_field);
        let stage = link::<Fixed>(
            verify(product.program().clone()),
            &contract,
            operations,
            &cancel,
        );
        STRING_FIELD.set(false);
        let save = stage.bind_export("retain").unwrap();
        let load = stage.bind_export("use_retained").unwrap();
        let shared = Arc::new(SharedProgram::new(stage));
        (
            Vm::actor(shared.clone(), RuntimeLimits::default()),
            shared,
            save,
            load,
        )
    };

    let (mut actor, shared, save, load) = install(false);
    let Value::Ref(owner) = actor.run_named(&save, &[], &cancel).unwrap() else {
        panic!("expected the traced owner");
    };
    STRING_FIELD.set(true);
    // SAFETY: the idle actor has no frames. Only the retained owner
    // protects the array as its field type is carried across an update.
    unsafe { actor.heap.collect(&[]) }.unwrap();
    let next = replace(&shared.committed(), &product, "use_retained", &cancel);
    shared.publish(next).unwrap();
    assert!(matches!(
        actor.run_named(&load, &[Argument::Ref(&owner)], &cancel),
        Ok(Value::Scalar(40))
    ));

    let (mut other, _, save, _) = install(true);
    assert!(matches!(
        other.run_named(&save, &[], &cancel),
        Err(error) if matches!(error.fault, Fault::InvalidAggregateLayout)
    ));
}
