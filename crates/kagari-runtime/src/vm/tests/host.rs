mod callback;
#[cfg(all(feature = "debugger", not(target_family = "wasm")))]
mod debugger;
mod exports;
mod parking;
mod references;
mod retained;

use std::sync::{Arc, Mutex};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{verify::VerifiedCompactProgram, wire, word::Opcode};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program},
};
use kagari_core_source::include_foundation;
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
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};

use crate::{
    code::{Bindings, LinkError, NamedEntry, PreparedFunc, Published, units::Unit},
    host::{
        HostBindings, HostBorrow, HostFault, HostFieldBinding, HostSchema, store::loans::HostLoans,
    },
    vm::{
        Argument, ExecutionError, Fault, RuntimeLimits, TypedRoot, Value, Vm,
        aggregate::ReflectionAccessError, driver::DriveStatus,
    },
};

use super::{
    GcSlot, Operands, ResultSlot, SlotType, add_body, assert_idle, core_native, emit, function,
    statics::add_initializer,
};

const URI: &str = "compact-kernel-host.kgr";
const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-host.kgr");
const STORAGE: &str = include_str!("../../../tests/fixtures/compact-kernel-host-storage.kgr");
const RETENTION: &str = include_str!("../../../tests/fixtures/compact-kernel-host-retention.kgr");

struct AuthoredHost {
    bytes: Vec<u8>,
    schema: TypeDeclaration,
    field: HostFieldRef,
}

impl AuthoredHost {
    fn compile(cancel: &CancellationToken) -> Self {
        Self::compile_fixture(URI, SOURCE, None, cancel)
    }

    fn compile_fixture(
        uri: &str,
        source: &str,
        foundation: Option<fn(&ModuleIdentity) -> bool>,
        cancel: &CancellationToken,
    ) -> Self {
        let file = Arc::new(SourceFile::new(uri, source));
        let provider = Self::provider(file.module_identity().clone());
        let bytes = compile_with_host_provider(file, &provider, foundation, cancel);
        Self::new(bytes, &provider)
    }

    fn new(bytes: Vec<u8>, provider: &ExecutableModule) -> Self {
        Self {
            bytes,
            schema: provider.host_schemas[0].clone(),
            field: provider.host_fields[0].clone(),
        }
    }

    fn provider(owner: ModuleIdentity) -> ExecutableModule {
        let declaration = DefinitionId::root(owner.clone())
            .unwrap()
            .child(DefinitionKind::HostType, "Player", 0)
            .unwrap();
        let field =
            HostFieldRef::new(declaration.child(DefinitionKind::Field, "hp", 0).unwrap()).unwrap();
        let schema = TypeDeclaration {
            declaration,
            definition: TypeDef {
                name: "Player".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::HostRoot,
                    reflection: HostReflectionPolicy::Metadata,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![FieldDef {
                    name: "hp".into(),
                    ty: Ty::builtin(BuiltinType::I32),
                    visibility: Visibility::Public,
                    mutable: true,
                    host_policy: Some(HostFieldPolicy { readable: true }),
                }],
                variants: vec![],
            },
        };
        ExecutableModule {
            identity: owner,
            native_declarations: vec![],
            native_storage: vec![],
            host_schemas: vec![schema],
            host_fields: vec![field],
        }
    }

    fn verify(&self, cancel: &CancellationToken) -> VerifiedCompactProgram {
        let product = wire::decode(&self.bytes, cancel).unwrap();
        VerifiedCompactProgram::new(product, cancel).unwrap()
    }

    fn install(
        &self,
        observe_get: impl Fn(i32) + Send + Sync + 'static,
        observe_prepare: impl Fn(i32, i32) + Send + Sync + 'static,
    ) -> (Arc<HostBindings>, Arc<HostSchema>) {
        let mut bindings = HostBindings::default();
        let schema = bindings.install_type::<i32>(self.schema.clone()).unwrap();
        bindings
            .bind_field(
                &self.field,
                HostFieldBinding::new(move |hp: &i32| {
                    observe_get(*hp);
                    Ok(*hp)
                })
                .with_setter(move |hp, next| {
                    observe_prepare(*hp, next);
                    Ok(move |target: &mut i32| *target = next)
                }),
            )
            .unwrap();
        (Arc::new(bindings), schema)
    }

    fn link<const N: usize>(
        &self,
        names: [&str; N],
        cancel: &CancellationToken,
    ) -> (Vm, [NamedEntry; N], Arc<HostSchema>) {
        let verified = self.verify(cancel);
        let identities = names.map(|name| function(&verified, name).1);
        let (bindings, schema) = self.install(|_| {}, |_, _| {});
        let linked = link_fixture(verified, bindings, cancel);
        let entries = identities.map(|identity| linked.bind_named(&identity).unwrap());
        (
            Vm::dedicated(linked.revision, RuntimeLimits::default()),
            entries,
            schema,
        )
    }
}

