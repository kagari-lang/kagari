//! Detached method metadata shared by executable bodies and diagnostics.

use std::{mem::size_of_val, ops::Range, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::{Origin, PcOrigin, sections::Document as SourceDocument};
use kagari_exec::exec_types::ConcreteFunctionIdentity;

use super::{LinkError, poll};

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

/// Keep only bounded URI labels and fingerprints, indexed by verified file ID.
pub(super) fn documents(
    manifest: Vec<SourceDocument>,
    cancel: &CancellationToken,
) -> Result<Box<[Document]>, LinkError> {
    let mut labels = Vec::with_capacity(manifest.len());
    for source in manifest {
        poll(cancel)?;
        let end = source.uri.floor_char_boundary(MAX_SOURCE_URI_BYTES);
        labels.push(Document {
            uri: source.uri[..end].into(),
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
        origins: Vec<PcOrigin>,
        cancel: &CancellationToken,
    ) -> Result<Arc<Self>, LinkError> {
        Ok(Arc::new(Self {
            function: Arc::new(function),
            image: Arc::clone(image),
            origins: Origins::new(origins, cancel)?,
        }))
    }

    pub(crate) fn origin(&self, pc: usize) -> Option<&Origin> {
        self.origins.get(pc)
    }

    pub(crate) fn document(&self, file: u32) -> Option<&Document> {
        self.image.documents.get(file as usize)
    }

    pub(crate) fn source(&self, pc: usize) -> Option<ErrorSource> {
        let Origin::Source { file, span } = self.origin(pc)? else {
            return None;
        };
        let document = self.document(*file).expect("verified origin document");
        Some(ErrorSource {
            uri: Arc::clone(&document.uri),
            fingerprint: document.fingerprint,
            span: span.clone(),
        })
    }
}

/// Word keys are exact, including offset words with a backedge poll.
/// Source runs can cross holes, but a hole never returns an origin.
#[derive(Debug)]
enum Origins {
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
