use std::{cell::Cell, sync::Arc};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::declarations::{
    TypeDeclaration, TypeDef, TypeDefKind, executable::ExecutableModule,
    native::NativeStorageLayout, reference::ReferenceAccess,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

use crate::kernel::{
    code::{Bindings, LinkError, StagedProgram},
    heap::storage::native::{NativeEdge, NativeEdges, NativePayload},
    native::binding::{
        Managed, MutableReceiver, NativeBindings, NativeFault, NativeFn, NativeLinkFault,
        NativeLoanFn, NativeRef, ReferenceType, SharedReceiver,
    },
    vm::{Argument, Limits, TypedRoot, Value, Vm, native::NativeCtx},
};

use super::{compile_with, declaration, function, native_import, param, verify};

const URI: &str = "compact-kernel-native-policy.kgr";
const SOURCE: &str = include_str!("../../../../../tests/fixtures/compact-kernel-native-policy.kgr");
const COUNTER: u16 = 1;
const HOLDER: u16 = 2;
const CHILD: u16 = 3;

struct Counter(i32);

struct Holder(NativeEdge);

struct Child(u8);

thread_local! {
    static DROPPED: Cell<u8> = const { Cell::new(0) };
}

impl Drop for Child {
    fn drop(&mut self) {
        DROPPED.set(DROPPED.get() | self.0);
    }
}

// SAFETY: the payload contains only a scalar.
unsafe impl NativePayload for Counter {
    const EDGES: Option<NativeEdges<Self>> = None;
}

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

fn nominal(name: &str) -> Ty {
    let source = SourceFile::new(URI, "");
    Ty::native_object(NominalTy {
        declaration: DefinitionId::root(source.module_identity().clone())
            .unwrap()
            .child(DefinitionKind::NativeType, name, 0)
            .unwrap(),
        arguments: vec![],
        associated_types: Default::default(),
    })
}

impl ReferenceType for Counter {
    fn ty() -> Ty {
        nominal("Counter")
    }
}

impl ReferenceType for Holder {
    fn ty() -> Ty {
        nominal("Holder")
    }
}

impl ReferenceType for Child {
    fn ty() -> Ty {
        nominal("Child")
    }
}

struct Read;

impl NativeLoanFn for Read {
    type Receiver = SharedReceiver<Counter>;
    type Args = ();
    type Output = i32;

    const TAG: u16 = COUNTER;

    fn call(_: &CancellationToken, counter: &Counter, (): ()) -> Result<i32, NativeFault> {
        Ok(counter.0)
    }
}

impl NativeFn for Read {
    type Args = (Managed<Counter>,);
    type Output = i32;

    fn call<'call>(
        _: &mut NativeCtx<'call, '_>,
        _: (NativeRef<'call, Managed<Counter>>,),
    ) -> Result<i32, NativeFault> {
        panic!("an owned adapter must not satisfy a receiver loan")
    }
}

struct Bump;

impl NativeLoanFn for Bump {
    type Receiver = MutableReceiver<Counter>;
    type Args = (i32,);
    type Output = i32;

    const TAG: u16 = COUNTER;

    fn call(
        _: &CancellationToken,
        counter: &mut Counter,
        (delta,): (i32,),
    ) -> Result<i32, NativeFault> {
        counter.0 += delta;
        Ok(counter.0)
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
        cx.with_traced_mut(&holder, HOLDER, 0, Some(&child))?;
        if CHECK_COLLECTION {
            let _first = cx.alloc_payload(COUNTER, Counter(0))?;
            let _second = cx.alloc_payload(COUNTER, Counter(0))?;
            // The unrelated witness was collected, but not the now-detached child.
            assert_eq!(DROPPED.get(), 0b100);
        }
        Ok(())
    }
}

fn provider(owner: ModuleIdentity) -> ExecutableModule {
    let method = |name, access, tail: Vec<_>| {
        let mut import = native_import(&owner, name, vec![], vec![], Ty::builtin(BuiltinType::I32));
        import.instance.declaration = DefinitionId::root(owner.clone())
            .unwrap()
            .child(DefinitionKind::Impl, "", 0)
            .unwrap()
            .child(DefinitionKind::Method, name, 0)
            .unwrap();
        import.binding = import.instance.declaration.clone();
        let mut params = vec![param("self", Counter::ty())];
        params.extend(tail);
        let mut declaration = declaration(import, params, vec![]);
        declaration.function.method_policy.receiver_access = Some(access);
        declaration
    };
    let edge = |name| {
        declaration(
            native_import(&owner, name, vec![], vec![], Ty::builtin(BuiltinType::Unit)),
            vec![param("holder", Holder::ty()), param("child", Child::ty())],
            vec![],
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
            method("read", ReferenceAccess::Shared, vec![]),
            method(
                "bump",
                ReferenceAccess::Mutable,
                vec![param("delta", Ty::builtin(BuiltinType::I32))],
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

fn bindings(read_loan: bool) -> Bindings {
    let owner = SourceFile::new(URI, "").module_identity().clone();
    let provider = provider(owner);
    let authorized = |name| {
        provider
            .native_declarations
            .iter()
            .find(|item| item.declaration.name() == Some(name))
            .unwrap()
            .clone()
    };
    let mut bindings = NativeBindings::default();
    if read_loan {
        bindings.bind_loan::<Read>(authorized("read")).unwrap();
    } else {
        bindings.bind::<Read>(authorized("read")).unwrap();
    }
    bindings.bind_loan::<Bump>(authorized("bump")).unwrap();
    bindings
        .bind::<SetEdge<false>>(authorized("set_edge"))
        .unwrap();
    bindings
        .bind::<SetEdge<true>>(authorized("replace_edge"))
        .unwrap();
    Bindings {
        native: Some(Arc::new(bindings)),
        ..Bindings::default()
    }
}

fn payload<T: ReferenceType + NativePayload>(vm: &mut Vm, tag: u16, value: T) -> TypedRoot {
    let slot = vm.heap.alloc_native(tag, value).unwrap();
    // SAFETY: slot is freshly allocated in this heap.
    let root = unsafe { vm.heap.root(slot) }.unwrap();
    TypedRoot { ty: T::ty(), root }
}

#[test]
fn receiver_policy_is_linked_to_the_typed_adapter_and_mutation_survives_the_loan() {
    let cancel = CancellationToken::default();
    let program = compile_with(URI, SOURCE, provider, &cancel);
    assert!(matches!(
        StagedProgram::link_with_bindings(verify(&program, &cancel), bindings(false), &cancel),
        Err(LinkError::NativeImport { declaration, source: NativeLinkFault::Mismatch })
            if declaration.name() == Some("read")
    ));
    let verified = verify(&program, &cancel);
    let id = function(&verified, "exercise_loans").1;
    let linked = StagedProgram::link_with_bindings(verified, bindings(true), &cancel).unwrap();
    let entry = linked.bind_named(&id).unwrap();
    let mut vm = Vm::dedicated(linked.image, Limits::default());
    let counter = payload(&mut vm, COUNTER, Counter(3));
    assert!(matches!(
        vm.run_named(&entry, &[Argument::Ref(&counter)], &cancel),
        Ok(Value::Scalar(38))
    ));
}

#[test]
fn traced_native_edit_roots_the_displaced_sole_edge_across_collection() {
    DROPPED.set(0);
    let cancel = CancellationToken::default();
    let program = compile_with(URI, SOURCE, provider, &cancel);
    let verified = verify(&program, &cancel);
    let [install, replace] =
        ["install_child", "replace_child"].map(|name| function(&verified, name).1);
    let linked = StagedProgram::link_with_bindings(verified, bindings(true), &cancel).unwrap();
    let [install, replace] = [install, replace].map(|id| linked.bind_named(&id).unwrap());
    let mut vm = Vm::dedicated(linked.image, Limits::default());
    let holder = payload(&mut vm, HOLDER, Holder(NativeEdge::EMPTY));
    let old = payload(&mut vm, CHILD, Child(0b001));
    assert!(matches!(
        vm.run_named(
            &install,
            &[Argument::Ref(&holder), Argument::Ref(&old)],
            &cancel
        ),
        Ok(Value::Unit)
    ));
    drop(old);
    let next = payload(&mut vm, CHILD, Child(0b010));
    drop(payload(&mut vm, CHILD, Child(0b100)));
    vm.heap.collect_after_next_allocation();
    assert!(matches!(
        vm.run_named(
            &replace,
            &[Argument::Ref(&holder), Argument::Ref(&next)],
            &cancel
        ),
        Ok(Value::Unit)
    ));
    drop(next);
    // SAFETY: entry has finished and external root leases cover all live values.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_eq!(DROPPED.get(), 0b101);
    drop(holder);
    // SAFETY: no active execution or external root remains.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_eq!(DROPPED.get(), 0b111);
}