fn link_fixture(
    verified: VerifiedCompactProgram,
    bindings: Arc<HostBindings>,
    cancel: &CancellationToken,
) -> Published {
    Published::link_with_bindings(
        verified,
        Bindings {
            host: Some(bindings),
            native: Some(Arc::new(core_native(cancel))),
        },
        cancel,
    )
    .unwrap()
}

fn compile_with_host_provider(
    file: Arc<SourceFile>,
    provider: &ExecutableModule,
    foundation: Option<fn(&ModuleIdentity) -> bool>,
    cancel: &CancellationToken,
) -> Vec<u8> {
    let root = file.id();
    let mut sources = SourceSnapshot::single_file(file);
    if let Some(includes) = foundation {
        sources = include_foundation(sources, cancel).unwrap();
        sources = sources
            .project_modules(
                |file| {
                    let module = file.module_identity();
                    (file.id() == root || includes(module)).then(|| module.clone())
                },
                sources.packages().clone(),
                cancel,
            )
            .unwrap();
    }
    let snapshot = SemanticDb::default().snapshot(sources, cancel).unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(&provider.identity, provider)],
        cancel,
    )
    .unwrap();
    let mir = lower_program(&input, &Default::default()).unwrap();
    let product = compact_emit::emit(&mir, cancel).unwrap();
    wire::encode(&product, cancel).unwrap()
}

#[test]
fn source_free_host_link_distinguishes_missing_adapter_from_wrong_installed_scalar_type() {
    let cancel = CancellationToken::default();
    let authored = AuthoredHost::compile(&cancel);
    let mut missing = HostBindings::default();
    missing
        .install_type::<i32>(authored.schema.clone())
        .unwrap();
    assert_eq!(
        Published::link_with_bindings(
            authored.verify(&cancel),
            Bindings::host(Arc::new(missing)),
            &cancel
        )
        .unwrap_err(),
        LinkError::HostField {
            field: authored.field.field().clone(),
            source: HostFault::MissingFieldBinding,
        }
    );

    // This adapter is valid in its own installation and uses the same field ID and
    // scalar bank. Only the exact type recorded in the independently verified file differs.
    let mut wrong = HostBindings::default();
    let mut other_schema = authored.schema.clone();
    other_schema.definition.fields[0].ty = Ty::builtin(BuiltinType::U32);
    wrong.install_type::<u32>(other_schema).unwrap();
    wrong
        .bind_field(
            &authored.field,
            HostFieldBinding::new(|hp: &u32| Ok(*hp))
                .with_setter(|_, next| Ok(move |hp: &mut u32| *hp = next)),
        )
        .unwrap();
    assert_eq!(
        Published::link_with_bindings(
            authored.verify(&cancel),
            Bindings::host(Arc::new(wrong)),
            &cancel
        )
        .unwrap_err(),
        LinkError::HostField {
            field: authored.field.field().clone(),
            source: HostFault::FieldBindingMismatch,
        }
    );
}

#[test]
fn source_free_host_proxy_preserves_readonly_alias_during_script_execution() {
    let cancel = CancellationToken::default();
    let authored = AuthoredHost::compile(&cancel);
    let verified = authored.verify(&cancel);
    let read = function(&verified, "read").1;
    let update = function(&verified, "update").1;
    let prepared = Arc::new(Mutex::new(Vec::new()));
    let reads = Arc::new(Mutex::new(Vec::new()));
    let observed = prepared.clone();
    let observed_reads = reads.clone();
    let (bindings, schema) = authored.install(
        move |hp| observed_reads.lock().unwrap().push(hp),
        move |old, next| observed.lock().unwrap().push((old, next)),
    );
    let linked =
        Published::link_with_bindings(verified, Bindings::host(bindings), &cancel).unwrap();
    let read = linked.bind_named(&read).unwrap();
    let update = linked.bind_named(&update).unwrap();
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    let handle = vm.insert_host(&schema, 10_i32).unwrap();
    let writable = vm.host_root(handle, schema.ty()).unwrap();
    let readonly = vm.host_root(handle.readonly(), schema.ty()).unwrap();
    assert!(matches!(
        vm.run_named(&read, &[Argument::Ref(&readonly)], &cancel)
            .unwrap(),
        Value::Scalar(10)
    ));
    let arguments = |root| {
        [
            Argument::Ref(root),
            Argument::Scalar(21),
            Argument::Scalar(34),
        ]
    };
    assert!(matches!(
        vm.run_named(&update, &arguments(&writable), &cancel)
            .unwrap(),
        Value::Scalar(34)
    ));
    let Err(error) = vm.run_named(&update, &arguments(&readonly), &cancel) else {
        panic!("script must not write through the readonly proxy");
    };
    assert!(matches!(error.fault, Fault::Host(HostFault::Readonly)));
    assert_eq!(*prepared.lock().unwrap(), [(10, 21), (21, 34)]);
    assert!(matches!(
        vm.run_named(&read, &[Argument::Ref(&readonly)], &cancel)
            .unwrap(),
        Value::Scalar(34)
    ));

    // The rooted alias keeps its proxy alive, not the Rust registration. The
    // replacement must not be visible through that proxy even after slot reuse.
    vm.remove_host(handle).unwrap();
    let replacement = vm.insert_host(&schema, 52_i32).unwrap();
    let replacement = vm.host_root(replacement, schema.ty()).unwrap();
    let Err(error) = vm.run_named(&read, &[Argument::Ref(&readonly)], &cancel) else {
        panic!("the old rooted proxy must not read the replacement");
    };
    assert!(matches!(error.fault, Fault::Host(HostFault::StaleHandle)));
    assert_eq!(*reads.lock().unwrap(), [10, 34, 34]);
    assert!(matches!(
        vm.run_named(&read, &[Argument::Ref(&replacement)], &cancel)
            .unwrap(),
        Value::Scalar(52)
    ));
    assert_eq!(*reads.lock().unwrap(), [10, 34, 34, 52]);
}

