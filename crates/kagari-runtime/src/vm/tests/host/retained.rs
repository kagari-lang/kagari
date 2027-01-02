use std::{
    slice,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::wire;
use kagari_derive::{HostType, KagariValue, NativeType};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation,
        executable::ExecutableModule,
        host::{HostPassingStyle, host_value_policy},
        native::NativeStorageLayout,
    },
    jit::{CallSite, CallTarget, JitBody, JitImage, JitInstruction, JitTargets, NativeEffect},
    native_import::binding_id,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::Ty,
};
use rstest::rstest;

#[cfg(feature = "gc-stress")]
use crate::compact::gc_stress::Schedule;
#[cfg(feature = "serde")]
use crate::vm::conversion::serde::SerdeRecord;
use crate::{
    api::{
        compact_fixture::{compile_fixture, stripped_product},
        engine::registration::{HostPackage, InstallError},
        runtime::conversion::CallArgument,
        value::{CallbackRoot, HostRoot, NativeRoot},
    },
    code::tests::projection::ProjectionOnly,
    compact::jit::{JitMode, JitPreparation, JitPreparationError},
    host::{HostFault, HostType},
    native::{
        binding::{Managed, NativeFault, NativeLinkFault, NativeRef},
        bundled::CompactProviders,
        provider::{Callback, Context, IntoCallback, ProviderIndex, RecordContract},
    },
    vm::{
        Fault, RuntimeLimits,
        conversion::named::{NamedRecord, RecordSchema},
        native::NativeCtx,
        tests::function,
    },
};

use super::AuthoredHost;

#[derive(HostType)]
struct Player {
    hp: i32,
}

#[derive(HostType)]
#[kagari(name = "Player")]
struct OtherPlayer {
    hp: i32,
}

#[derive(Clone, Copy, Debug, NativeType)]
struct Score(i32);

type Apply = CallbackRoot<(HostRoot<Player>, NativeRoot<Score>), i32>;
type Fetch = CallbackRoot<(), HostRoot<Player>>;

fn register<'call>(
    cx: &mut NativeCtx<'call, '_>,
    first: i32,
    apply: Apply,
    score: NativeRef<'call, Managed<Score>>,
    fetch: Fetch,
) -> Result<(), NativeFault> {
    let player = cx.call_callback(&fetch, ())?;
    let rooted = NativeRoot::new(cx.root_argument(&score)?);
    let result = cx.call_callback(&apply, (&player, &rooted))?;
    cx.borrow_mut(&score)?.0 += first + result;
    *cx.actor_data_mut::<Option<(Apply, Fetch)>>()? = Some((apply, fetch));
    Ok(())
}

fn prepare<A>(index: &ProviderIndex, f: impl IntoCallback<Context, A>) -> Callback {
    f.prepare(index).unwrap()
}

fn provider(owner: ModuleIdentity) -> (ExecutableModule, Callback) {
    let mut module = AuthoredHost::provider(owner);
    let score = DefinitionId::root(module.identity.clone())
        .unwrap()
        .child(DefinitionKind::NativeType, "Score", 0)
        .unwrap();
    let mut index = ProviderIndex::default();
    index
        .insert_host::<Player>(module.host_fields[0].owner())
        .unwrap();
    index.insert_native::<Score>(&score).unwrap();
    let callback = prepare(&index, register);
    assert_eq!(callback.values.storage.len(), 2);
    let policy = host_value_policy(vec![HostPassingStyle::Owned; 4]);
    assert_eq!(callback.host_policy(), Some(&policy));
    let id = binding_id(&module.identity, "register").unwrap();
    let params = ["first", "apply", "score", "fetch"]
        .into_iter()
        .zip(&callback.signature().params)
        .map(|(name, ty)| Param {
            name: name.into(),
            ty: ty.clone(),
            mutable: false,
        })
        .collect();
    module.native_declarations.push(NativeDeclaration {
        declaration: id.clone(),
        function: FnDecl {
            signature: FnSignatureCore {
                name: "register".into(),
                params,
                return_type: Ty::builtin(BuiltinType::Unit),
                generic_params: vec![],
                bounds: vec![],
            },
            implementation: CallableImplementation::Native(id),
            method_policy: Default::default(),
            host_policy: Some(policy),
        },
        callable_requirements: vec![],
        concrete_result: None,
    });
    module.native_storage.push(TypeDeclaration {
        declaration: score,
        definition: TypeDef {
            name: "Score".into(),
            kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        },
    });
    (module, callback)
}

