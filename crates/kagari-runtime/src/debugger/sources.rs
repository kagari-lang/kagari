use kagari_base::cancellation::{CancellationToken, Cancelled};

use std::sync::Arc;

use super::{
    Breakpoint, DebugBodyLifetime, DebugController, DebugSites, DebugSources, DebugState,
    SiteSource, Sites,
};
use crate::code::{BodyRef, ProgramImage};

impl<'a> DebugSites<'a> {
    pub(crate) fn adopted(image: &'a ProgramImage) -> Self {
        Self(Sites::Adopted(image))
    }

    /// Enumerate executable starts, excluding operand words and capture prefixes.
    /// Discard the batch on cancellation.
    pub fn visit(
        self,
        cancel: &CancellationToken,
        mut visit: impl FnMut(Breakpoint, Option<SiteSource<'_>>, &DebugBodyLifetime),
    ) -> Result<(), Cancelled> {
        cancel.check()?;
        let mut scan = |selected: &BodyRef| -> Result<(), Cancelled> {
            let id = selected.id();
            let lifetime = DebugBodyLifetime(Arc::downgrade(&selected.unit));
            let body = selected.function();
            let mut cursor = body.entry_pc;
            for _ in body.suffix(cursor) {
                let pc = body.word_pc(cursor);
                let site = Breakpoint {
                    image_id: id.image,
                    body_index: id.local,
                    pc,
                };
                visit(site, body.symbols.site_source(pc, cancel)?, &lifetime);
                cursor = cursor.next();
            }
            Ok(())
        };
        match self.0 {
            Sites::Adopted(image) => image.debug_bodies().try_for_each(scan)?,
            Sites::Selected(body) => scan(body)?,
        }
        cancel.check()
    }
}

impl DebugController {
    pub(crate) fn set_sources(&mut self, sources: impl DebugSources) {
        self.sources = Some(Box::new(sources));
    }

    pub(crate) fn adopt(&mut self, image: &ProgramImage) {
        if let Some(sources) = &mut self.sources {
            if self.channel.lock().state == DebugState::Disabled {
                return;
            }
            self.selected = None;
            self.breakpoints.invalidate();
            sources.adopt(DebugSites::adopted(image));
        }
    }

    #[inline]
    pub(crate) fn needs_registration(&self, site: Breakpoint) -> bool {
        self.sources.is_some() && self.selected != Some((site.image_id, site.body_index))
    }

    pub(crate) fn register(
        &mut self,
        site: Breakpoint,
        body: &BodyRef,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        if let Some(sources) = &mut self.sources {
            sources.register(site, DebugSites(Sites::Selected(body)), cancel)?;
            self.selected = Some((site.image_id, site.body_index));
        }
        Ok(())
    }
}
