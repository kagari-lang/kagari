use std::sync::{Arc, Mutex};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::compact::{
    program::SlotBank,
    verify::{ParkKind, VerifiedCompactProgram},
    wire,
    word::Opcode,
};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_exec::declarations::{
    FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
    executable::ExecutableModule,
    host::{
        HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
    },
};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};

use crate::kernel::{
    code::{LinkError, StagedProgram},
    host::{HostBindings, HostFault, HostFieldBinding, HostSchema},
    vm::{
        Argument, Execution, Fault, FaultOrigin, Limits, RunOutcome, TypedRoot, Value, Vm,
        parking::{ParkedChain, WatchValue},
        scratch::Scratch,
    },
};

use super::function;

const URI: &str = "compact-kernel-host.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-host.kgr");

struct AuthoredHost {
    bytes: Vec<u8>,
    schema: TypeDeclaration,
    field: HostFieldRef,
}

impl AuthoredHost {
    fn compile(cancel: &CancellationToken) -> Self {
        let file = Arc::new(SourceFile::new(URI, SOURCE));
        let owner = file.module_identity().clone();
        let root = file.id();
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
        let provider = ExecutableModule {
            identity: owner.clone(),
            native_declarations: vec![],
            native_storage: vec![],
            host_schemas: vec![schema.clone()],
            host_fields: vec![field.clone()],
        };
        let snapshot = SemanticDb::default()
            .snapshot(SourceSnapshot::single_file(file), cancel)
            .unwrap();
        let checked = snapshot.check_program(root, cancel).unwrap();
        let input = CheckedCompilation::from_program_with_provider_evidence(
            &checked,
            &[(&owner, &provider)],
            cancel,
        )
        .unwrap();
        let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
        let product = compact_emit::emit(&mir, cancel).unwrap();
        let bytes = wire::encode(&product, cancel).unwrap();
        Self {
            bytes,
            schema,
            field,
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
        StagedProgram::link_with_bindings(authored.verify(&cancel), Arc::new(missing), &cancel)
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
        StagedProgram::link_with_bindings(authored.verify(&cancel), Arc::new(wrong), &cancel)
            .unwrap_err(),
        LinkError::HostSchema {
            declaration: authored.schema.declaration,
            source: HostFault::SchemaMismatch,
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
    let linked = StagedProgram::link_with_bindings(verified, bindings, &cancel).unwrap();
    let read = linked.bind_named(&read).unwrap();
    let update = linked.bind_named(&update).unwrap();
    let mut vm = Vm::dedicated(linked.image, Limits::default());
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
fn scoped_script_cancelled_in_preparation_keeps_the_prior_host_write() {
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
    let linked = StagedProgram::link_with_bindings(verified, bindings, &cancel).unwrap();
    let slot = linked.function_ref(&update).unwrap();
    let update = linked.bind_named(&update).unwrap();
    let mut vm = Vm::dedicated(linked.image.clone(), Limits::default());
    let mut hp = 10_i32;
    let Err(error) = vm.run_scoped_host(
        &schema,
        &mut hp,
        &update,
        &[Argument::Scalar(20), Argument::Scalar(89)],
        &cancel,
    ) else {
        panic!("the second Host write must trap before commit");
    };
    assert!(matches!(error.fault, Fault::Cancelled));
    let location = error.location.unwrap();
    assert_eq!(location.body, linked.image.body_index(slot).unwrap());
    assert_eq!(
        linked
            .image
            .function(slot)
            .unwrap()
            .instruction(location.pc)
            .opcode,
        Opcode::HostSetFieldScalar
    );
    assert_eq!(*prepared.lock().unwrap(), [(10, 20), (20, 89)]);
    assert_eq!(hp, 20);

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
        [(10, 20), (20, 89), (20, 30), (30, 40)]
    );
}

#[test]
fn scoped_host_at_a_back_edge_is_omitted_for_watch_but_rejects_program_retention() {
    let cancel = CancellationToken::default();
    let authored = AuthoredHost::compile(&cancel);
    let verified = authored.verify(&cancel);
    let cases = [("watch_only", false), ("watch_program_live", true)]
        .map(|(name, live)| (function(&verified, name).1, live));
    let (bindings, schema) = authored.install(|_| {}, |_, _| {});
    let linked = StagedProgram::link_with_bindings(verified, bindings, &cancel).unwrap();
    let mut vm = Vm::dedicated(linked.image.clone(), Limits::default());

    // Scope the real Rust loan at the save boundary: no Future or task is
    // allowed to capture it just to set up this test.
    for (identity, program_live) in cases {
        let entry = linked.function_ref(&identity).unwrap();
        let mut hp = 12_i32;
        vm.host
            .as_mut()
            .unwrap()
            .scope_host(&schema, &mut hp, |access, scoped| {
                let handle = access.admit_scoped(&scoped, schema.ty()).unwrap();
                let slot = vm.heap.alloc_host_handle(handle).unwrap();
                // SAFETY: this freshly allocated proxy belongs to the actor heap.
                let root = unsafe { vm.heap.root(slot) }.unwrap();
                let proxy = TypedRoot {
                    ty: schema.ty().clone(),
                    root,
                };
                let mut scratch = Scratch::default();
                let mut execution = Execution {
                    image: &vm.active,
                    scratch: &mut scratch,
                    heap: &mut vm.heap,
                    statics: &mut vm.statics,
                    limits: vm.limits,
                    cancel: &cancel,
                    host: Some(access),
                    before_instruction: None,
                };
                execution
                    .enter(
                        entry,
                        &[
                            Argument::Ref(&proxy),
                            Argument::Scalar(37),
                            Argument::Scalar(1),
                        ],
                    )
                    .unwrap();
                assert!(matches!(
                    execution
                        .drive_loop(&mut FaultOrigin::Instruction, &mut Some(1))
                        .unwrap(),
                    RunOutcome::Yielded
                ));

                let pc = execution.scratch.frames.last().unwrap().pc;
                let body = linked.image.function(entry).unwrap();
                let local = body
                    .debug_locals()
                    .iter()
                    .find(|local| {
                        local.name == "player"
                            && local.bank == SlotBank::Ref
                            && local.pcs.contains(&pc)
                    })
                    .expect("Host parameter is visible at the saved PC");
                let index = usize::from(local.slot);
                let set = |mask: &[u64]| mask[index / 64] & (1 << (index % 64)) != 0;
                let park = body.park(pc, ParkKind::Before).unwrap();
                assert_eq!(set(park.watch_mask()), !program_live);
                assert_eq!(set(park.ref_mask()), program_live);

                let captured = ParkedChain::capture(&mut execution, None);
                if program_live {
                    assert!(matches!(
                        captured,
                        Err(Fault::Host(HostFault::ScopedRetention))
                    ));
                } else {
                    let chain = captured.unwrap();
                    assert!(matches!(
                        chain.watch(execution.heap, 0, "player").unwrap(),
                        WatchValue::Unavailable
                    ));
                    assert!(matches!(
                        chain.watch(execution.heap, 0, "marker").unwrap(),
                        WatchValue::Scalar(37)
                    ));
                }
            })
            .unwrap();
    }
}
