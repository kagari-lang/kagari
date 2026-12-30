//! Standalone accounting controls for proposal 09. Synthetic charged bytes,
//! old slots and storage owners, not a heap, a trace oracle or a timer.

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;
const STEP: u64 = 256 * KIB;
const SLOTS: u64 = 48 * KIB;
const OWNERS: u64 = 2048;
const CATCH: u64 = 16 * SLOTS;
const TINY: u64 = 16;
// Experimental knobs, not W6 constants. The guard must be payable even
// when the normal budget undershoots debt by almost CATCH - STEP.
const LOAN: u64 = 8 * KIB;
const GUARD: u64 = CATCH;
const _: () = assert!(GUARD >= LOAN + (CATCH - STEP));
const FROZEN_OWNERS: u64 = 4_194_304;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Policy {
    W6,
    Split,
    NoGuard,
    // Keep the split ledger but suppress catch-up. Never erase the evidence.
    OneStep,
}

#[derive(Clone, Copy, Debug)]
struct Pace {
    wake: u64,
    // Debt projected at wake, not a charge for an uncommitted request.
    due_at_wake: u64,
}

impl Pace {
    fn paid(wake: u64) -> Self {
        Self {
            wake,
            due_at_wake: 0,
        }
    }

    fn debt(self, live: u64) -> u64 {
        if live >= self.wake {
            self.due_at_wake.saturating_add(live - self.wake)
        } else {
            self.due_at_wake.saturating_sub(self.wake - live)
        }
    }

