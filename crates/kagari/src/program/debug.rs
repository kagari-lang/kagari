//! A target owns actor-local coordinates and shares only detached source text.

mod bridge;
mod history;

#[cfg(all(test, feature = "source"))]
mod tests;

use self::{
    bridge::Live,
    history::{Documents, History},
};
use super::Program;
#[cfg(feature = "source")]
use crate::engine::source::replay::SourceState;
use crate::{Error, Result, Runtime};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::source_package::SourcePackage;
use kagari_dap::{Location, Sources, Target, transport::TcpServer};
use kagari_runtime::debugger::{Breakpoint, DebugBodyLifetime, FrameOrigin, SiteSource};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    net::SocketAddr,
    ops::Range,
    sync::{Arc, Mutex, Weak},
};

type Subscription = Arc<Mutex<History>>;

pub(super) struct Server {
    addr: SocketAddr,
    attachment: Option<SourcePackage>,
    #[cfg(feature = "source")]
    subscribers: Mutex<Weak<Mutex<History>>>,
}

impl Server {
    pub(super) fn new(addr: SocketAddr, attachment: Option<SourcePackage>) -> Self {
        Self {
            addr,
            attachment,
            #[cfg(feature = "source")]
            subscribers: Mutex::default(),
        }
    }

    fn subscribe(&self, #[cfg(feature = "source")] current: Option<&SourceState>) -> Subscription {
        #[cfg(feature = "source")]
        let mut subscribers = self.subscribers.lock().unwrap();
        #[cfg(feature = "source")]
        if let Some(history) = subscribers.upgrade() {
            return history;
        }
        let mut documents = Documents::default();
        #[cfg(feature = "source")]
        if let Some(SourceState::Checked(source)) = current {
            for file in source.debug_sources().files() {
                documents.add(file.name(), file.text());
            }
        }
        if let Some(package) = &self.attachment {
            for doc in &package.documents {
                documents.add(&doc.uri, &doc.text);
            }
        }
        let history = Arc::new(Mutex::new(History::new(documents)));
        #[cfg(feature = "source")]
        {
            *subscribers = Arc::downgrade(&history);
        }
        history
    }
}

impl Program {
    /// Create one Listening actor and bind the configured loopback address.
    /// Listening disables JIT and ARM64 fast segments even before attachment.
    /// Keep the returned server alive while driving the actor on the host thread.
    pub fn debug_actor(&self) -> Result<(Runtime, TcpServer)> {
        let (actor, target, addr) = self.listening_actor()?;
        Ok((actor, TcpServer::bind(addr, target)?))
    }

    /// Create one Listening actor and its DAP target without opening a socket.
    /// Listening disables JIT and ARM64 fast segments even before attachment.
    /// Requires `EngineBuilder::with_debug_server` at preparation time.
    /// Publishing source does not change the actor's selected sites.
    pub fn debug_target(&self) -> Result<(Runtime, Target)> {
        let (actor, target, _) = self.listening_actor()?;
        Ok((actor, target))
    }

    fn listening_actor(&self) -> Result<(Runtime, Target, SocketAddr)> {
        let server = self.debug.as_ref().ok_or_else(|| {
            Error::Configuration("select with_debug_server before compiling or loading".into())
        })?;
        let (mut actor, catalog) = self.debug_catalog(server)?;
        let target = Live::listen(&mut actor, catalog);
        Ok((actor, target, server.addr))
    }

    fn debug_catalog(&self, server: &Server) -> Result<(Runtime, Catalog)> {
        // Establish the subscription and take the initial actor snapshot in
        // one publication interval. Only text leases escape the coordinator.
        #[cfg(feature = "source")]
        let current = self.current();
        let actor = self.actor();
        let history = server.subscribe(
            #[cfg(feature = "source")]
            current.as_ref(),
        );
        let mut catalog = Catalog::new(history);
        let sites = catalog.collect(&actor)?;
        #[cfg(feature = "source")]
        drop(current);
        catalog.adopt(sites);
        Ok((actor, catalog))
    }
}

type Lifetimes = BTreeMap<(u64, u32), DebugBodyLifetime>;

#[derive(Default)]
struct Registration {
    lifetimes: Lifetimes,
    documents: BTreeMap<(u64, u32), Option<Document>>,
    unmapped: Vec<Breakpoint>,
}

