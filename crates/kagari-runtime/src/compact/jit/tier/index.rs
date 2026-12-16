//! A lease only gains entries. Each activation pins a generation cutoff,
//! so the worker can share an append-only index across all snapshots.
use std::{
    array,
    sync::{Arc, OnceLock},
};

use kagari_exec::jit::JitImage;

const WIDTH: usize = 64;

type Page = [OnceLock<Arc<Installed>>; WIDTH];

struct Installed {
    generation: u64,
    image: JitImage,
}

pub(super) struct Entries(Box<[OnceLock<Box<Page>>]>);

impl Entries {
    pub(super) fn new(count: usize) -> Self {
        Self(
            (0..count.div_ceil(WIDTH))
                .map(|_| OnceLock::new())
                .collect(),
        )
    }

    pub(super) fn get(&self, wire: usize, epoch: u64) -> Option<&JitImage> {
        let unit = self.0.get(wire / WIDTH)?.get()?[wire % WIDTH].get()?;
        (unit.generation <= epoch).then_some(&unit.image)
    }

    /// Wires are sorted. Charge the directory once and only new pages.
    pub(super) fn additional_bytes(&self, wires: &[usize], image: &JitImage, first: bool) -> usize {
        let mut bytes = size_of::<Installed>() + image.table_bytes();
        if first {
            bytes += size_of_val(&*self.0);
        }
        for chunk in wires.chunk_by(|a, b| a / WIDTH == b / WIDTH) {
            if self.0[chunk[0] / WIDTH].get().is_none() {
                bytes += size_of::<Page>();
            }
        }
        bytes
    }

    pub(super) fn install(&self, wires: &[usize], generation: u64, image: JitImage) {
        let unit = Arc::new(Installed { generation, image });
        for &wire in wires {
            let page =
                self.0[wire / WIDTH].get_or_init(|| Box::new(array::from_fn(|_| OnceLock::new())));
            assert!(
                page[wire % WIDTH].set(unit.clone()).is_ok(),
                "wire already published"
            );
        }
    }
}
