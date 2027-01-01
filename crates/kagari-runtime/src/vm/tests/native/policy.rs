#[cfg(feature = "gc-stress")]
use std::num::NonZeroU64;
use std::{cell::Cell, slice, sync::Arc};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_derive::{KagariType, KagariValue, NativeData};
use kagari_exec::declarations::{
    NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind, executable::ExecutableModule,
    native::NativeStorageLayout, reference::ReferenceAccess,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    declaration::Param,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

#[cfg(feature = "gc-stress")]
use crate::compact::gc_stress::{Schedule, Stress};
use crate::{
    api::{
        engine::{
            Engine,
            registration::{HostPackage, InstallError},
        },
        value::{ArrayRoot, CallbackRoot, NativeRoot, ValueRoot},
    },
    code::{Bindings, LinkError, Published, tests::miri_fixture},
    heap::storage::native::{NativeEdge, NativeEdges, NativePayload},
    native::{
        binding::{
            Managed, ManagedOutput, MutableReceiver, NativeBindings, NativeFault, NativeFn,
            NativeLinkFault, NativeLoanFn, NativeRef, ReferenceType, SharedReceiver,
            storage::{NativeStorageFault, StorageType},
            typed,
        },
        managed::{ManagedType, NativeTarget},
        provider::{Callback, Context, IntoCallback, Method, Plain, ProviderIndex, RecordContract},
    },
    vm::{Argument, Fault, RuntimeLimits, TypedRoot, Value, Vm, native::NativeCtx},
};

use super::{
    assert_idle, compile_file, core_native, declaration, function, native_import, param,
    root_string, verify,
};

const URI: &str = "compact-kernel-native-policy.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-native-policy.kgr");

const PACKAGE: &str = "native-derive-test";
const MODULE: &[&str] = &["game", "state"];

mod targets {
    use crate::native::managed::NativeTarget;

    use super::{MODULE, PACKAGE};

    pub(super) const COUNTER: NativeTarget = NativeTarget::new(PACKAGE, MODULE, "Counter");
    pub(super) const FOREIGN_COUNTER: NativeTarget =
        NativeTarget::new(PACKAGE, &["game", "other"], "Counter");
}

type HitPoints = i32;

#[derive(Clone, Copy, Debug, NativeData, KagariType)]
#[kagari(target = targets::COUNTER)]
struct RustCounter(HitPoints);

#[derive(Clone, Copy, Debug, NativeData, KagariType)]
#[kagari(target = targets::COUNTER)]
struct OtherCounter;

#[derive(Clone, Copy, Debug, NativeData, KagariType)]
#[kagari(target = targets::FOREIGN_COUNTER)]
struct ForeignCounter;

struct Holder(NativeEdge);

struct Child(u8);

thread_local! {
    static DROPPED: Cell<u8> = const { Cell::new(0) };
}

impl Drop for Child {
    fn drop(&mut self) {
        assert_eq!(DROPPED.get() & self.0, 0, "child finalized twice");
        DROPPED.set(DROPPED.get() | self.0);
    }
}

impl StorageType for Holder {}

impl StorageType for Child {}

// SAFETY: the payload contains only a scalar.
unsafe impl NativePayload for Child {
    const EDGES: Option<NativeEdges<Self>> = None;
}

// SAFETY: trace and projection cover the single owned edge and do not edit it.
unsafe impl NativePayload for Holder {
    const EDGES: Option<NativeEdges<Self>> = Some(NativeEdges {
        trace: |holder, visit| visit(&holder.0),
        field: |holder, index| (index == 0).then_some(&mut holder.0),
    });
}

fn owner() -> ModuleIdentity {
    ModuleIdentity::new(PACKAGE, MODULE).unwrap()
}

fn source() -> SourceFile {
    SourceFile::new_in_module(URI, SOURCE, owner()).unwrap()
}