    fn publish(policy: Policy, live: u64, young: u64, debt: u64, work: Work) -> Self {
        let unpaid = debt.saturating_sub(work.credit);
        let spare = work.credit.saturating_sub(debt);
        if policy == Policy::W6 {
            return Self::paid(young.min(live.saturating_sub(unpaid).saturating_add(spare)));
        }
        let window = STEP.min(work.sweep_allowance());
        let floor = (window / 2).min(LOAN);
        // Early hard-pressure recovery need not consume overdue young work.
        let width = spare
            .clamp(floor, window)
            .min(young.saturating_sub(live))
            .min(u64::MAX - unpaid);
        Self {
            wake: live + width,
            due_at_wake: unpaid.saturating_add(width.saturating_sub(spare)),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Work {
    slots: u64,
    owners: u64,
    examined: u64,
    credit: u64,
}

impl Work {
    fn sweep_allowance(self) -> u64 {
        if self.owners == 0 {
            u64::MAX
        } else {
            self.examined / 4
        }
    }
}

fn budget(steps: u64) -> u64 {
    if steps == 0 {
        0
    } else {
        STEP.saturating_add((steps - 1).saturating_mul(CATCH))
    }
}

// One fixed old walk, then equal owners except for an optional leading block.
// The caller supplies survival and updates physical charges separately.
struct Cycle {
    slots: u64,
    owners: u64,
    stride: u64,
    first: Option<u64>,
}

impl Cycle {
    fn done(&self) -> bool {
        self.slots == 0 && self.owners == 0
    }

    fn sweep(&mut self, steps: u64, work: &mut Work) {
        let count = self.owners.min(steps * OWNERS);
        self.owners -= count;
        work.owners += count;
        assert!(count > 0);
        work.examined += self.first.take().unwrap_or(self.stride) + (count - 1) * self.stride;
    }

    fn poll(&mut self, policy: Policy, debt: u64, prior_due: u64) -> Work {
        assert!(!self.done());
        let steps = if policy == Policy::OneStep {
            1
        } else {
            1 + debt / CATCH
        };
        let grant = budget(steps);
        let mut work = Work {
            slots: self.slots.min(steps * SLOTS),
            credit: grant,
            ..Work::default()
        };
        self.slots -= work.slots;
        if self.slots != 0 || self.owners == 0 {
            return work;
        }
        if policy == Policy::W6 {
            self.sweep(steps, &mut work);
            work.credit = grant.min(work.sweep_allowance());
            return work;
        }

        // Transfer unused whole steps. Keep one immediate slice even if
        // Mark used the last step, but never earn more than one poll budget.
        let used = work.slots.div_ceil(SLOTS);
        let mark_credit = budget(used);
        // A first shock may carry. With high carried debt, pay new excess
        // plus the maximum loan before returning to the mutator. Do not
        // force a whole burst into the first poll of an otherwise tiny tail.
        let required = if prior_due >= GUARD && policy == Policy::Split {
            debt.saturating_sub(prior_due - LOAN)
        } else {
            0
        };
        assert!(required <= grant);
        self.sweep((steps - used).max(1), &mut work);
        loop {
            work.credit = grant.min(mark_credit.saturating_add(work.sweep_allowance()));
            if self.done() || work.credit >= required {
                break;
            }
            // Explicit overload path. Tiny blocks make this expensive; count
            // the extra owners in this poll, not as background progress.
            self.sweep(1, &mut work);
        }
        work
    }
}

#[test]
fn early_poll_and_failed_fill_never_charge_the_estimate() {
    let live = 32 * MIB;
    for policy in [Policy::W6, Policy::Split] {
        let mut cycle = Cycle {
            slots: 0,
            owners: OWNERS + 1,
            stride: TINY,
            first: None,
        };
        let pace = Pace::paid(live + STEP);
        assert!(live + MIB >= pace.wake);
        let work = cycle.poll(policy, pace.debt(live), pace.due_at_wake);
        assert_eq!((work.owners, work.credit, cycle.owners), (2048, 8 * KIB, 1));
        let after = live - work.examined;
        let next = Pace::publish(policy, after, after + 2 * MIB, 0, work);
        assert_eq!((next.wake, next.debt(after)), (after + 8 * KIB, 0));
    }
    let work = Work {
        credit: STEP,
        ..Work::default()
    };
    let loan = Pace::publish(Policy::Split, live, live + 2 * MIB, STEP + 17, work);
    assert_eq!(loan.wake, live + 8 * KIB);
    assert_eq!(loan.debt(live), 17);
    assert_eq!(loan.debt(live + 16), 33);
    assert_eq!(loan.debt(loan.wake), 17 + 8 * KIB);
    let young = Pace::publish(Policy::Split, live, live + 16, STEP, work);
    assert_eq!((young.wake, young.debt(live)), (live + 16, 0));
}

#[test]
fn signed_balance_oracle_includes_early_poll_clipping_and_overflow() {
    // Signed net balance is independent of the two unsigned branches.
    for live in [0, 32 * MIB, u64::MAX - 16] {
        for young in [0, live, live + 16, u64::MAX] {
            for (debt, credit) in [
                (0, STEP),
                (STEP - 17, STEP),
                (STEP, STEP),
                (STEP + 17, STEP),
                (u64::MAX, STEP),
                (u64::MAX, 0),
            ] {
                let work = Work {
                    credit,
                    ..Work::default()
                };
                let pace = Pace::publish(Policy::Split, live, young, debt, work);
                let net = i128::from(debt) - i128::from(credit);
                let room = (i128::from(young) - i128::from(live)).max(0);
                let width = (-net)
                    .clamp(i128::from(LOAN), i128::from(STEP))
                    .min(room)
                    .min(i128::from(u64::MAX) - net);
                assert_eq!(i128::from(pace.wake), i128::from(live) + width);
                // A shorter young window discards unused service, not debt.
                let balance = net.max(-width);
                for charge in [live, live + 16, pace.wake, u64::MAX] {
                    let expected = balance + i128::from(charge) - i128::from(live);
                    assert_eq!(
                        i128::from(pace.debt(charge)),
                        expected.clamp(0, i128::from(u64::MAX))
                    );
                }
            }
        }
    }
}

fn major_due(retained: u64, baseline: u64, live: u64, volume: u64) -> bool {
    live - retained >= (retained / 2).max(16 * MIB)
        || volume.saturating_add(live - baseline) >= retained.saturating_mul(4).max(16 * MIB)
}

#[derive(Debug, Default)]
struct Replacements {
    peak: u64,
    peak_debt: u64,
    finishes: u64,
    slots: u64,
    end_debt: u64,
}

fn replacements(policy: Policy, count: u64, steps: u64) -> Replacements {
    // Start after Full. One permanent 32 MiB owner with a fixed old walk,
    // and the current opaque 8 MiB leaf. Replace only AFTER allocation.
    const FIXED: u64 = 32 * MIB;
    const LEAF: u64 = 8 * MIB;
    let mut live = FIXED + LEAF;
    let mut retained = live;
    let mut pace = Pace::paid(live + 2 * MIB);
    let mut marking = None;
    let mut stats = Replacements::default();
    for _ in 0..count {
        // Every known request exceeds even the extended young interval.
        // The previous leaf survives Minor; volume equals old growth.
        assert!(live + LEAF >= pace.wake);
        let debt = if marking.is_some() {
            pace.debt(live)
        } else {
            0
        };
        stats.peak_debt = stats.peak_debt.max(debt);
        if marking.is_none() && major_due(retained, live, live, live - retained) {
            // The entry phase determines debt, including on the Start poll.
            assert_eq!(debt, 0);
            // Only leaves already dropped at Start die. Later promotions
            // stay marked even after replacement, until the next cycle.
            marking = Some((steps * SLOTS, live - FIXED - LEAF));
        }
        if let Some((slots, dead)) = marking {
            let owners = 1 + (live - FIXED) / LEAF;
            assert!(owners <= OWNERS);
            // Heterogeneous sizes need no sweep pricing here: Finish drains
            // the entire prefix in one slice and Idle discards all credit.
            let mut cycle = Cycle {
                slots,
                owners,
                stride: LEAF,
                first: Some(FIXED),
            };
            let work = cycle.poll(policy, debt, pace.due_at_wake);
            stats.slots += work.slots;
            if cycle.done() {
                assert_eq!(work.owners, owners);
                live -= dead;
                retained = live;
                stats.finishes += 1;
                marking = None;
            } else {
                marking = Some((cycle.slots, dead));
                pace = Pace::publish(policy, live, live + 6 * MIB, debt, work);
            }
        }
        if marking.is_none() {
            pace = Pace::paid(live + if live == retained { 2 * MIB } else { 6 * MIB });
        }
        live += LEAF;
        stats.peak = stats.peak.max(live);
    }
    if marking.is_some() {
        stats.end_debt = pace.debt(live);
    }
    stats
}

#[test]
fn sustained_replacement_exposes_the_cost_of_a_fixed_cap() {
    for (count, finishes, cap_peak, cap_finishes) in
        [(32, 2, 296, 0), (160, 12, 1296, 1), (320, 24, 1640, 2)]
    {
        let w6 = replacements(Policy::W6, count, 80);
        let split = replacements(Policy::Split, count, 80);
        let capped = replacements(Policy::OneStep, count, 80);
        println!("{count} replacements: W6 {w6:?}, split {split:?}, capped {capped:?}");
        assert_eq!(
            (w6.peak, w6.finishes, w6.slots),
            (split.peak, split.finishes, split.slots)
        );
        assert_eq!((split.peak, split.finishes), (200 * MIB, finishes));
        assert_eq!(split.peak_debt, 8 * MIB + STEP);
        assert_eq!(
            (w6.peak_debt, w6.end_debt),
            (split.peak_debt, split.end_debt)
        );
        assert_eq!(
            (capped.peak, capped.finishes),
            (cap_peak * MIB, cap_finishes)
        );
        assert_eq!(
            capped.peak_debt,
            if count == 32 {
                217 * MIB
            } else {
                612 * MIB + STEP
            }
        );
    }
}

#[test]
fn one_more_old_step_can_move_the_replacement_boundary() {
    for policy in [Policy::W6, Policy::Split, Policy::OneStep] {
        let stats = replacements(policy, 320, 81);
        println!("81 steps, {policy:?}: {stats:?}");
        let expected = if policy == Policy::OneStep {
            (1664 * MIB, 2)
        } else {
            (224 * MIB, 21)
        };
        assert_eq!((stats.peak, stats.finishes), expected);
        assert!(stats.slots >= stats.finishes * 81 * SLOTS);
        assert!(stats.slots < (stats.finishes + 1) * 81 * SLOTS);
    }
}

#[derive(Debug, Default)]
struct Tail {
    first_owners: u64,
    polls: u64,
    longest: u64,
    slots: u64,
    owners: u64,
    max_owners: u64,
    end_debt: u64,
}

fn tail(policy: Policy, slots: u64, excess: u64, survives: bool) -> Tail {
    let initial = 256 * MIB;
    let mut pace = Pace::paid(initial + if slots == 0 { 8 * KIB } else { STEP });
    let mut live = pace.wake + excess;
    let burst = live - initial;
    // A surviving individual block joins the old prefix last, so goes
    // first at Finish. An allocation during Sweep cannot join that prefix.
    let first = (slots != 0 && survives).then_some(burst);
    let mut cycle = Cycle {
        slots,
        owners: FROZEN_OWNERS + u64::from(first.is_some()),
        stride: TINY,
        first,
    };
    let mut stats = Tail::default();
    let mut consecutive = 0;
    for _ in 0..4096 {
        if live + TINY >= pace.wake {
            let debt = pace.debt(live);
            let previous = pace.due_at_wake;
            let work = cycle.poll(policy, debt, previous);
            assert!(!cycle.done());
            if stats.polls == 0 {
                stats.first_owners = work.owners;
                if !survives {
                    assert!(work.slots > 0 && work.owners > 0);
                    live -= burst; // Remark, after sampling committed debt.
                }
            }
            // Young headroom cannot constrain the remaining 64 KiB.
            pace = Pace::publish(policy, live, live + 2 * MIB, debt, work);
            if policy == Policy::Split {
                assert!(pace.wake > live);
                assert!(previous < GUARD || pace.due_at_wake <= previous);
            }
            stats.polls += 1;
            consecutive += 1;
            stats.longest = stats.longest.max(consecutive);
            stats.slots += work.slots;
            stats.owners += work.owners;
            stats.max_owners = stats.max_owners.max(work.owners);
        } else {
            consecutive = 0;
        }
        live += TINY;
    }
    stats.end_debt = pace.debt(live);
    stats
}

#[test]
fn tiny_tail_distinguishes_mark_sweep_and_the_crossing_poll() {
    let excess = 10 * CATCH + 640 * KIB;
    for (name, slots, debt, w6_polls, streak, split_polls, unpaid_kib) in [
        ("mark", 80 * SLOTS, excess, 3, 3, 3, 0),
        ("cross", 11 * SLOTS, excess, 296, 288, 17, 320),
        ("sweep", 0, 640 * KIB, 89, 81, 17, 568),
        ("overload", 0, excess, 296, 288, 9, 7600),
    ] {
        let w6 = tail(Policy::W6, slots, debt, name != "cross");
        let split = tail(Policy::Split, slots, debt, name != "cross");
        println!("{name}: W6 {w6:?}, split {split:?}");
        assert_eq!((w6.polls, w6.longest, w6.end_debt), (w6_polls, streak, 0));
        assert_eq!(
            (split.polls, split.longest, split.end_debt),
            (split_polls, 1, unpaid_kib * KIB)
        );
        assert_eq!(split.slots, w6.slots);
        assert!(split.max_owners <= w6.max_owners);
        if name == "cross" {
            assert_eq!((w6.first_owners, split.first_owners), (22_528, 2_048));
            assert_eq!((w6.owners, split.owners), (2_148_352, 34_816));
        }
    }
    let w6 = tail(Policy::W6, 11 * SLOTS, excess, true);
    let split = tail(Policy::Split, 11 * SLOTS, excess, true);
    println!("cross survivor: W6 {w6:?}, split {split:?}");
    assert_eq!((w6.first_owners, split.first_owners), (22_528, 2_048));
    assert_eq!(
        (w6.polls, w6.longest, w6.owners, w6.end_debt),
        (269, 261, 1_599_488, 0)
    );
    assert_eq!(
        (split.polls, split.longest, split.owners, split.end_debt),
        (16, 1, 32_768, 328 * KIB)
    );
}

// Use the ordinary split work budget. Under a second shock, revoke the
// discretionary window rather than extending this poll until it is paid.
fn progress_window(previous: Pace, live: u64, young: u64, debt: u64, work: Work) -> Pace {
    let next = Pace::publish(Policy::NoGuard, live, young, debt, work);
    if previous.due_at_wake >= GUARD && next.due_at_wake >= previous.due_at_wake {
        Pace {
            wake: live,
            due_at_wake: debt.saturating_sub(work.credit),
        }
    } else {
        next
    }
}

#[test]
fn a_second_shock_can_revoke_the_loan_without_an_unbounded_sweep() {
    let mut live = 256 * MIB;
    let mut cycle = Cycle {
        slots: 0,
        owners: 2 * FROZEN_OWNERS,
        stride: 16,
        first: None,
    };
    let mut pace = Pace::paid(live + 8 * KIB);
    for shock in 1..=2 {
        live += 8 * MIB;
        let debt = pace.debt(live);
        let work = cycle.poll(Policy::NoGuard, debt, pace.due_at_wake);
        let open = Pace::publish(Policy::NoGuard, live, u64::MAX, debt, work);
        pace = progress_window(pace, live, u64::MAX, debt, work);
        assert_eq!(work.owners, shock * 11 * OWNERS);
        assert_eq!(open.wake, live + LOAN);
        assert_eq!(pace.debt(live), open.debt(live));
        if shock == 1 {
            assert_eq!(pace.wake, open.wake);
        } else {
            assert_eq!((pace.wake, pace.due_at_wake), (live, 16_112 * KIB));
        }
    }
    // The next small preflight must stop. With no third shock, the
    // ordinary slice pays more than the loan and restores a positive gap.
    let debt = pace.debt(live);
    let work = cycle.poll(Policy::NoGuard, debt, pace.due_at_wake);
    let next = progress_window(pace, live, u64::MAX, debt, work);
    assert!(!cycle.done());
    assert_eq!(next.wake, live + LOAN);
    assert_eq!(next.due_at_wake, debt - work.credit + LOAN);
    assert!(next.due_at_wake < pace.due_at_wake);
}

// Sweep only, no new frozen owners, young constraint or deaths. Price a
// page as backing examined, not as released charge. Cross the wake policy
// with taking one page per slice instead of waiting for the last block.
#[derive(Debug, Default)]
struct FiniteSweep {
    tail_polls: u64,
    tail_blocks: u64,
    tail_pages: u64,
    tail_debt: u64,
    first_page_at: u64,
    drained_at: u64,
    polls: u64,
}

fn finite_sweep(policy: Policy, page_share: bool, excess: u64) -> FiniteSweep {
    assert!(matches!(policy, Policy::W6 | Policy::NoGuard));
    const BLOCKS: u64 = 4_190_210;
    const PAGES: u64 = 3_346;
    let (mut blocks, mut pages) = (BLOCKS, PAGES);
    let mut live = 256 * MIB;
    let mut pace = Pace::paid(live - excess);
    let mut examined = 0;
    let mut result = FiniteSweep::default();
    for request in 1..=4096 + 96 * 16_384 {
        if live + TINY >= pace.wake {
            let debt = pace.debt(live);
            let steps = 1 + debt / CATCH;
            let reserved = if page_share { pages.min(steps) } else { 0 };
            let b = blocks.min(steps * OWNERS - reserved);
            let p = pages.min(steps * OWNERS - b);
            assert!(b + p > 0);
            if p > 0 && pages == PAGES {
                result.first_page_at = request;
            }
            blocks -= b;
            pages -= p;
            let mut work = Work {
                owners: b + p,
                examined: b * 20 + p * 4096,
                ..Work::default()
            };
            examined += work.examined;
            result.polls += 1;
            if blocks + pages == 0 {
                result.drained_at = request;
                break;
            }
            work.credit = budget(steps).min(work.sweep_allowance());
            let next = Pace::publish(policy, live, u64::MAX, debt, work);
            if policy == Policy::NoGuard {
                let checked = progress_window(pace, live, u64::MAX, debt, work);
                assert_eq!(checked.wake, next.wake);
                assert_eq!(checked.due_at_wake, next.due_at_wake);
            }
            pace = next;
        }
        live += TINY;
        if request == 4096 {
            result.tail_polls = result.polls;
            result.tail_blocks = BLOCKS - blocks;
            result.tail_pages = PAGES - pages;
            result.tail_debt = pace.debt(live);
        }
    }
    assert_eq!((blocks, pages), (0, 0));
    assert_eq!(examined, BLOCKS * 20 + PAGES * 4096);
    result
}

#[test]
fn early_page_service_and_a_positive_window_can_both_delay_completion() {
    for (kib, polls, blocks, loans, unpaid) in [
        (640, 71, 145_408, 13, 587_776),
        (8320, 236, 1_718_272, 9, 7_591_936),
    ] {
        let w6 = finite_sweep(Policy::W6, false, kib * KIB);
        let split = finite_sweep(Policy::NoGuard, false, kib * KIB);
        assert_eq!((w6.tail_polls, w6.tail_blocks), (polls, blocks));
        assert_eq!((split.tail_polls, split.tail_debt), (loans, unpaid));
        assert_eq!((w6.tail_debt, w6.tail_pages, split.tail_pages), (0, 0, 0));
        assert!(split.tail_blocks < w6.tail_blocks && split.drained_at > w6.drained_at);
        for (policy, base) in [(Policy::W6, w6), (Policy::NoGuard, split)] {
            let share = finite_sweep(policy, true, kib * KIB);
            println!("{kib} KiB {policy:?}: block first {base:?}, page share {share:?}");
            assert_eq!(share.first_page_at, 1);
            assert!(base.first_page_at > 4096 && share.tail_pages > 0);
            assert!(share.tail_blocks < base.tail_blocks);
            assert!(share.drained_at > base.drained_at && share.polls >= base.polls);
        }
    }
}

#[test]
fn sustained_sweep_pressure_can_concentrate_work_in_one_poll() {
    // No small allocation between the two large commits. A first shock
    // gets W6's work; another must not compound the projected arrears.
    for stride in [8, 16] {
        for policy in [Policy::W6, Policy::NoGuard, Policy::Split] {
            let mut cycle = Cycle {
                slots: 0,
                owners: 2 * FROZEN_OWNERS,
                stride,
                first: None,
            };
            let mut live = 256 * MIB;
            let slice = OWNERS * stride / 4;
            let mut pace = Pace::paid(live + slice);
            let mut counts = Vec::new();
            for _ in 0..2 {
                live += 8 * MIB;
                let debt = pace.debt(live);
                let work = cycle.poll(policy, debt, pace.due_at_wake);
                assert!(!cycle.done());
                pace = Pace::publish(policy, live, live + 2 * MIB, debt, work);
                counts.push((work.owners, pace.debt(live)));
            }
            println!("{stride} B sweep {policy:?} (owners, unpaid): {counts:?}");
            assert_eq!(counts[0], (11 * OWNERS, 8 * MIB - 12 * slice));
            if policy == Policy::Split {
                assert_eq!(counts[1], (32 * MIB / stride, counts[0].1));
            } else {
                assert_eq!(counts[1], (22 * OWNERS, 16 * MIB - 34 * slice));
            }
        }
    }
}

#[test]
fn crossing_counts_mark_once_and_transfers_only_unused_steps() {
    let run = |policy, slots, debt| {
        Cycle {
            slots,
            owners: FROZEN_OWNERS,
            stride: TINY,
            first: None,
        }
        .poll(policy, debt, 0)
    };
    let w6 = run(Policy::W6, 86 * SLOTS, 64 * MIB);
    assert_eq!(
        (w6.slots, w6.owners, w6.credit),
        (4_227_072, 176_128, 688 * KIB)
    );
    let split = run(Policy::Split, 86 * SLOTS, 64 * MIB);
    assert_eq!(
        (split.slots, split.owners, split.credit),
        (w6.slots, OWNERS, 64 * MIB)
    );
    let exact = run(Policy::Split, 85 * SLOTS, 64 * MIB);
    assert_eq!(exact.credit, 64 * MIB - CATCH + 8 * KIB);
    let partial = run(Policy::Split, 85 * SLOTS + 1, 64 * MIB);
    assert_eq!((partial.owners, partial.credit), (OWNERS, 64 * MIB));
    let steps = 1 + u64::MAX / CATCH;
    let maximal = run(Policy::Split, steps * SLOTS, u64::MAX);
    assert_eq!((budget(steps), maximal.credit), (u64::MAX, u64::MAX));
}

// Independent scripted outcomes for hard pressure, not a reachability model.
// A failed fresh trace commits nothing; prior Minor or sweep progress stands.
#[derive(Debug, PartialEq, Eq)]
enum Admission {
    Fit,
    Exhausted,
    TraceFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Mark {
        cursor: u64,
        shortcut_at: Option<u64>,
    },
    Sweep(&'static [u64]), // Released bytes per remaining frozen chunk.
}

struct Pressure {
    phase: Phase,
    live: u64,
    baseline: u64,
    retained: u64,
    volume: u64,
    pace: Pace,
    full_required: bool,
    minors: u64,
    full_attempts: u64,
}

impl Pressure {
    fn new(phase: Phase, live: u64, baseline: u64, retained: u64, volume: u64) -> Self {
        assert!(retained <= baseline && baseline <= live && baseline - retained <= volume);
        let mut heap = Self {
            phase,
            live,
            baseline,
            retained,
            volume,
            pace: Pace::paid(0),
            full_required: false,
            minors: 0,
            full_attempts: 0,
        };
        heap.pace = Pace::paid(heap.young());
        heap
    }

    fn young(&self) -> u64 {
        let high = self.baseline - self.retained > self.volume / 3;
        self.baseline
            .saturating_add(if high { 6 * MIB } else { 2 * MIB })
    }

    fn eligible(&self, policy: Policy, limit: u64, request: u64) -> bool {
        if self.full_required || request > limit - self.baseline {
            return false;
        }
        match self.phase {
            Phase::Idle => !major_due(self.retained, self.baseline, self.live, self.volume),
            Phase::Mark {
                cursor,
                shortcut_at,
            } => policy == Policy::Split && shortcut_at.is_none_or(|previous| cursor > previous),
            Phase::Sweep(_) => false,
        }
    }

    // Recovery buys space, not normal service. Preserve unpaid debt on
    // early fit and require another rooted poll before any more leaf work.
    fn rebase(&mut self, debt: u64) {
        self.pace = if self.phase == Phase::Idle {
            Pace::paid(self.young())
        } else {
            Pace::publish(
                Policy::Split,
                self.live,
                self.young().min(self.live),
                debt,
                Work::default(),
            )
        };
    }

    fn recover(
        &mut self,
        policy: Policy,
        limit: u64,
        request: u64,
        minor_dead: u64,
        fresh_live: Option<u64>,
    ) -> Admission {
        let fits = |live| request <= limit - live;
        let debt = if self.phase == Phase::Idle {
            0
        } else {
            self.pace.debt(self.live)
        };
        while let Phase::Sweep([dead, rest @ ..]) = self.phase {
            self.live -= dead;
            self.baseline -= dead;
            self.retained -= dead;
            self.phase = if rest.is_empty() {
                Phase::Idle
            } else {
                Phase::Sweep(rest)
            };
            if !self.full_required
                && fits(self.live)
                && (rest.is_empty() || policy == Policy::Split)
            {
                self.rebase(debt);
                return Admission::Fit;
            }
        }
        if self.eligible(policy, limit, request) {
            let allocated = self.live - self.baseline;
            assert!(minor_dead <= allocated);
            self.minors += 1;
            self.volume = self.volume.saturating_add(allocated);
            self.live -= minor_dead;
            self.baseline = self.live;
            if let Phase::Mark {
                cursor,
                shortcut_at,
            } = &mut self.phase
            {
                *shortcut_at = Some(*cursor);
            }
            if fits(self.live) {
                self.rebase(debt);
                return Admission::Fit;
            }
        }
        self.phase = Phase::Idle; // Abandon tentative Mark before fresh tracing.
        self.full_attempts += 1;
        self.rebase(0);
        let Some(fresh_live) = fresh_live else {
            return Admission::TraceFailed;
        };
        assert!(fresh_live <= self.live);
        self.live = fresh_live;
        self.baseline = fresh_live;
        self.retained = fresh_live;
        self.volume = 0;
        self.full_required = false;
        self.rebase(0);
        if fits(self.live) {
            Admission::Fit
        } else {
            Admission::Exhausted
        }
    }
}

#[test]
fn stop_on_physical_fit_but_never_use_partial_liveness_to_reject() {
    let mut h = Pressure::new(Phase::Sweep(&[32, 16]), 128, 96, 96, 0);
    assert_eq!(h.recover(Policy::Split, 128, 32, 0, None), Admission::Fit);
    assert_eq!(
        (h.live, h.phase, h.full_attempts),
        (96, Phase::Sweep(&[16]), 0)
    );
    assert_eq!(
        h.recover(Policy::Split, 128, 65, 16, None),
        Admission::TraceFailed
    );
    assert_eq!((h.live, h.baseline, h.retained, h.volume), (64, 64, 48, 32));
    assert_eq!((h.minors, h.full_attempts), (1, 1));
    assert_eq!(
        h.recover(Policy::Split, 128, 80, 0, Some(48)),
        Admission::Fit
    );
    assert_eq!(
        h.recover(Policy::Split, 128, 81, 0, Some(48)),
        Admission::Exhausted
    );
    assert_eq!(h.full_attempts, 3);
}

#[test]
fn early_sweep_fit_preserves_overdue_young_pressure_and_unpaid_debt() {
    let limit = 40 * MIB;
    let chunk = 32 * KIB;
    for policy in [Policy::W6, Policy::Split] {
        let mut h = Pressure::new(
            Phase::Sweep(&[32 * KIB, 32 * KIB]),
            limit,
            32 * MIB,
            32 * MIB,
            0,
        );
        assert_eq!(h.young(), 34 * MIB);
        h.pace = Pace::paid(32 * MIB + 8 * KIB);
        let debt = h.pace.debt(limit);
        assert_eq!(debt, 8 * MIB - 8 * KIB);
        assert_eq!(h.recover(policy, limit, chunk, 0, None), Admission::Fit);
        if policy == Policy::Split {
            assert_eq!(
                (h.live, h.phase),
                (limit - chunk, Phase::Sweep(&[32 * KIB]))
            );
            assert_eq!(
                (h.baseline, h.retained, h.young()),
                (32 * MIB - chunk, 32 * MIB - chunk, 34 * MIB - chunk)
            );
            assert_eq!((h.pace.wake, h.pace.debt(h.live)), (h.live, debt));
            assert_eq!(h.pace.debt(h.live + chunk), debt + chunk);
        } else {
            assert_eq!((h.live, h.phase), (limit - 2 * chunk, Phase::Idle));
        }
    }
}

#[test]
fn idle_minor_guard_uses_growth_volume_and_baseline_before_survival() {
    for policy in [Policy::W6, Policy::Split] {
        let mut h = Pressure::new(Phase::Idle, 48 * MIB, 46 * MIB, 32 * MIB, 14 * MIB);
        // Even a perfect young yield cannot override imminent Major growth.
        assert_eq!(
            h.recover(policy, 48 * MIB, 2 * MIB, 2 * MIB, Some(46 * MIB)),
            Admission::Fit
        );
        assert_eq!((h.minors, h.full_attempts), (0, 1));
        let mut v = Pressure::new(Phase::Idle, 34 * MIB, 32 * MIB, 32 * MIB, 126 * MIB);
        assert!(!v.eligible(policy, 34 * MIB, 2 * MIB));
        v.volume -= 1;
        assert!(v.eligible(policy, 34 * MIB, 2 * MIB));
        assert!(!v.eligible(policy, 34 * MIB, 2 * MIB + 1));
    }
}

#[test]
fn interleaved_minor_needs_mark_progress_before_a_second_shortcut() {
    for advance in [0, 1] {
        let mut h = Pressure::new(
            Phase::Mark {
                cursor: 71,
                shortcut_at: None,
            },
            128,
            112,
            112,
            0,
        );
        assert!(!h.eligible(Policy::W6, 128, 16));
        assert_eq!(h.recover(Policy::Split, 128, 16, 16, None), Admission::Fit);
        assert_eq!(
            h.phase,
            Phase::Mark {
                cursor: 71,
                shortcut_at: Some(71)
            }
        );
        h.live += 16;
        if let Phase::Mark { cursor, .. } = &mut h.phase {
            *cursor += advance;
        }
        assert_eq!(
            h.recover(Policy::Split, 128, 16, 16, Some(112)),
            Admission::Fit
        );
        assert_eq!((h.minors, h.full_attempts), (1 + advance, 1 - advance));
        assert_eq!(h.phase == Phase::Idle, advance == 0);
    }
}

#[test]
fn lost_write_record_forces_fresh_trace_even_after_exact_drain_fit() {
    let mut h = Pressure::new(Phase::Sweep(&[32]), 128, 112, 112, 0);
    h.full_required = true;
    assert_eq!(
        h.recover(Policy::Split, 128, 32, 16, None),
        Admission::TraceFailed
    );
    assert!(h.full_required);
    assert_eq!((h.live, h.baseline, h.minors), (96, 80, 0));
    assert_eq!(
        h.recover(Policy::Split, 128, 32, 16, Some(96)),
        Admission::Fit
    );
    assert!(!h.full_required);
    assert_eq!(h.full_attempts, 2);
}

#[test]
fn changing_only_the_promotion_age_loses_a_reachable_child() {
    // Root -> P survives Minor 1. Store P -> C, drop C's direct root.
    // A Minor scans a young P or a remembered old P, not every old root.
    let child_survives = |k, record_on_promotion| {
        let mut parent_age = 1;
        let mut child_age = 0;
        let mut remembered = parent_age >= k;
        for _ in 2..=3 {
            if parent_age >= k && !remembered && child_age < k {
                return false;
            }
            parent_age += 1;
            child_age += 1;
            remembered = record_on_promotion && parent_age == k && child_age < k;
        }
        true
    };
    assert!(child_survives(1, false));
    assert!(!child_survives(2, false));
    assert!(child_survives(2, true));
}
