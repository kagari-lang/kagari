use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::program::contract::HostField;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_exec::declarations::{
    FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
    host::{
        HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
    },
};
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};

use crate::{heap::GcHeap, host::HostError};

use super::{
    BoundHostField, HostBindings, HostBorrow, HostFault, HostFieldBinding, HostHandle, HostKind,
    HostSchema, HostStore,
    store::{batch::Loan, loans::HostLoans},
};

pub(super) fn declaration(
    name: &str,
    ty: BuiltinType,
    mutable: bool,
) -> (TypeDeclaration, HostFieldRef) {
    let owner = DefinitionId::root(ModuleIdentity::new("demo", ["host"]).unwrap())
        .unwrap()
        .child(DefinitionKind::HostType, name, 0)
        .unwrap();
    let field = HostFieldRef::new(owner.child(DefinitionKind::Field, "value", 0).unwrap()).unwrap();
    let schema = TypeDeclaration {
        declaration: owner,
        definition: TypeDef {
            name: name.to_owned(),
            kind: TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::HostRoot,
                reflection: HostReflectionPolicy::Metadata,
            }),
            generic_params: Vec::new(),
            bounds: Vec::new(),
            fields: vec![FieldDef {
                host_policy: Some(HostFieldPolicy { readable: true }),
                visibility: Visibility::Public,
                name: "value".to_owned(),
                ty: Ty::builtin(ty),
                mutable,
            }],
            variants: Vec::new(),
        },
    };
    (schema, field)
}

fn request(decl: &TypeDeclaration) -> HostField {
    let field = &decl.definition.fields[0];
    HostField {
        owner: Ty::host(decl.declaration.clone()),
        binding: field.name.as_str().into(),
        ty: field.ty.clone(),
        read: true,
        write: field.mutable,
    }
}

fn counter() -> (HostBindings, Arc<HostSchema>, Arc<BoundHostField>) {
    let mut bindings = HostBindings::default();
    let (decl, field) = declaration("Counter", BuiltinType::I32, true);
    let schema = bindings.install_type::<i32>(decl.clone()).unwrap();
    bindings
        .bind_field(
            &field,
            HostFieldBinding::new(|value: &i32| Ok(*value))
                .with_setter(|_, next| Ok(move |target: &mut i32| *target = next)),
        )
        .unwrap();
    let linked = bindings
        .link_field(&field, decl.declaration.module(), &request(&decl))
        .unwrap();
    (bindings, schema, linked)
}