#[test]
fn interface_boxes_preserve_proxies_but_dispatch_requires_a_live_receiver() {
    let cancel = CancellationToken::default();
    let authored = AuthoredHost::compile(&cancel);
    let (mut vm, [view, read, read_boxed, constant, write], schema) = authored.link(
        [
            "view",
            "read_view",
            "read_boxed",
            "constant_view",
            "write_view",
        ],
        &cancel,
    );
    let handle = vm.insert_host(&schema, 42_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    let Ok(Value::Ref(boxed)) = vm.run_named(&view, &[Argument::Ref(&player)], &cancel) else {
        panic!("the durable receiver must be admitted");
    };
    drop(player);
    // SAFETY: the box has the sole root path to the Host proxy.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert!(matches!(
        vm.run_named(&read, &[Argument::Ref(&boxed)], &cancel),
        Ok(Value::Scalar(42))
    ));
    assert_eq!(
        run_scalar(&mut vm, &constant, &[Argument::Ref(&boxed)], &cancel),
        19
    );
    let readonly = vm.host_root(handle.readonly(), schema.ty()).unwrap();
    let alias = run_ref(&mut vm, &view, &[Argument::Ref(&readonly)], &cancel);
    assert!(
        matches!(vm.run_named(&write, &[Argument::Ref(&alias)], &cancel),
        Err(error) if matches!(error.fault, Fault::Host(HostFault::Readonly)))
    );
    assert_eq!(
        run_scalar(&mut vm, &read, &[Argument::Ref(&boxed)], &cancel),
        42
    );
    vm.run_named(&write, &[Argument::Ref(&boxed)], &cancel)
        .unwrap();
    assert_eq!(
        run_scalar(&mut vm, &read, &[Argument::Ref(&alias)], &cancel),
        51
    );
    vm.remove_host(handle).unwrap();
    let Err(stale) = vm.run_named(&constant, &[Argument::Ref(&boxed)], &cancel) else {
        panic!("dispatch must validate even an unused Host receiver");
    };
    assert!(matches!(stale.fault, Fault::Host(HostFault::StaleHandle)));
    let site = stale.location.unwrap();
    assert_eq!(
        entry_body(&vm, &constant).instruction(site.pc).opcode(),
        Opcode::CallInterface
    );
    let Err(revoked) = vm.run_named(&read, &[Argument::Ref(&boxed)], &cancel) else {
        panic!("the box must not grant authority after revocation");
    };
    assert!(matches!(revoked.fault, Fault::Host(HostFault::StaleHandle)));

    assert!(matches!(
        vm.run_scoped_host(&schema, &mut 17_i32, &read_boxed, &[], &cancel),
        Ok(Value::Scalar(17))
    ));
    let Value::Ref(scoped) = vm
        .run_scoped_host(&schema, &mut 17_i32, &view, &[], &cancel)
        .unwrap()
    else {
        panic!("expected a boxed scoped receiver");
    };
    let replacement = vm.insert_host(&schema, 23_i32).unwrap();
    // SAFETY: the returned box owns the expired proxy across collection.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let Err(error) = vm.run_named(&constant, &[Argument::Ref(&scoped)], &cancel) else {
        panic!("an expired receiver must fail before the constant method runs");
    };
    assert!(matches!(error.fault, Fault::Host(HostFault::StaleHandle)));
    assert_eq!(
        entry_body(&vm, &constant)
            .instruction(error.location.unwrap().pc)
            .opcode(),
        Opcode::CallInterface
    );
    vm.remove_host(replacement).unwrap();
}