fn nominal(name: &str) -> Ty {
    Ty::native_object(NominalTy {
        declaration: DefinitionId::root(owner())
            .unwrap()
            .child(DefinitionKind::NativeType, name, 0)
            .unwrap(),
        arguments: vec![],
        associated_types: Default::default(),
    })
}

impl ManagedType for Holder {
    const TARGET: NativeTarget = NativeTarget::new(PACKAGE, MODULE, "Holder");
}

impl ManagedType for Child {
    const TARGET: NativeTarget = NativeTarget::new(PACKAGE, MODULE, "Child");
}

struct Read;

impl NativeLoanFn for Read {
    type Receiver = SharedReceiver<RustCounter>;
    type Args = ();
    type Output = i32;

    fn call(_: &CancellationToken, counter: &RustCounter, (): ()) -> Result<i32, NativeFault> {
        Ok(counter.0)
    }
}

struct WrongRead;

impl NativeLoanFn for WrongRead {
    type Receiver = MutableReceiver<RustCounter>;
    type Args = ();
    type Output = i32;

    fn call(_: &CancellationToken, _: &mut RustCounter, (): ()) -> Result<i32, NativeFault> {
        panic!("a mutable Rust loan must not satisfy a shared receiver contract")
    }
}

struct NewCounter;

impl NativeFn for NewCounter {
    type Args = (i32,);
    type Output = ManagedOutput<RustCounter>;

    fn call(cx: &mut NativeCtx<'_, '_>, (value,): Self::Args) -> Result<Self::Output, NativeFault> {
        cx.alloc_payload(RustCounter(value))
    }
}

struct Increment;

impl NativeFn for Increment {
    type Args = (i32,);
    type Output = (i32, bool);

    fn call(_: &mut NativeCtx<'_, '_>, (delta,): Self::Args) -> Result<Self::Output, NativeFault> {
        Ok(delta.overflowing_add(1))
    }
}

struct Bump;

impl NativeLoanFn for Bump {
    type Receiver = MutableReceiver<RustCounter>;
    type Args = (i32,);
    type Output = (i32, (i32, bool));

    fn call(
        _: &CancellationToken,
        counter: &mut RustCounter,
        (delta,): (i32,),
    ) -> Result<Self::Output, NativeFault> {
        let previous = counter.0;
        counter.0 += delta;
        Ok((previous, (counter.0, previous != counter.0)))
    }
}

struct SetEdge<const CHECK_COLLECTION: bool>;

impl<const CHECK_COLLECTION: bool> NativeFn for SetEdge<CHECK_COLLECTION> {
    type Args = (Managed<Holder>, Managed<Child>);
    type Output = ();

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (holder, child): (
            NativeRef<'call, Managed<Holder>>,
            NativeRef<'call, Managed<Child>>,
        ),
    ) -> Result<(), NativeFault> {
        let child = cx.root_argument(&child)?;
        cx.with_traced_mut(&holder, 0, Some(&child))?;
        if CHECK_COLLECTION {
            let _first = cx.alloc_payload(RustCounter(0))?;
            let _second = cx.alloc_payload(RustCounter(0))?;
            // The unrelated witness was collected, but not the now-detached child.
            assert_eq!(DROPPED.get(), 0b100);
        }
        Ok(())
    }
}

fn method(name: &str, access: ReferenceAccess, tail: Vec<Param>, result: Ty) -> NativeDeclaration {
    let owner = owner();
    let mut import = native_import(&owner, name, vec![], result);
    import.instance.declaration = DefinitionId::root(owner)
        .unwrap()
        .child(DefinitionKind::Impl, "", 0)
        .unwrap()
        .child(DefinitionKind::Method, name, 0)
        .unwrap();
    let mut params = vec![param("self", nominal("Counter"))];
    params.extend(tail);
    let mut declaration = declaration(import, params);
    declaration.function.method_policy.receiver_access = Some(access);
    declaration
}

