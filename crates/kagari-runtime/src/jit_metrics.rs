//! Diagnostic counts for one synchronous native or interpreted invocation.
//! Nested calls, reentry and collections on its thread share the scope.
//! Use a separate ordinary build to measure steady execution.
use crate::compact::jit::{CallDecision, InvocationEntry, InvocationWork};
use kagari_bytecode::{native::scalar::Rejection, program::CompactFunction, word::Opcode};
use kagari_exec::{
    ids::FunctionRef,
    jit::{JitEntry, JitVmCtx},
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    env,
    io::{self, Write},
    time::Instant,
};

thread_local! {
    static ACTIVE: RefCell<Option<Counters>> = const { RefCell::new(None) };
}

#[derive(Default)]
pub(crate) struct Counters {
    first_entry: Option<InvocationEntry>,
    first_helper: Option<(u32, usize, Opcode)>,
    direct_site: Option<CallDecision>,
    pub(crate) entered: u64,
    pub(crate) direct: u64,
    pub(crate) published: usize,
    pub(crate) chains: usize,
    pub(crate) finishes: usize,
    pub(crate) polls: usize,
    pub(crate) reserves: usize,
    pub(crate) misses: usize,
    hits: [usize; 7],
    pub(crate) native_calls: usize,
    pub(crate) copied_bytes: usize,
    pub(crate) leaves: usize,
    pub(crate) pages: usize,
    pub(crate) remembered: usize,
    sites: BTreeMap<(u64, u32, usize), (Opcode, usize)>,
    objects: usize,
    bytes: usize,
    large: usize,
    collections: usize,
    roots: usize,
    traced: usize,
    edges: usize,
    mark_ns: u128,
    sweep_ns: u128,
    pause_ns: u128,
    longest_ns: u128,
    #[cfg(feature = "gc-stats")]
    frees: Frees,
    last_live: Option<usize>,
    last_reserved: usize,
    last_retained: usize,
    peak_retained: usize,
    peak_slack: usize,
}

pub(crate) struct Scope {
    log: bool,
}

pub(crate) fn enabled() -> bool {
    env::var_os("KAGARI_JIT_METRICS").is_some()
}

pub(crate) fn rejection(id: FunctionRef, body: &CompactFunction, reason: Rejection) {
    let _ = writeln!(
        io::stderr().lock(),
        "JIT_REJECT,wire={},function={:?},reason={reason}",
        id.index(),
        body.identity.declaration
    );
}

pub(crate) fn begin() -> Option<Scope> {
    enabled().then(|| start(true)).flatten()
}

fn start(log: bool) -> Option<Scope> {
    ACTIVE
        .try_with(|state| {
            let mut current = state.try_borrow_mut().ok()?;
            if current.is_some() {
                return None;
            }
            *current = Some(Counters::default());
            Some(Scope { log })
        })
        .ok()?
}

pub(crate) fn measure<T>(run: impl FnOnce() -> T) -> (T, Option<InvocationWork>) {
    let scope = start(false);
    let result = run();
    let work = scope.as_ref().and_then(|_| {
        ACTIVE.with(RefCell::take).map(|c| InvocationWork {
            first_entry: c.first_entry,
            first_helper: c.first_helper,
            direct: c.direct_site,
            runtime_entries: c.entered,
            private_entries: c.direct,
            helpers: c.sites.values().map(|(_, n)| n).sum(),
            native_calls: c.native_calls,
            copied_bytes: c.copied_bytes,
            leaves: c.leaves,
            last_live: c.last_live,
            allocations: c.objects,
            allocated_bytes: c.bytes,
            collections: c.collections,
        })
    });
    (result, work)
}

pub(crate) fn entered(entry: InvocationEntry) -> bool {
    let mut first = false;
    record(|c| {
        first = c.first_entry.is_none();
        c.first_entry.get_or_insert(entry);
    });
    first
}

/// Only the outer current frame received this exact credit and table.
/// A nested callback can have different capacity even at the same PC.
pub(crate) fn completed(
    body: u32,
    entry: &JitEntry,
    context: &JitVmCtx,
    first_call: Option<usize>,
) {
    record(|c| {
        let site = match first_call {
            Some(pc) => entry.direct_decisions.iter().find(|s| s.pc == pc),
            None => match &*entry.direct_decisions {
                [only] => Some(only),
                _ => None,
            },
        };
        if let Some(s) = site {
            c.direct_site = Some(CallDecision {
                body,
                pc: s.pc,
                target: s.target,
                expansion: s.expansion,
                route: s.route,
                miss: first_call.and_then(|_| s.miss(context.capacity)),
            });
        }
    });
}

pub(crate) fn record(f: impl FnOnce(&mut Counters)) {
    // Leaf callbacks cannot unwind, even during worker TLS teardown.
    let _ = ACTIVE.try_with(|state| {
        if let Ok(mut current) = state.try_borrow_mut()
            && let Some(counters) = current.as_mut()
        {
            f(counters);
        }
    });
}

