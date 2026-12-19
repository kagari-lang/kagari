//! One deterministic stream for ordinary cargo tests, continuous runs and replay.
use super::{CancellationToken, CompactArtifact, CompactProgram, VerifiedCompactProgram, load};
use fastrand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{from_slice, to_vec_pretty};
use std::{env, fs, path::PathBuf, sync::OnceLock};

mod history;
mod scalar;

#[derive(Debug, Deserialize, Serialize)]
struct Case {
    seed: u64,
    #[serde(flatten)]
    scenario: Scenario,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", deny_unknown_fields)]
enum Scenario {
    Scalar {
        initial: i16,
        wrapping: bool,
        steps: Vec<scalar::Branch>,
    },
    Reload {
        steps: Vec<history::Action>,
    },
}

impl Case {
    fn generate(seed: u64) -> Self {
        let mut rng = Rng::with_seed(seed);
        let scenario = match seed % 4 {
            3 => history::generate(&mut rng),
            mode => scalar::generate(&mut rng, mode),
        };
        Self { seed, scenario }
    }
}

fn save(name: &str, bytes: &[u8]) {
    if let Some(dir) = env::var_os("KAGARI_COMPACT_OUTPUT") {
        fs::write(PathBuf::from(dir).join("current").join(name), bytes).unwrap();
    }
}

fn package(input: CompactProgram, application: bool, cancel: &CancellationToken) -> Vec<u8> {
    let artifact =
        CompactArtifact::from_verified(VerifiedCompactProgram::new(input, cancel).unwrap(), cancel)
            .unwrap();
    let bytes = if application {
        artifact.to_application_bytes(cancel)
    } else {
        artifact.to_bytes(cancel)
    }
    .unwrap();
    let decoded = load(&bytes, cancel);
    let sent = artifact.program().program();
    assert_eq!(decoded.program().functions.len(), sent.functions.len());
    for (read, sent) in decoded.program().functions.iter().zip(&sent.functions) {
        assert_eq!(read.words, sent.words);
    }
    assert_eq!(decoded.program().overflow, sent.overflow);
    bytes
}

#[test]
fn compact_cases() {
    let cancel = CancellationToken::default();
    let versions = OnceLock::new();
    let replay = env::var_os("KAGARI_COMPACT_CASE");
    let first = env::var("KAGARI_COMPACT_SEED").map_or(0, |n| n.parse::<u64>().unwrap());
    let count = env::var("KAGARI_COMPACT_COUNT").map_or(8, |n| n.parse::<u64>().unwrap());
    assert!((1..=256).contains(&count));
    assert!(replay.is_none() || count == 1);
    let output = env::var_os("KAGARI_COMPACT_OUTPUT").map(|dir| PathBuf::from(dir).join("current"));
    for offset in 0..count {
        let case: Case = match &replay {
            Some(path) => from_slice(&fs::read(path).unwrap()).unwrap(),
            None => Case::generate(first.checked_add(offset).unwrap()),
        };
        assert_eq!(case.seed, first + offset);
        eprintln!("KAGARI-CASE {case:?}");
        if let Some(dir) = &output {
            fs::create_dir(dir).unwrap();
        }
        save("input.json", &to_vec_pretty(&case).unwrap());
        match case.scenario {
            Scenario::Scalar {
                initial,
                wrapping,
                steps,
            } => scalar::check(initial, wrapping, &steps, &cancel),
            Scenario::Reload { steps } => history::check(
                versions.get_or_init(|| history::versions(&cancel)),
                &steps,
                &cancel,
            ),
        }
        if let Some(dir) = &output {
            fs::remove_dir_all(dir).unwrap();
        }
    }
    println!("KAGARI-COMPACT {first} {count}");
}
