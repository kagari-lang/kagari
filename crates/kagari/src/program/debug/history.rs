//! One text-only subscription per installation, shared by its live targets.
//! Publication never selects an actor's sites or moves its breakpoints.

#[cfg(feature = "source")]
use super::Server;
#[cfg(feature = "source")]
use crate::{
    Error, Result,
    engine::source::replay::{Replay, SourceState},
};
#[cfg(feature = "source")]
use kagari_base::cancellation::CancellationToken;
#[cfg(feature = "source")]
use kagari_exec::source::checked_text_fingerprint;
use kagari_exec::source::text_fingerprint;
use std::{collections::BTreeMap, sync::Arc};
#[cfg(feature = "source")]
use std::{collections::VecDeque, mem};

type Fingerprint = [u8; 32];
type Versions = BTreeMap<Fingerprint, Arc<str>>;

#[derive(Default)]
pub(super) struct Documents(BTreeMap<String, Versions>);

impl Documents {
    pub(super) fn add(&mut self, uri: &str, text: &str) {
        self.insert(uri, text_fingerprint(text), text);
    }

    fn get(&self, uri: &str, fingerprint: &Fingerprint) -> Option<&Arc<str>> {
        self.0.get(uri)?.get(fingerprint)
    }

    fn insert(&mut self, uri: &str, fingerprint: Fingerprint, text: &str) {
        self.0
            .entry(uri.to_owned())
            .or_default()
            .entry(fingerprint)
            .or_insert_with(|| text.into());
    }
}

pub(super) struct History {
    current: Documents,
    #[cfg(feature = "source")]
    retired: VecDeque<Retired>,
    #[cfg(feature = "source")]
    bytes: usize,
}

impl History {
    pub(super) fn new(current: Documents) -> Self {
        Self {
            current,
            #[cfg(feature = "source")]
            retired: VecDeque::new(),
            #[cfg(feature = "source")]
            bytes: 0,
        }
    }

    pub(super) fn source(&self, uri: &str, fingerprint: &Fingerprint) -> Option<Arc<str>> {
        if let Some(text) = self.current.get(uri, fingerprint) {
            return Some(Arc::clone(text));
        }
        #[cfg(feature = "source")]
        for old in self.retired.iter().rev() {
            if old.fingerprint == *fingerprint && old.uri == uri {
                return Some(Arc::clone(&old.text));
            }
        }
        None
    }
}

// These are eviction budgets for optional retired diagnostics only, never
// limits on the size or document count of the current program.
#[cfg(feature = "source")]
const MAX_RETIRED_BYTES: usize = 16 * 1024 * 1024;
#[cfg(feature = "source")]
const MAX_RETIRED_DOCUMENTS: usize = 256;

#[cfg(feature = "source")]
struct Retired {
    uri: String,
    fingerprint: Fingerprint,
    text: Arc<str>,
}

#[cfg(feature = "source")]
impl History {
    #[cfg(test)]
    pub(super) fn churn_retired(&mut self) {
        // Publish revisions of an unrelated input, leaving current program text intact.
        for n in 0..=MAX_RETIRED_DOCUMENTS {
            let text = n.to_string();
            let versions = Versions::from([(text_fingerprint(&text), Arc::from(text))]);
            Change::Single("memory:///pressure.kgr".into(), versions).install(self);
        }
    }

    // Restoring a revision must not charge it to both current and retired
    // storage, or evict a different revision to make room for its successor.
    fn remove_restored(&mut self) {
        self.retired.retain(|old| {
            if self.current.get(&old.uri, &old.fingerprint).is_some() {
                self.bytes -= old.uri.len() + old.text.len();
                return false;
            }
            true
        });
    }

    fn retire(&mut self, uri: String, versions: Versions) {
        for (fingerprint, text) in versions {
            if self.current.get(&uri, &fingerprint).is_some() {
                continue;
            }
            let size = uri.len().saturating_add(text.len());
            if size > MAX_RETIRED_BYTES {
                continue;
            }

            while self.bytes > MAX_RETIRED_BYTES - size
                || self.retired.len() >= MAX_RETIRED_DOCUMENTS
            {
                let old = self.retired.pop_front().expect("nonempty source history");
                self.bytes -= old.uri.len() + old.text.len();
            }
            self.retired.push_back(Retired {
                uri: uri.clone(),
                fingerprint,
                text,
            });
            self.bytes += size;
        }
    }
}

