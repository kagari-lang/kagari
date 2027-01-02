use std::{
    cell::Cell,
    panic::{AssertUnwindSafe, catch_unwind},
    slice,
    sync::Arc,
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    declarations::{
        FieldDef, FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation,
        executable::ExecutableModule,
        host::{
            HostCallPolicy, HostFieldPolicy, HostFieldRef, HostFunctionEffects,
            HostPassingStyle::{self, Owned, SharedBorrow, UniqueBorrow},
            HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
        },
    },
    native_import::binding_id,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::Ty,
    visibility::Visibility,
};

use crate::{
    api::{
        compact_fixture::compile_fixture,
        program::TypedFunc,
        tests::stripped,
        value::{Declared, HostRoot},
    },
    code::tests::miri_fixture,
    error::RuntimeErrorKind,
    host::{HostFault, HostFieldBinding, HostHandle, HostSchema},
    native::binding::{
        NativeFault, NativeRef,
        host::{Host, HostDeclaration, HostFn, HostOutput, SharedHost, UniqueHost},
    },
    vm::{
        Argument, Fault, RuntimeLimits, Value, Vm, native::host::HostCtx,
        publication::SharedProgram,
    },
};

use super::{Engine, registration::HostPackage};

const URI: &str = "compact-kernel-native-owned-host.kgr";
const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-native-owned-host.kgr");

type PlayerRoot = HostRoot<Player, Declared>;
type PlayerRef<'call> = NativeRef<'call, Host<Player>>;
type PlayerRead<'call> = NativeRef<'call, SharedHost<Player, i32>>;
type PlayerWrite<'call> = NativeRef<'call, UniqueHost<Player, i32>>;

struct Player;

impl HostDeclaration for Player {
    fn declaration() -> DefinitionId {
        DefinitionId::root(SourceFile::new(URI, "").module_identity().clone())
            .unwrap()
            .child(DefinitionKind::HostType, "Player", 0)
            .unwrap()
    }
}

thread_local! {
    static ISSUED: Cell<Option<HostHandle>> = const { Cell::new(None) };
    static EDIT_CALLS: Cell<u32> = const { Cell::new(0) };
    static RECURSIVE: Cell<Option<TypedFunc<(i32,), i32>>> = const { Cell::new(None) };
}

struct Choose;

impl HostFn for Choose {
    type Args = (Host<Player>, i32, Host<Player>);
    type Output = HostOutput<Player>;

    fn call<'call>(
        cx: &mut HostCtx<'_, 'call, '_>,
        (first, index, second): (PlayerRef<'call>, i32, PlayerRef<'call>),
    ) -> Result<Self::Output, NativeFault> {
        match index {
            0 => cx.forward(&first),
            1 => cx.forward(&second),
            2 => Ok(HostOutput::from_handle(ISSUED.take().unwrap())),
            _ => {
                cx.cancel().cancel();
                Err(NativeFault::Failed("cancelled Host callback"))
            }
        }
    }
}

struct Observed;

impl HostFn for Observed {
    type Args = (i32, SharedHost<Player, i32>, SharedHost<Player, i32>);
    type Output = i32;

    fn call<'call>(
        cx: &mut HostCtx<'_, 'call, '_>,
        (offset, left, right): (i32, PlayerRead<'call>, PlayerRead<'call>),
    ) -> Result<i32, NativeFault> {
        Ok(offset + cx.read(&left, |hp| *hp)? - cx.read(&right, |hp| *hp)?)
    }
}

struct Edit;

impl HostFn for Edit {
    type Args = (
        UniqueHost<Player, i32>,
        SharedHost<Player, i32>,
        i32,
        Host<Player>,
    );
    type Output = HostOutput<Player>;

    fn call<'call>(
        cx: &mut HostCtx<'_, 'call, '_>,
        (target, source, mode, keep): (
            PlayerWrite<'call>,
            PlayerRead<'call>,
            i32,
            PlayerRef<'call>,
        ),
    ) -> Result<Self::Output, NativeFault> {
        EDIT_CALLS.set(EDIT_CALLS.get() + 1);
        let delta = cx.read(&source, |hp| *hp)?;
        cx.write(&target, |hp| *hp += delta)?;
        match mode {
            1 => Err(NativeFault::Failed("edit rejected after mutation")),
            2 => panic!("edit panicked after mutation"),
            3 => Ok(HostOutput::from_handle(ISSUED.take().unwrap())),
            4 => {
                cx.cancel().cancel();
                Err(NativeFault::Failed("edit cancelled after mutation"))
            }
            _ => cx.forward(&keep),
        }
    }
}

struct Reentrant;

impl HostFn for Reentrant {
    type Args = (SharedHost<Player, i32>,);
    type Output = i32;

