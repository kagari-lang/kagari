//! Attribute initializer diagnostics emitted by passes that inspect several owners.

use crate::typeck::{diagnostics::owner_item, state::TypeCheckState};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_hir::{
    collections::HashMap,
    hir::{ids::BodyOwner, item::Module},
};
use kagari_source::diagnostic::Diagnostic;

pub(super) fn record_initializer_diagnostics(
    module: &Module,
    table: &mut TypeCheckState,
    diagnostics: &mut [Diagnostic],
    owners: impl IntoIterator<Item = BodyOwner>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    if diagnostics.is_empty() {
        return Ok(());
    }
    let sites = owners
        .into_iter()
        .map(|owner| (owner, module.item_site(owner_item(owner)).full))
        .collect::<Vec<_>>();
    let mut by_owner = HashMap::<BodyOwner, Vec<(usize, Diagnostic)>>::default();
    for (index, diagnostic) in diagnostics.iter().enumerate() {
        cancel.check()?;
        let Some(span) = diagnostic.span else {
            continue;
        };
        let mut best = None;
        let mut width = usize::MAX;
        for (index, &(owner, site)) in sites.iter().enumerate() {
            if index % 64 == 0 {
                cancel.check()?;
            }
            let size = site.end - site.start;
            if site.start <= span.start && span.end <= site.end && size < width {
                best = Some(owner);
                width = size;
            }
        }
        if let Some(owner) = best {
            by_owner
                .entry(owner)
                .or_default()
                .push((index, diagnostic.clone()));
        }
    }
    for (owner, entries) in by_owner {
        let (positions, mut anchored): (Vec<_>, Vec<_>) = entries.into_iter().unzip();
        table.record_body_diagnostics(module, owner, &mut anchored, cancel)?;
        for (index, projected) in positions.into_iter().zip(anchored) {
            diagnostics[index] = projected;
        }
    }
    Ok(())
}