fn opaque(name: &str) -> TypeDeclaration {
    let ty = nominal(name);
    let TyKind::NativeObject(nominal) = ty.kind() else {
        unreachable!();
    };
    TypeDeclaration {
        declaration: nominal.declaration.clone(),
        definition: TypeDef {
            name: name.into(),
            kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        },
    }
}

fn provider(owner: ModuleIdentity) -> ExecutableModule {
    let number = Ty::builtin(BuiltinType::I32);
    let pair = Ty::tuple(vec![number.clone(), Ty::builtin(BuiltinType::Bool)]);
    let edge = |name| {
        declaration(
            native_import(&owner, name, vec![], Ty::builtin(BuiltinType::Unit)),
            vec![param("holder", Holder::ty()), param("child", Child::ty())],
        )
    };
    let native_storage = ["Counter", "Holder", "Child"].map(opaque);
    ExecutableModule {
        native_declarations: vec![
            declaration(
                native_import(&owner, "counter", vec![], nominal("Counter")),
                vec![param("value", Ty::builtin(BuiltinType::I32))],
            ),
            declaration(
                native_import(&owner, "increment", vec![], pair.clone()),
                vec![param("delta", number.clone())],
            ),
            method("read", ReferenceAccess::Shared, vec![], number.clone()),
            method(
                "bump",
                ReferenceAccess::Mutable,
                vec![param("delta", number.clone())],
                Ty::tuple(vec![number, pair]),
            ),
            edge("set_edge"),
            edge("replace_edge"),
        ],
        identity: owner,
        native_storage: native_storage.into(),
        host_schemas: vec![],
        host_fields: vec![],
    }
}

fn native<'a>(provider: &'a ExecutableModule, name: &str) -> &'a NativeDeclaration {
    provider
        .native_declarations
        .iter()
        .find(|item| item.declaration.name() == Some(name))
        .unwrap()
}

fn package<T: StorageType>(
    provider: &ExecutableModule,
    wrong_loan: bool,
    cancel: &CancellationToken,
) -> Engine {
    let [counter, holder, child] = provider.native_storage.as_slice() else {
        unreachable!();
    };
    HostPackage::install(slice::from_ref(provider), cancel, |package| {
        package.bind_native_storage::<T>(&counter.declaration)?;
        package.bind_native_storage::<Holder>(&holder.declaration)?;
        package.bind_native_storage::<Child>(&child.declaration)?;
        let id = |name| &native(provider, name).declaration;
        package.bind_native(id("counter"), typed::<NewCounter>())?;
        package.bind_native(id("increment"), typed::<Increment>())?;
        if wrong_loan {
            package.bind_native_loan::<WrongRead>(id("read"))?;
        } else {
            package.bind_native_loan::<Read>(id("read"))?;
        }
        package.bind_native_loan::<Bump>(id("bump"))?;
        package.bind_native(id("set_edge"), typed::<SetEdge<false>>())?;
        package.bind_native(id("replace_edge"), typed::<SetEdge<true>>())
    })
    .unwrap()
    .0
}

fn bindings() -> Bindings {
    let provider = provider(owner());
    let authorized = |name| native(&provider, name).clone();
    let [counter, holder, child] = provider.native_storage.as_slice() else {
        unreachable!();
    };
    let mut bindings = NativeBindings::default();
    bindings.bind_storage::<RustCounter>(counter).unwrap();
    bindings.bind_storage::<Holder>(holder).unwrap();
    bindings.bind_storage::<Child>(child).unwrap();
    bindings
        .bind_operation(authorized("counter"), typed::<NewCounter>())
        .unwrap();
    bindings
        .bind_operation(authorized("increment"), typed::<Increment>())
        .unwrap();
    bindings.bind_loan::<Read>(authorized("read")).unwrap();
    bindings.bind_loan::<Bump>(authorized("bump")).unwrap();
    bindings
        .bind_operation(authorized("set_edge"), typed::<SetEdge<false>>())
        .unwrap();
    bindings
        .bind_operation(authorized("replace_edge"), typed::<SetEdge<true>>())
        .unwrap();
    Bindings {
        native: Some(Arc::new(bindings)),
        ..Bindings::default()
    }
}