    const REENTRANT: bool = true;

    fn call<'call>(
        cx: &mut HostCtx<'_, 'call, '_>,
        (player,): (PlayerRead<'call>,),
    ) -> Result<i32, NativeFault> {
        assert_eq!(cx.read(&player, |hp| *hp)?, 7);
        let recursive = RECURSIVE.get().unwrap();
        let Err(NativeFault::Execution(error)) = cx.reenter(recursive, (64,)) else {
            panic!("nested call must exhaust the actor's stack storage");
        };
        assert_eq!(error.kind(), RuntimeErrorKind::StackOverflow);
        assert!(
            matches!(cx.read(&player, |hp| *hp), Err(NativeFault::Execution(prior)) if Arc::ptr_eq(&error, &prior))
        );
        Ok(99)
    }
}

fn install(
    provider: &ExecutableModule,
    field: &HostFieldRef,
    cancel: &CancellationToken,
) -> (Engine, Arc<HostSchema>) {
    let id = |name| binding_id(&provider.identity, name).unwrap();
    HostPackage::install(slice::from_ref(provider), cancel, |package| {
        let player = package.bind_type::<i32>(field.owner())?;
        package.bind_field(
            field,
            HostFieldBinding::new(|hp: &i32| Ok(*hp))
                .with_setter(|_, next| Ok(move |hp: &mut i32| *hp = next)),
        )?;
        package.bind_host_native::<Choose>(&id("choose"))?;
        package.bind_host_native::<Observed>(&id("observed"))?;
        package.bind_host_native::<Edit>(&id("edit"))?;
        package.bind_host_native::<Reentrant>(&id("reentrant"))?;
        Ok(player)
    })
    .unwrap()
}

#[test]
fn reentrant_host_cannot_swallow_stack_exhaustion_or_keep_its_reservation() {
    let cancel = CancellationToken::default();
    let file = SourceFile::new(URI, SOURCE);
    let (provider, field) = provider(file.module_identity());
    let (engine, player) = install(&provider, &field, &cancel);
    let draft = compile_fixture(file, Some(&provider), &[], &cancel);
    let program = engine.link(stripped(draft, &cancel), &cancel).unwrap();
    let call = program.bind::<(PlayerRoot,), i32>("enter_host").unwrap();
    let adjust = program
        .bind::<(PlayerRoot, PlayerRoot, i32, PlayerRoot), i32>("adjust")
        .unwrap();
    let recursive = program.bind::<(i32,), i32>("recursive").unwrap();
    let mut roomy = program.runtime(RuntimeLimits::default());
    roomy.start_backend_observation();
    assert_eq!(
        roomy.call_with_cancel(recursive, (4096,), &cancel).unwrap(),
        4097
    );
    let seen = roomy.take_backend_observation().unwrap();
    assert_eq!((seen.interpreted, seen.jit, seen.aot), (4097, 0, 0));

    RECURSIVE.set(Some(recursive));
    let mut actor = program.runtime(RuntimeLimits {
        max_stack_bytes: 1024,
        ..RuntimeLimits::default()
    });
    let [player, source, keep] = [7_i32, 3, 23].map(|hp| {
        let registration = actor.register_host_as::<Player, _>(&player, hp).unwrap();
        actor.root_host(&registration).unwrap()
    });
    let error = actor
        .call_with_cancel(call, (&player,), &cancel)
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::StackOverflow);
    assert_eq!(
        error.location().unwrap().function().declaration.name(),
        Some("recursive")
    );
    // A unique reservation on the same object must work after unwinding the
    // failed shared call. The independent returned object remains unchanged.
    assert_eq!(
        actor
            .call_with_cancel(adjust, (&player, &source, 0, &keep), &cancel)
            .unwrap(),
        23
    );
    RECURSIVE.set(None);
}