#[test]
fn scoped_script_preparation_cancellation_obeys_execution_policy() {
    let cancel = CancellationToken::default();
    let authored = AuthoredHost::compile(&cancel);
    let verified = authored.verify(&cancel);
    let update = function(&verified, "update").1;
    let prepared = Arc::new(Mutex::new(Vec::new()));
    let observed = prepared.clone();
    let cancel_during_prepare = cancel.clone();
    let (bindings, schema) = authored.install(
        |_| {},
        move |old, next| {
            observed.lock().unwrap().push((old, next));
            if next == 89 {
                cancel_during_prepare.cancel();
            }
        },
    );
    let linked =
        Published::link_with_bindings(verified, Bindings::host(bindings), &cancel).unwrap();
    let slot = linked.function_ref(&update).unwrap();
    let update = linked.bind_named(&update).unwrap();
    let mut vm = Vm::dedicated(linked.revision.clone(), RuntimeLimits::default());
    let mut hp = 10_i32;
    let result = vm.run_scoped_host(
        &schema,
        &mut hp,
        &update,
        &[Argument::Scalar(20), Argument::Scalar(89)],
        &cancel,
    );
    if EXECUTION_CANCELLATION {
        let Err(error) = result else {
            panic!("the second Host write must be cancelled before commit");
        };
        assert!(matches!(error.fault, Fault::Cancelled));
        let location = error.location.unwrap();
        assert_eq!(location.body, linked.revision.body_index(slot).unwrap());
        assert_eq!(
            linked
                .revision
                .function(slot)
                .unwrap()
                .instruction(location.pc)
                .opcode(),
            Opcode::HostSetFieldScalar
        );
    } else {
        assert!(matches!(result, Ok(Value::Scalar(89))));
    }
    assert!(cancel.check().is_err());
    assert_eq!(*prepared.lock().unwrap(), [(10, 20), (20, 89)]);
    let previous = if EXECUTION_CANCELLATION { 20 } else { 89 };
    assert_eq!(hp, previous);

    assert!(matches!(
        vm.run_scoped_host(
            &schema,
            &mut hp,
            &update,
            &[Argument::Scalar(30), Argument::Scalar(40)],
            &CancellationToken::default(),
        )
        .unwrap(),
        Value::Scalar(40)
    ));
    assert_eq!(hp, 40);
    assert_eq!(
        *prepared.lock().unwrap(),
        [(10, 20), (20, 89), (previous, 30), (30, 40)]
    );
}

#[test]
fn durable_array_and_variant_retain_proxies_but_not_authority() {
    let cancel = CancellationToken::default();
    let (mut vm, [make, repeat, nested, opaque, wrap, read, unpack, copy, item], schema) =
        storage_fixture(&cancel).link(
            [
                "make_array",
                "repeat_array",
                "store_nested",
                "call_opaque",
                "wrap",
                "read",
                "unpack",
                "copy_player",
                "read_item",
            ],
            &cancel,
        );
    let handle = vm.insert_host(&schema, 10_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    let args = [Argument::Ref(&player)];

    let array = run_ref(&mut vm, &make, &args, &cancel);
    assert_eq!(run_scalar(&mut vm, &read, &args, &cancel), 21);

    vm.run_named(&repeat, &args, &cancel).unwrap();
    assert_eq!(run_scalar(&mut vm, &read, &args, &cancel), 99);

    vm.run_named(&nested, &args, &cancel).unwrap();
    assert_eq!(run_scalar(&mut vm, &read, &args, &cancel), 23);

    assert_eq!(run_scalar(&mut vm, &opaque, &args, &cancel), 23);

    let record = run_ref(&mut vm, &wrap, &args, &cancel);
    drop(player);
    // SAFETY: the managed array and variant own the only proxy edges.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_eq!(
        run_scalar(&mut vm, &item, &[Argument::Ref(&array)], &cancel),
        24
    );
    let pair = run_ref(&mut vm, &unpack, &[Argument::Ref(&record)], &cancel);
    let Value::Ref(alias) = vm
        .reflect_get_index(&pair, 0, schema.ty(), &cancel)
        .unwrap()
    else {
        panic!("expected a durable player");
    };
    assert_eq!(
        run_scalar(&mut vm, &read, &[Argument::Ref(&alias)], &cancel),
        24
    );
    drop((pair, alias));
    vm.remove_host(handle).unwrap();
    let replacement = vm.insert_host(&schema, 66_i32).unwrap();
    let copied = run_ref(&mut vm, &copy, &[Argument::Ref(&array)], &cancel);
    let pair = run_ref(&mut vm, &unpack, &[Argument::Ref(&record)], &cancel);
    assert!(matches!(
        vm.reflect_get_index(&pair, 1, &Ty::builtin(BuiltinType::I32), &cancel),
        Ok(Value::Scalar(11))
    ));
    for root in [&copied, &pair] {
        assert!(
            matches!(vm.reflect_get_index(root, 0, schema.ty(), &cancel),
            Err(ReflectionAccessError::Fault(error)) if matches!(error.fault, Fault::Host(HostFault::StaleHandle)))
        );
    }
    assert!(
        matches!(vm.run_named(&item, &[Argument::Ref(&copied)], &cancel),
        Err(error) if matches!(error.fault, Fault::Host(HostFault::StaleHandle)))
    );
    vm.remove_host(replacement).unwrap();
}

