//! A target owns coordinates, never a live installation or filesystem access.

#[cfg(all(test, feature = "source"))]
mod tests;

use super::Program;
#[cfg(feature = "source")]
use crate::engine::source::replay::SourceState;
use crate::{Error, Result, Runtime};
use kagari_base::cancellation::CancellationToken;
use kagari_dap::{Location, Sources, Target, transport::TcpServer};
use kagari_exec::source::text_fingerprint;
use kagari_runtime::debugger::{Breakpoint, FrameOrigin};
use std::{borrow::Cow, collections::BTreeMap, net::SocketAddr, ops::Range, sync::Arc};

impl Program {
    /// Create one Listening actor and bind the configured loopback address.
    /// Keep the returned server alive while driving the actor on the host thread.
    pub fn debug_actor(&self) -> Result<(Runtime, TcpServer)> {
        let (actor, target, addr) = self.listening_actor()?;
        Ok((actor, TcpServer::bind(addr, target)?))
    }

    /// Create one Listening actor and its DAP target without opening a socket.
    /// Requires `EngineBuilder::with_debug_server` at preparation time. The
    /// target describes the actor's initial revision, not future publications.
    pub fn debug_target(&self) -> Result<(Runtime, Target)> {
        let (actor, target, _) = self.listening_actor()?;
        Ok((actor, target))
    }

    fn listening_actor(&self) -> Result<(Runtime, Target, SocketAddr)> {
        let addr = self.debug_server.ok_or_else(|| {
            Error::Configuration("select with_debug_server before compiling or loading".into())
        })?;
        // Capture the actor and replay under the same publication coordinator.
        // Build the detached index after releasing the lock.
        #[cfg(feature = "source")]
        let (mut actor, replay) = {
            let current = self.current();
            (self.actor(), current.clone())
        };
        #[cfg(not(feature = "source"))]
        let mut actor = self.actor();
        let mut documents = Documents::default();
        #[cfg(feature = "source")]
        if let Some(SourceState::Checked(source)) = &replay {
            for (uri, text) in source.debug_documents() {
                documents.add(uri, text);
            }
        }
        if let Some(package) = &self.attachment {
            for doc in &package.documents {
                documents.add(&doc.uri, &doc.text);
            }
        }
        let catalog = documents.capture(&actor)?;
        let target = Target::new(actor.listen_debugger()).with_sources(catalog);
        Ok((actor, target, addr))
    }
}

#[derive(Default)]
struct Documents<'a>(BTreeMap<&'a str, Option<Document<'a>>>);

struct Document<'a> {
    text: &'a str,
    fingerprint: [u8; 32],
    sites: Vec<(Breakpoint, u32, Range<u32>)>,
}

impl<'a> Documents<'a> {
    fn add(&mut self, uri: &'a str, text: &'a str) {
        let fingerprint = text_fingerprint(text);
        self.0
            .entry(uri)
            .and_modify(|existing| {
                // A client path cannot distinguish conflicting document versions.
                if existing
                    .as_ref()
                    .is_some_and(|doc| doc.fingerprint != fingerprint)
                {
                    *existing = None;
                }
            })
            .or_insert_with(|| {
                Some(Document {
                    text,
                    fingerprint,
                    sites: Vec::new(),
                })
            });
    }

    fn capture(mut self, actor: &Runtime) -> Result<Catalog> {
        let mut catalog = Catalog::default();
        actor.debug_sites(&CancellationToken::default(), |site, source| {
            if let Some(source) = source
                && let Some(Some(doc)) = self.0.get_mut(source.uri)
                && doc.fingerprint == source.fingerprint
                && doc
                    .text
                    .get(source.span.start as usize..source.span.end as usize)
                    .is_some()
            {
                doc.sites.push((site, source.file, source.span));
            } else {
                catalog.sites.insert(site, None);
            }
        })?;
        for (uri, doc) in self.0 {
            if let Some(doc) = doc
                && !doc.sites.is_empty()
            {
                catalog.index(uri, doc);
            }
        }
        Ok(catalog)
    }
}

type Position = (u32, u32);

struct Anchor {
    document: Arc<Identity>,
    file: u32,
    span: Range<u32>,
    position: Position,
}

struct Identity {
    uri: String,
    fingerprint: [u8; 32],
}

type Positions = BTreeMap<Position, Breakpoint>;

#[derive(Default)]
struct Catalog {
    sites: BTreeMap<Breakpoint, Option<Anchor>>,
    paths: BTreeMap<String, Option<Positions>>,
}

impl Catalog {
    fn index(&mut self, uri: &str, mut doc: Document<'_>) {
        let document = Arc::new(Identity {
            uri: uri.into(),
            fingerprint: doc.fingerprint,
        });
        // Scan UTF-8 once in byte order. DAP uses one-based UTF-16 columns.
        // The first word at an identical position wins deterministically.
        doc.sites
            .sort_unstable_by_key(|(site, _, span)| (span.start, *site));
        let mut positions = BTreeMap::new();
        let (mut offset, mut line, mut column) = (0, 1usize, 1usize);
        for (site, file, span) in doc.sites {
            let start = span.start as usize;
            for ch in doc.text[offset..start].chars() {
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
            positions.entry(position).or_insert(site);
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
        self.paths
            .entry(path_key(uri).into_owned())
            .and_modify(|ambiguous| *ambiguous = None)
            .or_insert(Some(positions));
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
            line: anchor.position.0,
            column: anchor.position.1,
        })
    }

    fn resolve(&self, path: &str, line: u32, column: Option<u32>) -> Option<Breakpoint> {
        let positions = self.paths.get(path_key(path).as_ref())?.as_ref()?;
        match column {
            Some(column) => positions.get(&(line, column)).copied(),
            None => positions
                .range((line, 1)..=(line, u32::MAX))
                .next()
                .map(|(_, site)| *site),
        }
    }

    fn executable(&self, site: Breakpoint) -> bool {
        self.sites.contains_key(&site)
    }
}
