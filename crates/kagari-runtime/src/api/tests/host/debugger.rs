use std::{
    slice,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration,
        callable::CallableImplementation,
        host::{HostCallPolicy, HostFunctionEffects, HostPassingStyle},
    },
    native_import::binding_id,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::Ty,
};
use rstest::rstest;

use crate::{
    api::{
        engine::registration::HostPackage,
        program::TypedFunc,
        value::{Declared, HostRoot},
    },
    debugger::{
        Breakpoint, DebugCommand, DebugEndpoint, DebugError, DebugEvent, EditValue, InspectHandle,
        InspectPolicy, InspectQuery, InspectReply, Page, StopId, StopReason, Variable,
    },
    error::RuntimeErrorKind,
    host::HostFieldBinding,
    native::binding::{
        NativeFault, NativeRef,
        host::{HostDeclaration, HostFn, UniqueHost},
    },
    vm::{RuntimeLimits, native::host::HostCtx},
};

use super::{compile_fixture, player_provider, stripped};

const URI: &str = "compact-kernel-debugger-reentry.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-debugger-reentry.kgr");

type PlayerRoot = HostRoot<Player, Declared>;

struct Player;

impl HostDeclaration for Player {
    fn declaration() -> DefinitionId {
        DefinitionId::root(SourceFile::new(URI, "").module_identity().clone())
            .unwrap()
            .child(DefinitionKind::HostType, "Player", 0)
            .unwrap()
    }
}

fn counted_hp(calls: Arc<AtomicUsize>) -> HostFieldBinding<i32, i32> {
    HostFieldBinding::new(move |value: &i32| {
        calls.fetch_add(1, Ordering::Relaxed);
        Ok(*value)
    })
    .with_setter(|_, next| Ok(move |hp: &mut i32| *hp = next))
}

#[test]
fn scoped_debugger_getters_need_both_permissions_and_borrow_only_during_the_call() {
    let cancel = CancellationToken::default();
    let file = SourceFile::new(super::URI, super::SOURCE);
    let (provider, field) = player_provider(file.module_identity());
    let calls = Arc::new(AtomicUsize::new(0));
    let (engine, ()) = HostPackage::install(slice::from_ref(&provider), &cancel, |package| {
        package.bind_type::<i32>(field.owner())?;
        package.bind_field(&field, counted_hp(calls.clone()))?;
        Ok(())
    })
    .unwrap();
    let draft = compile_fixture(file, Some(&provider), &[], &cancel);
    let program = engine
        .link(stripped(draft, &cancel), &cancel)
        .unwrap()
        .into_shared();
    for host_getters in [false, true] {
        let update = program
            .bind_scoped_from_signature::<i32, (i32, i32), i32>("update")
            .unwrap();
        let mut actor = program.runtime(RuntimeLimits::default());
        let endpoint = actor.listen_debugger_with(InspectPolicy {
            host_getters,
            ..Default::default()
        });
        endpoint.send(DebugCommand::Attach).unwrap();
        endpoint.send(DebugCommand::Pause).unwrap();
        let before = calls.load(Ordering::Relaxed);
        let worker = thread::spawn(move || {
            let mut hp = 73;
            assert_eq!(actor.scope_host(&update, &mut hp, (7, 8)).unwrap(), 8);
            hp
        });
        let DebugEvent::Stopped { id, .. } = endpoint.recv().unwrap() else {
            panic!("unexpected log output")
        };
        let page = Page { start: 0, count: 4 };
        let InspectReply::Variables { variables, .. } = endpoint
            .inspect(id, InspectQuery::Locals { depth: 0, page })
            .unwrap()
        else {
            panic!()
        };
        let player = variables.iter().find(|v| v.name == "player").unwrap();
        assert_eq!(player.children, usize::from(host_getters));
        for invoke_getters in [false, true] {
            let InspectReply::Variables { variables, .. } = endpoint
                .inspect(
                    id,
                    InspectQuery::Children {
                        parent: player.handle,
                        page,
                        invoke_getters,
                    },
                )
                .unwrap()
            else {
                panic!()
            };
            if host_getters {
                assert_eq!(variables[0].name, "hp");
                assert!(!variables[0].writable);
                assert_eq!(
                    variables[0].value,
                    if invoke_getters {
                        "73"
                    } else {
                        "<getter not requested>"
                    }
                );
            } else {
                assert!(variables.is_empty());
            }
            assert_eq!(
                calls.load(Ordering::Relaxed),
                before + usize::from(host_getters && invoke_getters)
            );
        }
        endpoint.send(DebugCommand::Continue(id)).unwrap();
        assert_eq!(worker.join().unwrap(), 8);
        assert_eq!(
            calls.load(Ordering::Relaxed),
            before + usize::from(host_getters) + 1
        );
    }
}

struct Reentry {
    read: TypedFunc<(PlayerRoot,), i32>,
    alias: Arc<PlayerRoot>,
    effects: mpsc::Sender<i32>,
    enter: mpsc::Receiver<()>,
}

struct Reentrant;