#[test]
fn typed_stores_replace_old_host_edges_and_survive_collection() {
    let cancel = CancellationToken::default();
    let (mut vm, [holder, array, field, element, read_holder, read_item], schema) =
        storage_fixture(&cancel).link(
            [
                "make_holder",
                "make_array",
                "mutate_field",
                "mutate_player",
                "read_holder",
                "read_item",
            ],
            &cancel,
        );
    let old = vm.insert_host(&schema, 20_i32).unwrap();
    let previous = vm.host_root(old, schema.ty()).unwrap();
    let holder = run_ref(&mut vm, &holder, &[Argument::Ref(&previous)], &cancel);
    let array = run_ref(&mut vm, &array, &[Argument::Ref(&previous)], &cancel);
    assert_eq!(
        run_scalar(&mut vm, &read_holder, &[Argument::Ref(&holder)], &cancel),
        21 + 7
    );
    drop(previous);
    vm.remove_host(old).unwrap();
    // SAFETY: both receivers remain rooted, including their old edges.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let handle = vm.insert_host(&schema, 10_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    vm.run_named(
        &field,
        &[Argument::Ref(&holder), Argument::Ref(&player)],
        &cancel,
    )
    .unwrap();
    assert_eq!(
        run_scalar(&mut vm, &read_holder, &[Argument::Ref(&holder)], &cancel),
        33 + 11
    );
    vm.run_named(
        &element,
        &[Argument::Ref(&array), Argument::Ref(&player)],
        &cancel,
    )
    .unwrap();
    drop(player);
    // SAFETY: the updated field and array now own the new proxy.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_eq!(
        run_scalar(&mut vm, &read_item, &[Argument::Ref(&array)], &cancel),
        31
    );
    assert_eq!(
        run_scalar(&mut vm, &read_holder, &[Argument::Ref(&holder)], &cancel),
        31 + 11
    );
    assert_idle(vm.dedicated.as_deref().unwrap());
}

#[test]
#[cfg(target_pointer_width = "64")]
fn live_handle_preserves_unboxed_constructors_and_register_stores() {
    let cancel = CancellationToken::default();
    let (mut vm, [publish, nest], schema) =
        storage_fixture(&cancel).link(["publish", "nest"], &cancel);
    let handle = vm.insert_host(&schema, 10_i32).unwrap();
    let _player = vm.host_root(handle, schema.ty()).unwrap();
    let direct = run_ref(&mut vm, &publish, &[], &cancel);
    let nested = run_ref(&mut vm, &nest, &[], &cancel);
    let array = vm.heap.root_slot(direct.root()).unwrap();
    // SAFETY: the direct carrier roots the packed Label array.
    assert_eq!(unsafe { vm.heap.array_scalar(array, 0) }.unwrap(), 2);
    assert_eq!(
        vm.heap.root_slot(nested.root()).unwrap(),
        GcSlot::inline_enum(0, Some(1)).unwrap()
    );
    let scratch = vm.dedicated.as_deref().unwrap();
    assert_eq!(scratch.general_ref_store_effects, 0);
    assert_eq!(scratch.general_enum_effects, 0);
    assert_idle(scratch);
}

