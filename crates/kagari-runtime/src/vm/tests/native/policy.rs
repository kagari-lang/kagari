#[cfg(feature = "gc-stress")]
use std::num::NonZeroU64;
use std::{cell::Cell, slice, sync::Arc};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_derive::{KagariType, NativeData};
use kagari_exec::declarations::{
    NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind, executable::ExecutableModule,
    native::NativeStorageLayout, reference::ReferenceAccess,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

#[cfg(feature = "gc-stress")]
use crate::compact::gc_stress::{Schedule, Stress};
use crate::{
    api::engine::{
        Engine,
        registration::{HostPackage, InstallError},
    },
    code::{Bindings, LinkError, Published},
    heap::storage::native::{NativeEdge, NativeEdges, NativePayload},
    native::binding::{
        Managed, ManagedOutput, MutableReceiver, NativeBindings, NativeFault, NativeFn,
        NativeLinkFault, NativeLoanFn, NativeRef, ReferenceType, SharedReceiver,
        storage::{NativeStorageFault, StorageType},
        typed,
    },
    native::managed::{ManagedType, NativeTarget},
    vm::{Argument, RuntimeLimits, TypedRoot, Value, Vm, native::NativeCtx, tests::miri_fixture},
};

use super::{compile_file, declaration, function, native_import, param, verify};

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

fn provider(owner: ModuleIdentity) -> ExecutableModule {
    let number = Ty::builtin(BuiltinType::I32);
    let pair = Ty::tuple(vec![number.clone(), Ty::builtin(BuiltinType::Bool)]);
    let method = |name, access, tail: Vec<_>, result| {
        let mut import = native_import(&owner, name, vec![], result);
        import.instance.declaration = DefinitionId::root(owner.clone())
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
    };
    let edge = |name| {
        declaration(
            native_import(&owner, name, vec![], Ty::builtin(BuiltinType::Unit)),
            vec![param("holder", Holder::ty()), param("child", Child::ty())],
        )
    };
    let native_storage = ["Counter", "Holder", "Child"].map(|name| {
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
    });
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
