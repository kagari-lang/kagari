//! Detached method metadata shared by executable bodies and diagnostics.

use std::{mem::size_of_val, ops::Range, sync::Arc};

use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_bytecode::{
    program::{Origin, PcOrigin, sections::Document as SourceDocument},
    verify::lazy::LazyDiagnostics,
};
use kagari_exec::exec_types::ConcreteFunctionIdentity;

use super::{LinkError, poll};
#[cfg(feature = "debugger")]
use crate::debugger::SiteSource;

const MAX_SOURCE_URI_BYTES: usize = 4096;

/// An optional source anchor with a bounded URI and a UTF-8 byte span.
#[derive(Debug, Clone)]
pub struct ErrorSource {
    pub(crate) uri: Arc<str>,
    pub(crate) fingerprint: [u8; 32],
    pub(crate) span: Range<u32>,
}

#[derive(Debug)]
pub(crate) struct Document {
    uri: Arc<str>,
    pub(crate) fingerprint: [u8; 32],
}

fn bounded_uri(source: &SourceDocument) -> Arc<str> {
    source.uri[..source.uri.floor_char_boundary(MAX_SOURCE_URI_BYTES)].into()
}

/// Keep only bounded URI labels and fingerprints, indexed by verified file ID.
pub(super) fn documents(
    manifest: Vec<SourceDocument>,
    cancel: &CancellationToken,
) -> Result<Box<[Document]>, LinkError> {
    let mut labels = Vec::with_capacity(manifest.len());
    for source in manifest {
        poll(cancel)?;
        labels.push(Document {
            uri: bounded_uri(&source),
            fingerprint: source.fingerprint,
        });
    }
    Ok(labels.into())
}

/// The part of a linked image that can outlive executable code.
#[derive(Debug)]
pub(crate) struct ImageSymbols {
    pub(crate) image_id: u64,
    pub(crate) epoch: u64,
    pub(super) documents: Box<[Document]>,
    pub(crate) lazy_diagnostics: Option<Arc<LazyDiagnostics>>,
}

/// A body and its captured frames share one detached version and PC map.
#[derive(Debug)]
pub(crate) struct MethodSymbols {
    pub(crate) function: Arc<ConcreteFunctionIdentity>,
    pub(crate) image: Arc<ImageSymbols>,
    origins: Origins,
}

impl MethodSymbols {
    pub(super) fn new(
        function: ConcreteFunctionIdentity,
        image: &Arc<ImageSymbols>,
        wire: usize,
        origins: Vec<PcOrigin>,
        cancel: &CancellationToken,
    ) -> Result<Arc<Self>, LinkError> {
        Ok(Arc::new(Self {
            function: Arc::new(function),
            image: Arc::clone(image),
            origins: if image.lazy_diagnostics.is_some() {
                Origins::Lazy { wire }
            } else {
                Origins::new(origins, cancel)?
            },
        }))
    }

    pub(crate) fn origin(&self, pc: usize) -> Option<&Origin> {
        self.origins.get(pc)
    }

    pub(crate) fn document(&self, file: u32) -> Option<&Document> {
        self.image.documents.get(file as usize)
    }

