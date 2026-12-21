use std::{fs, path::Path};

use crate::check_input;

pub(super) fn seed_inputs(target: &str) -> impl Iterator<Item = (String, Vec<u8>)> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("seeds")
        .join(target);
    let mut paths = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    paths.sort();
    assert!(!paths.is_empty(), "empty {target} seed inventory");
    paths.into_iter().map(|path| {
        eprintln!("replaying {}", path.display());
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        let bytes = fs::read(&path).unwrap();
        (name, bytes)
    })
}

#[test]
fn replay_syntax_seeds() {
    check_input(b"");
    check_input(include_bytes!(
        "../../crates/kagari-syntax/tests/fixtures/declarations/mixed.kgr"
    ));
    for (_, bytes) in seed_inputs("syntax") {
        check_input(&bytes);
    }
}

#[test]
fn replay_growth_and_coordinate_boundaries() {
    // Exercise both lexical offset widths and iterative/recursive tree growth
    // without storing large mechanically repeated corpus entries in Git.
    for text in [
        format!("/*{}*/\r\nfn f(){{1}}", "中😀".repeat(10_000)),
        format!("fn f(){{x{}}}", ".field".repeat(4096)),
        format!("fn f(){{{}x{}}}", "(".repeat(2000), ")".repeat(2000)),
    ] {
        check_input(text.as_bytes());
    }
    // Place multibyte text and token boundaries beside the exact narrow/wide
    // source-length transition, rather than only testing a much larger file.
    for length in [65_535, 65_536, 65_537] {
        let suffix = "中😀*/fn f(){x+x} //尾\r\n";
        let text = format!("/*{}{suffix}", " ".repeat(length - 2 - suffix.len()));
        assert_eq!(text.len(), length);
        check_input(text.as_bytes());
    }
}

#[cfg(feature = "metamorphic_jit")]
#[test]
fn typed_smith_v2_differential_sample() {
    use crate::differential;

    let mut bytes = [0u8; 64];
    for seed in 0u64..16 {
        let mut state = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        bytes[0] = 9;
        for chunk in bytes[1..].chunks_mut(8) {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            let raw = z.to_le_bytes();
            chunk.copy_from_slice(&raw[..chunk.len()]);
        }
        let cov = differential::check_input(&bytes, |_| {})
            .expect("typed-smith-v2 seed must produce a valid differential case");
        assert!(cov.vm_collections > 0, "seed {seed} should trigger VM GC");
    }
}

#[cfg(feature = "verification")]
#[test]
fn reload_stateful_and_soak_stress_sample() {
    use crate::reload_stress;

    let report = reload_stress::run_seed(0, 16, true);
    assert!(report.publishes > 0);
    assert!(report.gc_collections > 0);
    let soak = reload_stress::run_reload_soak(24);
    assert_eq!(soak.revisions, 24);
    assert_eq!(soak.futures_completed, 24);
    assert!(soak.gc_collections > 0);
}

#[cfg(feature = "verification")]
#[test]
fn async_cancellation_and_host_reentry_stress_sample() {
    use crate::async_reentry_stress;

    let report = async_reentry_stress::run_seed(0, true);
    assert!(report.tasks_completed > 0);
    assert!(report.tasks_cancelled > 0);
    assert!(report.reentry_calls > 0);
    assert!(report.gc_collections > 0);
}

#[cfg(feature = "verification")]
#[test]
fn jit_cliff_matrix_sample() {
    use crate::jit_cliff;

    // Seed 13 reverses the nested conditions under higher SSA pressure.
    for seed in [0, 13] {
        let report = jit_cliff::run_seed(seed);
        assert_eq!(report.pairs_checked, 54);
        assert_eq!(report.taken_checks, 12);
        assert!(report.inline_witnesses >= 2);
    }
}