struct Document {
    snapshot: Snapshot,
    sites: Vec<(Breakpoint, u32, Range<u32>)>,
}

impl Registration {
    fn add(
        &mut self,
        catalog: &Catalog,
        site: Breakpoint,
        source: Option<SiteSource<'_>>,
        lifetime: &DebugBodyLifetime,
    ) {
        self.lifetimes
            .entry((site.image_id, site.body_index))
            .or_insert_with(|| lifetime.clone());
        if let Some(source) = source {
            let doc = self
                .documents
                .entry((site.image_id, source.file))
                .or_insert_with(|| {
                    let text = catalog.source(source.uri, &source.fingerprint)?;
                    Some(Document {
                        snapshot: Snapshot {
                            uri: source.uri.into(),
                            fingerprint: source.fingerprint,
                            text,
                        },
                        sites: Vec::new(),
                    })
                });
            if let Some(doc) = doc
                && doc.snapshot.uri == source.uri
                && doc.snapshot.fingerprint == source.fingerprint
                && doc
                    .snapshot
                    .text
                    .get(source.span.start as usize..source.span.end as usize)
                    .is_some()
            {
                doc.sites.push((site, source.file, source.span));
                return;
            }
        }
        self.unmapped.push(site);
    }
}

type Position = (u32, u32);

struct Anchor {
    document: Arc<Snapshot>,
    file: u32,
    span: Range<u32>,
    position: Position,
}

struct Snapshot {
    uri: String,
    fingerprint: [u8; 32],
    text: Arc<str>,
}

type Positions = BTreeMap<Position, Breakpoint>;
type Paths = BTreeMap<Arc<str>, Option<(Arc<Snapshot>, Positions)>>;

fn positions_for<'a>(
    paths: &'a mut Paths,
    key: &Arc<str>,
    document: &Arc<Snapshot>,
) -> Option<&'a mut Positions> {
    let entry = paths
        .entry(key.clone())
        .or_insert_with(|| Some((document.clone(), Positions::new())));
    if entry
        .as_ref()
        .is_some_and(|(snapshot, _)| !Arc::ptr_eq(snapshot, document))
    {
        // Never guess between different revisions at one client path.
        *entry = None;
    }
    entry.as_mut().map(|(_, positions)| positions)
}

fn resolve_position(positions: &Positions, line: u32, column: Option<u32>) -> Option<Breakpoint> {
    match column {
        Some(column) => positions.get(&(line, column)).copied(),
        None => positions
            .range((line, 1)..=(line, u32::MAX))
            .next()
            .map(|(_, site)| *site),
    }
}

struct Catalog {
    history: Subscription,
    // Anchors own the text for as long as their defining bodies survive.
    // Wire references and this lookup index must not extend that lifetime.
    snapshots: BTreeMap<String, BTreeMap<[u8; 32], Weak<Snapshot>>>,
    lifetimes: Lifetimes,
    sites: BTreeMap<Breakpoint, Option<Anchor>>,
    paths: Paths,
    bodies: BTreeMap<(u64, u32), Paths>,
}

impl Catalog {
    fn new(history: Subscription) -> Self {
        Self {
            history,
            snapshots: BTreeMap::new(),
            lifetimes: Lifetimes::new(),
            sites: BTreeMap::new(),
            paths: BTreeMap::new(),
            bodies: BTreeMap::new(),
        }
    }

    fn source(&self, uri: &str, fingerprint: &[u8; 32]) -> Option<Arc<str>> {
        if let Some(snapshot) = self
            .snapshots
            .get(uri)
            .and_then(|versions| versions.get(fingerprint))
            .and_then(Weak::upgrade)
        {
            return Some(snapshot.text.clone());
        }
        self.history.lock().unwrap().source(uri, fingerprint)
    }

    fn collect(&self, actor: &Runtime) -> Result<Registration> {
        let mut batch = Registration::default();
        actor.debug_sites(&CancellationToken::default(), |site, source, lifetime| {
            batch.add(self, site, source, lifetime)
        })?;
        Ok(batch)
    }

    // A complete adopted snapshot replaces path selection, not the locations
    // of retained frames. A publication alone never reaches this boundary.
    fn adopt(&mut self, selected: Registration) {
        self.paths.clear();
        self.lifetimes.retain(|_, body| !body.retired());
        self.bodies
            .retain(|key, _| self.lifetimes.contains_key(key));
        self.sites.retain(|site, _| {
            self.lifetimes
                .contains_key(&(site.image_id, site.body_index))
        });
        self.snapshots.retain(|_, versions| {
            versions.retain(|_, snapshot| snapshot.strong_count() != 0);
            !versions.is_empty()
        });
        self.register(selected, true);
    }