#[test]
fn host_static_initializes_once_and_overwrites_the_ready_root() {
    let cancel = CancellationToken::default();
    let (mut vm, [supply, overwrite, read, initialized], schema) = host_static_fixture(&cancel)
        .link(
            ["supply", "overwrite_static", "read", "initialized_hp"],
            &cancel,
        );
    let first = vm.insert_host(&schema, 40_i32).unwrap();
    let previous = vm.host_root(first, schema.ty()).unwrap();
    vm.run_named(&supply, &[Argument::Ref(&previous)], &cancel)
        .unwrap();
    assert_eq!(run_scalar(&mut vm, &initialized, &[], &cancel), 41);
    let slot = entry_body(&vm, &overwrite)
        .packed_instructions()
        .find(|op| op.opcode() == Opcode::StoreStaticRef)
        .unwrap()
        .index();
    assert_eq!(
        vm.heap.static_root(slot),
        vm.heap.root_slot(previous.root()).unwrap()
    );
    let second = vm.insert_host(&schema, 31_i32).unwrap();
    let player = vm.host_root(second, schema.ty()).unwrap();
    let args = [Argument::Ref(&player)];
    vm.run_named(&supply, &args, &cancel).unwrap();
    drop(previous);
    // SAFETY: only the initialized static now owns the first proxy.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_eq!(run_scalar(&mut vm, &initialized, &[], &cancel), 41);
    vm.run_named(&overwrite, &[], &cancel).unwrap();
    assert_eq!(
        vm.heap.static_root(slot),
        vm.heap.root_slot(player.root()).unwrap()
    );
    assert_eq!(run_scalar(&mut vm, &initialized, &[], &cancel), 32);
    assert_eq!(run_scalar(&mut vm, &read, &args, &cancel), 32);
    vm.remove_host(second).unwrap();
    assert!(matches!(vm.run_named(&initialized, &[], &cancel),
        Err(error) if matches!(error.fault, Fault::Host(HostFault::StaleHandle))));
    assert_eq!(
        vm.heap.static_root(slot),
        vm.heap.root_slot(player.root()).unwrap()
    );
    assert_idle(vm.dedicated.as_deref().unwrap());
}

#[test]
fn live_handle_preserves_packed_array_mutation_and_reflection() {
    let cancel = CancellationToken::default();
    let (mut vm, [saved, mutate], schema) =
        storage_fixture(&cancel).link(["saved", "mutate_element"], &cancel);
    let handle = vm.insert_host(&schema, 10_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    let initial = run_ref(&mut vm, &saved, &[], &cancel);
    let initial_slot = vm.heap.root_slot(initial.root()).unwrap();
    let TyKind::Array(label) = initial.ty().kind() else {
        panic!("expected an array of labels");
    };
    // SAFETY: the external root keeps the original array alive.
    assert_eq!(unsafe { vm.heap.array_len(initial_slot) }.unwrap(), 1);
    let reflected = |vm: &mut Vm| {
        let Value::Ref(value) = vm.reflect_get_index(&initial, 0, label, &cancel).unwrap() else {
            panic!("expected a label");
        };
        let slot = vm.heap.root_slot(value.root()).unwrap();
        // SAFETY: the reflected result keeps a boxed or immediate enum live.
        let tag = unsafe { vm.heap.layout_tag(slot) }.unwrap();
        (value, tag)
    };
    let (original, tag) = reflected(&mut vm);
    assert_eq!(tag, 0);

    vm.run_named(&mutate, &[Argument::Ref(&player)], &cancel)
        .unwrap();
    let current = run_ref(&mut vm, &saved, &[], &cancel);
    assert_eq!(vm.heap.root_slot(current.root()).unwrap(), initial_slot);
    assert_eq!(
        vm.dedicated.as_deref().unwrap().general_ref_store_effects,
        0
    );
    assert_eq!(reflected(&mut vm).1, 1);
    vm.reflect_set_index(&initial, 0, (label, Argument::Ref(&original)), &cancel)
        .unwrap();
    assert_eq!(reflected(&mut vm).1, 0);
}

// Author the mutable Host static and its initializer independently in Compact.
fn host_static_fixture(cancel: &CancellationToken) -> AuthoredHost {
    let mut fixture = storage_fixture(cancel);
    let mut program = wire::decode(&fixture.bytes, cancel).unwrap();
    let fetch = program
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some("fetch_player"))
        .unwrap();
    let player = program.functions[fetch].signature.result.clone();
    let (initializer, slot) = add_initializer(&mut program, "INITIALIZED", player.clone());
    program.modules[0].statics[slot as usize].contract.mutable = true;
    let call = Operands::CallDirect {
        ref_base: 0,
        scalar_base: 0,
        target: fetch as u32,
        result: ResultSlot::Ref(0),
    };
    let body = &mut program.functions[initializer];
    body.refs.push(SlotType::Value(player.clone()));
    emit(body, Opcode::CallDirect, call);
    emit(body, Opcode::ReturnRef, Operands::A { a: 0 });

    let writer = add_body(
        &mut program,
        "overwrite_static",
        Ty::builtin(BuiltinType::Unit),
    );
    let body = &mut program.functions[writer];
    body.refs.push(SlotType::Value(player.clone()));
    emit(body, Opcode::CallDirect, call);
    emit(
        body,
        Opcode::StoreStaticRef,
        Operands::Index {
            reg: 0,
            index: slot,
        },
    );
    emit(body, Opcode::ReturnUnit, Operands::None);

    let int = Ty::builtin(BuiltinType::I32);
    let reader = add_body(&mut program, "initialized_hp", int.clone());
    let body = &mut program.functions[reader];
    body.refs.push(SlotType::Value(player));
    body.scalars.push(SlotType::Value(int));
    emit(
        body,
        Opcode::LoadStaticRef,
        Operands::Index {
            reg: 0,
            index: slot,
        },
    );
    emit(
        body,
        Opcode::HostGetFieldScalar,
        Operands::Field {
            receiver: 0,
            value: 0,
            field: 0,
        },
    );
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    fixture.bytes = wire::encode(&program, cancel).unwrap();
    fixture
}

