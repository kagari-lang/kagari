use std::{
    slice,
    sync::{Arc, mpsc},
    thread,
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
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

use crate::{
    api::{engine::registration::HostPackage, program::TypedFunc, value::HostRoot},
    debugger::{DebugCommand, DebugEvent, StopReason},
    error::RuntimeErrorKind,
    native::binding::{
        NativeFault, NativeRef,
        host::{HostDeclaration, HostFn, UniqueHost},
    },
    vm::{RuntimeLimits, native::host::HostCtx},
};

use super::{compile_fixture, hp_adapter, player_provider, stripped};

const URI: &str = "compact-kernel-debugger-reentry.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-debugger-reentry.kgr");

struct Player;

impl HostDeclaration for Player {
    fn declaration() -> DefinitionId {
        DefinitionId::root(SourceFile::new(URI, "").module_identity().clone())
            .unwrap()
            .child(DefinitionKind::HostType, "Player", 0)
            .unwrap()
    }
}

struct Reentry {
    read: TypedFunc<(HostRoot<Player>,), i32>,
    alias: Arc<HostRoot<Player>>,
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
        let after = ctx.write(&player, |hp| {
            *hp += 10;
            *hp
        })?;
        effects.send(after).unwrap();
        Ok(before)
    }
}

#[test]
fn late_pause_in_reentry_preserves_the_outer_unique_loan_and_effects() {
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
    let (engine, schema) = HostPackage::install(slice::from_ref(&provider), &cancel, |package| {
        let schema = package.bind_type::<i32>(field.owner())?;
        package.bind_field(&field, hp_adapter())?;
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
    let program = engine
        .link(stripped(draft, &cancel), &cancel)
        .unwrap()
        .into_shared();
    let outer = program.bind::<(HostRoot<Player>,), i32>("outer").unwrap();
    let read = program.bind::<(HostRoot<Player>,), i32>("read").unwrap();
    let mut actor = program.runtime_with_data(RuntimeLimits::default(), None::<Reentry>);
    let registration = actor.register_host::<Player, _>(&schema, 7_i32).unwrap();
    let player = Arc::new(actor.root_host(&registration).unwrap());
    let (effects, writes) = mpsc::channel();
    let (resume, enter) = mpsc::channel();
    *actor.actor_data_mut().unwrap() = Some(Reentry {
        read,
        alias: player.clone(),
        effects,
        enter,
    });
    let endpoint = actor.listen_debugger();
    let worker = thread::spawn(move || actor.call(outer, (player.as_ref(),)));
    assert_eq!(writes.recv().unwrap(), 8);
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint.send(DebugCommand::Pause).unwrap();
    resume.send(()).unwrap();
    let DebugEvent::Stopped {
        id,
        reason,
        site,
        frame_count,
    } = endpoint.recv().unwrap();
    assert_eq!(reason, StopReason::Pause);
    assert_eq!(
        (site.body_index as usize, site.pc, frame_count),
        (read_body, 0, 2)
    );
    assert_eq!(writes.try_recv(), Err(mpsc::TryRecvError::Empty));
    endpoint.send(DebugCommand::Continue(id)).unwrap();
    // The caller reads hp after the callback releases its reservation.
    assert_eq!(worker.join().unwrap().unwrap(), 8 + 18);
    assert_eq!(writes.into_iter().collect::<Vec<_>>(), [18]);
}
