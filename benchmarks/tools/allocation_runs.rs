//! Isolate slot selection and preflight ordering. No Kagari dependency or real GC.
use std::{hint::black_box, time::Instant};

const PAGE: usize = 4096;
const HEADER: usize = 128;
const DATA: usize = PAGE - HEADER;
const WORD: usize = u64::BITS as usize;
const STRIDE: usize = 48;
const SLOTS: usize = DATA / STRIDE;
const PAGES: usize = 4096;
const SENTINEL: u64 = u64::MAX;

fn low(n: usize) -> u64 {
    u64::MAX.checked_shl(n as u32).map_or(u64::MAX, |x| !x)
}

trait Window: Sized {
    fn open(free: u64, stride: usize) -> Self;

    fn pop(&mut self, stride: usize) -> Option<usize>;

    #[cfg(test)]
    fn publish(&self, stride: usize) -> u64;
}

#[derive(Clone, Copy)]
struct Bits(u64);

impl Window for Bits {
    fn open(free: u64, _: usize) -> Self {
        Self(free)
    }

    fn pop(&mut self, stride: usize) -> Option<usize> {
        if self.0 == 0 {
            return None;
        }
        let offset = self.0.trailing_zeros() as usize * stride;
        self.0 &= self.0 - 1;
        Some(offset)
    }

    #[cfg(test)]
    fn publish(&self, _: usize) -> u64 {
        self.0
    }
}

// Offsets relative to the same stable word base as Bits. No additional quota.
#[derive(Clone, Copy)]
struct Runs {
    next: usize,
    end: usize,
    later: u64,
}

impl Window for Runs {
    fn open(free: u64, stride: usize) -> Self {
        if free == 0 {
            return Self {
                next: 0,
                end: 0,
                later: 0,
            };
        }
        let start = free.trailing_zeros() as usize;
        let end = start + (free >> start).trailing_ones() as usize;
        Self {
            next: start * stride,
            end: end * stride,
            later: free & !low(end),
        }
    }

    fn pop(&mut self, stride: usize) -> Option<usize> {
        if self.next == self.end {
            if self.later == 0 {
                return None;
            }
            *self = Self::open(self.later, stride);
        }
        let offset = self.next;
        self.next += stride;
        Some(offset)
    }

    #[cfg(test)]
    fn publish(&self, stride: usize) -> u64 {
        self.later | (low(self.end / stride) & !low(self.next / stride))
    }
}

#[derive(Clone, Copy)]
struct Credit {
    live: usize,
    ceiling: usize,
}

impl Credit {
    fn claim(&mut self, slots: &mut impl Window, stride: usize) -> Option<usize> {
        let next = self.live.checked_add(stride)?;
        if next > self.ceiling {
            return None;
        }
        let offset = slots.pop(stride)?;
        self.live = next;
        Some(offset)
    }
}

// One 64-slot word per 48-byte class page. Other slots remain occupied.
fn words(pattern: u64) -> Vec<u64> {
    (0..PAGES)
        .map(|i| {
            if i % 2 == 0 {
                pattern
            } else {
                pattern.reverse_bits()
            }
        })
        .collect()
}

fn expected(masks: &[u64]) -> (Credit, Vec<u64>) {
    let mut bytes = vec![SENTINEL; masks.len() * (PAGE / 8)];
    let mut count = 0;
    for (page, &mask) in masks.iter().enumerate() {
        for bit in 0..WORD {
            if mask & (1 << bit) != 0 {
                count += 1;
                let at = page * PAGE + HEADER + bit * STRIDE;
                bytes[at / 8] = count as u64;
            }
        }
    }
    let ceiling = masks.len() * SLOTS * STRIDE;
    (
        Credit {
            live: ceiling - count * STRIDE,
            ceiling,
        },
        bytes,
    )
}

#[inline(never)]
fn fill<T: Window>(masks: &[u64], memory: &mut [u64], mut credit: Credit) -> usize {
    let mut count = 0;
    for (&mask, page) in masks.iter().zip(memory.chunks_exact_mut(PAGE / 8)) {
        let mut slots = T::open(mask, STRIDE);
        while let Some(offset) = credit.claim(&mut slots, STRIDE) {
            count += 1;
            page[(HEADER + offset) / 8] = count;
        }
    }
    credit.live
}