impl HostFn for Reentrant {
    type Args = (UniqueHost<Player, i32>,);
    type Output = i32;
    const REENTRANT: bool = true;

    fn call<'call>(
        ctx: &mut HostCtx<'_, 'call, '_>,
        (player,): (NativeRef<'call, UniqueHost<Player, i32>>,),
    ) -> Result<i32, NativeFault> {
        let before = ctx.write(&player, |hp| {
            *hp += 1;
            *hp
        })?;
        let state = ctx.actor_data::<Option<Reentry>>()?.as_ref().unwrap();
        state.effects.send(before).unwrap();
        state.enter.recv().unwrap();
        let (read, alias, effects) = (state.read, state.alias.clone(), state.effects.clone());
        let Err(NativeFault::Execution(error)) = ctx.reenter(read, (alias.as_ref(),)) else {
            panic!("nested read must conflict with the outer unique loan");
        };
        assert_eq!(error.kind(), RuntimeErrorKind::HostBorrowConflict);
        assert_eq!(
            error.location().unwrap().function().declaration.name(),
            Some("read")
        );
        if ctx.cancel().check().is_err() {
            // Ignore the ordinary conflict and try to recover. The interrupted
            // trap must prevent both another Host effect and a successful exit.
            assert!(
                matches!(ctx.write(&player, |_| panic!("write after cancellation")), Err(NativeFault::Execution(blocked)) if Arc::ptr_eq(&blocked, &error))
            );
            return Ok(before);
        }
        let after = ctx.write(&player, |hp| {
            *hp += 10;
            *hp
        })?;
        effects.send(after).unwrap();
        Ok(before)
    }
}

#[rstest]
#[case::wire(false, false)]
#[case::authorized(true, false)]
#[case::cancel_trap(false, true)]
fn late_pause_in_reentry_preserves_the_outer_unique_loan_and_effects(
    #[case] trusted: bool,
    #[case] cancel_trap: bool,
) {
    let cancel = CancellationToken::default();
    let file = SourceFile::new(URI, SOURCE);
    let (mut provider, field) = player_provider(file.module_identity());
    let id = binding_id(&provider.identity, "reentrant").unwrap();
    provider.native_declarations.push(NativeDeclaration {
        declaration: id.clone(),
        function: FnDecl {
            signature: FnSignatureCore {
                name: "reentrant".into(),
                params: vec![Param {
                    name: "player".into(),
                    ty: Ty::host(Player::declaration()),
                    mutable: false,
                }],
                generic_params: vec![],
                bounds: vec![],
                return_type: Ty::builtin(BuiltinType::I32),
            },
            implementation: CallableImplementation::Native(id.clone()),
            method_policy: Default::default(),
            host_policy: Some(HostCallPolicy {
                passing: vec![HostPassingStyle::UniqueBorrow],
                effects: HostFunctionEffects {
                    may_trap: true,
                    may_allocate: true,
                    may_call_host_services: true,
                    may_mutate_host_state: true,
                    ..Default::default()
                },
            }),
        },
        concrete_result: None,
        callable_requirements: vec![],
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let (engine, schema) = HostPackage::install(slice::from_ref(&provider), &cancel, |package| {
        let schema = package.bind_type::<i32>(field.owner())?;
        package.bind_field(&field, counted_hp(calls.clone()))?;
        package.bind_host_native::<Reentrant>(&id)?;
        Ok(schema)
    })
    .unwrap();
    let draft = compile_fixture(file, Some(&provider), &[], &cancel);
    let read_body = draft
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some("read"))
        .unwrap();
    let edit_pc = draft.functions[read_body]
        .debug
        .locals
        .iter()
        .find(|local| local.name == "items")
        .unwrap()
        .pcs
        .start;
    let product = if trusted {
        VerifiedCompactProgram::new(draft, &cancel)
            .unwrap()
            .authorize_dedicated_debug_homes(&cancel)
            .unwrap()
    } else {
        stripped(draft, &cancel)
    };
    let program = engine.link(product, &cancel).unwrap().into_shared();
    let outer = program.bind::<(PlayerRoot,), i32>("outer").unwrap();
    let read = program.bind::<(PlayerRoot,), i32>("read").unwrap();
    let mut actor = program.runtime_with_data(RuntimeLimits::default(), None::<Reentry>);
    let registration = actor.register_host_as::<Player, _>(&schema, 7_i32).unwrap();
    let player = Arc::new(actor.root_host(&registration).unwrap());
    let (effects, writes) = mpsc::channel();
    let (resume, enter) = mpsc::channel();
    *actor.actor_data_mut().unwrap() = Some(Reentry {
        read,
        alias: player.clone(),
        effects,
        enter,
    });
    let endpoint = actor.listen_debugger_with(InspectPolicy {
        host_getters: true,
        ..Default::default()
    });
    let token = cancel.clone();
    let worker = thread::spawn(move || actor.call_with_cancel(outer, (player.as_ref(),), &token));
    assert_eq!(writes.recv().unwrap(), 8);
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint.send(DebugCommand::Pause).unwrap();
    resume.send(()).unwrap();
    let DebugEvent::Stopped {
        id,
        reason,
        site,
        frame_count,
        ..
    } = endpoint.recv().unwrap()
    else {
        panic!("unexpected log output")
    };
    assert_eq!(reason, StopReason::Pause);
    assert_eq!(
        (site.body_index as usize, site.pc, frame_count),
        (read_body, 0, 2)
    );
    let page = Page { start: 0, count: 8 };
    let InspectReply::Variables { variables, .. } = endpoint
        .inspect(id, InspectQuery::Locals { depth: 0, page })
        .unwrap()
    else {
        panic!()
    };
    let player = variables.iter().find(|v| v.name == "player").unwrap();
    assert_eq!(player.value, "<unavailable: borrowed>");
    assert_eq!(player.children, 0);
    assert!(!player.writable);
    let InspectReply::Variables { total, variables } = endpoint
        .inspect(
            id,
            InspectQuery::Children {
                parent: player.handle,
                page,
                invoke_getters: true,
            },
        )
        .unwrap()
    else {
        panic!("expected an empty page for the borrowed proxy")
    };
    assert_eq!((total, variables.len()), (0, 0));
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_eq!(writes.try_recv(), Err(mpsc::TryRecvError::Empty));
    if cancel_trap {
        endpoint.send(DebugCommand::SetBreakOnTrap(true)).unwrap();
        endpoint.send(DebugCommand::Continue(id)).unwrap();
        let DebugEvent::Stopped {
            reason: StopReason::Trap,
            site,
            frame_count: 2,
            ..
        } = endpoint.recv().unwrap()
        else {
            panic!("expected the nested conflict")
        };
        assert_eq!(site.body_index as usize, read_body);
        cancel.cancel();
        let error = worker.join().unwrap().unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::HostBorrowConflict);
        assert_eq!(
            error.location().unwrap().function().declaration.name(),
            Some("read")
        );
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert_eq!(writes.recv(), Err(mpsc::RecvError));
        return;
    }
    let id = if trusted {
        let target = Breakpoint {
            pc: edit_pc as usize,
            ..site
        };
        endpoint
            .send(DebugCommand::SetBreakpoints(vec![target]))
            .unwrap();
        endpoint.send(DebugCommand::Continue(id)).unwrap();
        let DebugEvent::Stopped { id, site, .. } = endpoint.recv().unwrap() else {
            panic!("unexpected log output")
        };
        assert_eq!(site, target);
        edit_borrowed_host_wrappers(&endpoint, id);
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        id
    } else {
        id
    };
    endpoint.send(DebugCommand::StepOut(id)).unwrap();
    let DebugEvent::Stopped {
        id,
        reason,
        site,
        frame_count,
        ..
    } = endpoint.recv().unwrap()
    else {
        panic!("unexpected log output")
    };
    assert_eq!((reason, frame_count), (StopReason::Step, 1));
    assert_ne!(site.body_index as usize, read_body);
    endpoint.send(DebugCommand::Continue(id)).unwrap();
    // The caller reads hp after the callback releases its reservation.
    assert_eq!(worker.join().unwrap().unwrap(), 8 + 18);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(writes.into_iter().collect::<Vec<_>>(), [18]);
}