#[test]
fn installed_host_natives_transfer_durable_handles_but_cannot_return_a_scoped_loan() {
    let cancel = CancellationToken::default();
    let file = SourceFile::new(URI, SOURCE);
    let (provider, field) = provider(file.module_identity());
    let (engine, player) = install(&provider, &field, &cancel);
    let draft = compile_fixture(file, Some(&provider), &[], &cancel);
    let linked = engine
        .link_verified(stripped(draft, &cancel), &cancel)
        .unwrap();
    let update = linked.bind_export("update").unwrap();
    let check = linked.bind_export("check").unwrap();
    let escape = linked.bind_export("escape").unwrap();
    let mut vm = Vm::dedicated(linked.revision.clone(), RuntimeLimits::default());
    let first = vm.insert_host(&player, 7_i32).unwrap();
    let second = vm.insert_host(&player, 3_i32).unwrap();
    let first_root = vm.host_root(first, player.ty()).unwrap();
    let second_root = vm.host_root(second, player.ty()).unwrap();
    let args = |index| {
        [
            Argument::Ref(&first_root),
            Argument::Ref(&second_root),
            Argument::Scalar(index),
        ]
    };
    assert!(matches!(
        vm.run_named(&update, &args(1), &cancel),
        Ok(Value::Scalar(719))
    ));

    ISSUED.set(Some(first));
    assert!(matches!(
        vm.run_named(&update, &args(2), &cancel),
        Ok(Value::Scalar(1919))
    ));
    ISSUED.set(Some(first.readonly()));
    assert!(matches!(
        vm.run_named(&update, &args(2), &cancel),
        Err(error) if matches!(error.fault, Fault::Host(HostFault::Readonly))
    ));
    let mut sibling = Vm::dedicated(linked.revision.clone(), RuntimeLimits::default());
    ISSUED.set(Some(sibling.insert_host(&player, 11_i32).unwrap()));
    assert!(matches!(
        vm.run_named(&update, &args(2), &cancel),
        Err(error) if matches!(error.fault, Fault::Host(HostFault::ActorMismatch))
    ));

    let mut scoped_hp = 5_i32;
    assert!(matches!(
        vm.run_scoped_host(&player, &mut scoped_hp, &check, &[], &cancel),
        Ok(Value::Scalar(22))
    ));
    assert!(matches!(
        vm.run_scoped_host(&player, &mut scoped_hp, &escape, &[], &cancel),
        Err(error) if matches!(error.fault, Fault::Host(HostFault::ScopedRetention))
            && error.location.is_some()
    ));
    assert!(matches!(
        vm.run_scoped_host(&player, &mut scoped_hp, &check, &[], &cancel),
        Ok(Value::Scalar(22))
    ));
    let requested = CancellationToken::default();
    let Err(error) = vm.run_named(&update, &args(3), &requested) else {
        panic!("the cancelled callback returns a failure");
    };
    assert!(requested.check().is_err());
    if EXECUTION_CANCELLATION {
        assert!(matches!(error.fault, Fault::Cancelled));
    } else {
        assert!(matches!(
            error.fault,
            Fault::Native(NativeFault::Failed("cancelled Host callback"))
        ));
    }
}

#[test]
fn installed_native_host_loans_admit_before_callback_and_release_without_rollback() {
    EDIT_CALLS.set(0);
    let cancel = CancellationToken::default();
    let file = SourceFile::new(URI, SOURCE);
    let (provider, field) = provider(file.module_identity());
    let (engine, player) = install(&provider, &field, &cancel);
    let draft = miri_fixture(
        "host-loans.kbc",
        option_env!("KAGARI_MIRI_HOST_LOANS"),
        || compile_fixture(file, Some(&provider), &[], &cancel),
        &cancel,
    );
    let linked = engine
        .link_verified(stripped(draft, &cancel), &cancel)
        .unwrap();
    let adjust = linked.bind_export("adjust").unwrap();
    let check = linked.bind_export("check").unwrap();
    let mut vm = Vm::actor(
        Arc::new(SharedProgram::new(linked)),
        RuntimeLimits::default(),
    );
    let target = vm.insert_host(&player, 7_i32).unwrap();
    let source = vm.insert_host(&player, 3_i32).unwrap();
    let keep = vm.insert_host(&player, 23_i32).unwrap();
    let target_root = vm.host_root(target, player.ty()).unwrap();
    let source_root = vm.host_root(source, player.ty()).unwrap();
    let keep_root = vm.host_root(keep, player.ty()).unwrap();
    let readonly = vm.host_root(target.readonly(), player.ty()).unwrap();
    let args = |mode| {
        [
            Argument::Ref(&target_root),
            Argument::Ref(&source_root),
            Argument::Scalar(mode),
            Argument::Ref(&keep_root),
        ]
    };
    let hp = |vm: &mut Vm, expected: u64| {
        assert!(matches!(
            vm.run_named(&check, &[Argument::Ref(&target_root)], &cancel),
            Ok(Value::Scalar(value)) if value == expected + 17
        ));
    };

    let mut aliased = args(0);
    aliased[1] = Argument::Ref(&target_root);
    assert!(matches!(vm.run_named(&adjust, &aliased, &cancel),
        Err(error) if matches!(error.fault, Fault::Host(HostFault::BorrowConflict))));
    let mut restricted = args(0);
    restricted[0] = Argument::Ref(&readonly);
    assert!(matches!(vm.run_named(&adjust, &restricted, &cancel),
        Err(error) if matches!(error.fault, Fault::Host(HostFault::Readonly))));
    assert_eq!(EDIT_CALLS.get(), 0);
    hp(&mut vm, 7);

    assert!(matches!(
        vm.run_named(&adjust, &args(0), &cancel),
        Ok(Value::Scalar(23))
    ));
    hp(&mut vm, 10);
    assert!(matches!(vm.run_named(&adjust, &args(1), &cancel),
        Err(error) if matches!(error.fault, Fault::Native(NativeFault::Failed("edit rejected after mutation")))));
    hp(&mut vm, 13);
    let panic = catch_unwind(AssertUnwindSafe(|| {
        vm.run_named(&adjust, &args(2), &cancel)
    }))
    .err()
    .unwrap();
    assert_eq!(
        panic.downcast_ref::<&str>(),
        Some(&"edit panicked after mutation")
    );
    hp(&mut vm, 16);

    ISSUED.set(Some(target));
    assert!(matches!(vm.run_named(&adjust, &args(3), &cancel),
        Err(error) if matches!(error.fault, Fault::Host(HostFault::BorrowConflict))));
    hp(&mut vm, 19);
    let requested = CancellationToken::default();
    let Err(error) = vm.run_named(&adjust, &args(4), &requested) else {
        panic!("the edit must fail after its mutation");
    };
    assert!(requested.check().is_err());
    if EXECUTION_CANCELLATION {
        assert!(matches!(error.fault, Fault::Cancelled));
    } else {
        assert!(matches!(
            error.fault,
            Fault::Native(NativeFault::Failed("edit cancelled after mutation"))
        ));
    }
    hp(&mut vm, 22);

    let mut scoped_hp = 5_i32;
    assert!(matches!(
        vm.run_scoped_host(&player, &mut scoped_hp, &adjust, &args(0)[1..], &cancel),
        Ok(Value::Scalar(23))
    ));
    assert_eq!(scoped_hp, 8);
}

