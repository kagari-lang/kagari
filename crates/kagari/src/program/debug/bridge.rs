//! The target owns detached metadata. The actor only borrows it for adoption
//! and selection; dropping the target ends its history subscription.

use std::sync::{Arc, Mutex, Weak};

use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_dap::{Location, Sources, Target};
use kagari_runtime::debugger::{
    Breakpoint, DebugSites, DebugSources, FrameOrigin, SourceBreakpoint,
};

use super::{Catalog, Registration, path_key, resolve_position};
use crate::Runtime;

pub(super) struct Live(Arc<Mutex<Catalog>>);

struct Bridge(Weak<Mutex<Catalog>>);

impl Live {
    pub(super) fn listen(actor: &mut Runtime, catalog: Catalog) -> Target {
        let live = Self(Arc::new(Mutex::new(catalog)));
        let endpoint =
            actor.listen_debugger_with_sources(Default::default(), Bridge(Arc::downgrade(&live.0)));
        Target::new(endpoint).with_sources(live)
    }
}

impl DebugSources for Bridge {
    fn adopt(&mut self, sites: DebugSites<'_>) {
        let Some(live) = self.0.upgrade() else { return };
        let mut catalog = live.lock().unwrap();
        let mut batch = Registration::default();
        sites
            .visit(&CancellationToken::default(), |site, source, lifetime| {
                batch.add(&catalog, site, source, lifetime)
            })
            .expect("private uncancelled token");
        catalog.adopt(batch);
    }

    fn register(
        &mut self,
        site: Breakpoint,
        sites: DebugSites<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let Some(live) = self.0.upgrade() else {
            return Ok(());
        };
        let mut catalog = live.lock().unwrap();
        if !catalog.executable(site) {
            let mut batch = Registration::default();
            sites.visit(cancel, |site, source, lifetime| {
                batch.add(&catalog, site, source, lifetime)
            })?;
            catalog.register(batch, false);
        }
        Ok(())
    }

    fn resolve(&self, image: u64, body: u32, source: &SourceBreakpoint) -> Option<usize> {
        let live = self.0.upgrade()?;
        let catalog = live.lock().unwrap();
        let files = catalog.bodies.get(&(image, body))?;
        let (doc, positions) = files.get(path_key(&source.path).as_ref())?.as_ref()?;
        if let Some(hash) = source.fingerprint
            && (doc.fingerprint != hash || doc.uri != source.path)
        {
            return None;
        }
        Some(resolve_position(positions, source.line, source.column)?.pc)
    }
}

impl Sources for Live {
    fn tracks_reload(&self) -> bool {
        true
    }

    fn source(&self, uri: &str, fingerprint: &[u8; 32]) -> Option<Arc<str>> {
        self.0.lock().unwrap().source(uri, fingerprint)
    }

    fn location(&self, site: Breakpoint, origin: Option<&FrameOrigin>) -> Option<Location> {
        self.0.lock().unwrap().location(site, origin)
    }

    fn resolve(&self, path: &str, line: u32, column: Option<u32>) -> Option<Breakpoint> {
        self.0.lock().unwrap().resolve(path, line, column)
    }

    fn resolve_revision(
        &self,
        uri: &str,
        fingerprint: &[u8; 32],
        line: u32,
        column: Option<u32>,
    ) -> Option<Breakpoint> {
        let catalog = self.0.lock().unwrap();
        let key = path_key(uri);
        catalog
            .bodies
            .values()
            .filter_map(|files| {
                let (doc, positions) = files.get(key.as_ref())?.as_ref()?;
                if doc.uri != uri || doc.fingerprint != *fingerprint {
                    return None;
                }
                let site = resolve_position(positions, line, column)?;
                Some((catalog.sites.get(&site)?.as_ref()?.position, site))
            })
            .min()
            .map(|(_, site)| site)
    }

    fn executable(&self, site: Breakpoint) -> bool {
        self.0.lock().unwrap().executable(site)
    }
}
