//! Opt-in stage aggregates for one CLI invocation. Only static metric names
//! are retained. Worker-local sums merge on thread exit, after hot loops.
//! Durations are nanoseconds. Inclusive wall sums across workers can overlap.

#[cfg(any(target_os = "macos", target_os = "linux"))]
use libc::{CLOCK_THREAD_CPUTIME_ID, clock_gettime, timespec};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    env,
    fs::File,
    io::{self, BufWriter, Write},
    marker::PhantomData,
    mem,
    rc::Rc,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::FILETIME,
    System::Threading::{GetCurrentThread, GetThreadTimes},
};

static ACTIVE: AtomicBool = AtomicBool::new(false);
static START: OnceLock<Instant> = OnceLock::new();
static TOTAL: Mutex<Metrics> = Mutex::new(BTreeMap::new());

type Metrics = BTreeMap<&'static str, Row>;

#[derive(Default)]
struct Row {
    count: u64,
    max: u64,
    wall: u64,
    own: u64,
    cpu: u64,
    own_cpu: u64,
    first: Option<u64>,
    last: u64,
}

impl Row {
    fn merge(&mut self, other: Self) {
        self.count += other.count;
        self.max = self.max.max(other.max);
        self.wall += other.wall;
        self.own += other.own;
        self.cpu += other.cpu;
        self.own_cpu += other.own_cpu;
        self.first = self.first.into_iter().chain(other.first).min();
        self.last = self.last.max(other.last);
    }
}

#[derive(Default)]
struct Worker {
    metrics: Metrics,
    elapsed: u64,
    cpu: u64,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let mut total = TOTAL.lock().unwrap_or_else(|e| e.into_inner());
        for (name, row) in mem::take(&mut self.metrics) {
            total.entry(name).or_default().merge(row);
        }
    }
}

thread_local! {
    static WORKER: RefCell<Worker> = RefCell::default();
}

/// True only during an explicitly observed process invocation.
#[inline]
pub fn enabled() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Add completed units of work.
#[inline]
pub fn count(name: &'static str, units: usize) {
    if enabled() {
        WORKER.with_borrow_mut(|w| w.metrics.entry(name).or_default().count += units as u64);
    }
}

/// Track the largest observed value in the max column.
#[inline]
pub fn peak(name: &'static str, value: usize) {
    if enabled() {
        WORKER.with_borrow_mut(|w| {
            let row = w.metrics.entry(name).or_default();
            row.max = row.max.max(value as u64);
        });
    }
}

/// CPU time consumed by the current thread, if available, in nanoseconds.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn thread_cpu_ns() -> Option<u64> {
    let mut ts = timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: The clock writes one timespec to a valid local object.
    (unsafe { clock_gettime(CLOCK_THREAD_CPUTIME_ID, &mut ts) } == 0)
        .then(|| ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64)
}

/// CPU time consumed by the current thread, if available, in nanoseconds.
#[cfg(windows)]
pub fn thread_cpu_ns() -> Option<u64> {
    let (mut creation, mut exit, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    let ticks = |v: FILETIME| (u64::from(v.dwHighDateTime) << 32) | u64::from(v.dwLowDateTime);
    // SAFETY: Current-thread pseudo handle, four distinct writable output objects.
    (unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    } != 0)
        .then(|| (ticks(kernel) + ticks(user)) * 100)
}

/// CPU time consumed by the current thread, if available, in nanoseconds.
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn thread_cpu_ns() -> Option<u64> {
    None
}

/// One lexically nested stage on this worker. Drop in reverse creation order.
#[must_use]
pub struct Span {
    name: &'static str,
    start: u64,
    cpu: Option<u64>,
    prior: (u64, u64),
    local: PhantomData<Rc<()>>,
}

fn now() -> u64 {
    START.get().unwrap().elapsed().as_nanos() as u64
}

/// Start a stage if enabled. Disabled calls do not access the TLS or clocks.
#[inline]
pub fn span(name: &'static str) -> Option<Span> {
    enabled().then(|| Span {
        name,
        prior: WORKER.with_borrow(|w| (w.elapsed, w.cpu)),
        cpu: thread_cpu_ns(),
        start: now(),
        local: PhantomData,
    })
}

impl Drop for Span {
    fn drop(&mut self) {
        let end = now();
        let cpu = self
            .cpu
            .zip(thread_cpu_ns())
            .map(|(a, b)| b.saturating_sub(a));
        WORKER.with_borrow_mut(|w| {
            // The sum of completed descendants' self times accounts for
            // each nested interval once, without a depth-dependent stack.
            let wall = end - self.start;
            let own = wall.saturating_sub(w.elapsed - self.prior.0);
            let own_cpu = cpu.unwrap_or_default().saturating_sub(w.cpu - self.prior.1);
            w.elapsed += own;
            w.cpu += own_cpu;
            if cpu.is_none() {
                w.metrics.entry("clock.unavailable").or_default().count += 1;
            }
            w.metrics.entry(self.name).or_default().merge(Row {
                count: 1,
                max: wall,
                wall,
                own,
                cpu: cpu.unwrap_or_default(),
                own_cpu,
                first: Some(self.start),
                last: end,
            });
        });
    }
}

/// Invocation owner. Drop after the last worker has joined.
#[must_use]
pub struct Recording(File);

/// Enable once at process entry when KAGARI_OBSERVE names a new trace file.
/// Existing files are never replaced. Observation errors do not affect builds.
pub fn start() -> Option<Recording> {
    let path = env::var_os("KAGARI_OBSERVE")?;
    let file = File::create_new(path).ok()?;
    START.set(Instant::now()).ok()?;
    ACTIVE.store(true, Ordering::Relaxed);
    Some(Recording(file))
}

impl Recording {
    fn write(&self) -> io::Result<()> {
        let mut out = BufWriter::new(&self.0);
        writeln!(out, "name,count,max,wall,own,cpu,own_cpu,first,last")?;
        for (key, r) in TOTAL.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            writeln!(
                out,
                "{key},{},{},{},{},{},{},{},{}",
                r.count,
                r.max,
                r.wall,
                r.own,
                r.cpu,
                r.own_cpu,
                r.first.unwrap_or_default(),
                r.last
            )?;
        }
        out.flush()
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        ACTIVE.store(false, Ordering::Relaxed);
        drop(WORKER.take());
        if let Err(error) = self.write() {
            eprintln!("stage observation failed: {error}");
        }
    }
}
