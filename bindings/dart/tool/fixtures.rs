//! Independent bytecode oracle for source-free Dart tests. The C ABI loads but
//! does not emit .kbc files. Link this test tool against the workspace SDK.
use kagari::{
    Engine, ValType, Value,
    advanced::{DynamicHostField, DynamicHostMethod},
};
use std::{fs, path::Path};

fn emit(engine: Engine, name: &str) -> kagari::Result<()> {
    let dir = Path::new("target/ffi09/fixtures");
    fs::create_dir_all(dir)?;
    let text = fs::read_to_string(format!("crates/kagari-capi/tests/fixtures/{name}.kgr"))?;
    let bytes = engine.export_bytes(&text)?;
    engine.load_bytes(&bytes)?;
    fs::write(dir.join(format!("{name}.kbc")), bytes)?;
    Ok(())
}

fn main() -> kagari::Result<()> {
    emit(Engine::builder().build()?, "array")?;
    let callbacks = Engine::builder().module("game", |m| {
        let hook = ValType::callback(&[ValType::I32], &ValType::I32).unwrap();
        m.dynamic_func("visit", &[hook, ValType::I32], ValType::I32, |_, args| {
            Ok(args[1].clone())
        })
    })?;
    emit(callbacks.build()?, "callback")?;
    let pending = Engine::builder().module("game", |m| {
        for (name, ty) in [("request", ValType::I32), ("translate", ValType::String)] {
            m.dynamic_pending_func(name, &[ty.clone()], ty, |_, _, _| unreachable!())?;
        }
        Ok(())
    })?;
    emit(pending.build()?, "async")?;
    let hosts = Engine::builder().module("game", |m| {
        let hp = DynamicHostField::new("hp", ValType::I32, |v: &i32| Ok(Value::I32(*v)))
            .with_setter(|_, value| {
                Ok(move |v: &mut i32| {
                    let Value::I32(n) = value else { unreachable!() };
                    *v = n;
                })
            });
        m.dynamic_host_type("Actor", vec![hp])?;
        m.dynamic_host_type::<i32>("Meter", vec![])?;
        for name in ["Actor", "Meter"] {
            m.dynamic_host_method(
                name,
                "read",
                &[],
                ValType::I32,
                DynamicHostMethod::Shared(Box::new(|v: &i32, _| Ok(Value::I32(*v)))),
            )?;
        }
        m.dynamic_host_method(
            "Actor",
            "add",
            &[ValType::I32],
            ValType::Unit,
            DynamicHostMethod::Unique(Box::new(|v: &mut i32, args| {
                let Value::I32(n) = args[0] else {
                    unreachable!()
                };
                *v += n;
                Ok(Value::Unit)
            })),
        )?;
        let read = ValType::callback(&[], &ValType::I32).unwrap();
        m.dynamic_func("keep", &[read], ValType::Unit, |_, _| Ok(Value::Unit))
    })?;
    emit(hosts.build()?, "host")
}
