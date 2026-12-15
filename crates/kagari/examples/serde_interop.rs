//! Transport independently authorized DTOs using Serde field and variant names.
use kagari::prelude::{Engine, Executable, KagariSchema};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, KagariSchema)]
#[serde(rename = "DamageRequest", rename_all = "camelCase")]
struct Request {
    target_id: i64,
    damage: i32,
}

#[derive(Debug, PartialEq, Serialize, Deserialize, KagariSchema)]
enum DamageResult {
    Applied(i64, i32),
    Rejected(String),
}

fn main() -> kagari::Result<()> {
    let engine = Engine::builder()
        .module("game::serde", |m| {
            m.value_type::<Request>()?;
            m.value_type::<DamageResult>()?;
            m.func("process", |request: Request| {
                if request.damage < 0 {
                    DamageResult::Rejected("negative damage".into())
                } else {
                    DamageResult::Applied(request.target_id, request.damage)
                }
            })
        })?
        .build()?;
    let bytes = engine.export_bytes(include_str!("serde_interop/script.kgr"))?;
    let program = engine.load_bytes(&bytes)?;
    let run = program.bind::<(Request,), DamageResult>("run")?;
    let mut actor = program.actor();
    for (damage, expected) in [
        (20, DamageResult::Applied(7, 20)),
        (-1, DamageResult::Rejected("negative damage".into())),
    ] {
        let request = Request {
            target_id: 7,
            damage,
        };
        let result = actor.call(run, (request,))?;
        assert_eq!(result, expected);
        println!("{result:?}");
    }
    Ok(())
}