fn edit_borrowed_host_wrappers(endpoint: &DebugEndpoint, id: StopId) {
    let page = Page { start: 0, count: 8 };
    let find = |query, name: &str| -> Variable {
        let InspectReply::Variables { variables, .. } = endpoint.inspect(id, query).unwrap() else {
            panic!()
        };
        variables.into_iter().find(|v| v.name == name).unwrap()
    };
    let local = |depth, name| find(InspectQuery::Locals { depth, page }, name);
    let child = |parent, name| {
        find(
            InspectQuery::Children {
                parent,
                page,
                invoke_getters: false,
            },
            name,
        )
    };
    let replace = |target, source: InspectHandle| {
        endpoint.inspect(
            id,
            InspectQuery::SetVariable {
                target,
                value: EditValue::Reference(source),
            },
        )
    };
    // Each committed edit invalidates all previous inspection coordinates.
    for (owner, field, marker) in [("container", "saved", "1"), ("items", "[0]", "2")] {
        let outer = local(1, "outside");
        assert!(outer.binding.unwrap().mutable && !outer.writable);
        let source = local(0, "source");
        assert!(source.writable);
        let current = || child(local(0, owner).handle, field);
        let target = current();
        assert!(target.writable);
        assert_eq!(child(target.handle, "marker").value, marker);
        assert_eq!(
            replace(target.handle, outer.handle).unwrap_err(),
            DebugError::ReadOnly
        );
        assert!(matches!(
            replace(target.handle, source.handle),
            Ok(InspectReply::Updated)
        ));
        assert_eq!(
            replace(target.handle, source.handle).unwrap_err(),
            DebugError::StaleHandle
        );
        assert_eq!(child(current().handle, "marker").value, "4");
    }
}