    fn register(&mut self, batch: Registration, adopted: bool) {
        self.lifetimes.extend(batch.lifetimes);
        for site in batch.unmapped {
            self.sites.entry(site).or_insert(None);
        }
        for doc in batch.documents.into_values().flatten() {
            if !doc.sites.is_empty() {
                self.index(doc, adopted);
            }
        }
    }

    fn index(&mut self, mut doc: Document, adopted: bool) {
        // Multiple defining images can share a revision. Intern once so any
        // surviving anchor keeps the same URI/fingerprint lookup alive.
        let versions = self.snapshots.entry(doc.snapshot.uri.clone()).or_default();
        let slot = versions.entry(doc.snapshot.fingerprint).or_default();
        let document = slot.upgrade().unwrap_or_else(|| {
            let snapshot = Arc::new(doc.snapshot);
            *slot = Arc::downgrade(&snapshot);
            snapshot
        });
        // Scan UTF-8 once in byte order. DAP uses one-based UTF-16 columns.
        // The first word at an identical position wins deterministically.
        doc.sites
            .sort_unstable_by_key(|(site, _, span)| (span.start, *site));
        let key: Arc<str> = path_key(&document.uri).into();
        let mut path = if adopted {
            positions_for(&mut self.paths, &key, &document)
        } else {
            None
        };
        let (mut offset, mut line, mut column) = (0, 1usize, 1usize);
        for (site, file, span) in doc.sites {
            let start = span.start as usize;
            for ch in document.text[offset..start].chars() {
                if ch == '\n' {
                    line += 1;
                    column = 1;
                } else {
                    column += ch.len_utf16();
                }
            }
            offset = start;
            let (Ok(line), Ok(column)) = (u32::try_from(line), u32::try_from(column)) else {
                self.sites.insert(site, None);
                continue;
            };
            let position = (line, column);
            if let Some(positions) = &mut path {
                positions.entry(position).or_insert(site);
            }
            let files = self
                .bodies
                .entry((site.image_id, site.body_index))
                .or_default();
            if let Some(positions) = positions_for(files, &key, &document) {
                positions.entry(position).or_insert(site);
            }
            self.sites.insert(
                site,
                Some(Anchor {
                    document: Arc::clone(&document),
                    file,
                    span,
                    position,
                }),
            );
        }
    }
}

// Only adapt Windows drive spelling for DAP. The Runtime URI and fingerprint
// are matched verbatim, never using a basename, relative suffix or filesystem.
fn path_key(path: &str) -> Cow<'_, str> {
    #[cfg(windows)]
    {
        let drive = path.strip_prefix(r"\\?\").unwrap_or(path);
        if matches!(
            drive.as_bytes(),
            [b'a'..=b'z' | b'A'..=b'Z', b':', b'/' | b'\\', ..]
        ) {
            let mut key = drive.replace('\\', "/");
            key[..1].make_ascii_lowercase();
            return Cow::Owned(key);
        }
    }
    Cow::Borrowed(path)
}

impl Sources for Catalog {
    fn location(&self, site: Breakpoint, origin: Option<&FrameOrigin>) -> Option<Location> {
        let anchor = self.sites.get(&site)?.as_ref()?;
        if let Some(origin) = origin {
            let FrameOrigin::Source {
                file,
                uri,
                fingerprint,
                span,
            } = origin
            else {
                return None;
            };
            if *file != anchor.file
                || *uri != anchor.document.uri
                || span != &anchor.span
                || *fingerprint != anchor.document.fingerprint
            {
                return None;
            }
        }
        Some(Location {
            path: anchor.document.uri.clone(),
            fingerprint: Some(anchor.document.fingerprint),
            line: anchor.position.0,
            column: anchor.position.1,
        })
    }

    fn resolve(&self, path: &str, line: u32, column: Option<u32>) -> Option<Breakpoint> {
        let (_, positions) = self.paths.get(path_key(path).as_ref())?.as_ref()?;
        resolve_position(positions, line, column)
    }

    fn executable(&self, site: Breakpoint) -> bool {
        self.sites.contains_key(&site)
    }
}