#[test]
fn linking_requires_exact_installed_schema_and_typed_adapter_without_running_it() {
    let mut bindings = HostBindings::default();
    let (decl, field) = declaration("Counter", BuiltinType::I32, true);
    let (foreign, _) = declaration("Other", BuiltinType::I32, true);
    assert_eq!(
        bindings
            .link_field(&field, decl.declaration.module(), &request(&decl))
            .err(),
        Some(HostFault::MissingSchema)
    );
    bindings.install_type::<i32>(decl.clone()).unwrap();
    assert_eq!(
        bindings
            .link_field(&field, decl.declaration.module(), &request(&decl))
            .err(),
        Some(HostFault::MissingFieldBinding)
    );
    assert_eq!(
        bindings
            .link_field(&field, decl.declaration.module(), &request(&foreign))
            .err(),
        Some(HostFault::InvalidField)
    );
    assert_eq!(
        bindings.install_type::<i32>(decl.clone()).err(),
        Some(HostFault::DuplicateSchema)
    );

    assert_eq!(
        bindings.bind_field(&field, HostFieldBinding::new(|value: &i32| Ok(*value))),
        Err(HostFault::FieldBindingMismatch)
    );
    assert_eq!(
        bindings.bind_field(
            &field,
            HostFieldBinding::new(|value: &i32| Ok(*value as u32))
                .with_setter(|_, _| Ok(|_: &mut i32| {}))
        ),
        Err(HostFault::FieldBindingMismatch)
    );
    assert_eq!(
        bindings.bind_field(
            &field,
            HostFieldBinding::new(|value: &u32| Ok(*value as i32))
                .with_setter(|_, _| Ok(|_: &mut u32| {}))
        ),
        Err(HostFault::WrongRustType)
    );

    let adapter = || {
        HostFieldBinding::new(|_: &i32| -> Result<i32, HostError> {
            panic!("link called the getter")
        })
        .with_setter(|_, _| -> Result<fn(&mut i32), HostError> { panic!("link called the setter") })
    };
    bindings.bind_field(&field, adapter()).unwrap();
    assert_eq!(
        bindings.bind_field(&field, adapter()),
        Err(HostFault::DuplicateFieldBinding)
    );
    assert_eq!(
        bindings
            .link_field(&field, decl.declaration.module(), &request(&decl))
            .unwrap()
            .ty(),
        &Ty::builtin(BuiltinType::I32)
    );
    let mut changed = request(&decl);
    changed.ty = Ty::builtin(BuiltinType::U32);
    assert_eq!(
        bindings
            .link_field(&field, decl.declaration.module(), &changed)
            .err(),
        Some(HostFault::FieldBindingMismatch)
    );
    let mut subset = request(&decl);
    subset.write = false;
    assert_eq!(
        bindings
            .link_field(&field, decl.declaration.module(), &subset)
            .unwrap()
            .ty(),
        &Ty::builtin(BuiltinType::I32)
    );

    let (reference, field) = declaration("Name", BuiltinType::String, false);
    bindings.install_type::<String>(reference.clone()).unwrap();
    let mut increased = request(&reference);
    increased.write = true;
    assert_eq!(
        bindings
            .link_field(&field, reference.declaration.module(), &increased)
            .err(),
        Some(HostFault::FieldBindingMismatch)
    );
    assert_eq!(
        bindings
            .link_field(&field, reference.declaration.module(), &request(&reference))
            .err(),
        Some(HostFault::MissingFieldBinding)
    );
}

