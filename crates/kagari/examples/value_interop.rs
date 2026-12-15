//! A derived request retains the identity of an opaque Native payload.
use kagari::{
    advanced::{CancellationToken, NativeRoot},
    prelude::{Engine, Executable, KagariType, KagariValue, NativeData, Root},
};

#[derive(Clone, Copy, Debug, NativeData, KagariType)]
#[kagari(path = "game::damage::Config")]
struct Config {
    multiplier: i32,
}

#[derive(KagariValue)]
struct Request {
    damage: i32,
    config: NativeRoot<Config>,
}

#[derive(Debug, PartialEq, KagariValue)]
#[kagari(name = "Damage")]
struct Response {
    amount: i32,
}

#[derive(Debug, PartialEq, KagariValue)]
enum Outcome {
    Empty,
    Applied(Response),
}

fn main() -> kagari::Result<()> {
    let engine = Engine::builder()
        .module("game::damage", |m| {
            m.native_type::<Config>("Config")?;
            m.method("Config", "multiplier", |config: &Config| config.multiplier)?;
            m.value_type::<Request>()?;
            m.value_type::<Outcome>()?;
            m.func("process", |damage: i32, multiplier: i32| {
                if damage == 0 {
                    Outcome::Empty
                } else {
                    Outcome::Applied(Response {
                        amount: damage * multiplier,
                    })
                }
            })
        })?
        .build()?;
    let bytes = engine.export_bytes(include_str!("value_interop/script.kgr"))?;
    let program = engine.load_bytes(&bytes)?;
    let run = program.bind::<(Request,), Root<Outcome>>("run")?;
    let mut actor = program.actor();
    let config = actor.root_native(Config { multiplier: 2 }, &CancellationToken::default())?;
    let output = actor.call(run, (Request { damage: 20, config },))?;
    let result = actor.read_root(&output)?;
    assert_eq!(result, Outcome::Applied(Response { amount: 40 }));
    println!("{result:?}");
    Ok(())
}
