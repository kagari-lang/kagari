//! Single-flight lexical publication owned by the main loop.

use crate::{
    handlers::workspace_symbols::WorkspaceSymbolWork,
    main_loop::{Event, MainLoop, discovery::DiscoveryState},
    scheduler::Pool,
    state::ContextKey,
};
use kagari_analyzer::lexical_index::LexicalIndex;
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_source::identity::Revision;
use lsp_types::WorkspaceSymbolParams;
use std::{
    io,
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) struct Indexing {
    latest: Option<(Revision, Arc<LexicalIndex>)>,
    flight: Option<(Revision, CancellationToken)>,
    failure: Option<String>,
    pool: Pool,
}

impl Indexing {
    pub(super) fn new() -> io::Result<Self> {
        Ok(Self {
            latest: None,
            flight: None,
            failure: None,
            pool: Pool::spawn("kagari-lexical", 1)?,
        })
    }
}

impl Drop for Indexing {
    fn drop(&mut self) {
        if let Some((_, cancel)) = &self.flight {
            cancel.cancel();
        }
    }
}

impl MainLoop<'_> {
    pub(super) fn offer_lexical_index(&mut self) {
        let revision = self.world.sources.revision();
        let index = self
            .indexing
            .latest
            .as_ref()
            .filter(|(indexed, _)| *indexed == revision)
            .map(|(_, index)| index.clone());
        let ready = index.is_some();
        Arc::make_mut(&mut self.world).lexical_index = index;
        if ready || self.indexing.flight.is_some() || self.indexing.failure.is_some() {
            return;
        }

        // Let one older build finish and use it as the next incremental base.
        // Continuous edits can supersede publication without starving the scan
        // or enqueueing a job for each discarded revision.
        let previous = self
            .indexing
            .latest
            .as_ref()
            .map(|(_, index)| index.clone());
        let sources = self.world.sources.clone();
        let emit = self.emit.clone();
        let cancel = CancellationToken::default();
        self.indexing.flight = Some((revision, cancel.clone()));
        let trace = self.trace.is_enabled();
        if let Err(error) = self.indexing.pool.submit(move || {
            let started = trace.then(Instant::now);
            let result = LexicalIndex::update(previous.as_deref(), &sources, &cancel).map(Arc::new);
            let elapsed = started.map(|started| started.elapsed());
            let _ = emit.send(Event::Indexed(revision, result, elapsed));
        }) {
            self.indexing.failure = Some(error);
            self.indexing.flight = None;
        }
    }

    pub(super) fn finish_lexical_index(
        &mut self,
        revision: Revision,
        result: Result<Arc<LexicalIndex>, Cancelled>,
        elapsed: Option<Duration>,
    ) {
        if self
            .indexing
            .flight
            .as_ref()
            .is_none_or(|(active, _)| *active != revision)
        {
            return;
        }
        self.indexing.flight = None;
        if let Some(elapsed) = elapsed {
            let status = match &result {
                Ok(_) if self.world.sources.revision() == revision => "ok",
                Ok(_) => "superseded",
                Err(_) => "cancelled",
            };
            self.record_phase("lexicalIndex", elapsed, status);
        }
        if let Ok(index) = result {
            self.indexing.latest = Some((revision, index));
        }
        self.offer_lexical_index();
    }

    pub(super) fn workspace_symbol_work(
        &self,
        params: &WorkspaceSymbolParams,
    ) -> Result<Option<WorkspaceSymbolWork>, String> {
        if let Some(error) = &self.indexing.failure {
            return Err(error.clone());
        }
        let Some(index) = &self.world.lexical_index else {
            return Ok(None);
        };
        if self
            .roots
            .entries
            .values()
            .any(|root| root.gated() || matches!(root.state, DiscoveryState::InFlight(_)))
        {
            return Ok(None);
        }
        let roots = self
            .roots
            .entries
            .values()
            .filter(|root| matches!(root.state, DiscoveryState::Committed(_)))
            .filter_map(|root| root.graph.clone())
            .collect();
        Ok(Some(WorkspaceSymbolWork {
            query: params.query.clone(),
            sources: self.world.sources.clone(),
            index: index.clone(),
            roots,
            open: self.text.open.keys().copied().collect(),
            rootless: self
                .contexts
                .get(&ContextKey::Rootless)
                .is_some_and(|slot| !slot.files.is_empty()),
        }))
    }
}
