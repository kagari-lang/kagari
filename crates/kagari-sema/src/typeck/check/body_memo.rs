//! Replays checked function facts, not the resolver or module-completion evidence.

use crate::{
    DiagnosticBuffer,
    db::{
        persistence::BodySession,
        semantic_cache::{BodyReuse, CachedBody, Fingerprint, SemanticHash},
    },
    declarations::Declarations,
    resolver::resolved::{ResolvedName, ResolvedNames},
    typeck::{
        TypeIndexes,
        diagnostics::owner_item,
        queries::Reads,
        table::{BodyCheckResult, TypeTable, persistent},
    },
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    observe,
};
use kagari_hir::{
    collections::HashMap,
    hir::{
        ids::{BodyOwner, FunctionId, HirOwner},
        item::function::FunctionKind,
    },
    lower::LoweredModule,
};
use kagari_source::diagnostic::Diagnostic;
use postcard::take_from_bytes;
use std::sync::Arc;

pub(super) struct BodyMemo<'a> {
    reuse: Option<BodyReuse<'a>>,
    enclosing: HashMap<BodyOwner, Option<Fingerprint>>,
    pending: Vec<(Fingerprint, CachedBody)>,
}

impl<'a> BodyMemo<'a> {
    pub(super) fn new(reuse: Option<BodyReuse<'a>>) -> Self {
        Self {
            reuse,
            enclosing: HashMap::default(),
            pending: Vec::new(),
        }
    }

    pub(super) fn session(&self, lowered: &LoweredModule) -> Option<&'a BodySession> {
        self.reuse?
            .session()
            .filter(|session| session.contains(lowered.source.module_identity().package()))
    }

    pub(super) fn retain(&mut self, owner: BodyOwner, hash: Fingerprint) {
        self.enclosing.insert(owner, Some(hash));
    }

    pub(super) fn key(
        &mut self,
        lowered: &LoweredModule,
        declarations: &Declarations,
        function: FunctionId,
        cancel: &CancellationToken,
    ) -> Result<Option<Fingerprint>, Cancelled> {
        let Some(reuse) = self.reuse else {
            return Ok(None);
        };
        let Some(id) = declarations.definition(ResolvedName::Function(function)) else {
            return Ok(None);
        };
        let module = &lowered.module;
        let mut parent = function;
        while let FunctionKind::Local { block } = module.headers.functions[parent.index()].kind {
            cancel.check()?;
            let HirOwner::Body(BodyOwner::Function(enclosing)) = block.owner() else {
                // Initializer completion has additional cross-body dependencies.
                return Ok(None);
            };
            parent = enclosing;
        }
        let owner = BodyOwner::Function(parent);
        let hash = *self
            .enclosing
            .entry(owner)
            .or_insert_with(|| module.body_content_hash(owner));
        cancel.check()?;
        Ok(hash.map(|hash| reuse.key(id, hash)))
    }

    pub(super) fn get(
        &self,
        key: Fingerprint,
        lowered: &LoweredModule,
        owner: BodyOwner,
    ) -> Option<Arc<CachedBody>> {
        let cached = self.reuse?.get(&key)?;
        if let Some(expected) = cached.diagnostic_geometry
            && diagnostic_geometry(lowered, owner, &cached.facts) != Some(expected)
        {
            return None;
        }
        Some(cached)
    }

    pub(super) fn record(
        &mut self,
        key: Fingerprint,
        lowered: &LoweredModule,
        owner: BodyOwner,
        table: &TypeTable,
        diagnostics: &[Diagnostic],
    ) {
        let Some(facts) = table.detached_body(owner) else {
            return;
        };
        // Unanchored diagnostics remain module-local. Do not drop them on a hit.
        if facts.diagnostics().len() != diagnostics.len() {
            return;
        }
        let diagnostic_geometry = if diagnostics.is_empty() {
            None
        } else {
            let site = lowered.module.item_site(owner_item(owner)).full;
            if diagnostics
                .iter()
                .filter_map(|d| d.span)
                .any(|span| span.start < site.start || span.end > site.end)
            {
                return;
            }
            let Some(geometry) = diagnostic_geometry(lowered, owner, &facts) else {
                return;
            };
            Some(geometry)
        };
        self.pending.push((
            key,
            CachedBody {
                facts,
                diagnostic_geometry,
            },
        ));
    }

    pub(super) fn publish(
        self,
        cancel: &CancellationToken,
    ) -> Result<HashMap<BodyOwner, Option<Fingerprint>>, Cancelled> {
        cancel.check()?;
        if let Some(reuse) = self.reuse {
            for (key, body) in self.pending {
                reuse.publish(key, body, cancel)?;
            }
        }
        Ok(self.enclosing)
    }

    #[cfg(test)]
    pub(super) fn count_hit(&self) {
        self.reuse.expect("body cache hit").count_hit();
    }
}