pub(crate) fn helper(image: u64, body: u32, pc: usize, op: Opcode) {
    record(|c| {
        c.first_helper.get_or_insert((body, pc, op));
        let (_, count) = c.sites.entry((image, body, pc)).or_insert((op, 0));
        *count += 1;
    });
}

pub(crate) fn allocation(bytes: usize, large: bool) {
    record(|c| {
        c.objects += 1;
        c.bytes += bytes;
        c.large += usize::from(large);
    });
}

pub(crate) fn inline(hits: [usize; 7], strides: [usize; 7]) {
    record(|c| {
        for ((total, count), stride) in c.hits.iter_mut().zip(hits).zip(strides) {
            *total += count;
            c.objects += count;
            c.bytes += count * stride;
        }
    });
}

pub(crate) fn traced(objects: usize, edges: usize) {
    record(|c| {
        c.traced += objects;
        c.edges += edges;
    });
}

#[cfg(feature = "gc-stats")]
#[derive(Default)]
struct Frees {
    count: usize,
    total_ns: u128,
    max_ns: u128,
    max_bytes: usize,
}

#[cfg(feature = "gc-stats")]
pub(crate) fn deallocated(start: Instant, bytes: usize) {
    let elapsed = start.elapsed().as_nanos();
    record(|c| {
        let f = &mut c.frees;
        f.count += 1;
        f.total_ns += elapsed;
        if elapsed > f.max_ns {
            f.max_ns = elapsed;
            f.max_bytes = bytes;
        }
    });
}

/// Sample charged and attached storage at commit and after each
/// reclamation step. Exclude the shared page pool.
pub(crate) fn retained(committed: bool, live: usize, reserved: usize, backing: usize) {
    record(|c| {
        c.collections += usize::from(committed);
        c.last_live = Some(live);
        c.last_reserved = reserved;
        c.last_retained = backing;
        c.peak_retained = c.peak_retained.max(backing);
        c.peak_slack = c.peak_slack.max(backing - live - reserved);
    });
}

pub(crate) fn gc_stop(start: Instant, commit: Option<(Instant, Instant)>, roots: usize) {
    let end = Instant::now();
    let (marked, sweep) = commit.unwrap_or((end, end));
    record(|c| {
        let elapsed = (end - start).as_nanos();
        c.roots += roots;
        c.mark_ns += (marked - start).as_nanos();
        c.sweep_ns += (end - sweep).as_nanos();
        c.pause_ns += elapsed;
        c.longest_ns = c.longest_ns.max(elapsed);
    });
}

impl Drop for Scope {
    fn drop(&mut self) {
        let Ok(Some(c)) = ACTIVE.try_with(RefCell::take) else {
            return;
        };
        if !self.log {
            return;
        }
        let mut out = io::stderr().lock();
        let _ = writeln!(out, "JIT_REMEMBERED,{}", c.remembered);
        let _ = writeln!(out, "JIT_INLINE,{:?}", c.hits);
        let _ = writeln!(
            out,
            "JIT_ENTRIES,outer={},direct={},chains={},published={},finishes={},polls={}",
            c.entered, c.direct, c.chains, c.published, c.finishes, c.polls
        );
        let _ = writeln!(
            out,
            "JIT_HEAP,objects={},bytes={},individual={},pages={},reserve={},miss={},leaf={}",
            c.objects, c.bytes, c.large, c.pages, c.reserves, c.misses, c.leaves
        );
        let _ = writeln!(
            out,
            "JIT_GC,cycles={},vm_roots={},traced={},edge_slots={},mark_ns={},sweep_ns={},pause_ns={},max_ns={}",
            c.collections,
            c.roots,
            c.traced,
            c.edges,
            c.mark_ns,
            c.sweep_ns,
            c.pause_ns,
            c.longest_ns
        );
        #[cfg(feature = "gc-stats")]
        if c.frees.count != 0 {
            let f = c.frees;
            let _ = writeln!(
                out,
                "JIT_RELEASE,count={},total_ns={},max_ns={},size_at_max={}",
                f.count, f.total_ns, f.max_ns, f.max_bytes
            );
        }
        if let Some(live) = c.last_live {
            let _ = writeln!(
                out,
                "JIT_SPACE,live={},reserved={},retained={},peak_retained={},peak_slack={}",
                live, c.last_reserved, c.last_retained, c.peak_retained, c.peak_slack
            );
        }
        if let Some(site) = c.direct_site {
            let _ = writeln!(out, "JIT_DIRECT,{site:?}");
        }
        let mut helpers = BTreeMap::new();
        for ((image, body, pc), (op, n)) in c.sites {
            let _ = writeln!(out, "JIT_SITE,{image},{body},{pc},{op},{n}");
            let (_, count) = helpers.entry(op as u8).or_insert((op, 0));
            *count += n;
        }
        for (opcode, count) in helpers.into_values() {
            let _ = writeln!(out, "JIT_HELPER,{opcode},{count}");
        }
    }
}
