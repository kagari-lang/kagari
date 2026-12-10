use std::num::NonZeroU64;

use kagari_runtime::compact::NativeFault;

use super::{State, most_significant_bit, unit_f64};

// Seed-zero vectors from the SplitMix64 and Xoshiro256++ references.
const WORDS: [u64; 8] = [
    0x5317_5d61_490b_23df,
    0x61da_6f3d_c380_d507,
    0x5c0f_df91_ec9a_7bfc,
    0x02ee_bf8c_3bbe_5e1a,
    0x7eca_04eb_af4a_5eea,
    0x0543_c377_57f0_8d9a,
    0xdb74_90c7_5ab5_026e,
    0xd873_43e6_464b_c959,
];

#[test]
fn seeded_words_and_projections_match_reference() {
    let mut rng = State::from_seed(0);
    assert_eq!(WORDS, [(); 8].map(|()| rng.next_u64()));
    assert_eq!(unit_f64(WORDS[0]).to_bits(), 0x3fd4_c5d7_5852_42c8);
    assert_eq!(unit_f64(0).to_bits(), 0);
    assert_eq!(unit_f64(u64::MAX).to_bits(), 0x3fef_ffff_ffff_ffff);
    assert!(!most_significant_bit(WORDS[0]));
    assert!(most_significant_bit(WORDS[6]));
}

#[test]
fn signed_ranges_reject_the_low_prefix_and_cover_the_widest_span() {
    let rng = State::from_seed(0);
    // This span rejects the first six seed-zero words; the seventh is accepted.
    let (mut next, result) = rng.range_i64(i64::MIN, 1, || Ok(())).unwrap();
    assert_eq!(result, -2_633_320_696_210_193_811);
    assert_eq!(next.next_u64(), WORDS[7]);

    // At the widest span the seventh word's unsigned offset exceeds i64::MAX.
    let mut rng = rng;
    for _ in 0..6 {
        rng.next_u64();
    }
    let (mut next, result) = rng.range_i64(i64::MIN, i64::MAX, || Ok(())).unwrap();
    assert_eq!(result, 6_590_051_340_644_581_998);
    assert_eq!(next.next_u64(), WORDS[7]);
}

#[test]
fn unsigned_sampling_accepts_a_word_equal_to_the_threshold() {
    // A bound of u64::MAX rejects only 0. This state emits precisely 1.
    let rng = State {
        words: [0, 0, 0, 1 << 41],
    };
    let (mut next, result) = rng.sample_below(NonZeroU64::MAX, || Ok(())).unwrap();
    assert_eq!(result, 1);
    assert_eq!(next.next_u64(), 0x0000_2200_0000_0001);
}

#[test]
fn invalid_and_interrupted_samples_leave_the_input_stream_unadvanced() {
    let mut rng = State::from_seed(0);
    for (min, max) in [(0, 0), (i64::MAX, i64::MIN)] {
        assert!(matches!(
            rng.range_i64(min, max, || panic!(
                "invalid range reached the sampling loop"
            )),
            Err(NativeFault::Failed("Rng range requires min < max"))
        ));
    }

    let mut polls = 0;
    let cancelled = rng.range_i64(i64::MIN, 1, || {
        polls += 1;
        if polls == 2 {
            Err(NativeFault::Failed("interrupted test sample"))
        } else {
            Ok(())
        }
    });
    assert_eq!(polls, 2);
    assert!(matches!(
        cancelled,
        Err(NativeFault::Failed("interrupted test sample"))
    ));
    assert_eq!(rng.next_u64(), WORDS[0]);
}