    pub(crate) fn resolve_origin(
        &self,
        pc: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<&Origin>, Cancelled> {
        cancel.check()?;
        match (&self.origins, &self.image.lazy_diagnostics) {
            (Origins::Lazy { wire }, Some(map)) => map.origin(*wire, pc, cancel),
            _ => Ok(self.origin(pc)),
        }
    }

    #[cfg(feature = "debugger")]
    pub(crate) fn site_source(
        &self,
        pc: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<SiteSource<'_>>, Cancelled> {
        let Some(Origin::Source { file, span }) = self.resolve_origin(pc, cancel)? else {
            return Ok(None);
        };
        let document = match &self.image.lazy_diagnostics {
            Some(map) => map
                .document(*file)
                .map(|doc| (doc.uri.as_str(), doc.fingerprint)),
            None => self
                .document(*file)
                .map(|doc| (doc.uri.as_ref(), doc.fingerprint)),
        };
        Ok(document.map(|(uri, fingerprint)| SiteSource {
            file: *file,
            uri,
            fingerprint,
            span: span.clone(),
        }))
    }

    pub(crate) fn diagnostic_origin(
        &self,
        pc: usize,
        cancel: &CancellationToken,
    ) -> Option<&Origin> {
        // Reporting cancellation itself may still use an already checked map.
        let Some(map) = &self.image.lazy_diagnostics else {
            return self.origin(pc);
        };
        if map.is_materialized() {
            self.resolve_origin(pc, &CancellationToken::default())
        } else {
            self.resolve_origin(pc, cancel)
        }
        .ok()
        .flatten()
    }

    /// A detached inspection is a new request, independent of the original drive.
    pub(crate) fn detached_source(&self, pc: usize) -> Option<ErrorSource> {
        let origin = self.diagnostic_origin(pc, &CancellationToken::default())?;
        self.source(origin)
    }

    pub(crate) fn source(&self, origin: &Origin) -> Option<ErrorSource> {
        let Origin::Source { file, span } = origin else {
            return None;
        };
        let (uri, fingerprint) = if let Some(lazy) = &self.image.lazy_diagnostics {
            let document = lazy.document(*file)?;
            (bounded_uri(document), document.fingerprint)
        } else {
            let document = self.document(*file)?;
            (Arc::clone(&document.uri), document.fingerprint)
        };
        Some(ErrorSource {
            uri,
            fingerprint,
            span: span.clone(),
        })
    }
}

/// Word keys are exact, including offset words with a backedge poll.
/// Source runs can cross holes, but a hole never returns an origin.
#[derive(Debug)]
enum Origins {
    // The original verified function index, never a relocated call slot.
    Lazy {
        wire: usize,
    },
    Sparse(Box<[PcOrigin]>),
    Indexed {
        blocks: Box<[Block]>,
        runs: Box<[Origin]>,
    },
}

#[derive(Debug, Default)]
struct Block {
    preceding_runs: u32,
    keys: u32,
    starts: u32,
}

impl Origins {
    fn new(entries: Vec<PcOrigin>, cancel: &CancellationToken) -> Result<Self, LinkError> {
        let Some(last) = entries.last() else {
            return Ok(Self::Sparse(Box::default()));
        };
        // Bound the index by the actual sparse payload before allocating
        // anything proportional to the last PC.
        let count = last.pc as usize / 32 + 1;
        let flat = size_of_val(entries.as_slice());
        let index = count * size_of::<Block>();
        if index >= flat {
            return Ok(Self::Sparse(entries.into()));
        }
        let mut distinct = 1;
        for pair in entries.windows(2) {
            poll(cancel)?;
            distinct += usize::from(pair[0].origin != pair[1].origin);
        }
        let mut blocks = Vec::new();
        let mut runs = Vec::new();
        if distinct > (flat - index) / size_of::<Origin>()
            || blocks.try_reserve_exact(count).is_err()
            || runs.try_reserve_exact(distinct).is_err()
        {
            return Ok(Self::Sparse(entries.into()));
        }
        blocks.resize_with(count, Block::default);
        for entry in entries {
            poll(cancel)?;
            let block = &mut blocks[entry.pc as usize / 32];
            if block.keys == 0 {
                // A verified body has at most one key per bounded word.
                block.preceding_runs = runs.len() as u32;
            }
            let bit = 1 << (entry.pc % 32);
            block.keys |= bit;
            if runs.last() != Some(&entry.origin) {
                block.starts |= bit;
                runs.push(entry.origin);
            }
        }
        Ok(Self::Indexed {
            blocks: blocks.into(),
            runs: runs.into(),
        })
    }

    fn get(&self, pc: usize) -> Option<&Origin> {
        match self {
            // Debugger inspection cannot upgrade execution-only admission.
            Self::Lazy { .. } => None,
            Self::Sparse(entries) => {
                let at = entries
                    .binary_search_by_key(&pc, |entry| entry.pc as usize)
                    .ok()?;
                Some(&entries[at].origin)
            }
            Self::Indexed { blocks, runs } => {
                let block = blocks.get(pc / 32)?;
                if block.keys & (1 << (pc % 32)) == 0 {
                    return None;
                }
                let through = block.starts & (u32::MAX >> (31 - pc % 32));
                let count = block.preceding_runs + through.count_ones();
                Some(&runs[count as usize - 1])
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_origin_keys_survive_runs_holes_and_word_boundaries() {
        let span = Origin::Source {
            file: 3,
            span: 17..22,
        };
        let mut entries: Vec<_> = (0..128)
            .filter(|pc| !matches!(pc, 1 | 33 | 64..=95))
            .map(|pc| PcOrigin {
                pc,
                origin: match pc {
                    0..=35 | 44..=96 => span.clone(),
                    36..=43 => Origin::Synthetic,
                    _ => Origin::Source {
                        file: 4,
                        span: pc..pc + 1,
                    },
                },
            })
            .collect();
        for end in [127, 8192] {
            entries.last_mut().unwrap().pc = end;
            let map = Origins::new(entries.clone(), &CancellationToken::default()).unwrap();
            for pc in 0..=end + 1 {
                assert_eq!(
                    map.get(pc as usize),
                    entries.iter().find(|e| e.pc == pc).map(|e| &e.origin)
                );
            }
        }
    }
}