fn diagnostic_geometry(
    lowered: &LoweredModule,
    owner: BodyOwner,
    facts: &BodyCheckResult,
) -> Option<Fingerprint> {
    let header = lowered.module.item_site(owner_item(owner)).full;
    let text = lowered.source.text().get(header.start..header.end)?;
    let mut hash = SemanticHash::new("kagari sema diagnostic geometry v1");
    // Some diagnostics quote authored source. Equal geometry alone would not
    // preserve that payload; require the same bytes as well as anchor extents.
    hash.text(text);
    hash.number(facts.diagnostics().len());
    for diagnostic in facts.diagnostics() {
        for anchor in diagnostic.body_sites() {
            let site = anchor.site(&lowered.module, owner)?;
            if site.start < header.start || site.end > header.end {
                return None;
            }
            hash.number(site.start - header.start);
            hash.number(site.end - header.start);
        }
    }
    Some(hash.finish_digest())
}

pub(super) fn project_diagnostics(
    cached: &CachedBody,
    lowered: &LoweredModule,
    owner: BodyOwner,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    for diagnostic in cached.facts.diagnostics() {
        cancel.check()?;
        diagnostics.push(diagnostic.project(&lowered.module, owner));
    }
    Ok(())
}

// One trusted local generation is bound to its compiler and provider domain.
// Match the workspace, constant prerequisites, owner and structural body key
// before following recorded query edges. A miss leaves the type table alone.
pub(super) struct DiskBody<'a> {
    session: &'a BodySession,
    pub(super) key: Fingerprint,
    lowered: &'a LoweredModule,
    owner: BodyOwner,
}

impl<'a> DiskBody<'a> {
    pub(super) fn new(
        session: Option<&'a BodySession>,
        key: Option<Fingerprint>,
        lowered: &'a LoweredModule,
        owner: BodyOwner,
    ) -> Option<Self> {
        Some(Self {
            session: session?,
            key: key?,
            lowered,
            owner,
        })
    }

    pub(super) fn restore(
        &self,
        indexes: TypeIndexes<'_>,
        names: &ResolvedNames,
        table: &mut TypeTable,
    ) -> Result<bool, Cancelled> {
        let _stage = observe::span("sema.body_restore");
        let Some(bytes) = self.session.candidate(&self.key) else {
            return Ok(false);
        };
        observe::count("sema.disk_candidates", 1);
        let Ok((reads, bytes)) = take_from_bytes::<Reads>(bytes) else {
            return Ok(false);
        };
        if !reads.validate(indexes)? {
            return Ok(false);
        }
        let cancel = indexes.cancel;
        let Some(facts) = persistent::decode(
            bytes,
            self.lowered,
            self.owner,
            names,
            indexes.declarations,
            cancel,
        )?
        else {
            return Ok(false);
        };
        if !facts.is_valid()
            || !facts.diagnostics().is_empty()
            || !table.bind_body(
                self.lowered.module.nodes.arena(),
                self.owner,
                &Arc::new(facts),
                cancel,
            )?
        {
            return Ok(false);
        }
        self.session.promote(self.key);
        Ok(true)
    }

    pub(super) fn save(
        &self,
        reads: Reads,
        table: &TypeTable,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let _stage = observe::span("sema.body_save");
        let Some(body) = table.body(self.owner) else {
            return Ok(());
        };
        let Some(facts) = persistent::encode(body, self.lowered, self.owner, cancel)? else {
            return Ok(());
        };
        let Some(mut bytes) = persistent::encode_part(&reads, facts.len()) else {
            return Ok(());
        };
        bytes.extend_from_slice(&facts);
        observe::count("sema.encodable_bodies", 1);
        self.session.record(self.key, bytes);
        Ok(())
    }
}