fn measure(name: &str, pattern: u64) {
    let masks = words(pattern);
    let (credit, oracle) = expected(&masks);
    let mut memory = vec![SENTINEL; oracle.len()];
    let mut samples = [Vec::new(), Vec::new()];
    for round in 0..14 {
        for i in 0..2 {
            let index = (round + i) % 2;
            // Poison all old outputs; a skipped initialization must not pass on reuse.
            memory.fill(SENTINEL);
            let run = [fill::<Bits>, fill::<Runs>][index];
            let start = Instant::now();
            let live = run(black_box(&masks), black_box(&mut memory), black_box(credit));
            let elapsed = start.elapsed().as_nanos();
            assert_eq!(live, credit.ceiling);
            assert!(memory == oracle);
            if round >= 2 {
                samples[index].push(elapsed);
            }
        }
    }
    let [bits, runs] = samples.map(|mut ns| {
        ns.sort_unstable();
        (ns[5] + ns[6]) as f64 / 2000.0
    });
    println!(
        "{name} bits_us={bits:.2} runs_us={runs:.2} ratio={:.4}",
        bits / runs
    );
}

fn main() {
    measure("full", u64::MAX);
    measure("half", low(32));
    measure("groups", 0x00ff_00ff_00ff_00ff);
    measure("alternate", 0x5555_5555_5555_5555);
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &[usize] = &[16, 32, 48, 64, 128, 256, 512];
    const FINE: &[usize] = &[16, 32, 48, 64, 80, 96, 128, 256, 512];

    fn check_word(mut mask: u64, stride: usize) {
        let mut bits = Bits::open(mask, stride);
        let mut runs = Runs::open(mask, stride);
        let mut credit = Credit {
            live: 0,
            ceiling: mask.count_ones() as usize * stride,
        };
        let mut reference = credit;
        for i in 0..WORD {
            if mask & (1 << i) == 0 {
                continue;
            }
            assert_eq!(credit.claim(&mut runs, stride), Some(i * stride));
            assert_eq!(reference.claim(&mut bits, stride), Some(i * stride));
            mask ^= 1 << i;
            assert_eq!(runs.publish(stride), mask);
            assert_eq!(bits.publish(stride), mask);
            assert_eq!(credit.live, reference.live);
            // Switch to the owner's independent representation at any interruption.
            let mut resumed = Bits::open(runs.publish(stride), stride);
            let mut uninterrupted = runs;
            assert_eq!(resumed.pop(stride), uninterrupted.pop(stride));
        }
        assert_eq!(credit.live, credit.ceiling);
        credit.ceiling = usize::MAX;
        let before = credit.live;
        assert_eq!(credit.claim(&mut runs, stride), None);
        assert_eq!(credit.live, before);
        assert_eq!(runs.publish(stride), 0);
    }

    #[test]
    fn every_prefix_agrees_with_the_physical_slot_oracle() {
        for mask in 0..=u16::MAX {
            check_word(u64::from(mask), STRIDE);
            check_word(u64::from(mask) << 48, STRIDE);
        }
        for &stride in FINE {
            let capacity = DATA / stride;
            for base in (0..capacity).step_by(WORD) {
                let valid = low((capacity - base).min(WORD));
                for mask in [valid, valid & 0x5555_5555_5555_5555, valid & !1, 0] {
                    check_word(mask, stride);
                }
            }
        }
        let partial = Runs::open(0b1110_0111, STRIDE);
        assert_ne!(low(partial.end / STRIDE), partial.publish(STRIDE));
    }

    #[test]
    fn word_origins_and_partial_page_tails() {
        for &stride in FINE {
            let mut addresses = Vec::new();
            for word in 0..(DATA / stride).div_ceil(WORD) {
                let base = HEADER + word * WORD * stride;
                let valid = low(((PAGE - base) / stride).min(WORD));
                let mut runs = Runs::open(valid, stride);
                while let Some(offset) = runs.pop(stride) {
                    addresses.push(base + offset);
                }
            }
            let linear: Vec<_> = (HEADER..=PAGE - stride).step_by(stride).collect();
            assert_eq!(addresses, linear);
            if stride == 48 {
                assert_eq!((addresses[64], addresses.len() - 64), (3200, 18));
            }
        }
    }

    #[test]
    fn reservations_are_shared_not_a_budget_per_cursor() {
        let mut small = Runs::open(0b1111, 16);
        let mut large = Bits::open(1, 48);
        let mut credit = Credit {
            live: 0,
            ceiling: 64,
        };
        let mut stale = credit;
        assert_eq!(credit.claim(&mut small, 16), Some(0));
        assert_eq!(credit.claim(&mut large, 48), Some(0));
        assert_eq!(credit.claim(&mut small, 16), None);
        assert_eq!(small.publish(16), 0b1110);
        let mut bad = small;
        assert_eq!(stale.claim(&mut bad, 16), Some(16));
        for (live, ceiling) in [(0, 15), (0, 0), (usize::MAX - 15, usize::MAX)] {
            let mut denied = Credit { live, ceiling };
            assert_eq!(denied.claim(&mut small, 16), None);
            assert_eq!(denied.live, live);
            assert_eq!(small.publish(16), 0b1110);
        }
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Resume {
        Before,
        RepollMiss,
        AfterOnly,
        AlwaysSlow,
    }

    #[derive(Default, Debug, PartialEq)]
    struct Observed {
        opportunities: usize,
        traces: Vec<usize>,
        children: Vec<Option<usize>>,
        fast_after_trace: usize,
        charged: usize,
    }

    impl Observed {
        fn every_second(&mut self, request: usize) -> bool {
            self.opportunities += 1;
            let selected = self.opportunities.is_multiple_of(2);
            if selected {
                self.traces.push(request);
            }
            selected
        }
    }

    // Each seed dies at the instruction and shares its home with the result.
    // Poison the saved bank index on a trace, not the nonmoving object identity.
    fn split_preflight(free: u8, resume: Resume) -> Observed {
        let mut log = Observed::default();
        for request in 1..=4 {
            let mut homes = [Some(request), None];
            let traced = log.every_second(request);
            let mut source = 0;
            if traced {
                homes.swap(0, 1);
                if resume != Resume::AfterOnly {
                    source = 1;
                }
            }
            let available = free >> (request - 1) & 1;
            let mut bits = Bits::open(u64::from(available), STRIDE);
            let mut credit = Credit {
                live: log.charged,
                ceiling: 4 * STRIDE,
            };
            if resume != Resume::AlwaysSlow && credit.claim(&mut bits, STRIDE).is_some() {
                log.fast_after_trace += usize::from(traced);
                log.charged = credit.live;
            } else {
                // The attached page can always satisfy this small control.
                if resume == Resume::RepollMiss {
                    log.every_second(request);
                }
                log.charged += STRIDE;
            }
            log.children.push(homes[source]);
        }
        log
    }

    #[test]
    fn a_preflight_is_not_a_completed_instruction_or_a_license_to_poll_twice() {
        for mask in 0u8..16 {
            let expected = Observed {
                opportunities: 4,
                traces: vec![2, 4],
                children: vec![Some(1), Some(2), Some(3), Some(4)],
                fast_after_trace: (mask & 0b1010).count_ones() as usize,
                charged: 4 * STRIDE,
            };
            assert_eq!(split_preflight(mask, Resume::Before), expected);
            assert_ne!(split_preflight(mask, Resume::AfterOnly), expected);
            if mask != 15 {
                assert_ne!(split_preflight(mask, Resume::RepollMiss), expected);
            }
            let slow = split_preflight(mask, Resume::AlwaysSlow);
            assert_eq!(slow.children, expected.children);
            assert_eq!(slow.traces, expected.traces);
            assert_eq!(slow == expected, expected.fast_after_trace == 0);
        }
        assert_eq!(split_preflight(0b1110, Resume::RepollMiss).traces, [1, 3]);
    }

    // Each owner here models one word. Only the active owner has a cursor.
    struct Class {
        active: Option<(usize, Runs)>,
        frozen: Option<(usize, u64, u64)>,
        reopened: Option<(usize, u64)>,
    }

    impl Class {
        fn claim(&mut self, credit: &mut Credit) -> Option<(usize, usize)> {
            if self.active.is_none() {
                let (id, free) = self.reopened.take()?;
                self.active = Some((id, Runs::open(free, STRIDE)));
            }
            let (id, slots) = self.active.as_mut()?;
            let result = (*id, credit.claim(slots, STRIDE)?);
            if slots.publish(STRIDE) == 0 {
                self.active = None;
            }
            Some(result)
        }

        fn freeze(&mut self, survivors: u64) {
            let (id, window) = self.active.take().unwrap();
            let occupied = !window.publish(STRIDE);
            assert_eq!(survivors & !occupied, 0);
            self.frozen = Some((id, occupied, survivors));
        }

        fn sweep(&mut self, credit: &mut Credit) {
            let (id, occupied, keep) = self.frozen.take().unwrap();
            credit.live -= (occupied ^ keep).count_ones() as usize * STRIDE;
            self.reopened = Some((id, !keep));
        }
    }

    #[test]
    fn freezing_is_not_reclamation_and_old_projections_must_be_retired() {
        let mut class = Class {
            active: Some((0, Runs::open(!0b101, STRIDE))),
            frozen: None,
            reopened: None,
        };
        let mut credit = Credit {
            live: 2 * STRIDE,
            ceiling: 68 * STRIDE,
        };
        assert_eq!(class.claim(&mut credit), Some((0, STRIDE)));
        let (_, mut stale) = class.active.unwrap();
        class.freeze(0b110);
        assert_eq!(class.frozen, Some((0, 0b111, 0b110)));
        assert_eq!(class.claim(&mut credit), None);
        assert_eq!(stale.pop(STRIDE), Some(3 * STRIDE));
        class.active = Some((1, Runs::open(u64::MAX, STRIDE)));
        assert_eq!(class.claim(&mut credit), Some((1, 0)));
        assert_eq!(credit.live, 4 * STRIDE);
        class.sweep(&mut credit);
        assert_eq!(credit.live, 3 * STRIDE);
        for i in 1..WORD {
            assert_eq!(class.claim(&mut credit), Some((1, i * STRIDE)));
        }
        assert_eq!(class.claim(&mut credit), Some((0, 0)));
        assert_eq!(class.claim(&mut credit), Some((0, 3 * STRIDE)));
        assert_eq!(class.claim(&mut credit), None);
        assert_eq!(credit.live, credit.ceiling);
    }

    #[test]
    fn failed_fill_publishes_neither_occupancy_nor_charge() {
        let mut state = (
            Credit {
                live: 16,
                ceiling: 64,
            },
            Runs::open(0b1100, 48),
        );
        for success in [false, true] {
            let (mut credit, mut runs) = state;
            assert_eq!(credit.claim(&mut runs, 48), Some(96));
            // No observer or second reservation may enter between trial and commit.
            if success {
                state = (credit, runs);
            }
            assert_eq!(state.0.live, if success { 64 } else { 16 });
            assert_eq!(state.1.publish(48), if success { 0b1000 } else { 0b1100 });
        }
    }

    fn cost(raw: &[usize], classes: &[usize]) -> (usize, usize) {
        let mut counts = vec![0usize; classes.len()];
        for &n in raw {
            let index = classes.iter().position(|&s| n <= s).unwrap();
            counts[index] += 1;
        }
        let mut bytes = 0;
        let mut pages = 0;
        for (&stride, count) in classes.iter().zip(counts) {
            bytes += count * stride;
            pages += count.div_ceil(DATA / stride);
        }
        (bytes, pages)
    }

    #[test]
    fn storage_tree_and_sparse_actors_disagree_on_finer_classes() {
        let mut seed = 74755;
        let mut raw = vec![8 + 4 * 8; 1365];
        for _ in 0..4096 {
            seed = (seed * 1309 + 13849) & 65535;
            raw.push(8 + 8 * (seed % 10 + 1));
        }
        assert_eq!(raw.iter().sum::<usize>(), 266728);
        assert_eq!(cost(&raw, BASE), (346416, 90));
        assert_eq!(cost(&raw, FINE), (294032, 77));
        assert_eq!(cost(&[72, 88], BASE), (256, 1));
        assert_eq!(cost(&[72, 88], FINE), (176, 2));
        assert_eq!(cost(&[32; 124], BASE), (3968, 1));
        // Same initial allocation and retained charge, different surviving addresses.
        let retained = |step| {
            let mut kept = [0; 124];
            for slot in (0..124 * 124).step_by(step).take(124) {
                kept[slot / 124] += 32;
            }
            (
                kept.iter().sum::<usize>(),
                kept.iter().filter(|n| **n != 0).count(),
            )
        };
        assert_eq!(retained(1), (3968, 1));
        assert_eq!(retained(124), (3968, 124));
    }

    #[test]
    fn page_tail_and_individual_card_bytes_are_different_costs() {
        let array = |slots: usize, traced: bool| {
            let raw = 8 + slots * 8;
            if raw <= 512 {
                (cost(&[raw], BASE).0, 0)
            } else {
                let cards = if traced { slots.div_ceil(64) } else { 0 };
                ((raw + cards).next_multiple_of(8), cards)
            }
        };
        assert_eq!(array(63, true), (512, 0));
        assert_eq!(array(64, false), (520, 0));
        assert_eq!(array(64, true), (528, 1));
        // The 65th slot adds a second card byte, not another aligned card block.
        assert_eq!(array(65, true), (536, 2));
        assert_eq!(array(512, true), (4112, 8));
        assert_eq!(array(513, true), (4128, 9));
        assert_eq!(cost(&[512; 7], BASE), (3584, 1));
        assert_eq!(cost(&[512; 8], BASE), (4096, 2));
    }

    #[test]
    fn both_kernels_write_only_free_slots() {
        let masks = [0, 1, 1 << 63, u64::MAX, 0x5555_5555_5555_5555];
        let (credit, oracle) = expected(&masks);
        for run in [fill::<Bits>, fill::<Runs>] {
            let mut memory = vec![SENTINEL; oracle.len()];
            assert_eq!(run(&masks, &mut memory, credit), credit.ceiling);
            assert_eq!(memory, oracle);
        }
    }
}
