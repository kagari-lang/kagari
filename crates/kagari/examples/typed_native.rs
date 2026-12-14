//! Borrow strings for one callback and return an owned pair through stripped KBC.
//! Optionally supply a dedicated declaration output directory for the editor.
use kagari::{Engine, Executable};
use std::env;

fn main() -> kagari::Result<()> {
    let engine = Engine::builder()
        .module("application::text", |module| {
            module.func("split_once", |text: &str, separator: &str| {
                text.split_once(separator)
                    .map(|(head, tail)| (head.to_owned(), tail.to_owned()))
            })
        })?
        .build()?;
    if let Some(output) = env::args_os().nth(1) {
        engine.export_declarations(output)?;
    }
    let bytes = engine.export_bytes(include_str!("typed_native/script.kgr"))?;
    let program = engine.load_bytes(&bytes)?;
    let split = program.bind::<(String,), Option<(String, String)>>("split_text")?;
    let mut actor = program.actor();
    for (input, expected) in [
        ("hello,雪,", Some(("hello".into(), "雪,".into()))),
        ("no separator", None),
    ] {
        let fields = actor.call(split, (input.to_owned(),))?;
        assert_eq!(fields, expected);
        println!("{fields:?}");
    }
    Ok(())
}