fn payload<T: ReferenceType + NativePayload>(vm: &mut Vm, value: T) -> TypedRoot {
    let ty = T::ty();
    let tag = vm.view.revision.native_storage().tag::<T>(&ty).unwrap();
    let slot = vm.heap.alloc_native(tag, value).unwrap();
    // SAFETY: slot is freshly allocated in this heap.
    let root = unsafe { vm.heap.root(slot) }.unwrap();
    TypedRoot { ty, root }
}

#[test]
fn receiver_policy_is_linked_to_the_typed_adapter_and_mutation_survives_the_loan() {
    let cancel = CancellationToken::default();
    let authorized = provider(owner());
    let counter = &authorized.native_storage[0].declaration;
    assert!(matches!(
        HostPackage::install(slice::from_ref(&authorized), &cancel, |package| {
            package.bind_native_storage::<ForeignCounter>(counter)
        }),
        Err(InstallError::NativeStorage { declaration, source: NativeStorageFault::Mismatch })
            if &declaration == counter
    ));
    let engine = package::<RustCounter>(&authorized, false, &cancel);
    let draft = compile_file(source(), provider, &cancel);
    let artifact = CompactArtifact::from_verified(verify(&draft, &cancel), &cancel)
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let load = || {
        let (product, attachment) = CompactArtifact::from_bytes(&artifact, &cancel)
            .unwrap()
            .into_parts();
        assert!(attachment.is_none());
        product
    };
    let read = &native(&authorized, "read").declaration;
    let mismatch = || {
        Some(LinkError::NativeImport {
            declaration: read.clone(),
            source: NativeLinkFault::Mismatch,
        })
    };
    assert_eq!(
        package::<RustCounter>(&authorized, true, &cancel)
            .link(load(), &cancel)
            .err(),
        mismatch()
    );

    // This product verifies with mutable receiver access, but that is not the
    // authored declaration the installation authorized for `read`.
    let changed = compile_file(
        source(),
        |owner| {
            let mut changed = provider(owner);
            changed
                .native_declarations
                .iter_mut()
                .find(|native| &native.declaration == read)
                .unwrap()
                .function
                .method_policy
                .receiver_access = Some(ReferenceAccess::Mutable);
            changed
        },
        &cancel,
    );
    assert_eq!(
        engine.link(verify(&changed, &cancel), &cancel).err(),
        mismatch()
    );

    // The same nominal type cannot make a constructor for Counter return a
    // payload allocated by an installation that registered OtherCounter.
    assert_eq!(
        package::<OtherCounter>(&authorized, false, &cancel)
            .link(load(), &cancel)
            .err(),
        Some(LinkError::NativeImport {
            declaration: native(&authorized, "counter").declaration.clone(),
            source: NativeLinkFault::Mismatch,
        })
    );

    let linked = engine.link(load(), &cancel).unwrap();
    let entry = linked.bind::<(i32,), i32>("exercise_loans").unwrap();
    let mut runtime = linked.runtime(RuntimeLimits::default());
    assert_eq!(runtime.call_with_cancel(entry, (3,), &cancel).unwrap(), 38);
}

#[derive(KagariValue)]
#[kagari(value_struct)]
struct Delta {
    amount: i32,
    scale: i32,
}

fn prepare_method<A>(index: &ProviderIndex, callback: impl IntoCallback<Method, A>) -> Callback {
    assert_eq!(callback.receiver_name(), Some("Counter"));
    callback.prepare(index).unwrap()
}

fn prepare_plain<A>(callback: impl IntoCallback<Plain, A>) -> Callback {
    callback.prepare(&ProviderIndex::default()).unwrap()
}

