use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{verify::VerifiedCompactProgram, wire, word::Opcode};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    declarations::{
        FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
        executable::ExecutableModule,
        host::{
            HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
        },
    },
};
use kagari_source::source::SourceFile;
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};

use crate::{
    code::{Bindings, CodeLease, NamedEntry, StagedProgram},
    host::{HostBindings, HostFault, HostFieldBinding, HostHandle, HostSchema, HostStore},
    vm::{
        Argument, ExecutionError, Fault, RuntimeLimits, Value, Vm,
        tests::{assert_idle, core_native, function, interpolation::root_string},
    },
};

use super::{compile_with_host_provider, entry_code, run_ref};

const URI: &str = "compact-kernel-host-references.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-host-references.kgr");

#[derive(Default)]
struct Holder {
    name: String,
    peer: Option<HostHandle>,
}

struct ReferenceFields {
    vm: Vm,
    bindings: Arc<HostBindings>,
    holder: Arc<HostSchema>,
    peer: Arc<HostSchema>,
    entries: [NamedEntry; 5],
    peer_prepares: Arc<AtomicUsize>,
}

fn schema(
    owner: &ModuleIdentity,
    name: &str,
    members: impl IntoIterator<Item = (&'static str, Ty)>,
) -> TypeDeclaration {
    let declaration = DefinitionId::root(owner.clone())
        .unwrap()
        .child(DefinitionKind::HostType, name, 0)
        .unwrap();
    let fields = members
        .into_iter()
        .map(|(name, ty)| FieldDef {
            name: name.into(),
            ty,
            mutable: true,
            visibility: Visibility::Public,
            host_policy: Some(HostFieldPolicy { readable: true }),
        })
        .collect();
    TypeDeclaration {
        declaration,
        definition: TypeDef {
            name: name.into(),
            kind: TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::HostRoot,
                reflection: HostReflectionPolicy::Metadata,
            }),
            generic_params: vec![],
            bounds: vec![],
            fields,
            variants: vec![],
        },
    }
}

fn member(owner: &TypeDeclaration, name: &str) -> HostFieldRef {
    HostFieldRef::new(
        owner
            .declaration
            .child(DefinitionKind::Field, name, 0)
            .unwrap(),
    )
    .unwrap()
}

impl ReferenceFields {
    fn new(cancel: &CancellationToken) -> Self {
        let file = Arc::new(SourceFile::new(URI, SOURCE));
        let owner = file.module_identity().clone();
        let peer = schema(&owner, "Peer", [("value", Ty::builtin(BuiltinType::I32))]);
        let holder = schema(
            &owner,
            "Holder",
            [
                ("name", Ty::builtin(BuiltinType::String)),
                ("peer", Ty::host(peer.declaration.clone())),
            ],
        );
        let name_field = member(&holder, "name");
        let peer_field = member(&holder, "peer");
        let value_field = member(&peer, "value");
        let provider = ExecutableModule {
            identity: owner,
            native_declarations: vec![],
            native_storage: vec![],
            host_schemas: vec![holder.clone(), peer.clone()],
            host_fields: vec![name_field.clone(), peer_field.clone(), value_field.clone()],
        };
        let bytes = compile_with_host_provider(
            file,
            &provider,
            Some(|module| {
                module.package().as_str() == "kagari-core"
                    && matches!(
                        module.segment(0),
                        Some(
                            "array"
                                | "option"
                                | "default"
                                | "ops"
                                | "iter"
                                | "cmp"
                                | "result"
                                | "convert"
                                | "char"
                                | "str"
                                | "fmt"
                        )
                    )
                    || module.package().as_str() == "kagari-alloc" && module.path_eq(&["string"])
            }),
            cancel,
        );
        let verified =
            VerifiedCompactProgram::new(wire::decode(&bytes, cancel).unwrap(), cancel).unwrap();
        let names = ["read_name", "rename", "read_peer", "set_peer", "write_peer"];
        let identities = names.map(|name| function(&verified, name).1);
        let mut bindings = HostBindings::default();
        let holder = bindings.install_type::<Holder>(holder).unwrap();
        let peer = bindings.install_type::<i32>(peer).unwrap();
        let write_cancel = cancel.clone();
        bindings
            .bind_field(
                &name_field,
                HostFieldBinding::new(|holder: &Holder| Ok(holder.name.clone())).with_setter(
                    move |_, next| {
                        if next == "cancel" {
                            write_cancel.cancel();
                        }
                        Ok(move |holder: &mut Holder| holder.name = next)
                    },
                ),
            )
            .unwrap();
        let peer_prepares = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&peer_prepares);
        bindings
            .bind_field(
                &peer_field,
                HostFieldBinding::new(|holder: &Holder| {
                    Ok(holder.peer.expect("test holder has a peer"))
                })
                .with_setter(move |_, next| {
                    count.fetch_add(1, Ordering::Relaxed);
                    Ok(move |holder: &mut Holder| holder.peer = Some(next))
                }),
            )
            .unwrap();
        bindings
            .bind_field(
                &value_field,
                HostFieldBinding::new(|peer: &i32| Ok(*peer))
                    .with_setter(|_, next| Ok(move |peer: &mut i32| *peer = next)),
            )
            .unwrap();
        let bindings = Arc::new(bindings);
        let linked = StagedProgram::link_with_bindings(
            verified,
            Bindings {
                host: Some(Arc::clone(&bindings)),
                native: Some(Arc::new(core_native(cancel))),
            },
            cancel,
        )
        .unwrap();
        let entries = identities.map(|identity| linked.bind_named(&identity).unwrap());
        Self {
            vm: Vm::dedicated(linked.image, RuntimeLimits::default()),
            bindings,
            holder,
            peer,
            entries,
            peer_prepares,
        }
    }
}

