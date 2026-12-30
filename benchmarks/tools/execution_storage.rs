//! Standalone synchronous storage model. IDs stand for roots, not addresses.
//! Run as a rustc test binary; see the execution data model for scope.
use std::{
    mem::{size_of, take},
    ptr,
};

type Slot = usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SegmentStart {
    ingress: usize,
    roots: usize,
    captures: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SiteKey {
    binding: u32,
    site: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RawCapture {
    key: SiteKey,
    tail: u8,
    route: u8,
    reserved: u16,
}

#[derive(Default)]
struct Storage {
    roots: Vec<Slot>,
    captures: Vec<RawCapture>,
    segments: Vec<SegmentStart>,
}

#[derive(Debug, PartialEq)]
enum Fault {
    Limit,
    Allocation,
    Invalid,
    Conversion,
}

fn bytes<T>(bank: &Vec<T>, extra: usize) -> Result<usize, Fault> {
    bank.len()
        .checked_add(extra)
        .ok_or(Fault::Limit)?
        .max(bank.capacity())
        .checked_mul(size_of::<T>())
        .filter(|&n| n <= isize::MAX as usize)
        .ok_or(Fault::Limit)
}

// Allocate before dropping the old buffer, forcing relocation on growth.
// Preflight already charged the minimum of every bank, but not allocator slack.
fn grow<T: Copy>(bank: &mut Vec<T>, extra: usize, free: &mut usize) -> Result<(), Fault> {
    let needed = bank.len().checked_add(extra).ok_or(Fault::Limit)?;
    if needed <= bank.capacity() {
        return Ok(());
    }
    let mut next = Vec::new();
    next.try_reserve_exact(needed)
        .map_err(|_| Fault::Allocation)?;
    install(bank, next, needed, free)
}

fn install<T: Copy>(
    bank: &mut Vec<T>,
    mut next: Vec<T>,
    needed: usize,
    free: &mut usize,
) -> Result<(), Fault> {
    let slack = (next.capacity() - needed)
        .checked_mul(size_of::<T>())
        .ok_or(Fault::Limit)?;
    *free = free.checked_sub(slack).ok_or(Fault::Limit)?;
    for &item in bank.iter() {
        next.push(item);
    }
    *bank = next;
    Ok(())
}

impl Storage {
    fn required(&self, roots: usize, captures: usize, starts: usize) -> Result<usize, Fault> {
        let slots = bytes(&self.roots, roots)?;
        let trace = bytes(&self.captures, captures)?;
        let marks = bytes(&self.segments, starts)?;
        slots
            .checked_add(trace)
            .and_then(|n| n.checked_add(marks))
            .ok_or(Fault::Limit)
    }

    fn enter(&mut self, ingress: usize, limit: usize) -> Result<(), Fault> {
        if self.segments.last().is_some_and(|s| s.ingress >= ingress) {
            return Err(Fault::Invalid);
        }
        let mut free = limit
            .checked_sub(self.required(0, 0, 1)?)
            .ok_or(Fault::Limit)?;
        grow(&mut self.segments, 1, &mut free)?;
        self.segments.push(SegmentStart {
            ingress,
            roots: self.roots.len(),
            captures: self.captures.len(),
        });
        Ok(())
    }

    // Enter with private cursors already synchronized into Rust-visible lengths.
    fn reserve(
        &mut self,
        roots: usize,
        captures: usize,
        limit: usize,
        fail_capture: bool,
    ) -> Result<(), Fault> {
        let minimum = self.required(roots, captures, 0)?;
        let mut free = limit.checked_sub(minimum).ok_or(Fault::Limit)?;
        grow(&mut self.roots, roots, &mut free)?;
        if fail_capture && captures > self.captures.capacity() - self.captures.len() {
            return Err(Fault::Allocation);
        }
        grow(&mut self.captures, captures, &mut free)
    }

    fn publish(&mut self, slots: &[Slot], trace: &[RawCapture], limit: usize) -> Result<(), Fault> {
        if self.segments.is_empty() {
            return Err(Fault::Invalid);
        }
        self.reserve(slots.len(), trace.len(), limit, false)?;
        for &slot in slots {
            self.roots.push(slot);
        }
        for &site in trace {
            self.captures.push(site);
        }
        Ok(())
    }

    fn leave(&mut self) {
        let mark = self.segments.pop().unwrap();
        self.roots.truncate(mark.roots);
        self.captures.truncate(mark.captures);
    }

    // Validate the whole partition before visiting any slot, not site liveness.
    fn visit(&self, frame_count: usize, visit: impl FnMut(&Slot)) -> Result<(), Fault> {
        let mut previous = None;
        for &s in &self.segments {
            let ordered = match previous {
                None => s.roots == 0 && s.captures == 0,
                Some(SegmentStart {
                    ingress,
                    roots,
                    captures,
                }) => s.ingress > ingress && s.roots >= roots && s.captures >= captures,
            };
            if !ordered
                || s.ingress >= frame_count
                || s.roots > self.roots.len()
                || s.captures > self.captures.len()
            {
                return Err(Fault::Invalid);
            }
            previous = Some(s);
        }
        if previous.is_none() && (!self.roots.is_empty() || !self.captures.is_empty()) {
            return Err(Fault::Invalid);
        }
        self.roots.iter().for_each(visit);
        Ok(())
    }
}

const A: SiteKey = SiteKey {
    binding: 7,
    site: 1,
};
const B: SiteKey = SiteKey {
    binding: 8,
    site: 1,
};
const C: SiteKey = SiteKey {
    binding: 9,
    site: 1,
};
const D: SiteKey = SiteKey {
    binding: 10,
    site: 1,
};

fn trace(key: SiteKey) -> RawCapture {
    RawCapture {
        key,
        tail: 0,
        route: 1,
        reserved: 0,
    }
}

// One checked scalar + mandatory object, or a scalar alternative with null.
// A managed source must be unpacked before a destination can change.
#[derive(Clone, Copy)]
enum Reply {
    Direct(u64, Slot),
    Managed(Option<(u64, Slot)>),
}

struct BridgeSink {
    segment: usize,
    key: SiteKey,
    root_end: usize,
}

impl BridgeSink {
    // The checked site supplies the ancestor base and last-use input width.
    // This fixture has exactly one continuation slot: the reserved result.
    fn at_exit(s: &Storage, key: SiteKey, base: usize, inputs: usize) -> Result<Self, Fault> {
        let segment = s.segments.len().checked_sub(1).ok_or(Fault::Invalid)?;
        let root_end = base.checked_add(1).ok_or(Fault::Invalid)?;
        if base < s.segments[segment].roots || root_end.checked_add(inputs) != Some(s.roots.len()) {
            return Err(Fault::Invalid);
        }
        Ok(Self {
            segment,
            key,
            root_end,
        })
    }

    fn complete(self, s: &mut Storage, expected: SiteKey, source: Reply) -> Result<u64, Fault> {
        let mark = s.segments.last().ok_or(Fault::Invalid)?;
        if self.segment != s.segments.len() - 1
            || self.key != expected
            || self.root_end != s.roots.len()
            || self.root_end <= mark.roots
        {
            return Err(Fault::Invalid);
        }
        let (word, root) = match source {
            Reply::Direct(word, root) => (word, root),
            Reply::Managed(value) => value.ok_or(Fault::Conversion)?,
        };
        if (word == 0) != (root == 0) {
            return Err(Fault::Invalid);
        }
        s.roots[self.root_end - 1] = root;
        Ok(word)
    }
}

fn expect_roots(s: &Storage, frames: usize, expected: &[Slot]) {
    for _ in 0..2 {
        let mut seen = Vec::new();
        s.visit(frames, |root| seen.push(*root)).unwrap();
        assert_eq!(seen, expected);
    }
}

fn outer() -> Storage {
    let mut s = Storage::default();
    s.enter(0, usize::MAX).unwrap();
    s.publish(&[11, 12], &[trace(A), trace(B)], usize::MAX)
        .unwrap();
    s
}

fn force_growth(s: &Storage) -> (usize, usize) {
    (
        s.roots.capacity() - s.roots.len() + 1,
        s.captures.capacity() - s.captures.len() + 1,
    )
}

#[test]
fn nested_drive_moves_banks_but_returns_to_private_caller() {
    for (source, expected, roots) in [
        (Reply::Direct(21, 51), Ok(21), [11, 51]),
        (Reply::Managed(Some((21, 51))), Ok(21), [11, 51]),
        (Reply::Managed(None), Err(Fault::Conversion), [11, 12]),
        (Reply::Direct(21, 0), Err(Fault::Invalid), [11, 12]),
        (Reply::Direct(0, 0), Ok(0), [11, 0]),
    ] {
        let mut s = outer();
        let bridge = BridgeSink {
            segment: 0,
            key: B,
            root_end: s.roots.len(),
        };
        let old = (s.roots.as_ptr(), s.captures.as_ptr());
        s.enter(2, usize::MAX).unwrap();
        let (r, t) = force_growth(&s);
        s.reserve(r, t, usize::MAX, false).unwrap();
        s.publish(&[31], &[trace(D)], usize::MAX).unwrap();
        assert_ne!(old.0, s.roots.as_ptr());
        assert_ne!(old.1, s.captures.as_ptr());
        expect_roots(&s, 3, &[11, 12, 31]);
        s.leave();
        assert_eq!(s.captures, [trace(A), trace(B)]);
        assert_eq!(bridge.complete(&mut s, B, source), expected);
        expect_roots(&s, 2, &roots);
        s.leave();
        expect_roots(&s, 0, &[]);
    }
}

#[test]
fn temporary_input_end_is_not_the_reserved_return_end() {
    let mut s = outer();
    s.publish(&[77], &[], usize::MAX).unwrap();
    let bridge = BridgeSink::at_exit(&s, B, 1, 1).unwrap();
    expect_roots(&s, 1, &[11, 12, 77]);
    // C now owns 77 outside the machine bank. Trim its old input, not B's result.
    s.roots.truncate(2);
    expect_roots(&s, 2, &[11, 12]);
    assert_eq!(
        bridge.complete(&mut s, B, Reply::Managed(Some((21, 51)))),
        Ok(21)
    );
    expect_roots(&s, 2, &[11, 51]);
    s.roots.truncate(1);
    assert!(matches!(
        BridgeSink::at_exit(&s, B, 1, 0),
        Err(Fault::Invalid)
    ));
}

// Model writeback by slot identity, not by value. End the read loan before
// updating anything; a snapshot or a deduplicated visit is insufficient.
fn relocate(s: &mut Storage, frames: usize) {
    let mut homes = Vec::new();
    s.visit(frames, |slot| {
        homes.push(s.roots.iter().position(|x| ptr::eq(x, slot)).unwrap());
    })
    .unwrap();
    for home in homes {
        if s.roots[home] != 0 {
            s.roots[home] += 100;
        }
    }
}

#[test]
fn allocating_exit_refreshes_each_alias_before_commit_or_failure() {
    for fail in [false, true] {
        let mut s = Storage::default();
        s.enter(0, usize::MAX).unwrap();
        // Ancestor and staged alias, old destination, last-use source.
        s.publish(&[11, 11, 12, 77], &[], usize::MAX).unwrap();
        let sink = BridgeSink::at_exit(&s, B, 2, 1).unwrap();
        relocate(&mut s, 1);
        assert_eq!(s.roots, [111, 111, 112, 177]);

        // A separate reentrant control grows the bank during admission.
        s.enter(2, usize::MAX).unwrap();
        let (extra, _) = force_growth(&s);
        s.reserve(extra, 0, usize::MAX, false).unwrap();
        s.publish(&[31, 0], &[], usize::MAX).unwrap();
        relocate(&mut s, 3);
        assert_eq!(s.roots, [211, 211, 212, 277, 131, 0]);
        s.leave();
        assert_eq!(s.roots.pop(), Some(277));
        let output = Reply::Managed((!fail).then_some((21, 51)));
        let result = sink.complete(&mut s, B, output);
        if fail {
            assert_eq!(result, Err(Fault::Conversion));
            expect_roots(&s, 1, &[211, 211, 212]);
        } else {
            assert_eq!(result, Ok(21));
            expect_roots(&s, 1, &[211, 211, 51]);
        }
        s.leave();
        expect_roots(&s, 0, &[]);
    }
}

#[test]
fn private_return_needs_caller_reload_even_after_bank_writeback() {
    // Two suspended callers each retain a machine copy of the same reference.
    // The ordinary return skips Runtime finish, so bank writeback alone loses.
    let saved = [11, 11];
    let mut bank = saved;
    let mut s = Storage::default();
    s.enter(0, usize::MAX).unwrap();
    s.publish(&bank, &[], usize::MAX).unwrap();
    s.publish(&[77], &[], usize::MAX).unwrap();
    relocate(&mut s, 1);
    assert_eq!(s.roots.pop(), Some(177));
    bank.copy_from_slice(&s.roots);
    s.leave();

    // Only the relocated ID resolves. Suppress each caller reload in turn.
    let resume = |skip: Option<usize>| {
        let mut registers = saved;
        for caller in (0..registers.len()).rev() {
            if Some(caller) != skip {
                registers[caller] = bank[caller];
            }
            if registers[caller] != 111 {
                return Err(caller);
            }
        }
        Ok(())
    };
    assert_eq!(resume(None), Ok(()));
    assert_eq!(resume(Some(0)), Err(0));
    assert_eq!(resume(Some(1)), Err(1));
}

// The exposed callback prefix is not the child's private depth or root base.
#[derive(Clone)]
struct TokenBanks {
    pending: usize,
    root_base: usize,
    inputs: [usize; 2],
    outgoing: [Slot; 3],
    renewed_credit: Option<usize>,
}

impl TokenBanks {
    fn expose(&mut self, depth: usize, base: usize) {
        self.pending = depth;
        self.root_base = base;
    }

    fn consume(&mut self) -> [usize; 2] {
        self.outgoing.fill(0);
        take(&mut self.inputs)
    }

    fn resume_private(&mut self, published_base: usize) {
        self.expose(0, published_base);
        self.renewed_credit = None;
    }

    fn materialize(&mut self, sites: &[usize], word: usize) -> Vec<usize> {
        let mut frames = sites[..take(&mut self.pending)].to_vec();
        // Ancestor PCs stop at the call into the youngest, not its operation.
        frames.push(word);
        frames
    }
}

#[test]
fn token_exit_restores_prefix_before_zero_input_call_and_return() {
    let sites = [17, 41];
    for depth in 0..=sites.len() {
        for word in [74, 82] {
            let mut banks = TokenBanks {
                pending: 0,
                root_base: 3,
                inputs: [2, 0],
                outgoing: [77, 0, 99],
                renewed_credit: Some(8),
            };
            let base = 3 + depth * 4;
            banks.expose(depth, base);
            let mut failed = banks.clone();
            let mut fault = failed.materialize(&sites, word);
            assert_eq!(fault.pop(), Some(word));
            assert_eq!(fault, sites[..depth]);

            assert_eq!(banks.consume(), [2, 0]);
            banks.resume_private(3);
            assert_eq!((banks.pending, banks.root_base), (0, 3));
            assert_eq!(banks.renewed_credit, None);
            assert_eq!(banks.outgoing, [0; 3]);

            // A zero-input consumer writes no descriptor before exposure.
            banks.expose(depth, base);
            assert_eq!(banks.consume(), [0; 2]);
            let mut frames = banks.materialize(&sites, 93);
            assert_eq!(frames.pop(), Some(93));
            for caller in sites[..depth].iter().rev() {
                assert_eq!(frames.pop(), Some(*caller));
            }
            assert!(frames.is_empty());
            assert_eq!(banks.pending, 0);
        }
    }
}

#[test]
fn reject_vm_predecessor_wrong_home_and_suspended_owner() {
    let vm = [A, C];
    let predecessor = vm[vm.len() - 2];
    let mut s = outer();
    for source in [Reply::Direct(21, 51), Reply::Managed(Some((21, 51)))] {
        for (key, end) in [(predecessor, 2), (B, 1), (B, 3), (B, 0)] {
            let sink = BridgeSink {
                segment: 0,
                key,
                root_end: end,
            };
            assert_eq!(sink.complete(&mut s, B, source), Err(Fault::Invalid));
            expect_roots(&s, 2, &[11, 12]);
        }
        s.enter(2, usize::MAX).unwrap();
        s.publish(&[31], &[], usize::MAX).unwrap();
        let sink = BridgeSink {
            segment: 0,
            key: B,
            root_end: 3,
        };
        assert_eq!(sink.complete(&mut s, B, source), Err(Fault::Invalid));
        expect_roots(&s, 3, &[11, 12, 31]);
        s.leave();
    }
}

#[test]
fn oversized_request_and_unbudgeted_allocator_slack_leave_banks_untouched() {
    let mut s = outer();
    let old = s.roots.as_ptr();
    let (r, _) = force_growth(&s);
    let too_many = isize::MAX as usize / size_of::<RawCapture>() + 1;
    assert_eq!(s.reserve(r, too_many, usize::MAX, false), Err(Fault::Limit));
    let needed = s.roots.len() + r;
    let oversized = Vec::with_capacity(needed + 1);
    let mut free = 0;
    assert_eq!(
        install(&mut s.roots, oversized, needed, &mut free),
        Err(Fault::Limit)
    );
    assert_eq!(old, s.roots.as_ptr());
    expect_roots(&s, 1, &[11, 12]);
}

#[test]
fn preflight_denial_and_partial_allocation_failure_are_distinct() {
    let mut s = outer();
    s.enter(2, usize::MAX).unwrap();
    let old = s.roots.as_ptr();
    let (r, t) = force_growth(&s);
    let initial = s.required(0, 0, 0).unwrap();
    let limit = s.required(r, t, 0).unwrap() - 1;
    assert_eq!(s.reserve(r, t, limit, true), Err(Fault::Limit));
    assert_eq!(
        s.reserve(usize::MAX, 0, usize::MAX, false),
        Err(Fault::Limit)
    );
    assert_eq!(old, s.roots.as_ptr());
    assert_eq!(s.required(0, 0, 0), Ok(initial));
    let old_capacity = s.roots.capacity();
    assert_eq!(s.reserve(r, t, usize::MAX, true), Err(Fault::Allocation));
    assert_ne!(old, s.roots.as_ptr());
    let charged = initial + (s.roots.capacity() - old_capacity) * size_of::<Slot>();
    assert_eq!(s.required(0, 0, 0), Ok(charged));
    expect_roots(&s, 3, &[11, 12]);
    assert_eq!(s.captures, [trace(A), trace(B)]);
    s.leave();
    s.leave();
    assert_eq!(s.required(0, 0, 0), Ok(charged));
    s.enter(0, charged).unwrap();
    s.publish(&[99, 100], &[trace(B)], charged).unwrap();
    expect_roots(&s, 1, &[99, 100]);
}

#[test]
fn repeated_empty_partitions_and_invalid_marks() {
    let mut s = Storage::default();
    s.enter(0, usize::MAX).unwrap();
    s.publish(&[11], &[], usize::MAX).unwrap();
    for i in 1..4 {
        s.enter(i, usize::MAX).unwrap();
    }
    s.publish(&[], &[trace(D)], usize::MAX).unwrap();
    expect_roots(&s, 4, &[11]);
    let reject =
        |s: &Storage| assert_eq!(s.visit(4, |_| panic!("partial scan")), Err(Fault::Invalid));
    for (index, ingress, roots, captures) in [
        (0, 0, 1, 0),
        (2, 2, 0, 0),
        (2, 1, 1, 0),
        (3, 3, 2, 0),
        (3, 3, 1, 2),
        (3, 4, 1, 0),
    ] {
        let good = s.segments[index];
        s.segments[index] = SegmentStart {
            ingress,
            roots,
            captures,
        };
        reject(&s);
        s.segments[index] = good;
    }
    s.segments.clear();
    reject(&s);
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Owner {
    Vm(usize),
    Machine,
}

#[derive(Default)]
struct Guards {
    records: Vec<(Owner, usize)>,
    scoped: Vec<Slot>,
}

impl Guards {
    fn push(&mut self, owner: Owner, receiver: Slot) {
        self.records.push((owner, self.scoped.len()));
        self.scoped.push(receiver);
    }

    fn leave(&mut self, floor: usize, owner: Owner, receiver: Slot) -> Result<(), Fault> {
        let count = self.records[floor..]
            .iter()
            .rev()
            .take_while(|&&(tag, _)| tag == owner)
            .count();
        let start = self.records.len() - count;
        let local = &self.records[start..];
        if local
            .iter()
            .enumerate()
            .any(|(i, &(_, root))| root + (count - i) != self.scoped.len())
        {
            return Err(Fault::Invalid);
        }
        let index = local
            .iter()
            .rposition(|&(_, root)| self.scoped[root] == receiver)
            .ok_or(Fault::Invalid)?;
        let (_, root) = self.records.remove(start + index);
        self.scoped.remove(root);
        for (_, later) in &mut self.records[start + index..] {
            *later -= 1;
        }
        Ok(())
    }

    fn unwind(&mut self, floor: usize) {
        while self.records.len() > floor {
            let (_, root) = self.records.pop().unwrap();
            assert_eq!(root + 1, self.scoped.len());
            self.scoped.pop();
        }
    }
}

#[test]
fn vm_leave_uses_only_the_same_owner_suffix_inside_its_drive() {
    let mut g = Guards::default();
    g.push(Owner::Machine, 11);
    let drive = g.records.len();
    assert_eq!(g.leave(0, Owner::Vm(1), 11), Err(Fault::Invalid));
    g.push(Owner::Vm(2), 12);
    g.push(Owner::Vm(3), 13);
    assert_eq!(g.leave(drive, Owner::Vm(3), 12), Err(Fault::Invalid));
    g.leave(drive, Owner::Vm(3), 13).unwrap();
    g.leave(drive, Owner::Vm(2), 12).unwrap();
    assert_eq!(g.scoped, [11]);
}

#[test]
fn nested_cleanup_cannot_consume_ancestor_guards_or_temporary_results() {
    let mut g = Guards::default();
    g.push(Owner::Vm(1), 11);
    let b = g.records.len();
    g.push(Owner::Machine, 11);
    g.push(Owner::Machine, 12);
    let inline = g.records.len();
    g.push(Owner::Machine, 11);
    g.push(Owner::Machine, 13);
    g.push(Owner::Machine, 11);
    assert_eq!(g.leave(inline, Owner::Machine, 12), Err(Fault::Invalid));
    g.leave(inline, Owner::Machine, 11).unwrap();
    assert_eq!(g.scoped, [11, 11, 12, 11, 13]);
    g.leave(inline, Owner::Machine, 11).unwrap();
    assert_eq!(g.scoped, [11, 11, 12, 13]);
    g.unwind(inline);
    g.scoped.push(99);
    let c = g.records.len();
    g.push(Owner::Vm(2), 14);
    assert_eq!(g.leave(c, Owner::Vm(2), 11), Err(Fault::Invalid));
    assert_eq!(g.leave(b, Owner::Vm(2), 12), Err(Fault::Invalid));
    g.unwind(c);
    assert_eq!(g.leave(b, Owner::Machine, 11), Err(Fault::Invalid));
    let mut s = outer();
    s.roots[1] = g.scoped.pop().unwrap();
    g.unwind(b);
    assert_eq!(g.scoped, [11]);
    expect_roots(&s, 1, &[11, 99]);
}

#[test]
fn layout() {
    println!(
        "slot={} capture={} segment={} three_vec_headers={} bridge={}",
        size_of::<Slot>(),
        size_of::<RawCapture>(),
        size_of::<SegmentStart>(),
        size_of::<Storage>(),
        size_of::<BridgeSink>()
    );
}
