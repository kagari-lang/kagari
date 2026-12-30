//! Independent x64 model of scalar storage and split mixed rows. No Kagari ABI.
use std::{alloc::Layout, cmp::Reverse, env, hint::black_box, time::Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Policy {
    Words,
    Declared,
    Grouped,
    Flattened,
}

const POLICIES: [Policy; 4] = [
    Policy::Words,
    Policy::Declared,
    Policy::Grouped,
    Policy::Flattened,
];

#[derive(Clone, Copy)]
struct Field {
    offset: usize,
    width: usize,
}

struct Record {
    layout: Layout,
    fields: Vec<Field>,
}

impl Record {
    fn scalar(width: usize, policy: Policy) -> Self {
        assert!(matches!(width, 1 | 2 | 4 | 8));
        let bytes = if policy == Policy::Words { 8 } else { width };
        Self {
            layout: Layout::from_size_align(bytes, bytes).unwrap(),
            fields: vec![Field {
                offset: 0,
                width: bytes,
            }],
        }
    }

    // Input is in logical order. Only the offset assignment sees the permutation.
    fn join(children: Vec<Self>, policy: Policy) -> Self {
        let place = |order: &[usize]| {
            let mut layout = Layout::new::<()>();
            let mut bases = vec![0; children.len()];
            for &i in order {
                (layout, bases[i]) = layout.extend(children[i].layout).unwrap();
            }
            (layout.pad_to_align(), bases)
        };
        let mut order: Vec<_> = (0..children.len()).collect();
        let (mut layout, mut bases) = place(&order);
        if matches!(policy, Policy::Grouped | Policy::Flattened) {
            order.sort_by_key(|&i| Reverse(children[i].layout.align()));
            let grouped = place(&order);
            if grouped.0.size() < layout.size() {
                (layout, bases) = grouped;
            }
        }
        let mut fields = Vec::new();
        for (child, base) in children.into_iter().zip(bases) {
            for mut f in child.fields {
                f.offset += base;
                fields.push(f);
            }
        }
        Self { layout, fields }
    }

    // One optional nested prefix, never a recursively expanded input graph.
    fn new(widths: &[usize], prefix: usize, policy: Policy) -> Self {
        let mut children: Vec<_> = widths.iter().map(|&w| Self::scalar(w, policy)).collect();
        if prefix > 0 && policy != Policy::Flattened {
            let nested = Self::join(children.drain(..prefix).collect(), policy);
            children.insert(0, nested);
        }
        Self::join(children, policy)
    }

    fn size(&self) -> usize {
        self.layout.size()
    }

    fn offsets(&self) -> Vec<usize> {
        self.fields.iter().map(|f| f.offset).collect()
    }

    fn store(&self, row: &mut [u8], words: &[u64]) {
        assert_eq!(words.len(), self.fields.len());
        for (&word, f) in words.iter().zip(&self.fields) {
            row[f.offset..f.offset + f.width].copy_from_slice(&word.to_le_bytes()[..f.width]);
        }
    }

    fn load(&self, row: &[u8]) -> Vec<u64> {
        self.fields
            .iter()
            .map(|f| {
                let mut word = [0; 8];
                word[..f.width].copy_from_slice(&row[f.offset..f.offset + f.width]);
                u64::from_le_bytes(word)
            })
            .collect()
    }
}

// Small object control only: header, ordinary reference prefix, word-rounded tail.
fn object(scalars: usize, roots: usize) -> (usize, usize) {
    let raw = 8 + 8 * roots + scalars.next_multiple_of(8);
    let class = [16, 32, 48, 64, 128, 256, 512]
        .into_iter()
        .find(|&n| n >= raw)
        .unwrap();
    (raw, class)
}

const EXAMPLE: &[usize] = &[1, 8, 1, 4];
const NESTED: &[usize] = &[8, 1, 4];

fn sizes() {
    for (name, widths, prefix, refs) in [
        ("interleaved", EXAMPLE, 0, 0),
        ("sorted", &[8, 4, 1, 1], 0, 0),
        ("nested", NESTED, 2, 0),
        ("point", &[4, 4], 0, 0),
        ("vector", &[4, 4], 0, 1),
        ("crossing", &[1, 8, 4], 0, 1),
        ("particle", &[8, 8, 8, 8, 8, 8, 4], 0, 0),
    ] {
        for policy in POLICIES {
            let r = Record::new(widths, prefix, policy);
            println!(
                "{name} {policy:?}: scalar_stride={} object_raw_class={:?} offsets={:?}",
                r.size(),
                object(r.size(), refs),
                r.offsets()
            );
        }
    }
}

#[derive(Clone, Copy)]
enum Work {
    Sequential,
    Shuffled,
    Update,
    CopyChild,
    Extract,
    Insert,
}

struct Sample {
    rows: Vec<u8>,
    stride: usize,
    counter: usize,
    flag: usize,
    output: Vec<u8>,
    times: Vec<u128>,
    record: Record,
}

impl Sample {
    fn new(policy: Policy, n: usize, nested: bool) -> Self {
        let record = if nested {
            Record::new(NESTED, 2, policy)
        } else {
            Record::new(EXAMPLE, 0, policy)
        };
        let stride = record.size();
        let mut rows = vec![0; n * stride];
        for (i, row) in rows.chunks_exact_mut(stride).enumerate() {
            let words = [23, !(i as u64), (i & 1) as u64, i as u64];
            let input = &words[usize::from(nested)..];
            record.store(row, input);
            if i == 0 || i == n - 1 {
                assert_eq!(record.load(row), input);
            }
        }
        Self {
            rows,
            stride,
            counter: record.fields.last().unwrap().offset,
            flag: record.fields[1].offset,
            output: vec![0; n * 16],
            times: Vec::with_capacity(12),
            record,
        }
    }

    // Only the counter's low four bytes are touched; A is a spacing control.
    #[inline(never)]
    fn run(&mut self, work: Work, order: &[usize]) -> u64 {
        let mut sum = 0;
        let counter = self.counter;
        let read = |row: &[u8]| u32::from_le_bytes(row[counter..counter + 4].try_into().unwrap());
        match work {
            Work::Sequential => {
                for row in self.rows.chunks_exact(self.stride) {
                    sum += u64::from(read(row));
                }
            }
            Work::Shuffled => {
                for &i in order {
                    sum += u64::from(read(&self.rows[i * self.stride..]));
                }
            }
            Work::Update => {
                for row in self.rows.chunks_exact_mut(self.stride) {
                    let next = read(row) + 1;
                    row[counter..counter + 4].copy_from_slice(&next.to_le_bytes());
                    sum += u64::from(next);
                }
            }
            Work::Insert => {
                for (dst, src) in self
                    .rows
                    .chunks_exact_mut(self.stride)
                    .zip(self.output.chunks_exact(16))
                {
                    if self.counter >= 16 {
                        dst[..16].copy_from_slice(src);
                    } else {
                        dst[..8].copy_from_slice(&src[..8]);
                        dst[self.flag] = src[8];
                    }
                    sum += u64::from(dst[self.flag]);
                }
            }
            Work::CopyChild | Work::Extract => {
                // All padding initialized; only an intact child permits a block transfer.
                for (src, dst) in self
                    .rows
                    .chunks_exact(self.stride)
                    .zip(self.output.chunks_exact_mut(16))
                {
                    if matches!(work, Work::Extract) && self.counter >= 16 {
                        dst.copy_from_slice(&src[..16]);
                    } else {
                        dst[..8].copy_from_slice(&src[..8]);
                        dst[8] = src[self.flag];
                    }
                    sum += u64::from(dst[8]);
                }
                black_box(&self.output);
            }
        }
        black_box(&self.rows);
        sum
    }
}

fn measure(nested: bool) {
    println!("nested: {nested}");
    let n = 1_000_000;
    let mut order: Vec<_> = (0..n).collect();
    let mut seed = 17u64;
    for i in (1..n).rev() {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        order.swap(i, (seed >> 32) as usize % (i + 1));
    }
    let initial = n as u64 * (n - 1) as u64 / 2;
    for (name, work) in [
        ("seq", Work::Sequential),
        ("shuffle", Work::Shuffled),
        ("update", Work::Update),
        ("child", Work::CopyChild),
        ("extract", Work::Extract),
        ("insert", Work::Insert),
    ] {
        if !nested && matches!(work, Work::CopyChild | Work::Extract | Work::Insert) {
            continue;
        }
        let mut samples = POLICIES.map(|p| Sample::new(p, n, nested));
        if matches!(work, Work::Insert) {
            for s in &mut samples {
                for (i, row) in s.output.chunks_exact_mut(16).enumerate() {
                    row[..8].copy_from_slice(&(i as u64).to_le_bytes());
                    row[8] = 1 - (i & 1) as u8;
                }
            }
        }
        for round in 0..14 {
            for k in 0..4 {
                let s = &mut samples[(round + k) % 4];
                let start = Instant::now();
                let sum = s.run(work, &order);
                let ns = start.elapsed().as_nanos();
                assert_eq!(
                    sum,
                    match work {
                        Work::Update => initial + n as u64 * (round as u64 + 1),
                        Work::CopyChild | Work::Extract | Work::Insert => n as u64 / 2,
                        _ => initial,
                    }
                );
                if round >= 2 {
                    s.times.push(ns);
                }
            }
        }
        for (p, s) in POLICIES.into_iter().zip(&mut samples) {
            if matches!(work, Work::Update | Work::Insert) {
                for (i, row) in s.rows.chunks_exact(s.stride).enumerate() {
                    let i = i as u64;
                    let words = if matches!(work, Work::Update) {
                        [23, !i, i & 1, i + 14]
                    } else {
                        [23, i, 1 - (i & 1), i]
                    };
                    assert_eq!(s.record.load(row), &words[usize::from(nested)..]);
                }
            }
            if matches!(work, Work::CopyChild | Work::Extract) {
                for (i, row) in s.output.chunks_exact(16).enumerate() {
                    assert_eq!(&row[..8], &(!(i as u64)).to_le_bytes());
                    assert_eq!(row[8], (i & 1) as u8);
                }
            }
            s.times.sort_unstable();
            println!(
                "{name} {p:?} median_us={:.1}",
                (s.times[5] + s.times[6]) as f64 / 2000.0
            );
        }
    }
}

fn main() {
    sizes();
    if env::args().any(|s| s == "--measure") {
        measure(false);
        measure(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_repeat_covers_exactly_the_admitted_slots() {
        // Model whole slots, not bytes, allocation or the collector. Distinct
        // sentinels catch both a missing tail and stores outside the claim.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Slot {
            Guard,
            Unwritten,
            Immediate(u8),
            Shared(usize),
        }

        for seed in [Slot::Immediate(0), Slot::Shared(42)] {
            for count in 0..16 {
                let mut slots = [Slot::Guard; 17];
                slots[1..1 + count].fill(Slot::Unwritten);
                let mut next = 1;
                for width in [8, 4, 2, 1] {
                    if count & width != 0 {
                        for slot in &mut slots[next..next + width] {
                            assert_eq!(*slot, Slot::Unwritten);
                            *slot = seed;
                        }
                        next += width;
                    }
                }
                assert_eq!(next, count + 1);
                for (i, slot) in slots.into_iter().enumerate() {
                    assert_eq!(
                        slot,
                        if (1..=count).contains(&i) {
                            seed
                        } else {
                            Slot::Guard
                        }
                    );
                }
            }
        }
    }

    #[test]
    fn stride_and_class_are_independent() {
        for (widths, prefix, strides) in [
            (EXAMPLE, 0, [32, 24, 16, 16]),
            (NESTED, 2, [24, 24, 24, 16]),
            (&[4, 4], 0, [16, 8, 8, 8]),
            (&[8, 8, 8, 8, 8, 8, 4], 0, [56; 4]),
        ] {
            assert_eq!(
                POLICIES.map(|p| Record::new(widths, prefix, p).size()),
                strides
            );
        }
        assert_eq!(object(16, 1), (32, 32));
        assert_eq!(object(8, 1), (24, 32));
        assert_eq!(object(24, 1), (40, 48));
        assert_eq!(
            Record::new(&[1, 8, 1], 0, Policy::Grouped).offsets(),
            [8, 0, 9]
        );
    }

    #[test]
    fn ordinals_and_nested_copy_do_not_follow_address_order() {
        let r = Record::new(EXAMPLE, 0, Policy::Grouped);
        assert_eq!(r.offsets(), [12, 0, 13, 8]);
        let mut row = [0; 16];
        r.store(&mut row, &[0x12, u64::MAX, 0x34, 0x11223344]);
        assert_eq!(
            row,
            [
                255, 255, 255, 255, 255, 255, 255, 255, 0x44, 0x33, 0x22, 0x11, 0x12, 0x34, 0, 0
            ]
        );
        let child = Record::new(&NESTED[..2], 0, Policy::Grouped);
        let parent = Record::new(NESTED, 2, Policy::Flattened);
        assert_eq!(parent.offsets(), [0, 8, 12]);
        parent.store(&mut row, &[42, 1, 17]);
        assert_eq!(child.load(&row), [42, 1]);
        let mut out = [0; 16];
        child.store(&mut out, &[99, 0]);
        let mut clobbered = row;
        clobbered.copy_from_slice(&out);
        assert_eq!(parent.load(&clobbered), [99, 0, 0]);
        child.store(&mut row, &[99, 0]);
        assert_eq!(parent.load(&row), [99, 0, 17]);
        let reversed = Record::new(&[1, 8, 4], 2, Policy::Flattened);
        assert_eq!(reversed.offsets(), [12, 0, 8]);
        reversed.store(&mut row, &[1, 42, 17]);
        assert_ne!(Record::new(&[1, 8], 0, Policy::Grouped).load(&row), [1, 42]);
    }

    #[test]
    fn exhaustive_short_records() {
        for len in 1..=6 {
            for mask in 0..4usize.pow(len) {
                let widths: Vec<_> = (0..len).map(|i| 1usize << (mask >> (i * 2) & 3)).collect();
                let bytes = widths.iter().sum::<usize>();
                let min = bytes.next_multiple_of(*widths.iter().max().unwrap());
                for prefix in [0, widths.len() / 2] {
                    for policy in POLICIES {
                        let r = Record::new(&widths, prefix, policy);
                        if policy == Policy::Flattened || (prefix == 0 && policy == Policy::Grouped)
                        {
                            assert_eq!(r.size(), min);
                            let declared = Record::new(&widths, 0, Policy::Declared);
                            if declared.size() == min {
                                assert_eq!(r.offsets(), declared.offsets());
                            }
                        }
                        let mut touched = vec![false; r.size()];
                        let mut words = Vec::new();
                        for (i, f) in r.fields.iter().enumerate() {
                            assert_eq!(f.offset % f.width, 0);
                            for b in &mut touched[f.offset..f.offset + f.width] {
                                assert!(!*b);
                                *b = true;
                            }
                            words.push((u64::MAX >> (64 - widths[i] * 8)) - i as u64);
                        }
                        let mut row = vec![0; r.size()];
                        r.store(&mut row, &words);
                        assert_eq!(r.load(&row), words);
                    }
                }
            }
        }
    }

    // Scalar payload is deliberately independent of the owner slot and occupancy.
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Span {
        owner: usize,
        start: u32,
        end: u32,
    }

    struct Split {
        refs: Vec<usize>,
        bounds: Vec<[u32; 2]>,
        live: Vec<u8>,
    }

    impl Split {
        fn new(n: usize) -> Self {
            Self {
                refs: vec![0; n],
                bounds: vec![[0; 2]; n],
                live: vec![0; n.div_ceil(8)],
            }
        }

        fn replace(&mut self, index: usize, row: Option<Span>) {
            self.refs[index] = row.map_or(0, |s| s.owner);
            if let Some(s) = row {
                self.bounds[index] = [s.start, s.end];
            }
            let bit = 1 << (index % 8);
            let byte = &mut self.live[index / 8];
            *byte = if row.is_some() {
                *byte | bit
            } else {
                *byte & !bit
            };
        }

        fn read(&self, index: usize) -> Option<Span> {
            (self.live[index / 8] & (1 << (index % 8)) != 0).then(|| Span {
                owner: self.refs[index],
                start: self.bounds[index][0],
                end: self.bounds[index][1],
            })
        }

        fn moved(&self, n: usize, budget: usize) -> Option<Self> {
            let bytes = n.checked_mul(16)?.checked_add(n.div_ceil(8))?;
            // Logical x64 payload peak, excluding allocator slack, cards and headers.
            let old = self.refs.len() * 16 + self.live.len();
            if old.checked_add(bytes)? > budget {
                return None;
            }
            let mut next = Self::new(n);
            for i in 0..n.min(self.refs.len()) {
                next.replace(i, self.read(i));
            }
            Some(next)
        }
    }

    #[test]
    fn destination_cards_cover_slots_not_rows() {
        let mut slots = [0; 72];
        let mut occupied = [false; 24];
        slots[57..63].copy_from_slice(&[13, 99, 13, 11, 11, 12]);
        occupied[19..21].fill(true);
        let mut copy = |from: usize, to: usize, count: usize| {
            let dst = to * 3;
            let end = dst + count * 3;
            slots.copy_within(from * 3..(from + count) * 3, dst);
            occupied.copy_within(from..from + count, to);
            (dst / 64, (end - 1) / 64, slots, occupied)
        };
        let (first, last, _, _) = copy(19, 21, 1);
        assert_eq!((first, last), (0, 1));
        let (_, _, single, live) = copy(23, 19, 1);
        assert_eq!(&live[19..], &[false, true, true, false, false]);
        assert_eq!(single[64], 99);
        assert_eq!(single.iter().filter(|&&id| id == 99).count(), 1);
        let (a, b, up, live) = copy(20, 21, 3);
        assert_eq!((a, b), (0, 1));
        assert_eq!(&up[60..], &[11, 11, 12, 11, 11, 12, 13, 99, 13, 0, 0, 0]);
        assert_eq!(&live[20..], &[true, true, true, false]);
        let (_, _, mut down, mut live) = copy(21, 20, 3);
        assert_eq!(&down[60..], &[11, 11, 12, 13, 99, 13, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&live[20..], &[true, true, false, false]);
        down[63..66].fill(0);
        live[21] = false;
        assert!(!down.contains(&99));
        assert_eq!(&live[20..], &[true, false, false, false]);
    }

    #[test]
    fn split_slots_keep_aliases_without_retaining_vacancies() {
        let mut s = Split::new(65);
        let span = Span {
            owner: 77,
            start: 0,
            end: 42,
        };
        s.replace(63, Some(span));
        s.replace(64, Some(span));
        let saved = s.read(63);
        s.replace(63, None);
        assert_eq!(s.refs[63], 0);
        assert_eq!(s.read(63), None);
        assert!(s.moved(128, 1049 + 2064 - 1).is_none());
        assert!(s.moved(usize::MAX, usize::MAX).is_none());
        assert_eq!(s.read(64), saved);
        let mut larger = s.moved(128, 1049 + 2064).unwrap();
        assert_eq!(larger.read(64), Some(span));
        larger.replace(64, Some(Span { owner: 99, ..span }));
        assert_eq!(saved, Some(span));
        assert!(!larger.refs.contains(&77));
        assert!(
            larger
                .moved(64, 2064 + 1032)
                .unwrap()
                .refs
                .iter()
                .all(|&v| v == 0)
        );
    }
}