#[test]
fn host_string_snapshots_survive_gc_and_preparation_cancellation_follows_policy() {
    let cancel = CancellationToken::default();
    let ReferenceFields {
        mut vm,
        holder,
        entries: [read, rename, ..],
        ..
    } = ReferenceFields::new(&cancel);
    let first_text = "界🪶".repeat(1600);
    let first = root_string(&mut vm, &first_text);
    let second = root_string(&mut vm, "cancel");
    let mut state = Holder {
        name: "old".into(),
        peer: None,
    };
    let result = vm.run_scoped_host(
        &holder,
        &mut state,
        &rename,
        &[Argument::Ref(&first), Argument::Ref(&second)],
        &cancel,
    );
    if EXECUTION_CANCELLATION {
        let fault = field_fault(entry_code(&vm, &rename), result, Opcode::HostSetFieldRef);
        assert!(matches!(fault, Fault::Cancelled), "{fault:?}");
    } else {
        assert!(matches!(result, Ok(Value::Unit)));
    }
    assert!(cancel.check().is_err());
    let expected = if EXECUTION_CANCELLATION {
        first_text.as_str()
    } else {
        "cancel"
    };
    assert_eq!(state.name, expected);
    assert_idle(vm.dedicated.as_deref().unwrap());
    drop((first, second));
    // Keep the large snapshot/GC witness even when the small replacement committed.
    state.name.clone_from(&first_text);

    let Value::Ref(result) = vm
        .run_scoped_host(
            &holder,
            &mut state,
            &read,
            &[],
            &CancellationToken::default(),
        )
        .unwrap()
    else {
        panic!("expected a managed String");
    };
    state.name.clear();
    // SAFETY: the VM is idle; only the returned root protects this String.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_eq!(result.ty(), &Ty::builtin(BuiltinType::String));
    let slot = vm.heap.root_slot(result.root()).unwrap();
    // SAFETY: the result was resolved to a live root in this heap.
    assert_eq!(unsafe { vm.heap.string(slot) }, Ok(first_text.as_str()));
}

#[test]
fn host_field_handle_transfers_preserve_authority_and_reject_invalid_inputs() {
    let cancel = CancellationToken::default();
    let ReferenceFields {
        mut vm,
        bindings,
        holder,
        peer,
        entries: [_, _, read, set, write],
        peer_prepares,
    } = ReferenceFields::new(&cancel);
    let handle = vm.insert_host(&peer, 5_i32).unwrap();
    let input = vm.host_root(handle.readonly(), peer.ty()).unwrap();
    let owner = vm.insert_host(&holder, Holder::default()).unwrap();
    let owner_root = vm.host_root(owner, holder.ty()).unwrap();
    assert!(matches!(
        vm.run_named(
            &set,
            &[Argument::Ref(&input), Argument::Ref(&owner_root)],
            &cancel
        )
        .unwrap(),
        Value::Unit
    ));
    drop(input);
    // SAFETY: the VM is idle; the stored token does not depend on a GC proxy.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let returned = run_ref(&mut vm, &read, &[Argument::Ref(&owner_root)], &cancel);
    let error = vm.run_named(
        &write,
        &[Argument::Ref(&returned), Argument::Scalar(10)],
        &cancel,
    );
    let fault = field_fault(entry_code(&vm, &write), error, Opcode::HostSetFieldScalar);
    assert!(
        matches!(fault, Fault::Host(HostFault::Readonly)),
        "{fault:?}"
    );

    let error = vm.run_scoped_host(
        &peer,
        &mut 7_i32,
        &set,
        &[Argument::Ref(&owner_root)],
        &cancel,
    );
    let fault = field_fault(entry_code(&vm, &set), error, Opcode::HostSetFieldRef);
    assert!(
        matches!(fault, Fault::Host(HostFault::ScopedRetention)),
        "{fault:?}"
    );
    assert_eq!(peer_prepares.load(Ordering::Relaxed), 1);

    vm.remove_host(handle).unwrap();
    let error = vm.run_named(&read, &[Argument::Ref(&owner_root)], &cancel);
    let fault = field_fault(entry_code(&vm, &read), error, Opcode::HostGetFieldRef);
    assert!(
        matches!(fault, Fault::Host(HostFault::StaleHandle)),
        "{fault:?}"
    );

    let mut foreign = HostStore::new(&bindings);
    let foreign_peer = foreign.insert_host(&peer, 6_i32).unwrap();
    for (invalid, expected) in [
        (foreign_peer, HostFault::ActorMismatch),
        (owner, HostFault::SchemaMismatch),
    ] {
        let mut value = Holder {
            peer: Some(invalid),
            ..Holder::default()
        };
        let error = vm.run_scoped_host(&holder, &mut value, &read, &[], &cancel);
        let fault = field_fault(entry_code(&vm, &read), error, Opcode::HostGetFieldRef);
        assert!(matches!(fault, Fault::Host(e) if e == expected));
    }
    assert_idle(vm.dedicated.as_deref().unwrap());
}

fn field_fault(code: &CodeLease, result: Result<Value, ExecutionError>, opcode: Opcode) -> Fault {
    let Err(error) = result else {
        panic!("expected {opcode:?} to trap");
    };
    let location = error.location.unwrap();
    assert_eq!(
        code.body(location.body)
            .unwrap()
            .instruction(location.pc)
            .opcode(),
        opcode
    );
    error.fault
}
