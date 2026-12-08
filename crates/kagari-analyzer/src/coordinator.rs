//! Single-writer semantic snapshot preparation for detached context inputs.

use crate::{
    state::{ContextKey, ContextVersion},
    transport::TraceSourceCache,
};
use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ProjectView, SemanticDb},
};
use kagari_source::{
    diagnostic::Diagnostic,
    identity::FileId,
    source_database::{SourceDatabaseError, SourceSnapshot},
};
use std::{
    collections::{BTreeMap, VecDeque},
    io, mem,
    sync::{Arc, Mutex, Weak},
    thread::{Builder, JoinHandle},
    time::{Duration, Instant},
};

// Limit retention of old roots/selections without requiring a second cache lifecycle in Main.
const CONTEXT_CACHE_CAPACITY: usize = 8;

pub(crate) struct BuildJob {
    pub(crate) key: ContextKey,
    pub(crate) version: ContextVersion,
    /// Fully projected inputs for this version, including its foundation and package environment.
    pub(crate) source: SourceSnapshot,
    pub(crate) cancel: CancellationToken,
    #[cfg(test)]
    pub(crate) before_build: Option<BuildHook>,
}

#[cfg(test)]
pub(crate) type BuildHook = Arc<dyn Fn(&ContextKey, ContextVersion) + Send + Sync>;

pub(crate) enum ContextOutcome {
    Ready(Arc<ProjectView>),
    RecoveryDiagnostics(BTreeMap<FileId, Vec<Diagnostic>>),
    Failed(String),
    Superseded,
}

impl ContextOutcome {
    pub(crate) fn trace_status(&self) -> &'static str {
        match self {
            Self::Ready(_) => "ok",
            Self::RecoveryDiagnostics(_) => "recovery",
            Self::Failed(_) => "error",
            Self::Superseded => "cancelled",
        }
    }
}

pub(crate) struct BuildMetrics {
    pub(crate) elapsed: Duration,
    pub(crate) cache: TraceSourceCache,
}

pub(crate) struct Coordinator {
    mailbox: Arc<Mutex<Mailbox>>,
    wake: Sender<()>,
    worker: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Mailbox {
    pending: BTreeMap<ContextKey, BuildJob>,
    order: VecDeque<ContextKey>,
    superseded: Vec<(ContextKey, ContextVersion)>,
    active: Option<CancellationToken>,
    stopping: bool,
}

enum NextBuild {
    Job(BuildJob),
    Wait,
    Stop(BTreeMap<ContextKey, BuildJob>),
}

impl Coordinator {
    /// Starts the builder. `deliver` runs on that thread and must not wait for Main.
    pub(crate) fn spawn(
        root: String,
        trace: bool,
        deliver: impl Fn(ContextKey, ContextVersion, ContextOutcome, Option<BuildMetrics>)
        + Send
        + 'static,
    ) -> io::Result<Self> {
        let mailbox = Arc::new(Mutex::new(Mailbox::default()));
        let (wake, ready) = bounded(1);
        let worker_mailbox = mailbox.clone();
        let worker = Builder::new()
            .name("kagari-sema".into())
            .spawn(move || run(&root, &worker_mailbox, &ready, trace, deliver))?;
        Ok(Self {
            mailbox,
            wake,
            worker: Some(worker),
        })
    }