#[derive(KagariValue)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
struct Points {
    value: i32,
}

#[derive(KagariValue)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[kagari(name = "Points")]
struct OtherPoints {
    value: i32,
}

#[derive(KagariValue)]
#[kagari(value_struct, name = "Points")]
struct ValuePoints {
    value: i32,
}

struct PointsSchema;

impl RecordSchema for PointsSchema {
    fn declaration() -> DefinitionId {
        DefinitionId::root(ModuleIdentity::root("hooks"))
            .unwrap()
            .child(DefinitionKind::Struct, "Points", 0)
            .unwrap()
    }
}

struct OtherSchema;

impl RecordSchema for OtherSchema {
    fn declaration() -> DefinitionId {
        PointsSchema::declaration()
    }
}

type FetchPoints<T> = CallbackRoot<(HostRoot<Player>,), T>;
type Submit<T> = CallbackRoot<(Vec<Option<T>>,), ()>;

fn register_record<T>(_: &mut NativeCtx<'_, '_>, _: T) {}

fn install_record_callback(
    callback: Callback,
    record_first: bool,
    bind: impl FnOnce(&mut HostPackage<'_>) -> Result<(), InstallError>,
) -> Result<(), InstallError> {
    let (mut module, _) = provider(ModuleIdentity::root("hooks"));
    let decl = &mut module.native_declarations[0];
    decl.function.signature.params.truncate(1);
    decl.function.signature.params[0].ty = callback.signature().params[0].clone();
    decl.function.host_policy = callback.host_policy().cloned();
    HostPackage::install(
        slice::from_ref(&module),
        &CancellationToken::default(),
        |package| {
            package.bind_sdk_host_fields(module.host_fields[0].owner(), Player::host_fields())?;
            package.bind_native_storage::<Score>(&module.native_storage[0].declaration)?;
            let id = &module.native_declarations[0].declaration;
            if record_first {
                bind(package)?;
                package.bind_callback(id, callback)
            } else {
                package.bind_callback(id, callback)?;
                bind(package)
            }
        },
    )
    .map(|_| ())
}

#[test]
fn retained_callback_requires_installed_record_identity() {
    let (module, _) = provider(ModuleIdentity::root("hooks"));
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    let player = module.host_fields[0].owner();
    let mut index = ProviderIndex::default();
    let mut foreign = ProviderIndex::default();
    let record = RecordContract::prepare::<Points>(&root, &index).unwrap();
    let other = RecordContract::prepare::<OtherPoints>(&root, &foreign).unwrap();
    assert_ne!(record.carrier, other.carrier);
    assert!(
        record
            .declarations()
            .map(|(id, _, def)| (id, def))
            .eq(other.declarations().map(|(id, _, def)| (id, def)))
    );
    index.insert(&record).unwrap();
    foreign.insert(&other).unwrap();
    index.insert_host::<Player>(player).unwrap();
    foreign.insert_host::<Player>(player).unwrap();

    for record_first in [false, true] {
        for (valid, wrong) in [
            (
                prepare(&index, register_record::<FetchPoints<Points>>),
                prepare(&foreign, register_record::<FetchPoints<OtherPoints>>),
            ),
            (
                prepare(&index, register_record::<Submit<Points>>),
                prepare(&foreign, register_record::<Submit<OtherPoints>>),
            ),
        ] {
            assert_eq!(valid.signature(), wrong.signature());
            let install = |callback| {
                install_record_callback(callback, record_first, |package| {
                    package.bind_record_contract(RecordContract::prepare::<Points>(&root, &index)?)
                })
            };
            install(valid).unwrap();
            assert!(matches!(
                install(wrong),
                Err(InstallError::RecordSchema(id)) if id == record.root
            ));
        }
    }
}

fn install_wrapped<T: 'static>(
    record_first: bool,
    bind: impl FnOnce(&mut HostPackage<'_>) -> Result<(), InstallError>,
) -> Result<(), InstallError>
where
    Vec<Option<T>>: CallArgument,
{
    let callback = prepare(&ProviderIndex::default(), register_record::<Submit<T>>);
    install_record_callback(callback, record_first, bind)
}

fn manual_points(package: &mut HostPackage<'_>) -> Result<(), InstallError> {
    let declaration = PointsSchema::declaration();
    let contract = RecordContract::prepare::<Points>(
        declaration.parent().unwrap(),
        &ProviderIndex::default(),
    )?;
    let definition = contract.declarations().next().unwrap().2.clone();
    package.bind_record::<PointsSchema>(TypeDeclaration {
        declaration,
        definition,
    })
}

fn derived_points(package: &mut HostPackage<'_>) -> Result<(), InstallError> {
    package.bind_derived_record::<PointsSchema, Points>()
}

#[track_caller]
fn rejects_points(result: Result<(), InstallError>) {
    assert!(
        matches!(result, Err(InstallError::RecordSchema(ref id)) if *id == PointsSchema::declaration()),
        "{result:?}"
    );
}

#[rstest]
fn retained_named_record_requires_marker_or_derived_data_and_exact_kind(
    #[values(false, true)] record_first: bool,
) {
    install_wrapped::<NamedRecord<PointsSchema, OtherPoints>>(record_first, manual_points).unwrap();
    install_wrapped::<NamedRecord<PointsSchema, OtherPoints>>(record_first, derived_points)
        .unwrap();
    install_wrapped::<NamedRecord<OtherSchema, Points>>(record_first, derived_points).unwrap();
    rejects_points(install_wrapped::<NamedRecord<OtherSchema, Points>>(
        record_first,
        manual_points,
    ));
    rejects_points(install_wrapped::<NamedRecord<OtherSchema, OtherPoints>>(
        record_first,
        derived_points,
    ));
    rejects_points(install_wrapped::<NamedRecord<PointsSchema, ValuePoints>>(
        record_first,
        derived_points,
    ));
    rejects_points(install_wrapped::<NamedRecord<PointsSchema, Points>>(
        record_first,
        |_| Ok(()),
    ));
}

#[cfg(feature = "serde")]
#[rstest]
fn retained_serde_record_requires_marker_even_for_matching_derived_data(
    #[values(false, true)] record_first: bool,
) {
    install_wrapped::<SerdeRecord<PointsSchema, OtherPoints>>(record_first, manual_points).unwrap();
    install_wrapped::<SerdeRecord<PointsSchema, OtherPoints>>(record_first, derived_points)
        .unwrap();
    rejects_points(install_wrapped::<SerdeRecord<OtherSchema, Points>>(
        record_first,
        derived_points,
    ));
    rejects_points(install_wrapped::<SerdeRecord<PointsSchema, Points>>(
        record_first,
        |package| package.bind_derived_record::<PointsSchema, ValuePoints>(),
    ));
}

#[test]
fn same_signature_does_not_substitute_host_or_native_payload_evidence() {
    let cancel = CancellationToken::default();
    let (module, callback) = provider(ModuleIdentity::root("hooks"));
    let player = module.host_fields[0].owner();
    let score = &module.native_storage[0].declaration;
    let id = &module.native_declarations[0].declaration;
    let mut other = ProviderIndex::default();
    other.insert_host::<Player>(player).unwrap();
    other.insert_host::<OtherPlayer>(player).unwrap();
    other.insert_native::<Score>(score).unwrap();
    let wrong_input = prepare(
        &other,
        |_: &mut NativeCtx<'_, '_>,
         _: i32,
         _: CallbackRoot<(HostRoot<OtherPlayer>, NativeRoot<Score>), i32>,
         _: NativeRef<'_, Managed<Score>>,
         _: Fetch| (),
    );
    let wrong_result = prepare(
        &other,
        |_: &mut NativeCtx<'_, '_>,
         _: i32,
         _: Apply,
         _: NativeRef<'_, Managed<Score>>,
         _: CallbackRoot<(), HostRoot<OtherPlayer>>| (),
    );
    let low_level = HostPackage::install(slice::from_ref(&module), &cancel, |package| {
        package.bind_derived::<Player>(player)?;
        package.bind_native_storage::<Score>(score)?;
        package.bind_callback(id, prepare(&other, register))
    });
    assert!(matches!(
        low_level,
        Err(InstallError::Host {
            source: HostFault::MissingSchema,
            ..
        })
    ));
    HostPackage::install(slice::from_ref(&module), &cancel, |package| {
        package.bind_sdk_host_fields(player, Player::host_fields())?;
        let missing = prepare(&other, register);
        assert!(matches!(
            package.bind_callback(id, missing),
            Err(InstallError::Native {
                source: NativeLinkFault::Mismatch,
                ..
            })
        ));
        package.bind_native_storage::<Score>(score)?;
        for wrong in [wrong_input, wrong_result] {
            assert_eq!(callback.signature(), wrong.signature());
            assert!(matches!(
                package.bind_callback(id, wrong),
                Err(InstallError::Host {
                    source: HostFault::WrongRustType,
                    ..
                })
            ));
        }
        package.bind_callback(id, callback)
    })
    .unwrap();
}

struct CheckBarrier {
    install: usize,
    checked: AtomicBool,
}

// SAFETY: projection only, delegated to a backend with no executable entries.
unsafe impl JitPreparation for CheckBarrier {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        targets: JitTargets,
        cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        let body = bodies[self.install].as_ref().unwrap();
        let effects: Vec<_> = body
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .filter(|op| {
                matches!(
                    op,
                    JitInstruction::Call(CallSite {
                        target: CallTarget::Native(_),
                        ..
                    })
                )
            })
            .map(JitInstruction::effect)
            .collect();
        assert_eq!(effects, [NativeEffect::Runtime]);
        self.checked.store(true, Ordering::Relaxed);
        ProjectionOnly::default().prepare(bodies, targets, cancel)
    }
}