#[cfg(feature = "source")]
enum Change {
    Single(String, Versions),
    Replace(Documents),
}

#[cfg(feature = "source")]
impl Change {
    fn prepare(
        previous: Option<&SourceState>,
        next: &Replay,
        cancel: &CancellationToken,
    ) -> Result<Self> {
        let sources = next.debug_sources();
        let fingerprint =
            |text| checked_text_fingerprint(text, cancel).map_err(|_| Error::Cancelled);
        // Only a proven single replacement keeps every other physical input.
        // The SDK rejects ambiguous replacement paths before compilation.
        if let Some(SourceState::Checked(old)) = previous
            && let Some(id) = sources.edited_file()
            && sources.replaces_only(old.debug_sources(), id)
            && let Some(file) = sources.file(id)
        {
            let version = (fingerprint(file.text())?, Arc::from(file.text()));
            return Ok(Self::Single(file.name().into(), Versions::from([version])));
        }
        let mut documents = Documents::default();
        for file in sources.files() {
            documents.insert(file.name(), fingerprint(file.text())?, file.text());
        }
        Ok(Self::Replace(documents))
    }

    fn install(self, history: &mut History) {
        match self {
            Self::Single(uri, versions) => {
                let old = history.current.0.insert(uri.clone(), versions);
                history.remove_restored();
                if let Some(old) = old {
                    history.retire(uri, old);
                }
            }
            Self::Replace(documents) => {
                let replaced = mem::replace(&mut history.current, documents);
                history.remove_restored();
                for (uri, old) in replaced.0 {
                    history.retire(uri, old);
                }
            }
        }
    }
}

#[cfg(feature = "source")]
impl Server {
    /// The SDK coordinator excludes concurrent subscriptions and other writers.
    /// Readers only acquire the history lock, never the coordinator or Runtime.
    pub(in crate::program) fn publish(
        &self,
        previous: Option<&SourceState>,
        next: Option<&SourceState>,
        cancel: &CancellationToken,
        commit: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let Some(SourceState::Checked(next)) = next else {
            return commit();
        };
        let Some(history) = self.subscribers.lock().unwrap().upgrade() else {
            return commit();
        };
        let change = Change::prepare(previous, next, cancel)?;
        // Runtime can expose the new epoch before commit returns. An adopting
        // reader must wait here rather than cache a miss for its first word.
        let mut history = history.lock().unwrap();
        commit()?;
        change.install(&mut history);
        Ok(())
    }
}

#[cfg(all(test, feature = "source"))]
mod tests {
    use super::*;

    fn replace(history: &mut History, text: &str) {
        let mut next = Documents::default();
        next.add("a", text);
        Change::Replace(next).install(history);
    }

    #[test]
    fn restoring_a_revision_releases_its_slot_before_fifo_eviction() {
        let mut history = History::new(Documents::default());
        for i in 0..=MAX_RETIRED_DOCUMENTS {
            replace(&mut history, &i.to_string());
        }
        replace(&mut history, "1");
        assert_eq!(history.retired.len(), MAX_RETIRED_DOCUMENTS);
        assert!(history.source("a", &text_fingerprint("0")).is_some());
        replace(&mut history, "new");
        assert!(history.source("a", &text_fingerprint("0")).is_none());
        assert_eq!(
            history.source("a", &text_fingerprint("1")).as_deref(),
            Some("1")
        );
        assert_eq!(
            history.bytes,
            history
                .retired
                .iter()
                .map(|r| r.uri.len() + r.text.len())
                .sum::<usize>()
        );
    }

    #[test]
    fn byte_budget_counts_uris_but_never_rejects_current_source() {
        let mut history = History::new(Documents::default());
        let large = "a".repeat(MAX_RETIRED_BYTES);
        let fits = &large[1..];
        replace(&mut history, "old");
        replace(&mut history, fits);
        replace(&mut history, &large);
        assert_eq!(history.bytes, MAX_RETIRED_BYTES);
        assert!(history.source("a", &text_fingerprint("old")).is_none());
        let hash = text_fingerprint(&large);
        assert_eq!(history.source("a", &hash).unwrap().len(), large.len());
        replace(&mut history, "small");
        assert!(history.source("a", &hash).is_none());
        assert!(history.source("a", &text_fingerprint(fits)).is_some());
    }
}
