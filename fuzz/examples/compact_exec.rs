//! Replay one input in a standalone, source-free process.

use std::{env, fs, io, path::Path};

use kagari_syntax_fuzz::{
    compact_smith,
    execution::{Outcome, observation, replay_compact, replay_stripped},
};
use serde_json::Value;

fn main() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let input = args
        .next()
        .expect("compact_exec INPUT [--stripped | --no-watchdog] | --controls DIR");
    let option = args.next();
    let emit = |event| println!("{event}");
    if input == "--controls" {
        let dir = option.expect("compact_exec --controls DIR");
        compact_smith::check_controls(Some(Path::new(&dir)), emit)?;
        emit(observation(
            "controls",
            "source-free",
            "pass",
            "compact",
            Value::Null,
        ));
        return Ok(());
    }
    let data = fs::read(input)?;
    match option.as_ref().and_then(|value| value.to_str()) {
        Some("--stripped") => {
            let run = replay_stripped(&data, emit);
            let Outcome::Return(value) = run.outcome else {
                panic!("VERIFY execute stripped-result {:?}", run.outcome);
            };
            emit(observation(
                "result",
                "stripped-vm",
                "pass",
                "artifact",
                value,
            ));
        }
        Some("--no-watchdog") => {
            replay_compact(&data, false, emit, |_| {});
        }
        None => {
            replay_compact(&data, true, emit, |_| {});
        }
        Some(option) => panic!("unknown compact_exec option {option}"),
    }
    Ok(())
}
