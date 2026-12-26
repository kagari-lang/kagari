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
    identity::{FileId, Revision},
    source_database::SourceSnapshot,
};
use std::{
    collections::{BTreeMap, VecDeque},
    io, mem,
    sync::{Arc, Mutex},
    thread::{Builder, JoinHandle},
    time::{Duration, Instant},
};

pub(crate) struct BuildJob {
    pub(crate) submitted: Option<Instant>,
    pub(crate) generation: u64,
    pub(crate) foreground: bool,
    pub(crate) key: ContextKey,
    pub(crate) version: ContextVersion,
    /// Fully projected inputs for this version, including its foundation and package environment.
    pub(crate) source: SourceSnapshot,
    pub(crate) cancel: CancellationToken,
    pub(crate) cache: ContextCache,
    #[cfg(test)]
    pub(crate) before_build: Option<BuildHook>,
}

/// Reuse for one live context, retained by its slot and outstanding builds.
/// The coordinator is the only consumer that locks or initializes the database.
#[derive(Clone, Default)]
pub(crate) struct ContextCache(Arc<Mutex<Option<ContextState>>>);

struct ContextState {
    db: SemanticDb,
    // Last completed input for this projection, also across coalesced edits.
    previous: Option<Arc<ProjectView>>,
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
    pub(crate) queued: Duration,
    pub(crate) generation: u64,
    pub(crate) revision: Revision,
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
    foreground: VecDeque<ContextKey>,
    background: VecDeque<ContextKey>,
    superseded: Vec<(ContextKey, ContextVersion)>,
    active: Option<CancellationToken>,
    stopping: bool,
}

enum NextBuild {
    Job(Box<BuildJob>),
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

    /// A request for a closed root should follow the open document, without
    /// waiting for other closed projections that share its dependency.
    pub(crate) fn prioritize(&self, key: &ContextKey, version: ContextVersion) {
        let mut mailbox = self.mailbox.lock().unwrap();
        if let Some(job) = mailbox.pending.get_mut(key)
            && job.version == version
            && !job.foreground
        {
            job.foreground = true;
            mailbox.background.retain(|item| item != key);
            mailbox.foreground.push_back(key.clone());
        }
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
            let foreground = job.foreground;
            let old = self.pending.insert(key.clone(), job);
            if old.as_ref().is_none_or(|old| old.foreground != foreground) {
                let (queue, other) = if foreground {
                    (&mut self.foreground, &mut self.background)
                } else {
                    (&mut self.background, &mut self.foreground)
                };
                if old.is_some() {
                    other.retain(|item| item != &key);
                }
                queue.push_back(key);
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
            self.foreground.clear();
            self.background.clear();
            return NextBuild::Stop(mem::take(&mut self.pending));
        }
        // Keep FIFO order within each priority. Closed projections still
        // have to complete, but need not delay the requested document.
        if let Some(key) = self
            .foreground
            .pop_front()
            .or_else(|| self.background.pop_front())
        {
            let job = self.pending.remove(&key).expect("queued context");
            self.active = Some(job.cancel.clone());
            NextBuild::Job(Box::new(job))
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
                let (outcome, metrics) = job.cache.build(root, &job, trace);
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

impl ContextCache {
    fn build(
        &self,
        root: &str,
        job: &BuildJob,
        trace: bool,
    ) -> (ContextOutcome, Option<BuildMetrics>) {
        if job.cancel.check().is_err() {
            return (ContextOutcome::Superseded, None);
        }
        let mut entry = self.0.lock().unwrap();
        if entry.is_none() {
            match SemanticDb::new(root) {
                Ok(db) => *entry = Some(ContextState { db, previous: None }),
                Err(error) => return (ContextOutcome::Failed(error.to_string()), None),
            }
        }
        let ContextState { db, previous } = entry.as_mut().expect("context database initialized");
        let start = trace.then(|| (Instant::now(), db.source_cache_stats()));
        let outcome = prepare(db, previous.as_deref(), job);
        match &outcome {
            ContextOutcome::Ready(view) => *previous = Some(view.clone()),
            ContextOutcome::Superseded => {}
            _ => *previous = None,
        }
        let metrics = start.map(|(start, before)| {
            let elapsed = start.elapsed();
            let after = db.source_cache_stats();
            BuildMetrics {
                queued: job
                    .submitted
                    .map_or(Duration::ZERO, |at| start.saturating_duration_since(at)),
                generation: job.generation,
                revision: job.source.revision(),
                elapsed,
                cache: TraceSourceCache {
                    projected_documents: job.source.files().len(),
                    hits: after.hits - before.hits,
                    misses: after.misses - before.misses,
                    evictions: after.evictions - before.evictions,
                },
            }
        });
        (outcome, metrics)
    }
}

fn prepare(db: &mut SemanticDb, previous: Option<&ProjectView>, job: &BuildJob) -> ContextOutcome {
    let snapshot = match previous.zip(job.source.edited_file()) {
        Some((view, file)) => db.snapshot_edit(view, job.source.clone(), file, &job.cancel),
        None => db.snapshot(job.source.clone(), &job.cancel),
    };
    let result = match snapshot {
        Ok(project) => return ContextOutcome::Ready(Arc::new(project)),
        Err(AnalysisError::ModuleIdentity(_)) => {
            db.recover_diagnostics(job.source.clone(), &job.cancel)
        }
        Err(error) => Err(error),
    };
    match result {
        Ok(batch) => ContextOutcome::RecoveryDiagnostics(batch.into_diagnostics()),
        Err(AnalysisError::Cancelled) => ContextOutcome::Superseded,
        Err(error) => ContextOutcome::Failed(error.to_string()),
    }
}
