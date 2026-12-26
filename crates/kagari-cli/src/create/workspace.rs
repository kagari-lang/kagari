//! Preview a parent edit against the same workspace loader used by project commands.

use super::{failure, invalid, regular_file};
use crate::{CliError, writeback::CapturedFile};
use kagari_base::cancellation::CancellationToken;
use kagari_package::{
    error::PackageError,
    filesystem::FilesystemSources,
    identity::PackageFamily,
    input::InputTree,
    manifest::{MANIFEST_NAME, MAX_MANIFEST_BYTES, Manifest},
    modules::{SourceInput, SourceText},
    path,
    workspace::{Membership, WorkspaceInputs},
};
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use toml_edit::{Array, DocumentMut, Item, Value, value};

pub(super) struct Parent {
    pub path: PathBuf,
    pub membership: Membership,
    edit: Option<(CapturedFile, String)>,
}

impl Parent {
    pub fn commit(&self) -> Result<(), CliError> {
        if let Some((original, updated)) = &self.edit {
            original
                .replace(updated)
                .map_err(|error| failure(&self.path, error))?;
        }
        Ok(())
    }
}

pub(super) fn plan(
    directory: &Path,
    contents: &str,
    standalone: bool,
) -> Result<Option<Parent>, CliError> {
    let directory = directory
        .canonicalize()
        .map_err(|error| failure(directory, error))?;
    let volume = directory.ancestors().last().expect("canonical directory");
    let relative = |path: &Path| {
        path.strip_prefix(volume)
            .expect("same volume")
            .to_str()
            .map(|s| s.replace(MAIN_SEPARATOR, "/"))
            .ok_or_else(|| invalid(path, "workspace paths must be UTF-8"))
    };
    let cancel = CancellationToken::default();
    let problem = |error: PackageError| CliError::message(1, error.to_string());
    for ancestor in directory.ancestors().skip(1) {
        let manifest = ancestor.join(MANIFEST_NAME);
        if !regular_file(&manifest)? {
            continue;
        }
        let original = CapturedFile::read_bounded(&manifest, MAX_MANIFEST_BYTES as u64)
            .map_err(|error| failure(&manifest, error))?;
        let origin = manifest.display().to_string();
        let Some(workspace) = Manifest::parse(&origin, &original.text, &cancel)
            .map_err(problem)?
            .workspace
        else {
            continue;
        };
        let base = relative(ancestor)?;
        let child = relative(&directory)?;
        let membership = workspace
            .membership(&base, &child, &origin)
            .map_err(problem)?;
        if standalone && membership == Membership::Declared {
            return Err(invalid(
                &manifest,
                "workspace already includes this path. Exclude it before using --standalone",
            ));
        }
        if standalone || membership == Membership::Excluded {
            return Ok(None);
        }
        let updated = if membership == Membership::Unlisted {
            let member = directory
                .strip_prefix(ancestor)
                .expect("ancestor")
                .to_str()
                .expect("UTF-8 checked")
                .replace(MAIN_SEPARATOR, "/");
            if member.contains(['*', '?', '[']) {
                return Err(invalid(
                    &directory,
                    "workspace member path contains wildcard characters. Use --standalone",
                ));
            }
            Some(append_member(&manifest, &original.text, &member)?)
        } else {
            None
        };
        let preview = Preview {
            source: FilesystemSources::new(volume).map_err(problem)?,
            manifests: [
                (
                    path::join(&base, MANIFEST_NAME, &origin).map_err(problem)?,
                    updated.as_deref().unwrap_or(&original.text),
                ),
                (
                    path::join(&child, MANIFEST_NAME, &origin).map_err(problem)?,
                    contents,
                ),
            ],
        };
        WorkspaceInputs::load(
            &preview,
            &child,
            Default::default(),
            Default::default(),
            &cancel,
        )
        .map_err(problem)?;
        return Ok(Some(Parent {
            path: manifest,
            membership,
            edit: updated.map(|text| (original, text)),
        }));
    }
    Ok(None)
}

fn append_member(path: &Path, source: &str, member: &str) -> Result<String, CliError> {
    let mut doc = source
        .parse::<DocumentMut>()
        .map_err(|error| invalid(path, &error.to_string()))?;
    let workspace = doc
        .get_mut("workspace")
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| invalid(path, "expected a workspace table"))?;
    let members = workspace
        .entry("members")
        .or_insert(value(Array::new()))
        .as_array_mut()
        .ok_or_else(|| invalid(path, "expected a workspace members array"))?;
    // Keep a trailing comment attached to the previous member, before the new line.
    let trailing = members.trailing().as_str().unwrap_or_default();
    if let Some((before, closing)) = trailing.rsplit_once('\n') {
        let indent = members
            .iter()
            .last()
            .and_then(|item| item.decor().prefix()?.as_str()?.rsplit_once('\n'))
            .map(|(_, indent)| indent)
            .filter(|indent| indent.trim().is_empty())
            .unwrap_or("    ");
        let entry = Value::from(member).decorated(format!("{before}\n{indent}"), "");
        let suffix = format!("\n{closing}");
        members.set_trailing(suffix);
        members.push_formatted(entry);
    } else {
        members.push(member);
    }
    let text = doc.to_string();
    Ok(if source.contains("\r\n") {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        text
    })
}

/// Only the two prospective manifests differ from the filesystem. The directory
/// already exists so glob expansion and all other inputs use ordinary discovery.
struct Preview<'a> {
    source: FilesystemSources,
    manifests: [(String, &'a str); 2],
}

impl SourceInput for Preview<'_> {
    fn read(
        &self,
        path: &str,
        max_bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<SourceText>, PackageError> {
        if let Some((_, text)) = self.manifests.iter().find(|(key, _)| key == path) {
            cancel.check()?;
            let origin = self.source.root().join(path).display().to_string();
            if text.len() > max_bytes {
                return Err(PackageError::Input {
                    origin,
                    range: None,
                    message: "manifest exceeds byte limit".into(),
                });
            }
            return Ok(Some(SourceText {
                key: origin.clone(),
                origin,
                text: (*text).into(),
            }));
        }
        self.source.read(path, max_bytes, cancel)
    }
}

impl InputTree for Preview<'_> {
    fn package_family(&self, key: &str, name: &str) -> Result<PackageFamily, PackageError> {
        self.source.package_family(key, name)
    }

    fn directories(
        &self,
        directory: &str,
        max_entries: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, PackageError> {
        self.source.directories(directory, max_entries, cancel)
    }
}