#[test]
fn expired_static_supplier_fails_at_access_and_caches_the_original_fault() {
    let cancel = CancellationToken::default();
    let (mut vm, [supply, initialized_hp, read], schema) =
        host_static_fixture(&cancel).link(["supply", "initialized_hp", "read"], &cancel);
    vm.run_scoped_host(&schema, &mut 40_i32, &supply, &[], &cancel)
        .unwrap();
    let Err(error) = vm.run_named(&initialized_hp, &[], &cancel) else {
        panic!("fetch_player must not read a proxy after scope exit");
    };
    assert!(matches!(error.fault, Fault::Host(HostFault::StaleHandle)));
    let location = error.location.unwrap();
    assert_eq!(location.function.declaration.name(), Some("fetch_player"));
    let slot = (0..vm.view.revision.static_count())
        .find(|&slot| {
            vm.view.revision.static_contract(slot).declaration.name() == Some("INITIALIZED")
        })
        .unwrap();
    let replacement = vm.insert_host(&schema, 80_i32).unwrap();
    let player = vm.host_root(replacement, schema.ty()).unwrap();
    let args = [Argument::Ref(&player)];
    vm.run_named(&supply, &args, &cancel).unwrap();

    let Err(ExecutionError {
        fault: Fault::StaticFailed {
            slot: failed,
            failure,
        },
        ..
    }) = vm.run_named(&initialized_hp, &[], &cancel)
    else {
        panic!("the rejected initializer must remain failed");
    };
    assert_eq!(failed as usize, slot);
    assert!(vm.heap.static_root(failed).is_null());
    assert_eq!(
        failure.to_string(),
        Fault::Host(HostFault::StaleHandle).to_string()
    );
    let original = failure.location.as_ref().unwrap();
    assert_eq!((original.body, original.pc), (location.body, location.pc));
    assert_eq!(run_scalar(&mut vm, &read, &args, &cancel), 80);
}