fn prepare_context<A>(callback: impl IntoCallback<Context, A>) -> Callback {
    callback.prepare(&ProviderIndex::default()).unwrap()
}

#[derive(KagariValue)]
struct CounterGroup {
    members: Vec<NativeRoot<OtherCounter>>,
}

#[test]
fn owned_record_requires_exact_native_storage_even_when_bound_before_storage() {
    let module = ExecutableModule {
        identity: owner(),
        native_storage: vec![opaque("Counter")],
        native_declarations: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let group = RecordContract::prepare::<CounterGroup>(
        &DefinitionId::root(owner()).unwrap(),
        &ProviderIndex::default(),
    )
    .unwrap();
    let id = group.root.clone();
    let result = HostPackage::install(
        slice::from_ref(&module),
        &CancellationToken::default(),
        |package| {
            package.bind_record_contract(group)?;
            package.bind_native_storage::<RustCounter>(&module.native_storage[0].declaration)
        },
    );
    assert!(matches!(result, Err(InstallError::RecordSchema(root)) if root == id));
}

#[test]
fn owned_carriers_require_exact_native_storage_at_installation() {
    type Input<T> = CallbackRoot<(Vec<Option<NativeRoot<T>>>,), ()>;
    type Output<T> = CallbackRoot<(), Result<NativeRoot<T>, String>>;
    type Array<T> = CallbackRoot<(ArrayRoot<NativeRoot<T>>,), ()>;
    type Record<T> = CallbackRoot<(), ValueRoot<Option<NativeRoot<T>>>>;
    let index = ProviderIndex::default();
    let cases = [
        (
            prepare_context(|_: &mut NativeCtx<'_, '_>, _: Input<RustCounter>| ()),
            prepare_context(|_: &mut NativeCtx<'_, '_>, _: Input<OtherCounter>| ()),
        ),
        (
            prepare_context(|_: &mut NativeCtx<'_, '_>, _: Output<RustCounter>| ()),
            prepare_context(|_: &mut NativeCtx<'_, '_>, _: Output<OtherCounter>| ()),
        ),
        (
            prepare_context(|_: &mut NativeCtx<'_, '_>, _: Array<RustCounter>| ()),
            prepare_context(|_: &mut NativeCtx<'_, '_>, _: Array<OtherCounter>| ()),
        ),
        (
            prepare_context(|_: &mut NativeCtx<'_, '_>, _: Record<RustCounter>| ()),
            prepare_context(|_: &mut NativeCtx<'_, '_>, _: Record<OtherCounter>| ()),
        ),
        (
            prepare_method(&index, |_: &mut RustCounter, _: NativeRoot<RustCounter>| ()),
            prepare_method(
                &index,
                |_: &mut RustCounter, _: NativeRoot<OtherCounter>| (),
            ),
        ),
        (
            prepare_plain(|_: Vec<Option<NativeRoot<RustCounter>>>| ()),
            prepare_plain(|_: Vec<Option<NativeRoot<OtherCounter>>>| ()),
        ),
        (
            prepare_plain(|| None::<(i32, NativeRoot<RustCounter>)>),
            prepare_plain(|| None::<(i32, NativeRoot<OtherCounter>)>),
        ),
    ];
    for (valid, wrong) in cases {
        // Either Rust carrier describes the same script signature. Only the first
        // is authorized by the separately selected storage installation.
        assert_eq!(valid.signature(), wrong.signature());
        let signature = valid.signature();
        let result = signature.result.clone();
        let operation = if let Some(access) = valid.receiver() {
            method(
                "accept",
                access,
                vec![param("other", nominal("Counter"))],
                result,
            )
        } else {
            let params = signature
                .params
                .iter()
                .map(|ty| param("input", ty.clone()))
                .collect();
            declaration(native_import(&owner(), "accept", vec![], result), params)
        };
        let module = ExecutableModule {
            identity: owner(),
            native_storage: vec![opaque("Counter")],
            native_declarations: vec![operation],
            host_schemas: vec![],
            host_fields: vec![],
        };
        let id = &module.native_declarations[0].declaration;
        HostPackage::install(slice::from_ref(&module), &CancellationToken::default(), |package| {
            package.bind_native_storage::<RustCounter>(&module.native_storage[0].declaration)?;
            assert!(matches!(
                package.bind_callback(id, wrong),
                Err(InstallError::Native { declaration, source: NativeLinkFault::Mismatch }) if &declaration == id
            ));
            package.bind_callback(id, valid)
        }).unwrap();
    }
}

#[test]
fn native_method_stages_mixed_inputs_before_the_loan_and_commits_before_output() {
    let cancel = CancellationToken::default();
    let mut index = ProviderIndex::default();
    let record =
        RecordContract::prepare::<Delta>(&DefinitionId::root(owner()).unwrap(), &index).unwrap();
    index.insert(&record).unwrap();
    let delta = index.resolve::<Delta>().unwrap();
    let text = Ty::builtin(BuiltinType::String);
    let number = Ty::builtin(BuiltinType::I32);
    let apply = method(
        "apply",
        ReferenceAccess::Mutable,
        vec![
            param("start", number.clone()),
            param("label", text.clone()),
            param("suffix", text.clone()),
            param("end", number.clone()),
            param("changes", Ty::array(Box::new(delta.clone()))),
            param("extra", delta),
        ],
        text,
    );
    let read = method("read", ReferenceAccess::Shared, vec![], number);
    let module = ExecutableModule {
        identity: owner(),
        native_storage: vec![opaque("Counter")],
        native_declarations: vec![apply.clone(), read.clone()],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let file = SourceFile::new_in_module(
        "method-inputs.kgr",
        include_str!("../../../../tests/fixtures/native/method-inputs.kgr"),
        owner(),
    )
    .unwrap();
    let draft = compile_file(file, |_| module.clone(), &cancel);
    let verified = verify(&draft, &cancel);
    let mut native = core_native(&cancel);
    native
        .bind_storage::<RustCounter>(&module.native_storage[0])
        .unwrap();
    native
        .records
        .bind_graph(&record.root, record.carrier, record.derived)
        .unwrap();
    let update = prepare_method(
        &index,
        |token: &CancellationToken,
         counter: &mut RustCounter,
         start: i32,
         label: &str,
         suffix: String,
         end: i32,
         changes: Vec<Delta>,
         extra: Delta| {
            token.check().unwrap();
            assert_eq!(
                DROPPED.get(),
                1,
                "materializing value-array elements must collect before entry"
            );
            assert_eq!((start, label, end, suffix.as_str()), (2, "火灯", 9, "ok"));
            counter.0 += changes
                .into_iter()
                .chain([extra])
                .map(|d| d.amount * d.scale)
                .sum::<i32>();
            format!("{label}:{suffix}")
        },
    );
    let current = prepare_method(&index, |counter: &RustCounter| counter.0);
    native
        .bind_operation(apply, update.into_operation())
        .unwrap();
    native
        .bind_operation(read, current.into_operation())
        .unwrap();
    let ids = ["changes", "extra", "update", "current"].map(|name| function(&verified, name).1);
    let linked = Published::link_with_bindings(
        verified,
        Bindings {
            native: Some(Arc::new(native)),
            ..Bindings::default()
        },
        &cancel,
    )
    .unwrap();
    let [changes, extra, update, current] = ids.map(|id| linked.bind_named(&id).unwrap());
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    let counter = payload(&mut vm, RustCounter(1));
    let label = root_string(&mut vm, "火灯");
    let [changes, extra] = [changes, extra].map(|entry| {
        let Value::Ref(root) = vm.run_named(&entry, &[], &cancel).unwrap() else {
            panic!("expected record or array")
        };
        root
    });
    let args = [&counter, &label, &changes, &extra].map(Argument::Ref);
    DROPPED.set(0);
    vm.heap.alloc_native(0, Child(1)).unwrap();
    vm.heap.collect_after_next_allocation();
    // Reject the first owned argument before the array decoder can allocate.
    vm.conversion_limits.max_string_bytes = 1;
    let Err(error) = vm.run_named(&update, &args, &cancel) else {
        panic!("the suffix must exceed the string limit")
    };
    assert!(matches!(error.fault, Fault::ConversionStringLimit));
    assert_eq!(DROPPED.get(), 0);
    assert_idle(vm.dedicated.as_deref().unwrap());
    vm.conversion_limits.max_string_bytes = 2;
    let Err(error) = vm.run_named(&update, &args, &cancel) else {
        panic!("output must exceed the string limit")
    };
    assert!(matches!(error.fault, Fault::ConversionStringLimit));
    assert_idle(vm.dedicated.as_deref().unwrap());
    let read = |vm: &mut Vm| {
        vm.run_named(&current, &[Argument::Ref(&counter)], &cancel)
            .unwrap()
    };
    assert!(matches!(read(&mut vm), Value::Scalar(99)));
    vm.conversion_limits.max_string_bytes = 9;
    let Value::Ref(output) = vm.run_named(&update, &args, &cancel).unwrap() else {
        panic!("expected a String")
    };
    let slot = vm.heap.root_slot(output.root()).unwrap();
    // SAFETY: the returned root retains this String until after inspection.
    assert_eq!(unsafe { vm.heap.string(slot) }.unwrap(), "火灯:ok");
    assert!(matches!(read(&mut vm), Value::Scalar(197)));
}

#[test]
fn traced_native_edit_roots_the_displaced_sole_edge_across_collection() {
    DROPPED.set(0);
    let cancel = CancellationToken::default();
    let program = miri_fixture(
        "native-policy.kbc",
        option_env!("KAGARI_MIRI_NATIVE_POLICY"),
        || compile_file(source(), provider, &cancel),
        &cancel,
    );
    let verified = verify(&program, &cancel);
    let [install, replace] =
        ["install_child", "replace_child"].map(|name| function(&verified, name).1);
    let linked = Published::link_with_bindings(verified, bindings(), &cancel).unwrap();
    let [install, replace] = [install, replace].map(|id| linked.bind_named(&id).unwrap());
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    let holder = payload(&mut vm, Holder(NativeEdge::EMPTY));
    let old = payload(&mut vm, Child(0b001));
    assert!(matches!(
        vm.run_named(
            &install,
            &[Argument::Ref(&holder), Argument::Ref(&old)],
            &cancel
        ),
        Ok(Value::Unit)
    ));
    drop(old);
    let next = payload(&mut vm, Child(0b010));
    drop(payload(&mut vm, Child(0b100)));
    #[cfg(not(feature = "gc-stress"))]
    vm.heap.collect_after_next_allocation();
    #[cfg(feature = "gc-stress")]
    {
        assert!(!vm.heap.collection_due());
        vm.heap.stress = Some(Stress::new(Schedule::Every(NonZeroU64::MIN)));
    }
    assert!(matches!(
        vm.run_named(
            &replace,
            &[Argument::Ref(&holder), Argument::Ref(&next)],
            &cancel
        ),
        Ok(Value::Unit)
    ));
    #[cfg(feature = "gc-stress")]
    assert!(
        vm.heap.stress.as_ref().unwrap().statistics().completed > 0,
        "traced replacement must reach a collecting stress safepoint"
    );
    drop(next);
    // SAFETY: entry has finished and external root leases cover all live values.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_eq!(DROPPED.get(), 0b101);
    drop(holder);
    // SAFETY: no active execution or external root remains.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_eq!(DROPPED.get(), 0b111);
}