#[test]
fn host_callback_transfer_rechecks_revocation_at_ingress_and_return() {
    let cancel = CancellationToken::default();
    let file = SourceFile::new(
        "host-callback.kgr",
        include_str!("../../../../tests/fixtures/providers/host-callback.kgr"),
    );
    let (module, callback) = provider(file.module_identity().clone());
    let draft = compile_fixture(file, Some(&module), &[], &cancel);
    let bytes = wire::encode(&draft, &cancel).unwrap();
    let product = stripped_product(wire::decode(&bytes, &cancel).unwrap(), &cancel);
    let install = function(&product, "install").0.index();
    let (engine, ()) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        slice::from_ref(&module),
        &cancel,
        |package| {
            package.bind_sdk_host_fields(module.host_fields[0].owner(), Player::host_fields())?;
            package.bind_native_storage::<Score>(&module.native_storage[0].declaration)?;
            package.bind_callback(&module.native_declarations[0].declaration, callback)
        },
    )
    .unwrap();
    let barrier = Arc::new(CheckBarrier {
        install,
        checked: AtomicBool::new(false),
    });
    let program = engine
        .with_jit(JitMode::Eager, barrier.clone())
        .link(product, &cancel)
        .unwrap()
        .into_shared();
    assert!(barrier.checked.load(Ordering::Relaxed));
    let install = program
        .bind::<(HostRoot<Player>, NativeRoot<Score>), ()>("install")
        .unwrap();
    let mut actor = program.runtime_with_data(RuntimeLimits::default(), None::<(Apply, Fetch)>);
    #[cfg(feature = "gc-stress")]
    actor.set_gc_stress(Schedule::Every(1.try_into().unwrap()));
    let capture = actor.register_host(Player { hp: 10 }).unwrap();
    let score = actor.root_native(Score(24)).unwrap();
    let player = actor.root_host(&capture).unwrap();
    actor.call(install, (&player, &score)).unwrap();
    assert_eq!(actor.read_native(&score, |s| s.0).unwrap(), 42);
    drop(player);
    actor.collect_idle().unwrap();
    let (apply, fetch) = actor
        .actor_data::<Option<(Apply, Fetch)>>()
        .unwrap()
        .clone()
        .unwrap();
    let live = actor.call_callback(&fetch, ()).unwrap();
    assert_eq!(actor.call_callback(&apply, (&live, &score)).unwrap(), 12);
    let other = actor.register_host(Player { hp: 80 }).unwrap();
    let stale = actor.root_host(&other).unwrap();
    actor.remove_host(&other).unwrap();
    let replacement = actor.register_host(Player { hp: 90 }).unwrap();
    // The script ignores the input; only entry validation can prevent its effect.
    let error = actor.call_callback(&apply, (&stale, &score)).unwrap_err();
    assert!(matches!(error.fault, Fault::Host(HostFault::StaleHandle)));
    assert_eq!(actor.read_host(&capture, |p| p.hp).unwrap(), 12);
    actor.remove_host(&capture).unwrap();
    let new_capture = actor.register_host(Player { hp: 100 }).unwrap();
    assert!(
        matches!(actor.call_callback(&fetch, ()), Err(error) if matches!(error.fault, Fault::Host(HostFault::StaleHandle)))
    );
    assert_eq!(actor.read_host(&replacement, |p| p.hp).unwrap(), 90);
    assert_eq!(actor.read_host(&new_capture, |p| p.hp).unwrap(), 100);
    #[cfg(feature = "gc-stress")]
    assert!(actor.gc_stress_statistics().unwrap().completed > 0);
}
