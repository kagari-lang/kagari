//! Standalone model for proposal 04. Run with `rustc --edition 2024 --test`.
//! Inputs are small reference effects, not Compact instructions. All slots are
//! initialized on entry. Watches are well-formed single-step observations.
//! Compare a body-owned word index with forward searches for uses of old values.

use std::{
    collections::{BTreeSet, VecDeque},
    mem::size_of,
    sync::Arc,
};

#[derive(Clone, Default)]
struct Step {
    pc: u32,
    park: bool,
    read: Option<usize>,
    write: Option<usize>,
    watch: Option<usize>,
    next: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Site {
    pc: u32,
    ordinal: u32,
}

#[derive(Debug, PartialEq, Eq)]
struct Run {
    first: u32,
    end: u32,
    bits: u64,
}

#[derive(Default)]
struct Maps(Vec<(usize, Vec<Run>)>);

impl Maps {
    fn word(&self, word: usize, ordinal: u32) -> u64 {
        let Ok(row) = self.0.binary_search_by_key(&word, |row| row.0) else {
            return 0;
        };
        let runs = &self.0[row].1;
        let index = runs.partition_point(|run| run.end <= ordinal);
        runs.get(index)
            .filter(|run| run.first <= ordinal)
            .map_or(0, |run| run.bits)
    }
}

struct ParkTable {
    sites: Box<[Site]>,
    program: Maps,
    watches: Maps,
}

impl ParkTable {
    // Only a site in this body can select a run. No word-PC or cross-body key.
    fn words(&self, index: usize, word: usize) -> [u64; 2] {
        let ordinal = self.sites[index].ordinal;
        let live = self.program.word(word, ordinal);
        [live, self.watches.word(word, ordinal) & !live]
    }
}

fn derive<const N: usize>(product: [&[Step]; N]) -> [Option<Box<ParkTable>>; N] {
    let mut eligible = true;
    let mut tables = product.map(|code| {
        let (keep, table) = derive_body(code);
        eligible &= keep;
        table
    });
    if !eligible {
        for table in tables.iter_mut().flatten() {
            table.watches = Maps::default();
        }
    }
    tables
}

fn derive_body(code: &[Step]) -> (bool, Option<Box<ParkTable>>) {
    let sites: Box<[_]> = code
        .iter()
        .enumerate()
        .filter(|(_, step)| step.park)
        .map(|(i, step)| Site {
            pc: step.pc,
            ordinal: u32::try_from(i).unwrap(),
        })
        .collect();
    let mut reachable = vec![false; code.len()];
    let mut incoming = vec![Vec::new(); code.len()];
    let mut stack = vec![0];
    while let Some(i) = stack.pop() {
        if !reachable[i] {
            reachable[i] = true;
            for &j in &code[i].next {
                incoming[j].push(i);
                stack.push(j);
            }
        }
    }
    // Even a body with no Await can invalidate watches on earlier bodies.
    let eligible = code
        .iter()
        .zip(&reachable)
        .all(|(op, &live)| live || op.watch.is_none());
    if sites.is_empty() {
        return (eligible, None);
    }
    let solve = |debug: bool| {
        let use_at = |op: &Step| if debug { op.watch } else { op.read };
        let words: BTreeSet<_> = code.iter().filter_map(use_at).map(|s| s / 64).collect();
        let mut maps = Maps::default();
        for word in words {
            let mask =
                |slot: Option<usize>| slot.filter(|s| s / 64 == word).map_or(0, |s| 1 << (s % 64));
            // Seed uses, not exits: an infinite loop can keep a reference live.
            let mut out = vec![0u64; code.len()];
            let mut input = vec![0u64; code.len()];
            let mut queue: VecDeque<_> = (0..code.len())
                .filter(|&i| reachable[i] && mask(use_at(&code[i])) != 0)
                .collect();
            while let Some(i) = queue.pop_front() {
                let before = mask(use_at(&code[i])) | (out[i] & !mask(code[i].write));
                if before != input[i] {
                    input[i] = before;
                    for &p in &incoming[i] {
                        if before & !out[p] != 0 {
                            out[p] |= before;
                            queue.push_back(p);
                        }
                    }
                }
            }
            let mut runs: Vec<Run> = Vec::new();
            for (k, site) in sites.iter().enumerate() {
                let i = site.ordinal as usize;
                let bits = if debug {
                    input[i]
                } else {
                    out[i] & !mask(code[i].write)
                };
                if bits == 0 {
                    continue;
                }
                // Stop at the *next site*, including an unreachable or zero site.
                let end = sites.get(k + 1).map_or(u32::MAX, |next| next.ordinal);
                if let Some(last) = runs.last_mut()
                    && last.end == site.ordinal
                    && last.bits == bits
                {
                    last.end = end;
                } else {
                    runs.push(Run {
                        first: site.ordinal,
                        end,
                        bits,
                    });
                }
            }
            if !runs.is_empty() {
                maps.0.push((word, runs));
            }
        }
        maps
    };
    let program = solve(false);
    let watches = if eligible {
        solve(true)
    } else {
        Maps::default()
    };
    (
        eligible,
        Some(Box::new(ParkTable {
            sites,
            program,
            watches,
        })),
    )
}

// Independent entry closure by repeated edge scans, not the candidate's DFS.
fn reachable_steps(code: &[Step]) -> BTreeSet<usize> {
    let mut reached = BTreeSet::from([0]);
    loop {
        let count = reached.len();
        for (i, op) in code.iter().enumerate() {
            if reached.contains(&i) {
                reached.extend(&op.next);
            }
        }
        if reached.len() == count {
            return reached;
        }
    }
}

// From a reachable Await, search for a use of this particular old value.
// Stop a path on its first replacement. No backwards analysis or compression.
fn oracle(code: &[Step], at: usize, slot: usize) -> [bool; 2] {
    let mut watched = code[at].watch == Some(slot);
    if code[at].write != Some(slot) {
        // A later trip around a loop can read this very Await operand again.
        let mut seen = BTreeSet::new();
        let mut pending = code[at].next.clone();
        while let Some(i) = pending.pop() {
            if !seen.insert(i) {
                continue;
            }
            if code[i].read == Some(slot) {
                return [true, false];
            }
            watched |= code[i].watch == Some(slot);
            if code[i].write != Some(slot) {
                pending.extend(&code[i].next);
            }
        }
    }
    [false, watched]
}

fn compare_product<const N: usize>(product: [(&[Step], usize); N]) -> [Option<Box<ParkTable>>; N] {
    let reached = product.map(|(code, _)| reachable_steps(code));
    let watches = product.iter().zip(&reached).all(|((code, _), entry)| {
        code.iter()
            .enumerate()
            .filter(|(_, op)| op.watch.is_some())
            .all(|(i, _)| entry.contains(&i))
    });
    let tables = derive(product.map(|(code, _)| code));
    for (i, (code, refs)) in product.into_iter().enumerate() {
        if let Some(table) = &tables[i] {
            check_table(table, code, refs, &reached[i], watches);
        } else {
            assert!(!code.iter().any(|op| op.park));
        }
    }
    tables
}

fn compare(code: &[Step], refs: usize) -> Box<ParkTable> {
    let [table] = compare_product([(code, refs)]);
    table.unwrap()
}

fn check_table(
    table: &ParkTable,
    code: &[Step],
    refs: usize,
    reached: &BTreeSet<usize>,
    watches: bool,
) {
    let mut index = 0;
    for (at, op) in code.iter().enumerate().filter(|(_, op)| op.park) {
        let site = table.sites[index];
        assert_eq!((site.pc, site.ordinal as usize), (op.pc, at));
        for word in 0..=refs.div_ceil(64) {
            let mut expected = [0u64; 2];
            if reached.contains(&at) {
                for slot in word * 64..refs.min(word * 64 + 64) {
                    for (bits, keep) in expected.iter_mut().zip(oracle(code, at, slot)) {
                        if keep {
                            *bits |= 1 << (slot % 64);
                        }
                    }
                }
            }
            if !watches {
                expected[1] = 0;
            }
            assert_eq!(
                table.words(index, word),
                expected,
                "site {site:?}, word {word}"
            );
        }
        index += 1;
    }
    assert_eq!(table.sites.len(), index);
}

fn wait(pc: u32, operand: usize, resume: usize) -> Step {
    Step {
        pc,
        park: true,
        read: Some(operand),
        next: vec![resume],
        ..Step::default()
    }
}

fn step(pc: u32, next: &[usize]) -> Step {
    Step {
        pc,
        next: next.to_vec(),
        ..Step::default()
    }
}

#[test]
fn two_branch_sites_match_path_search_including_cycles_without_exits() {
    // Two independently chosen subsets of five targets. Empty means exit.
    let targets = |bits: usize| (0..5).filter(|j| bits & (1 << j) != 0).collect::<Vec<_>>();
    let mut code = [
        wait(0, 0, 1),
        step(2, &[]),
        wait(4, 1, 3),
        step(5, &[4]),
        step(8, &[]),
    ];
    code[0].watch = Some(2);
    code[2].write = Some(2);
    code[2].watch = Some(2);
    code[3].read = Some(2);
    code[3].write = Some(1);
    code[4].watch = Some(1);
    for edges in 0..1024 {
        code[1].next = targets(edges);
        code[4].next = targets(edges >> 5);
        compare(&code, 3);
    }
}

#[test]
fn old_destination_and_pending_operand_are_not_resume_inputs() {
    let mut code = [wait(0, 0, 1), step(2, &[])];
    code[0].write = Some(64);
    code[0].watch = Some(64);
    code[1].read = Some(64);
    let table = compare(&code, 65);
    assert_eq!(table.words(0, 0), [0, 0]);
    assert_eq!(table.words(0, 1), [0, 1]);
    code[0].watch = None;
    code[1].watch = Some(64);
    assert_eq!(compare(&code, 65).words(0, 1), [0, 0]);
}

#[test]
fn unreachable_gap_splits_equal_runs_and_pc_is_not_ordinal() {
    let mut code = [
        step(0, &[1, 3]),
        wait(3, 0, 4),
        wait(5, 0, 4),
        wait(7, 0, 4),
        step(9, &[]),
    ];
    code[4].read = Some(63);
    let table = compare(&code, 64);
    assert_eq!(table.program.0[0].1.len(), 2);
    assert_eq!(table.words(1, 0), [0, 0]);
    // Using the dead site's PC as an ordinal aliases the last live run.
    assert_ne!(table.program.word(0, table.sites[1].pc), 0);
}

#[test]
fn identical_initialization_does_not_authorize_a_stale_or_forged_map() {
    let mut code = [wait(0, 0, 1), step(1, &[2]), step(2, &[])];
    code[2].read = Some(63);
    let old = compare(&code, 65);
    code[2].read = Some(64);
    let mut edited = compare(&code, 65);
    assert_eq!(old.sites, edited.sites);
    assert_ne!(old.words(0, 1), edited.words(0, 1));
    edited.program.0.clear();
    assert!(oracle(&code, 0, 64)[0]);
    assert_eq!(edited.words(0, 1)[0], 0);
    code[1].next = vec![0];
    let looping = compare(&code, 65);
    assert_eq!(looping.words(0, 0), [1, 0]);
    assert_eq!(looping.words(0, 1), [0, 0]);
}

#[test]
fn unreachable_watch_in_non_parking_body_strips_earlier_watches_but_not_program_roots() {
    let mut code = [wait(0, 0, 1), step(2, &[])];
    code[0].watch = Some(1);
    code[1].watch = Some(2);
    code[1].read = Some(1);
    let mut later = [step(0, &[1]), step(1, &[])];
    later[1].watch = Some(0);
    let [first, second] = compare_product([(&code, 3), (&later, 1)]);
    assert!(second.is_none());
    assert_eq!(first.unwrap().words(0, 0), [2, 4]);

    later[0].next.clear();
    let [first, second] = compare_product([(&code, 3), (&later, 1)]);
    assert!(second.is_none());
    let first = first.unwrap();
    assert!(first.watches.0.is_empty());
    assert_eq!(first.words(0, 0), [2, 0]);

    later[1].watch = None;
    let [first, _] = compare_product([(&code, 3), (&later, 1)]);
    assert_eq!(first.unwrap().words(0, 0), [2, 4]);
}

#[test]
fn repeated_operand_uses_one_run_and_excludes_the_final_site() {
    let mut code: Vec<_> = (0..16_384).map(|i| wait(i as u32, 0, i + 1)).collect();
    code.push(step(16_384, &[]));
    let [table] = derive([&code]);
    let table = table.unwrap();
    assert_eq!(
        table.program.0,
        [(
            0,
            vec![Run {
                first: 0,
                end: 16_383,
                bits: 1
            }]
        )]
    );
    assert_eq!(table.words(16_382, 0), [1, 0]);
    assert_eq!(table.words(16_383, 0), [0, 0]);
}

#[test]
fn header_cost_depends_on_site_count_and_nonempty_maps() {
    // Model two usize Arc counters. Identical row/run buffers cancel. Exclude
    // allocation rounding, capacity slack, and padding in enclosing objects.
    type CurrentSite = (Site, Option<Arc<Maps>>, Option<Arc<Maps>>);
    let headers = |sites: usize, maps: usize| {
        let current = size_of::<Box<[CurrentSite]>>()
            + sites * size_of::<CurrentSite>()
            + maps * (size_of::<Maps>() + 2 * size_of::<usize>());
        let candidate = size_of::<Option<Box<ParkTable>>>()
            + usize::from(sites != 0) * size_of::<ParkTable>()
            + sites * size_of::<Site>();
        (current, candidate)
    };
    let (old, new) = headers(1, 0);
    assert!(new > old);
    let (old, new) = headers(16_384, 1);
    assert!(new < old);
    if usize::BITS == 64 {
        assert_eq!(headers(0, 0), (16, 8));
        assert_eq!(headers(1, 0), (40, 80));
        assert_eq!(headers(1, 1), (80, 80));
        assert_eq!(headers(1, 2), (120, 80));
        assert_eq!(headers(16_384, 1), (393_272, 131_144));
    }
}