#[test]
fn durable_host_survives_cold_future_and_pending_await_without_an_external_root() {
    let cancel = CancellationToken::default();
    let (mut vm, [factory], schema) =
        retention_fixture(&cancel).link(["update_after_wait"], &cancel);
    let handle = vm.insert_host(&schema, 13_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    let (pending, completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let future = run_ref(
        &mut vm,
        &factory,
        &[Argument::Ref(&player), Argument::Ref(&pending)],
        &cancel,
    );
    drop((player, pending));
    // SAFETY: the VM is idle and the cold Future owns the captured inputs.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let task = vm.start_task(&future).unwrap();
    drop(future);
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
    assert!(task.outcome().is_none());
    // SAFETY: the chain is parked and registered with the heap; Scratch is idle.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert!(completion.complete(Value::Scalar(7)).unwrap());
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    let outcome = task.outcome().expect("resumed task result");
    assert!(
        matches!(outcome.as_ref(), Ok(Value::Scalar(20))),
        "unexpected fault: {:?}",
        outcome.as_ref().as_ref().err()
    );
}

#[test]
fn a_reserved_proxy_can_be_captured_and_the_cell_still_tracks_updates() {
    let cancel = CancellationToken::default();
    let (mut vm, [store, make, invoke], schema) =
        retention_fixture(&cancel).link(["store_range", "make_swap", "invoke_swap"], &cancel);
    let handle = vm.insert_host(&schema, 13_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    drop(run_ref(&mut vm, &store, &[Argument::Ref(&player)], &cancel));
    let swap = vm.with_execution([0, 0], &cancel, |execution| {
        let mut loans = HostLoans::new(1).unwrap();
        loans
            .admit(
                execution.host.as_ref().unwrap(),
                handle,
                schema.ty(),
                Some(HostBorrow::Unique),
            )
            .unwrap();
        let result = execution.reenter_export(&make, &[Argument::Ref(&player)]);
        loans.release(execution.host.as_ref().unwrap());
        let Value::Ref(swap) = result.unwrap() else {
            panic!("expected the managed closure wrapper")
        };
        swap
    });
    drop(player);
    // SAFETY: only the returned value roots the closure endpoint and cell.
    unsafe { vm.heap.collect(&[]) }.unwrap();

    let next = vm.insert_host(&schema, 26_i32).unwrap();
    let next = vm.host_root(next, schema.ty()).unwrap();
    let args = [Argument::Ref(&swap), Argument::Ref(&next)];
    assert_eq!(run_scalar(&mut vm, &invoke, &args, &cancel), 29);
    vm.remove_host(handle).unwrap();
    assert_eq!(run_scalar(&mut vm, &invoke, &args, &cancel), 26);
}

#[test]
fn nested_range_keeps_both_integers_after_expiry_or_revocation() {
    let cancel = CancellationToken::default();
    let (mut vm, [store, start, read], schema) =
        retention_fixture(&cancel).link(["store_range", "range_start", "range_hp"], &cancel);
    let mut hp = 12_i32;
    let Value::Ref(scoped) = vm
        .run_scoped_host(&schema, &mut hp, &store, &[], &cancel)
        .unwrap()
    else {
        panic!("expected scoped range");
    };
    assert_eq!(hp, 29);
    let handle = vm.insert_host(&schema, 13_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    let durable = run_ref(&mut vm, &store, &[Argument::Ref(&player)], &cancel);
    assert_eq!(
        run_scalar(&mut vm, &read, &[Argument::Ref(&durable)], &cancel),
        29
    );
    drop(player);
    vm.remove_host(handle).unwrap();
    let replacement = vm.insert_host(&schema, 99_i32).unwrap();
    // SAFETY: both ranges remain rooted independently of the Host store.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let int = Ty::builtin(BuiltinType::I32);
    for range in [&scoped, &durable] {
        let args = [Argument::Ref(range)];
        let tuple = run_ref(&mut vm, &start, &args, &cancel);
        let TyKind::Tuple(fields) = tuple.ty().kind() else {
            panic!("expected range start")
        };
        assert!(matches!(
            vm.reflect_get_index(&tuple, 0, &int, &cancel),
            Ok(Value::Scalar(0))
        ));
        let Value::Ref(pair) = vm
            .reflect_get_index(&tuple, 1, &fields[1], &cancel)
            .unwrap()
        else {
            panic!("expected nested pair")
        };
        assert!(matches!(
            vm.reflect_get_index(&pair, 1, &int, &cancel),
            Ok(Value::Scalar(1))
        ));
        assert!(
            matches!(vm.reflect_get_index(&pair, 0, schema.ty(), &cancel),
            Err(ReflectionAccessError::Fault(error)) if matches!(error.fault, Fault::Host(HostFault::StaleHandle)))
        );
        assert!(matches!(vm.run_named(&read, &args, &cancel),
            Err(error) if matches!(error.fault, Fault::Host(HostFault::StaleHandle))));
    }
    vm.remove_host(replacement).unwrap();
}

fn storage_fixture(cancel: &CancellationToken) -> AuthoredHost {
    AuthoredHost::compile_fixture("compact-kernel-host-storage.kgr", STORAGE, None, cancel)
}

fn retention_fixture(cancel: &CancellationToken) -> AuthoredHost {
    AuthoredHost::compile_fixture(
        "compact-kernel-host-retention.kgr",
        RETENTION,
        Some(|module| {
            module.package().as_str() == "kagari-core"
                && matches!(
                    module.segment(0),
                    Some(
                        "future"
                            | "array"
                            | "cmp"
                            | "option"
                            | "default"
                            | "ops"
                            | "iter"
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
    )
}

fn run_ref(
    vm: &mut Vm,
    entry: &NamedEntry,
    args: &[Argument<'_>],
    cancel: &CancellationToken,
) -> TypedRoot {
    let Value::Ref(root) = vm.run_named(entry, args, cancel).unwrap() else {
        panic!("expected a reference result");
    };
    root
}

fn run_scalar(
    vm: &mut Vm,
    entry: &NamedEntry,
    args: &[Argument<'_>],
    cancel: &CancellationToken,
) -> u64 {
    let Value::Scalar(bits) = vm.run_named(entry, args, cancel).unwrap() else {
        panic!("expected a scalar result");
    };
    bits
}

fn entry_body<'a>(vm: &'a Vm, entry: &NamedEntry) -> &'a PreparedFunc {
    let image = &vm.view.revision;
    image.function(image.resolve_named(entry).unwrap()).unwrap()
}

fn entry_code<'a>(vm: &'a Vm, entry: &NamedEntry) -> &'a Unit {
    let slot = vm.view.revision.resolve_named(entry).unwrap();
    vm.view
        .revision
        .code
        .select(vm.view.revision.body_index(slot).unwrap())
}