#[test]
fn setter_validates_before_preparation_and_only_commits_after_cancel_check() {
    struct Pending(Arc<AtomicUsize>);

    impl Drop for Pending {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    let cancel = CancellationToken::default();
    let prepared = Arc::new(AtomicUsize::default());
    let released = Arc::new(AtomicUsize::default());
    let getters = Arc::new(AtomicUsize::default());
    let mut bindings = HostBindings::default();
    let (decl, id) = declaration("Counter", BuiltinType::I32, true);
    let schema = bindings.install_type::<i32>(decl.clone()).unwrap();
    let (poll, preparations, releases, reads) = (
        cancel.clone(),
        prepared.clone(),
        released.clone(),
        getters.clone(),
    );
    bindings
        .bind_field(
            &id,
            HostFieldBinding::new(move |current: &i32| {
                reads.fetch_add(1, Ordering::Relaxed);
                Ok(*current)
            })
            .with_setter(move |_, next| {
                preparations.fetch_add(1, Ordering::Relaxed);
                if next == 42 {
                    poll.cancel();
                }
                let pending = Pending(releases.clone());
                Ok(move |target: &mut i32| {
                    *target = next;
                    drop(pending);
                })
            }),
        )
        .unwrap();
    let field = bindings
        .link_field(&id, decl.declaration.module(), &request(&decl))
        .unwrap();
    let mut store = HostStore::new(&bindings);
    let handle = store.insert_host(&schema, 8).unwrap();
    let alias = handle.readonly();
    let mut access = store.access();
    assert_eq!(
        access.set_scalar(alias, &field, 20, &cancel),
        Err(HostFault::Readonly)
    );
    assert_eq!(
        access.set_scalar(handle, &field, 0xffff_ffff, &cancel),
        Err(HostFault::InvalidScalar)
    );
    assert_eq!(prepared.load(Ordering::Relaxed), 0);
    assert_eq!(
        access.set_scalar(handle, &field, 42, &cancel),
        if EXECUTION_CANCELLATION {
            Err(HostFault::Cancelled)
        } else {
            Ok(())
        }
    );
    assert_eq!(prepared.load(Ordering::Relaxed), 1);
    assert_eq!(released.load(Ordering::Relaxed), 1);
    assert_eq!(getters.load(Ordering::Relaxed), 0);
    assert_eq!(
        access.get_scalar(alias, &field),
        Ok(if EXECUTION_CANCELLATION { 8 } else { 42 })
    );
    assert_eq!(
        access.set_scalar(
            handle,
            &field,
            (-3_i32) as u64,
            &CancellationToken::default()
        ),
        Ok(())
    );
    assert_eq!(access.get_scalar(alias, &field), Ok((-3_i32) as u64));
}

#[test]
fn equal_slab_coordinates_do_not_grant_actor_registry_or_schema_authority() {
    let (mut bindings, schema, field) = counter();
    let (other_decl, _) = declaration("Other", BuiltinType::I32, true);
    let other = bindings.install_type::<i32>(other_decl).unwrap();
    let (foreign, foreign_schema, foreign_field) = counter();
    let mut actor = HostStore::new(&bindings);
    let mut peer = HostStore::new(&bindings);
    let mut foreign_actor = HostStore::new(&foreign);
    assert_eq!(actor.slots.capacity(), 0);
    assert_eq!(
        actor.insert_host(&foreign_schema, 1),
        Err(HostFault::RegistryMismatch)
    );
    assert_eq!(
        actor.insert_host(&schema, 1_u32),
        Err(HostFault::WrongRustType)
    );
    let local = actor.insert_host(&schema, 11).unwrap();
    let peer_handle = peer.insert_host(&schema, 22).unwrap();
    let foreign_handle = foreign_actor.insert_host(&foreign_schema, 33).unwrap();
    for handle in [peer_handle, foreign_handle] {
        assert_eq!(
            (local.slot, local.generation),
            (handle.slot, handle.generation)
        );
    }
    let other_handle = actor.insert_host(&other, 5).unwrap();
    let mut access = actor.access();
    assert_eq!(
        access.validate_ingress(local.readonly(), schema.ty()),
        Ok(())
    );
    assert_eq!(
        access.validate_ingress(local, other.ty()),
        Err(HostFault::SchemaMismatch)
    );
    assert_eq!(
        access.validate_ingress(peer_handle, schema.ty()),
        Err(HostFault::ActorMismatch)
    );
    assert_eq!(
        access.validate_ingress(foreign_handle, schema.ty()),
        Err(HostFault::RegistryMismatch)
    );
    assert_eq!(
        access.check_retention(peer_handle),
        Err(HostFault::ActorMismatch)
    );
    assert_eq!(
        access.validate_transfer(peer_handle, schema.ty()),
        Err(HostFault::ActorMismatch)
    );
    assert_eq!(
        access.get_scalar(other_handle, &field),
        Err(HostFault::SchemaMismatch)
    );
    assert_eq!(
        access.get_scalar(local, &foreign_field),
        Err(HostFault::RegistryMismatch)
    );
    assert_eq!(
        access.remove_host(local.readonly()),
        Err(HostFault::Readonly)
    );
    access.remove_host(local).unwrap();
    let next = actor.insert_host(&schema, 44).unwrap();
    assert_eq!(local.slot, next.slot);
    assert_ne!(local.generation, next.generation);
    let access = actor.access();
    assert_eq!(access.check_retention(local), Ok(()));
    assert_eq!(
        access.validate_transfer(local, schema.ty()),
        Err(HostFault::StaleHandle)
    );
    assert_eq!(
        access.validate_transfer(next.readonly(), schema.ty()),
        Ok(())
    );
    #[cfg(feature = "debugger")]
    {
        assert_eq!(
            access.inspect_access(local, schema.ty()),
            Err(HostFault::StaleHandle)
        );
        assert_eq!(access.inspect_access(next, schema.ty()), Ok(()));
    }
    assert_eq!(
        access.get_scalar(local, &field),
        Err(HostFault::StaleHandle)
    );
    assert_eq!(access.get_scalar(next, &field), Ok(44));
}

#[test]
fn operation_reservations_overlap_for_reads_and_unwind_without_leaking() {
    let (bindings, schema, field) = counter();
    let mut store = HostStore::new(&bindings);
    let handle = store.insert_host(&schema, 11).unwrap();
    let mut access = store.access();
    // A reentrant HostFn has finished its payload accessor but still holds
    // the shared reservation. A nested method sees that same store slot.
    let mut outer = HostLoans::new(1).unwrap();
    outer
        .admit(&access, handle, schema.ty(), Some(HostBorrow::Shared))
        .unwrap();
    assert_eq!(access.get_scalar(handle.readonly(), &field), Ok(11));
    assert_eq!(
        access.check_retention(handle),
        Err(HostFault::BorrowConflict)
    );
    assert_eq!(
        access.validate_transfer(handle, schema.ty()),
        Err(HostFault::BorrowConflict)
    );
    assert_eq!(
        access.validate_transfer(handle, schema.ty()),
        Err(HostFault::BorrowConflict)
    );
    assert_eq!(
        access
            .method_receiver(handle, schema.ty())
            .unwrap()
            .write::<i32, ()>(|_| panic!("borrow conflict must precede method entry")),
        Err(HostFault::BorrowConflict)
    );
    outer.release(&access);
    assert_eq!(access.check_retention(handle), Ok(()));
    assert_eq!(
        access.validate_transfer(handle.readonly(), schema.ty()),
        Ok(())
    );
    assert_eq!(
        access
            .method_receiver(handle.readonly(), schema.ty())
            .unwrap()
            .write::<i32, ()>(|_| panic!("a readonly alias cannot lend a mutable receiver")),
        Err(HostFault::Readonly)
    );
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let _: Result<(), _> = access.with_reservation(handle, HostBorrow::Unique, |nested| {
                assert_eq!(
                    nested.get_scalar(handle.readonly(), &field),
                    Err(HostFault::BorrowConflict)
                );
                panic!("unwind with a unique reservation");
            });
        }))
        .is_err()
    );
    assert_eq!(access.check_retention(handle), Ok(()));
    assert_eq!(access.validate_transfer(handle, schema.ty()), Ok(()));
    access
        .method_receiver(handle, schema.ty())
        .unwrap()
        .write::<i32, _>(|value| *value += 1)
        .unwrap();
    assert_eq!(access.get_scalar(handle, &field), Ok(12));
}

