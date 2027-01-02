//! Explicit Host declarations can share a payload, never authority.
#![cfg(feature = "source")]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use kagari::{
    Engine, Error, NativeFault, RuntimeErrorKind, ValType, Value,
    advanced::{CancellationToken, DynamicHostField, DynamicHostMethod, HostError},
};

const SOURCE: &str = include_str!("fixtures/sdk/dynamic-host.kgr");

#[derive(Default)]
struct Object {
    hp: i32,
    commits: usize,
    drops: Arc<AtomicUsize>,
    panic_on_drop: bool,
}

impl Drop for Object {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::Relaxed);
        assert!(!self.panic_on_drop, "payload teardown probe");
    }
}

fn engine(cancel: CancellationToken) -> kagari::Result<Engine> {
    Engine::builder()
        .module("game", |m| {
            let hp = DynamicHostField::new("hp", ValType::I32, |value: &Object| {
                Ok(Value::I32(value.hp))
            })
            .with_setter(move |_, next| {
                let Value::I32(hp) = next else {
                    panic!("wrong carrier")
                };
                if hp < 0 {
                    return Err(HostError::new("negative hp"));
                }
                if hp == 99 {
                    cancel.cancel();
                }
                Ok(move |value: &mut Object| {
                    value.hp = hp;
                    value.commits += 1;
                })
            });
            m.dynamic_host_type("Actor", vec![hp])?;
            m.dynamic_host_type::<Object>("Meter", vec![])?;
            for (name, offset) in [("Actor", 0), ("Meter", 100)] {
                m.dynamic_host_method(
                    name,
                    "read",
                    &[],
                    ValType::I32,
                    DynamicHostMethod::Shared(Box::new(move |value: &Object, _| {
                        Ok(Value::I32(value.hp + offset))
                    })),
                )?;
            }
            m.dynamic_host_method(
                "Actor",
                "add",
                &[ValType::I32],
                ValType::Unit,
                DynamicHostMethod::Unique(Box::new(|value: &mut Object, args| {
                    let [Value::I32(amount)] = args else {
                        return Err(NativeFault::Failed("wrong arguments"));
                    };
                    value.hp += amount;
                    Ok(Value::Unit)
                })),
            )
        })?
        .build()
}

#[test]
fn a_matching_receiver_name_does_not_authorize_a_different_payload() -> kagari::Result<()> {
    let builder = Engine::builder().module("game", |m| {
        let invalid = DynamicHostField::new("hp", ValType::Unit, |_: &Object| Ok(Value::Unit));
        assert!(matches!(
            m.dynamic_host_type("Actor", vec![invalid]),
            Err(Error::Configuration(_))
        ));
        m.dynamic_host_type::<Object>("Actor", vec![])?;
        m.dynamic_host_method(
            "Actor",
            "read",
            &[],
            ValType::I32,
            DynamicHostMethod::Shared(Box::new(|value: &i32, _| Ok(Value::I32(*value)))),
        )
    })?;
    assert!(matches!(builder.build(), Err(Error::Installation(_))));
    Ok(())
}

#[test]
fn registrations_and_scoped_bindings_follow_compatible_reload() -> kagari::Result<()> {
    let cancel = CancellationToken::default();
    let program = engine(cancel.clone())?.compile(SOURCE)?;
    let id = program.dynamic_host_type::<Object>("game::Actor")?;
    let update = program.function("update")?;
    let mut live = program.actor();
    let mut fixed = program.fixed_actor();
    let handle = live.register_dynamic_host(&id, Object::default())?;
    let root = Value::Host(live.root_dynamic_host(&handle)?);
    program.reload_source(&SOURCE.replace("owner.add(2)", "owner.add(4)"))?;
    assert!(matches!(
        live.call_dynamic(&update, &[root, Value::I32(5)])?,
        Value::I32(9)
    ));
    let mut lent = Object::default();
    assert!(matches!(
        live.call_dynamic_scoped(&update, &id, &mut lent, &[Value::I32(5)], &cancel)?,
        Value::I32(9)
    ));
    assert!(matches!(
        fixed.call_dynamic_scoped(&update, &id, &mut lent, &[Value::I32(5)], &cancel)?,
        Value::I32(7)
    ));
    live.remove_dynamic_host(&handle)?;
    Ok(())
}

