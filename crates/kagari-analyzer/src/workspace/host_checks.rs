//! Check published Host headers against the effective editor projection.
//! Neither a published marker nor an independently supplied contract grants imports.

use super::project::check_cancel;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_hir::host_declarations::Evidence;
use kagari_source::{
    identity::{FileId, Revision},
    package::{PackageEnvironment, PackageScope},
    source_database::{SourceDatabase, SourceSnapshot},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

pub(super) type Published = BTreeMap<ModuleIdentity, Result<Evidence, String>>;

#[derive(Default)]
pub(super) struct HostChecks {
    published: Published,
    supplied: BTreeMap<ModuleIdentity, Evidence>,
    checked: Arc<Mutex<BTreeMap<PackageId, PackageChecks>>>,
}

// Keep at most one decision per exported module. Physical edits to other
// documents may project the same export into many importing contexts.
#[derive(Default)]
struct PackageChecks {
    scope: PackageScope,
    modules: BTreeMap<ModuleIdentity, Decision>,
}

struct Decision {
    file: FileId,
    revision: Revision,
    result: Result<(), String>,
}

impl HostChecks {
    // The synchronous workspace keeps unpublished exports with open overlays
    // visible until close. Keep their last published evidence just as long.
    pub(super) fn retain_overlays(&self, sources: &SourceDatabase, next: &mut Published) {
        if self.published.is_empty() {
            return;
        }
        let current = sources
            .published_export_files()
            .map(|f| f.id())
            .collect::<BTreeSet<_>>();
        for file in sources.export_files() {
            if !current.contains(&file.id())
                && let Some(evidence) = self.published.get(file.module_identity())
            {
                next.insert(file.module_identity().clone(), evidence.clone());
            }
        }
    }

    // A refreshed graph can share decisions if the publication is unchanged.
    // Validation still keys each decision on source revision and import scope.
    pub(super) fn reuse(&mut self, previous: &Self) {
        if self.published == previous.published && self.supplied == previous.supplied {
            self.checked = previous.checked.clone();
        }
    }

    pub(super) fn publish(&mut self, published: Published) -> bool {
        if self.published == published {
            return false;
        }
        self.published = published;
        self.checked = Arc::default();
        true
    }

    pub(super) fn supply(&mut self, supplied: BTreeMap<ModuleIdentity, Evidence>) {
        self.supplied = supplied;
        self.checked = Arc::default();
    }

    pub(super) fn is_empty(&self) -> bool {
        self.published.is_empty() && self.supplied.is_empty()
    }

    pub(super) fn validate(
        &self,
        snapshot: &SourceSnapshot,
        exports: &BTreeSet<PackageId>,
        roots: Option<impl Iterator<Item = PackageId>>,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        if self.is_empty() {
            return Ok(());
        }
        let visible = roots
            .map(|roots| reachable(roots, snapshot.packages(), cancel))
            .transpose()?;
        let mut checked = self.checked.lock().unwrap();
        for source in snapshot.files() {
            check_cancel(cancel)?;
            let owner = source.module_identity();
            if !exports.contains(owner.package())
                || visible
                    .as_ref()
                    .is_some_and(|allowed| !allowed.contains(owner.package()))
            {
                continue;
            }
            let stale = |reason: &str| {
                format!(
                    "stale Host declaration {owner} ({reason}). Check the exported declarations and their imports."
                )
            };
            let published = self
                .published
                .get(owner)
                .map(Result::as_ref)
                .transpose()
                .map_err(|error| stale(error))?;
            let expected = match (published, self.supplied.get(owner)) {
                (Some(header), Some(supplied)) if header != supplied => {
                    return Err(stale("published and supplied signatures disagree"));
                }
                (Some(evidence), _) | (_, Some(evidence)) => evidence,
                (None, None) => continue,
            };
            let scope = snapshot
                .packages()
                .scope(owner.package())
                .ok_or_else(|| format!("missing export scope for {owner}"))?;
            let package = checked.entry(owner.package().clone()).or_default();
            if &package.scope != scope {
                package.scope = scope.clone();
                package.modules.clear();
            }
            if let Some(last) = package.modules.get(owner)
                && last.file == source.id()
                && last.revision == source.revision()
            {
                last.result.clone()?;
                continue;
            }
            let result = expected
                .validate(source, snapshot.packages(), cancel)
                .map_err(|reason| stale(&reason));
            check_cancel(cancel)?;
            package.modules.insert(
                owner.clone(),
                Decision {
                    file: source.id(),
                    revision: source.revision(),
                    result: result.clone(),
                },
            );
            result?;
        }
        Ok(())
    }
}

fn reachable(
    roots: impl Iterator<Item = PackageId>,
    packages: &PackageEnvironment,
    cancel: &CancellationToken,
) -> Result<BTreeSet<PackageId>, String> {
    let mut pending = roots.collect::<Vec<_>>();
    let mut visible = BTreeSet::new();
    while let Some(owner) = pending.pop() {
        check_cancel(cancel)?;
        if visible.insert(owner.clone())
            && let Some(scope) = packages.scope(&owner)
        {
            pending.extend(scope.dependency_aliases.values().cloned());
            if let Some(prelude) = &scope.prelude {
                pending.push(prelude.package().clone());
            }
        }
    }
    Ok(visible)
}