#[test]
fn scope_revokes_on_return_trap_and_unwind_without_undoing_a_commit() {
    let (bindings, schema, field) = counter();
    let mut store = HostStore::new(&bindings);
    let mut outside = 10;
    let mut previous: Option<HostHandle> = None;
    for attempt in 0..3 {
        let mut issued = None;
        let result = catch_unwind(AssertUnwindSafe(|| {
            store
                .scope_host(&schema, &mut outside, |mut access, scoped| {
                    let handle = access.admit_scoped(&scoped, schema.ty()).unwrap();
                    issued = Some(handle);
                    assert_eq!(handle.kind(), HostKind::Scoped);
                    assert_eq!(
                        access.check_retention(handle),
                        Err(HostFault::ScopedRetention)
                    );

                    assert_eq!(
                        access.validate_transfer(handle, schema.ty()),
                        Err(HostFault::ScopedRetention)
                    );
                    assert_eq!(
                        access.validate_transfer(handle.readonly(), schema.ty()),
                        Err(HostFault::ScopedRetention)
                    );
                    assert_eq!(access.remove_host(handle), Err(HostFault::BorrowConflict));
                    access
                        .with_reservation(handle, HostBorrow::Unique, |held| {
                            assert_eq!(
                                held.get_scalar(handle, &field),
                                Err(HostFault::BorrowConflict)
                            );
                            Ok(())
                        })
                        .unwrap();
                    assert_eq!(
                        access.get_scalar(handle.readonly(), &field),
                        Ok(10 + attempt)
                    );
                    access
                        .set_scalar(handle, &field, 11 + attempt, &CancellationToken::default())
                        .unwrap();
                    match attempt {
                        0 => Ok(()),
                        1 => Err(HostError::new("script trap")),
                        _ => panic!("script unwound"),
                    }
                })
                .unwrap()
        }));
        match attempt {
            0 => assert_eq!(result.unwrap(), Ok(())),
            1 => assert_eq!(result.unwrap(), Err(HostError::new("script trap"))),
            _ => assert!(result.is_err()),
        }
        assert_eq!(outside as u64, 11 + attempt);
        let handle = issued.unwrap();
        if let Some(prior) = previous {
            assert_eq!(handle.slot, prior.slot);
            assert_eq!(handle.generation, prior.generation + 1);
        }
        let access = store.access();
        assert_eq!(
            access.validate_ingress(handle, schema.ty()),
            Err(HostFault::StaleHandle)
        );

        assert_eq!(
            access.check_retention(handle),
            Err(HostFault::ScopedRetention)
        );
        assert_eq!(
            access.validate_transfer(handle, schema.ty()),
            Err(HostFault::StaleHandle)
        );
        previous = Some(handle);
    }
}

