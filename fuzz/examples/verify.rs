//! Deterministic controls and replay for the verification campaigns.

use std::{env, fs, io, path::Path};

use kagari::engine::{core_engine, with_jit};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::wire;
use kagari_syntax_fuzz::{
    check_input, compact_smith, differential,
    execution::{
        Outcome, Route, link, observation, replay_compact, required_jit_ineligible, reseal, run,
    },
    formatter, frontend, metamorphic,
    smith::{self, Expected},
};
use serde_json::{Value, json};

fn emit(event: Value) {
    println!("{event}");
}

fn write(root: Option<&Path>, name: &str, data: impl AsRef<[u8]>) -> io::Result<()> {
    if let Some(root) = root {
        let output = root.join(name);
        fs::create_dir_all(output.parent().expect("campaign directory"))?;
        fs::write(output, data)?;
    }
    Ok(())
}

fn fallback_control() {
    let cancel = CancellationToken::default();
    let source =
        include_str!("../../crates/kagari/tests/fixtures/embedding/jit/effectful-entry.kgr");
    let product = differential::compile(source, &cancel);
    assert!(
        matches!(link(reseal(&product, &cancel), Route::Jit, &cancel), Err(error) if required_jit_ineligible(&error)),
        "VERIFY controls differential-required-jit-fallback"
    );
    let program = with_jit(core_engine(&cancel).unwrap())
        .unwrap()
        .link(product, &cancel)
        .unwrap();
    let actual = run(&program, &cancel, None, false, false);
    assert_eq!(actual.outcome, Outcome::Return(json!({"i32": 1})));
    assert!(
        !actual.actual_native
            && actual.events["vm"].as_u64().unwrap() > 0
            && actual.events["jit"].as_u64().unwrap() > 0,
        "VERIFY controls differential-fallback-only"
    );
    emit(observation(
        "execute",
        "jit",
        "inconclusive",
        "fallback-control",
        actual.events,
    ));
}

fn controls(root: Option<&Path>) -> io::Result<()> {
    compact_smith::check_controls(root.map(|dir| dir.join("compact")).as_deref(), emit)?;
    let mut native = 0;
    let mut stress = 0;
    let mut seeded_stress = 0;
    let mut native_stress = 0;
    let mut mode_witness = false;
    for shape in 0..smith::VARIANTS {
        for flag in [0, 1] {
            let data = [shape, 5, 8, flag];
            write(root, &format!("differential/{shape}-{flag}"), data)?;
            let materialize = shape == 0 && flag == 0;
            if materialize {
                let Expected::I32(value) = smith::from_bytes(&data).unwrap().expected else {
                    panic!("VERIFY controls scalar recipe");
                };
                write(
                    root,
                    "materialized/scalar.json",
                    json!({"i32": value}).to_string(),
                )?;
            }
            let result = differential::replay_input(
                &data,
                emit,
                |source| {
                    if materialize {
                        write(root, "materialized/scalar.kgr", source)
                            .expect("write source control");
                    }
                },
                |artifact| {
                    if materialize {
                        write(root, "materialized/scalar.kapp", artifact)
                            .expect("write artifact control");
                    }
                },
            )
            .expect("valid recipe control");
            native += result.native;
            stress += result.vm_collections;
            seeded_stress += result.seeded_collections;
            native_stress += result.native_collections;
            mode_witness |=
                result.native == 2 && result.private_entries[1] > result.private_entries[0];
            if shape == 0 {
                assert_eq!(
                    result.native, 2,
                    "VERIFY controls differential-native-routes"
                );
            }
        }
    }
    assert!(native >= 2, "VERIFY controls differential-native");
    assert!(
        mode_witness,
        "VERIFY controls differential-optimization-mode"
    );
    assert!(
        stress > 0 && seeded_stress > 0 && native_stress > 0,
        "VERIFY controls gc-stress"
    );
    fallback_control();
    for family in 0..4 {
        let mut data = vec![family, 13, 3, 8, 254, 65];
        if family == 2 {
            data.resize(metamorphic::MAX_INPUT_BYTES, 252);
        }
        write(root, &format!("metamorphic_jit/{family}"), &data)?;
        metamorphic::check_input(&data, emit).expect("metamorphic control");
    }
    emit(observation(
        "controls",
        "verification",
        "pass",
        "coverage",
        json!({"native": native, "stress": stress, "seeded_stress": seeded_stress,
            "native_stress": native_stress, "optimization_mode_witness": mode_witness}),
    ));
    Ok(())
}

fn main() -> io::Result<()> {
    let mut args = env::args();
    let target = args
        .nth(1)
        .expect("verify controls [SEED_DIR] | TARGET INPUT [MATERIALIZED_DIR]");
    let path = args.next();
    if target == "controls" {
        return controls(path.as_deref().map(Path::new));
    }
    let data = fs::read(path.expect("input path"))?;
    let output = args.next();
    let output = output.as_deref().map(Path::new);
    match target.as_str() {
        "compact" => {
            replay_compact(&data, true, emit, |decoded| {
                if output.is_some() {
                    let bytes = wire::encode(decoded, &CancellationToken::default())
                        .expect("encode decoded input for replay");
                    write(output, "input.kbc", bytes).expect("write materialized Compact input");
                }
            });
        }
        "differential" => {
            differential::replay_input(
                &data,
                emit,
                |source| write(output, "input.kgr", source).expect("write materialized source"),
                |artifact| {
                    write(output, "input.kapp", artifact).expect("write materialized artifact")
                },
            );
        }
        "metamorphic_jit" => {
            metamorphic::replay_input(&data, emit, |size, base, changed| {
                write(output, &format!("{size}/baseline.kgr"), base)
                    .expect("write baseline source");
                write(output, &format!("{size}/transformed.kgr"), changed)
                    .expect("write transformed source");
            });
        }
        "syntax" => {
            check_input(&data);
            let parsed = data.len() <= 128 * 1024 && str::from_utf8(&data).is_ok();
            emit(observation(
                "syntax",
                "source",
                if parsed { "pass" } else { "skipped" },
                "parser",
                Value::Null,
            ));
        }
        "formatter" => {
            let result = formatter::check_input(&data);
            emit(observation(
                "formatter",
                "source",
                "completed",
                "formatter",
                json!(format!("{result:?}")),
            ));
        }
        "frontend" => {
            let result = frontend::check_input(&data);
            emit(observation(
                "frontend",
                "source",
                "completed",
                "frontend",
                json!(format!("{result:?}")),
            ));
        }
        _ => panic!("unknown verification target {target}"),
    }
    Ok(())
}
