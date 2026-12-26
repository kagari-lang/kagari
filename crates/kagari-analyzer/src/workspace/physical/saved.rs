//! Disk observations for saved overlays. Identity is taken from the approved
//! read handle, not from a later stat of a possibly replaced path.

#[cfg(windows)]
use super::windows;
use super::{Candidates, Overlays, check_cancel, display_error, path_text};
use kagari_base::cancellation::CancellationToken;
use kagari_package::{
    filesystem::FilesystemSources,
    modules::{ModuleLimits, SourceText},
};
use kagari_source::identity::Revision;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    path::Path,
    sync::Arc,
};

#[derive(PartialEq)]
struct Entry {
    approved: String,
    volume: u64,
    id: [u8; 16],
}

fn entry(base: &SourceText, file: &File) -> Option<Entry> {
    #[cfg(windows)]
    let (volume, id) = windows::file_id(file).ok()?;
    #[cfg(unix)]
    let (volume, id) = {
        let metadata = file.metadata().ok()?;
        (metadata.dev(), u128::from(metadata.ino()).to_ne_bytes())
    };
    #[cfg(not(any(windows, unix)))]
    let (volume, id) = {
        let _ = file;
        None?
    };
    Some(Entry {
        approved: base.key.clone(),
        volume,
        id,
    })
}

struct Observation {
    entry: Entry,
    text: Arc<str>,
    revision: Revision,
    routes: BTreeSet<String>,
}

/// One root's save capture. Only observations from the same discovery may
/// satisfy a watcher conflict. An unprovable identity requires rediscovery.
#[derive(Default)]
pub struct SavedInputs {
    paths: BTreeMap<String, Option<Observation>>,
}

impl SavedInputs {
    pub fn for_paths(paths: impl Iterator<Item = String>) -> Self {
        Self {
            paths: paths.map(|path| (path, None)).collect(),
        }
    }

    /// Whether the capture actually bound this saved overlay to a disk entry.
    pub fn observed(&self, path: &str) -> bool {
        matches!(self.paths.get(path), Some(Some(_)))
    }

    pub(in crate::workspace) fn observe(
        &mut self,
        route: &str,
        selected: &str,
        revision: Revision,
        base: &SourceText,
        file: &File,
    ) {
        let Some(slot) = self.paths.get_mut(selected) else {
            return;
        };
        let Some(entry) = entry(base, file) else {
            self.paths.remove(selected);
            return;
        };
        if let Some(previous) = slot {
            if previous.entry != entry || previous.text != base.text {
                self.paths.remove(selected);
            } else {
                previous.routes.insert(route.to_owned());
            }
        } else {
            *slot = Some(Observation {
                entry,
                text: base.text.clone(),
                revision,
                routes: [route.to_owned()].into(),
            });
        }
    }

    /// Worker-only. Reprove each lookup's selection, including a third
    /// watcher spelling that was neither the manifest nor the open URI.
    pub fn unchanged<'a>(
        &self,
        events: impl Iterator<Item = &'a String>,
        overlays: &Overlays,
        cancel: &CancellationToken,
    ) -> bool {
        let Ok(candidates) = Candidates::new(overlays, cancel) else {
            return false;
        };
        for event in events {
            if !self
                .compare(event, &candidates, overlays, cancel)
                .unwrap_or(false)
            {
                return false;
            }
        }
        true
    }

    fn compare(
        &self,
        event: &str,
        candidates: &Candidates<'_>,
        overlays: &Overlays,
        cancel: &CancellationToken,
    ) -> Result<bool, String> {
        check_cancel(cancel)?;

        let path = Path::new(event);
        let volume = path.ancestors().last().ok_or("missing volume")?;
        let disk = FilesystemSources::new(volume).map_err(display_error)?;
        let relative = path_text(path.strip_prefix(volume).map_err(display_error)?)?;
        let Some((base, file)) = disk
            .read_file(relative, ModuleLimits::default().max_file_bytes, cancel)
            .map_err(display_error)?
        else {
            return Ok(false);
        };
        let approved = Path::new(&base.key);
        let selected = candidates
            .select(&disk, event, approved, cancel)
            .map_err(|error| error.message)?;
        let Some(Some(saved)) = self.paths.get(&selected) else {
            return Ok(false);
        };
        if overlays
            .get(&selected)
            .is_none_or(|open| open.revision() != saved.revision)
            || entry(&base, &file).as_ref() != Some(&saved.entry)
            || base.text != saved.text
        {
            return Ok(false);
        }
        for route in &saved.routes {
            if route == event {
                continue;
            }
            check_cancel(cancel)?;
            #[cfg(windows)]
            if !windows::same_entry(&disk, event, approved, route, cancel)? {
                return Ok(false);
            }
            if candidates
                .select(&disk, route, approved, cancel)
                .map_err(|error| error.message)?
                != selected
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