    /// Mailbox replacement retains no obsolete snapshot. Main owns cancellation of
    /// in-flight versions and keeps at most one submission outstanding per version.
    pub(crate) fn submit(&self, job: BuildJob) -> Result<(), String> {
        let retired = {
            let mut mailbox = self.mailbox.lock().unwrap();
            // Signal under the mailbox lock so the worker cannot observe the wake
            // before the new work, and a dead worker cannot accept a submission.
            if let Err(TrySendError::Disconnected(())) = self.wake.try_send(()) {
                return Err("semantic coordinator stopped".into());
            }
            mailbox.enqueue(job)
        };
        drop(retired);
        Ok(())
    }
}

impl Drop for Coordinator {
    fn drop(&mut self) {
        let active = {
            let mut mailbox = self.mailbox.lock().unwrap();
            mailbox.stopping = true;
            mailbox.active.clone()
        };
        if let Some(cancel) = active {
            cancel.cancel();
        }
        let _ = self.wake.try_send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Mailbox {
    fn enqueue(&mut self, job: BuildJob) -> Option<BuildJob> {
        let retired = if self
            .pending
            .get(&job.key)
            .is_some_and(|queued| queued.version > job.version)
        {
            Some(job)
        } else {
            let key = job.key.clone();
            let old = self.pending.insert(key.clone(), job);
            if old.is_none() {
                self.order.push_back(key);
            }
            old
        };
        if let Some(old) = &retired {
            self.superseded.push((old.key.clone(), old.version));
        }
        retired
    }

    fn next(&mut self) -> NextBuild {
        if self.stopping {
            self.order.clear();
            return NextBuild::Stop(mem::take(&mut self.pending));
        }
        if let Some(key) = self.order.pop_front() {
            let job = self.pending.remove(&key).expect("queued context");
            self.active = Some(job.cancel.clone());
            NextBuild::Job(job)
        } else {
            NextBuild::Wait
        }
    }
}

fn run(
    root: &str,
    mailbox: &Mutex<Mailbox>,
    wake: &Receiver<()>,
    trace: bool,
    deliver: impl Fn(ContextKey, ContextVersion, ContextOutcome, Option<BuildMetrics>),
) {
    let mut cache = ContextCache::default();
    loop {
        let (superseded, next) = {
            let mut mailbox = mailbox.lock().unwrap();
            (mem::take(&mut mailbox.superseded), mailbox.next())
        };
        for (key, version) in superseded {
            deliver(key, version, ContextOutcome::Superseded, None);
        }
        match next {
            NextBuild::Job(job) => {
                #[cfg(test)]
                if let Some(hook) = &job.before_build {
                    hook(&job.key, job.version);
                }
                let (outcome, metrics) = cache.build(root, &job, trace);
                let stopping = {
                    let mut mailbox = mailbox.lock().unwrap();
                    mailbox.active = None;
                    mailbox.stopping
                };
                let outcome = if stopping || job.cancel.check().is_err() {
                    ContextOutcome::Superseded
                } else {
                    outcome
                };
                deliver(job.key, job.version, outcome, metrics);
            }
            NextBuild::Wait => {
                if wake.recv().is_err() {
                    break;
                }
            }
            NextBuild::Stop(pending) => {
                for (_, job) in pending {
                    deliver(job.key, job.version, ContextOutcome::Superseded, None);
                }
                break;
            }
        }
    }
}

#[derive(Default)]
struct ContextCache(VecDeque<CachedContext>);

struct CachedContext {
    key: ContextKey,
    db: SemanticDb,
    ready: Option<(ContextVersion, Weak<ProjectView>)>,
}

impl ContextCache {
    fn get(
        &mut self,
        root: &str,
        key: &ContextKey,
    ) -> Result<&mut CachedContext, SourceDatabaseError> {
        let context = if let Some(index) = self.0.iter().position(|entry| &entry.key == key) {
            self.0.remove(index).expect("cached context")
        } else {
            CachedContext {
                key: key.clone(),
                db: SemanticDb::new(root)?,
                ready: None,
            }
        };
        if self.0.len() == CONTEXT_CACHE_CAPACITY {
            self.0.pop_front();
        }
        self.0.push_back(context);
        Ok(self.0.back_mut().expect("cached context"))
    }

    fn build(
        &mut self,
        root: &str,
        job: &BuildJob,
        trace: bool,
    ) -> (ContextOutcome, Option<BuildMetrics>) {
        if job.cancel.check().is_err() {
            return (ContextOutcome::Superseded, None);
        }
        let context = match self.get(root, &job.key) {
            Ok(context) => context,
            Err(error) => return (ContextOutcome::Failed(error.to_string()), None),
        };
        if let Some((version, view)) = &context.ready
            && *version == job.version
            && let Some(view) = view.upgrade()
        {
            return (ContextOutcome::Ready(view), None);
        }
        let start = trace.then(|| (Instant::now(), context.db.source_cache_stats()));
        let outcome = context.prepare(job);
        let metrics = start.map(|(start, before)| {
            let elapsed = start.elapsed();
            let after = context.db.source_cache_stats();
            BuildMetrics {
                elapsed,
                cache: TraceSourceCache {
                    hits: after.hits - before.hits,
                    misses: after.misses - before.misses,
                    evictions: after.evictions - before.evictions,
                },
            }
        });
        (outcome, metrics)
    }
}

impl CachedContext {
    fn prepare(&mut self, job: &BuildJob) -> ContextOutcome {
        let result = match self.db.snapshot(job.source.clone(), &job.cancel) {
            Ok(project) => {
                let view = Arc::new(project);
                self.ready = Some((job.version, Arc::downgrade(&view)));
                return ContextOutcome::Ready(view);
            }
            Err(AnalysisError::ModuleIdentity(_)) => {
                self.db.recover_diagnostics(job.source.clone(), &job.cancel)
            }
            Err(error) => Err(error),
        };
        match result {
            Ok(batch) => ContextOutcome::RecoveryDiagnostics(batch.into_diagnostics()),
            Err(AnalysisError::Cancelled) => ContextOutcome::Superseded,
            Err(error) => ContextOutcome::Failed(error.to_string()),
        }
    }
}