#[test]
fn inferred_batch_splits_live_entries_and_releases_all_reservations() {
    let (bindings, schema, field) = counter();
    let mut store = HostStore::new(&bindings);
    let a = store.insert_host(&schema, 7).unwrap();
    let b = store.insert_host(&schema, 11).unwrap();
    let mut external = 3;
    let mut heap = GcHeap::new();
    let first = heap.alloc_host_handle(a).unwrap();
    let second = heap.alloc_host_handle(a).unwrap();
    assert_ne!(first, second);
    // SAFETY: both proxies were just allocated without a collection.
    let (alias, other) = unsafe {
        (
            heap.host_handle(first).unwrap(),
            heap.host_handle(second).unwrap(),
        )
    };
    let ty = schema.ty();
    let read = |handle| (handle, ty, HostBorrow::Shared);
    let write = |handle| (handle, ty, HostBorrow::Unique);
    store
        .scope_host(&schema, &mut external, |mut access, scoped| {
            let c = access.admit_scoped(&scoped, ty).unwrap();
            assert_eq!(
                access
                    .reserve_batch(&[read(c); 16])
                    .unwrap()
                    .views()
                    .count(),
                16
            );
            assert_eq!(
                access.reserve_batch(&[read(c); 17]).err(),
                Some(HostFault::BorrowConflict)
            );
            for (requests, fault) in [
                ([write(a), read(a.readonly())], HostFault::BorrowConflict),
                ([write(alias), write(other)], HostFault::BorrowConflict),
                ([read(a), write(b.readonly())], HostFault::Readonly),
            ] {
                assert_eq!(access.reserve_batch(&requests).err(), Some(fault));
            }
            let mut outer = HostLoans::new(1).unwrap();
            outer
                .admit(&access, b, ty, Some(HostBorrow::Shared))
                .unwrap();
            assert!(matches!(
                access.reserve_batch(&[write(a), write(b)]),
                Err(HostFault::BorrowConflict)
            ));
            outer.release(&access);
            assert!(
                catch_unwind(AssertUnwindSafe(|| {
                    let mut batch = access
                        .reserve_batch(&[write(c), read(b), write(a), read(b.readonly())])
                        .unwrap();
                    let mut args = batch.views();
                    let Some(Loan::Write(first)) = args.next() else {
                        panic!()
                    };
                    let Some(Loan::Read(second)) = args.next() else {
                        panic!()
                    };
                    let Some(Loan::Write(third)) = args.next() else {
                        panic!()
                    };
                    let Some(Loan::Read(last)) = args.next() else {
                        panic!()
                    };
                    assert!(std::ptr::eq(second, last));
                    *first.downcast_mut::<i32>().unwrap() += second.downcast_ref::<i32>().unwrap();
                    *third.downcast_mut::<i32>().unwrap() += last.downcast_ref::<i32>().unwrap();
                    panic!("after both writes");
                }))
                .is_err()
            );
            assert_eq!(access.get_scalar(a, &field), Ok(18));
            assert_eq!(access.get_scalar(c, &field), Ok(14));
            drop(
                access
                    .reserve_batch(&[write(b), write(a), write(c)])
                    .unwrap(),
            );
        })
        .unwrap();
    assert_eq!(external, 14);
    store.access().remove_host(b).unwrap();
    let next = store.insert_host(&schema, 42).unwrap();
    assert_eq!(
        store.access().reserve_batch(&[write(next), read(b)]).err(),
        Some(HostFault::StaleHandle)
    );
    assert_eq!(store.access().get_scalar(next, &field), Ok(42));
}
