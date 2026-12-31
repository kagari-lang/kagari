//! Image-local F6 diagnostics for execution without Watch analysis.

use super::{
    ClosureEntry, VerifiedCompactProgram, VerifyError, allocate,
    origins::{Bounds, valid_documents, valid_positions},
    structure::control::Starts,
};
use crate::{
    program::{Origin, PcOrigin, sections::Document},
    wire::{CompactCodecError, decode::DeferredDebug},
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};

/// Shared by all retained bodies from one image. Only a complete checked map
/// or permanent absence is published; cancellation leaves the input available.
#[derive(Debug)]
pub struct LazyDiagnostics {
    pending: Mutex<Option<Pending>>,
    result: OnceLock<Option<Checked>>,
}

#[derive(Debug)]
struct Pending {
    debug: DeferredDebug,
    bodies: Vec<Body>,
}

#[derive(Debug)]
struct Body {
    starts: Starts,
    polls: Box<[u32]>,
    bounds: Bounds,
}

#[derive(Debug)]
struct Checked {
    documents: Vec<Document>,
    origins: HashMap<usize, Vec<PcOrigin>>,
}

impl LazyDiagnostics {
    pub(super) fn new(
        image: &VerifiedCompactProgram,
        debug: DeferredDebug,
        cancel: &CancellationToken,
    ) -> Result<Self, VerifyError> {
        let mut bodies = allocate(image.body_count(), "diagnostic boundaries")?;
        for (index, body) in image.program.functions.iter().enumerate() {
            cancel.check().map_err(|_| VerifyError::Cancelled)?;
            let entry = image.closures[index]
                .as_ref()
                .map_or(0, ClosureEntry::entry_pc);
            let code = &image.decoded[index];
            let mut polls = Vec::new();
            // Single-word instructions cannot have an exceptional poll PC.
            if code.len() != body.words.len() {
                for op in code {
                    cancel.check().map_err(|_| VerifyError::Cancelled)?;
                    if let Some(pc) = op.for_loop_back_edge_origin_pc() {
                        polls
                            .try_reserve(1)
                            .map_err(|_| VerifyError::Limit("diagnostic polls"))?;
                        polls.push(pc as u32);
                    }
                }
            }
            bodies.push(Body {
                starts: Starts::new(image.starts[index].clone(), entry),
                polls: polls.into_boxed_slice(),
                bounds: Bounds::new(body),
            });
        }
        cancel.check().map_err(|_| VerifyError::Cancelled)?;
        Ok(Self {
            pending: Mutex::new(Some(Pending { debug, bodies })),
            result: OnceLock::new(),
        })
    }

    /// Look up an exact word PC in the original function directory. The first
    /// lookup checks all maps. A cancelled lookup may be retried.
    pub fn origin(
        &self,
        function: usize,
        pc: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<&Origin>, Cancelled> {
        cancel.check()?;
        if self.result.get().is_none() {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            cancel.check()?;
            if let Some(input) = pending.as_ref() {
                let checked = input.check(cancel)?;
                cancel.check()?;
                self.result.set(checked).expect("single diagnostic writer");
                *pending = None;
            }
        }
        let Some(points) = self
            .result
            .get()
            .and_then(Option::as_ref)
            .and_then(|map| map.origins.get(&function))
        else {
            return Ok(None);
        };
        Ok(points
            .binary_search_by_key(&pc, |point| point.pc as usize)
            .ok()
            .map(|i| &points[i].origin))
    }

    /// Read a document only if a successful lookup has already checked the map.
    pub fn document(&self, file: u32) -> Option<&Document> {
        self.result.get()?.as_ref()?.documents.get(file as usize)
    }

    /// True after either a complete map or permanent absence has been cached.
    pub fn is_materialized(&self) -> bool {
        self.result.get().is_some()
    }
}

impl Pending {
    fn check(&self, cancel: &CancellationToken) -> Result<Option<Checked>, Cancelled> {
        let (manifest, maps) = match self.debug.decode(cancel) {
            Ok(decoded) => decoded,
            Err(CompactCodecError::Cancelled) => return Err(Cancelled),
            Err(_) => return Ok(None),
        };
        let documents = manifest.documents;
        if !valid_documents(&documents, cancel)? {
            return Ok(None);
        }
        let mut origins = HashMap::new();
        for (id, debug) in maps {
            cancel.check()?;
            let Some(body) = self.bodies.get(id.index()) else {
                return Ok(None);
            };
            let poll = |pc| body.polls.binary_search(&pc).is_ok();
            if !valid_positions(&documents, &debug, body.bounds, &body.starts, poll, cancel)? {
                return Ok(None);
            }
            // The wire reader has already established unique map subjects.
            if !debug.origins.is_empty() {
                if origins.try_reserve(1).is_err() {
                    return Ok(None);
                }
                origins.insert(id.index(), debug.origins);
            }
        }
        Ok(Some(Checked { documents, origins }))
    }
}