#[test]
fn installation_actor_generation_and_proxy_lifetimes() -> kagari::Result<()> {
    let engine = engine(CancellationToken::default())?;
    let bytes = engine.export_bytes(SOURCE)?;
    let program = engine.load_bytes(&bytes)?;
    let foreign = engine.load_bytes(&bytes)?;
    let id = program.dynamic_host_type::<Object>("game::Actor")?;
    let meter = program.dynamic_host_type::<Object>("game::Meter")?;
    assert_ne!(id.ty(), meter.ty());
    assert!(program.dynamic_host_type::<u32>("game::Actor").is_err());
    assert!(
        program
            .dynamic_host_type::<Object>("game::Unknown")
            .is_err()
    );
    assert!(
        matches!(foreign.actor().register_dynamic_host(&id, Object::default()), Err(e) if e.kind() == RuntimeErrorKind::StaleHandle)
    );
    let mut vm = program.actor();
    let mut peer = program.fixed_actor();
    let drops = Arc::new(AtomicUsize::new(0));
    let payload = Object {
        drops: drops.clone(),
        ..Object::default()
    };
    let handle = vm.register_dynamic_host(&id, payload)?;
    drop(vm.root_dynamic_host(&handle)?);
    assert_eq!(drops.load(Ordering::Relaxed), 0);
    assert_eq!(
        peer.root_dynamic_host(&handle).unwrap_err().kind(),
        RuntimeErrorKind::InvalidHandle
    );
    assert_eq!(
        peer.remove_dynamic_host(&handle).unwrap_err().kind(),
        RuntimeErrorKind::InvalidHandle
    );
    let root = Value::Host(vm.root_dynamic_host(&handle)?);
    let pair = program.function("pair")?;
    let alias = vm.call_dynamic(&pair, &[root.clone(), root.clone()])?;
    let read = program.function("read")?;
    assert!(matches!(
        vm.call_dynamic(&read, std::slice::from_ref(&alias))?,
        Value::I32(1)
    ));
    assert_eq!(
        peer.call_dynamic(&read, std::slice::from_ref(&alias))
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::StaleHandle
    );
    let other = program.function("other")?;
    assert!(matches!(
        vm.call_dynamic(&other, &[root]).unwrap_err().kind(),
        RuntimeErrorKind::ArgumentTypeMismatch { index: 0, .. }
    ));
    vm.remove_dynamic_host(&handle)?;
    assert_eq!(drops.load(Ordering::Relaxed), 1);
    let replacement = vm.register_dynamic_host(&meter, Object::default())?;
    assert_eq!(
        vm.remove_dynamic_host(&handle).unwrap_err().kind(),
        RuntimeErrorKind::InvalidHandle
    );
    assert_eq!(
        vm.call_dynamic(&read, &[alias]).unwrap_err().kind(),
        RuntimeErrorKind::InvalidHandle
    );
    let proxy = Value::Host(vm.root_dynamic_host(&replacement)?);
    assert!(matches!(
        vm.call_dynamic(&other, &[proxy])?,
        Value::I32(100)
    ));
    for _ in 0..2 {
        let payload = Object {
            drops: drops.clone(),
            panic_on_drop: true,
            ..Object::default()
        };
        vm.register_dynamic_host(&id, payload)?;
    }
    drop(vm);
    assert_eq!(drops.load(Ordering::Relaxed), 3);
    Ok(())
}

#[test]
fn scoped_writes_and_escape_checks_release_the_loan() -> kagari::Result<()> {
    let cancel = CancellationToken::default();
    let program = engine(cancel.clone())?.compile(SOURCE)?;
    let id = program.dynamic_host_type::<Object>("game::Actor")?;
    let meter = program.dynamic_host_type::<Object>("game::Meter")?;
    let mut vm = program.actor();
    let mut object = Object::default();
    let update = program.function("update")?;
    let ordinary = CancellationToken::default();
    assert!(matches!(
        vm.call_dynamic_scoped(&update, &meter, &mut object, &[Value::I32(8)], &ordinary)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::ArgumentTypeMismatch { index: 0, .. }
    ));
    assert!(matches!(
        vm.call_dynamic_scoped(&update, &id, &mut object, &[Value::I32(8)], &ordinary)?,
        Value::I32(10)
    ));
    let failed = vm
        .call_dynamic_scoped(&update, &id, &mut object, &[Value::I32(-1)], &ordinary)
        .unwrap_err();
    assert_eq!(failed.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(failed.to_string().contains("negative hp"));
    #[cfg(feature = "cancellation")]
    assert_eq!(
        vm.call_dynamic_scoped(&update, &id, &mut object, &[Value::I32(99)], &cancel)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::Cancelled
    );
    assert_eq!((object.hp, object.commits), (10, 1));
    for name in ["escape", "capture", "suspend"] {
        let err = vm
            .call_dynamic_scoped(&program.function(name)?, &id, &mut object, &[], &ordinary)
            .unwrap_err();
        assert_eq!(
            err.kind(),
            RuntimeErrorKind::HostCallFailure,
            "{name}: {err}"
        );
        assert!(
            err.to_string().contains("scoped Host capability"),
            "{name}: {err}"
        );
    }
    let store = vm
        .call_dynamic_scoped(
            &program.function("store")?,
            &id,
            &mut object,
            &[],
            &ordinary,
        )
        .unwrap_err();
    assert!(
        store
            .to_string()
            .contains("direct Host capabilities cannot enter ordinary script storage"),
        "{store}"
    );
    assert_eq!(
        vm.call_dynamic_scoped(
            &program.function("trap")?,
            &id,
            &mut object,
            &[Value::I32(0)],
            &ordinary
        )
        .unwrap_err()
        .kind(),
        RuntimeErrorKind::ScriptTrap
    );
    assert!(matches!(
        vm.call_dynamic_scoped(&program.function("read")?, &id, &mut object, &[], &ordinary)?,
        Value::I32(11)
    ));
    assert_eq!(object.drops.load(Ordering::Relaxed), 0);
    Ok(())
}