fn provider(identity: &ModuleIdentity) -> (ExecutableModule, HostFieldRef) {
    let player = Player::declaration();
    let field = HostFieldRef::new(player.child(DefinitionKind::Field, "hp", 0).unwrap()).unwrap();
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let host = Ty::host(player.clone());
    let native = |name, params: &[(&str, &Ty, HostPassingStyle)], result: Ty| {
        let id = binding_id(identity, name).unwrap();
        NativeDeclaration {
            declaration: id.clone(),
            function: FnDecl {
                signature: FnSignatureCore {
                    name: name.into(),
                    params: params
                        .iter()
                        .map(|(name, ty, _)| Param {
                            name: (*name).into(),
                            ty: (*ty).clone(),
                            mutable: false,
                        })
                        .collect(),
                    generic_params: vec![],
                    bounds: vec![],
                    return_type: result,
                },
                implementation: CallableImplementation::Native(id),
                method_policy: Default::default(),
                host_policy: Some(HostCallPolicy {
                    passing: params.iter().map(|(_, _, style)| *style).collect(),
                    effects: HostFunctionEffects {
                        may_trap: true,
                        may_allocate: name == "reentrant",
                        may_call_host_services: name == "reentrant",
                        may_mutate_host_state: name == "reentrant"
                            || params.iter().any(|(_, _, style)| *style == UniqueBorrow),
                        ..Default::default()
                    },
                }),
            },
            concrete_result: None,
            callable_requirements: vec![],
        }
    };
    (
        ExecutableModule {
            identity: identity.clone(),
            native_declarations: vec![
                native(
                    "choose",
                    &[
                        ("first", &host, Owned),
                        ("index", &i32_ty, Owned),
                        ("second", &host, Owned),
                    ],
                    host.clone(),
                ),
                native(
                    "observed",
                    &[
                        ("offset", &i32_ty, Owned),
                        ("left", &host, SharedBorrow),
                        ("right", &host, SharedBorrow),
                    ],
                    i32_ty.clone(),
                ),
                native(
                    "edit",
                    &[
                        ("target", &host, UniqueBorrow),
                        ("source", &host, SharedBorrow),
                        ("mode", &i32_ty, Owned),
                        ("keep", &host, Owned),
                    ],
                    host.clone(),
                ),
                native(
                    "reentrant",
                    &[("player", &host, SharedBorrow)],
                    i32_ty.clone(),
                ),
            ],
            native_storage: vec![],
            host_schemas: vec![TypeDeclaration {
                declaration: player,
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
                        ty: i32_ty,
                        visibility: Visibility::Public,
                        mutable: true,
                        host_policy: Some(HostFieldPolicy { readable: true }),
                    }],
                    variants: vec![],
                },
            }],
            host_fields: vec![field.clone()],
        },
        field,
    )
}
