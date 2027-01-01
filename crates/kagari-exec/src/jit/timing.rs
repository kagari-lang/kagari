//! Per-thread JIT preparation diagnostics. `KAGARI_JIT_PLAN_TIMES` enables one
//! `JIT_PLAN_NS` record per outer scope. Missing stages and counters mean zero.
//! Inclusive times overlap; exclusive times partition the root's wall time.
use std::{
    cell::RefCell,
    collections::BTreeMap,
    env,
    io::{self, Write},
    marker::PhantomData,
    mem,
    rc::Rc,
    sync::LazyLock,
    thread,
    time::Instant,
};

static ENABLED: LazyLock<bool> = LazyLock::new(|| env::var_os("KAGARI_JIT_PLAN_TIMES").is_some());

thread_local! {
    static LOCAL: RefCell<Report> = RefCell::default();
}

#[derive(Default)]
struct Stage {
    calls: usize,
    inclusive: u128,
    exclusive: u128,
}

#[derive(Default)]
struct Report {
    depth: usize,
    elapsed: u128,
    stages: BTreeMap<&'static str, Stage>,
    counters: BTreeMap<&'static str, u128>,
}

impl Report {
    fn finish(&mut self, name: &'static str, prior: u128, inclusive: u128) -> Option<Self> {
        // Completed descendants' exclusive times cover every child interval
        // once, even for repeated stage names and deeply nested scopes.
        let exclusive = inclusive.saturating_sub(self.elapsed - prior);
        self.elapsed += exclusive;
        let stage = self.stages.entry(name).or_default();
        stage.calls += 1;
        stage.inclusive += inclusive;
        stage.exclusive += exclusive;
        self.depth -= 1;
        (self.depth == 0).then(|| mem::take(self))
    }

    fn write(&self, root: &str, mut out: impl Write) -> io::Result<()> {
        write!(
            out,
            "JIT_PLAN_NS,root={root},thread={:?}",
            thread::current().id()
        )?;
        for (name, stage) in &self.stages {
            write!(
                out,
                ",{name}_calls={},{name}_inclusive_ns={},{name}_exclusive_ns={}",
                stage.calls, stage.inclusive, stage.exclusive
            )?;
        }
        for (name, value) in &self.counters {
            write!(out, ",{name}={value}")?;
        }
        writeln!(out)
    }
}

/// A lexically nested interval. Drop guards in reverse creation order.
#[must_use]
pub struct Span {
    name: &'static str,
    start: Instant,
    prior: u128,
    local: PhantomData<Rc<()>>,
}

impl Drop for Span {
    fn drop(&mut self) {
        let ns = self.start.elapsed().as_nanos();
        if let Some(report) = LOCAL.with_borrow_mut(|r| r.finish(self.name, self.prior, ns)) {
            let mut line = Vec::new();
            if report.write(self.name, &mut line).is_ok() {
                let _ = io::stderr().lock().write_all(&line);
            }
        }
    }
}

/// Start or join a preparation on this thread.
#[must_use]
pub fn span(name: &'static str) -> Option<Span> {
    start(name, true)
}

/// Shared JIT/AOT passes must not start a report for each standalone body.
#[must_use]
pub fn nested(name: &'static str) -> Option<Span> {
    start(name, false)
}

fn start(name: &'static str, allow_root: bool) -> Option<Span> {
    if !*ENABLED {
        return None;
    }
    LOCAL.with_borrow_mut(|r| {
        if !allow_root && r.depth == 0 {
            return None;
        }
        r.depth += 1;
        Some(Span {
            name,
            start: Instant::now(),
            prior: r.elapsed,
            local: PhantomData,
        })
    })
}

/// Add units of work to the active report, independently of span counts.
pub fn count(name: &'static str, units: usize) {
    if *ENABLED {
        LOCAL.with_borrow_mut(|r| {
            if r.depth != 0 {
                *r.counters.entry(name).or_default() += units as u128;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_and_repeated_stages_partition_one_report() {
        let mut report = Report {
            depth: 3,
            ..Report::default()
        };
        assert!(report.finish("machine_compile", 0, 7).is_none());
        assert!(report.finish("core", 0, 10).is_none());
        report.depth += 1;
        assert!(report.finish("core", 10, 5).is_none());
        report.counters.insert("core_bytes", 31);
        let result = report.finish("installation", 0, 22).unwrap();
        assert_eq!(result.elapsed, 22);
        assert_eq!(result.stages["installation"].exclusive, 7);
        assert_eq!(report.elapsed, 0);
        assert!(report.counters.is_empty() && report.stages.is_empty());
        let mut line = Vec::new();
        result.write("installation", &mut line).unwrap();
        let line = String::from_utf8(line).unwrap();
        assert_eq!(line.lines().count(), 1);
        assert!(line.contains(",core_calls=2,core_inclusive_ns=15,core_exclusive_ns=8,"));
        assert!(line.ends_with(",core_bytes=31\n"));
    }
}
