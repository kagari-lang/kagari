//! Client-visible files are a projection of embedded sources. Neither the
//! client text nor the cache ever supplies an analysis input.

use crate::protocol::source_uri;
use blake3::Hasher;
use kagari_analyzer::lexical_index::OutlineEntry;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::PackageId,
};
use kagari_core_source::{LIBRARY as CORE, packaged_modules};
use kagari_source::{identity::FileId, source::SourceFile, source_database::normalize_source_name};
use kagari_std_source::{LIBRARY as STD, profile::all_documents};
use lsp_types::Uri;
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Error, ErrorKind, Write},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, OnceLock},
};
use tempfile::NamedTempFile;

static ROOT: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
    let absolute = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let base = if cfg!(windows) {
        absolute("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        absolute("HOME").map(|home| home.join("Library/Caches"))
    } else {
        absolute("XDG_CACHE_HOME").or_else(|| absolute("HOME").map(|home| home.join(".cache")))
    }?;
    Some(
        PathBuf::from(normalize_source_name(base.to_str()?).ok()?)
            .join("kagari")
            .join("library"),
    )
});

struct EmbeddedFile {
    relative: PathBuf,
    outline: OnceLock<Vec<OutlineEntry>>,
}

struct Catalog {
    files: BTreeMap<FileId, EmbeddedFile>,
    sources: BTreeMap<PathBuf, Arc<SourceFile>>,
}

// Only trusted, compiled-in names can contribute path components. In particular,
// a client opening a virtual URI cannot direct a write to an arbitrary path.
static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    let mut files = BTreeMap::new();
    let mut sources = BTreeMap::new();
    for file in packaged_modules().iter().cloned().chain(all_documents()) {
        let (_, relative) = file.name().split_once(":///").expect("library origin");
        let mut hash = Hasher::new();
        hash.update(file.name().as_bytes())
            .update(&[0])
            .update(file.text().as_bytes());
        let path = PathBuf::from(hash.finalize().to_hex().as_str()).join(relative);
        files.insert(
            file.id(),
            EmbeddedFile {
                relative: path.clone(),
                outline: OnceLock::new(),
            },
        );
        sources.insert(path, file);
    }
    Catalog { files, sources }
});

/// Only identities from the embedded catalog are library inputs. A source
/// path, package spelling, or reserved URI alone cannot establish this.
pub(crate) fn bundled(file: FileId) -> bool {
    CATALOG.files.contains_key(&file)
}

/// Embedded text is immutable for the process lifetime. Only publish a
/// complete outline, and leave filtered-out documents unparsed.
pub(crate) fn outline(
    id: FileId,
    cancel: &CancellationToken,
) -> Result<(&'static SourceFile, &'static [OutlineEntry]), Cancelled> {
    let file = &CATALOG.files[&id];
    let source = &CATALOG.sources[&file.relative];
    if let Some(entries) = file.outline.get() {
        return Ok((source, entries));
    }
    let entries = OutlineEntry::for_document(source, cancel)?;
    Ok((source, file.outline.get_or_init(|| entries)))
}

pub(crate) fn package_alias(file: FileId, package: &PackageId) -> Option<&'static str> {
    if !bundled(file) {
        return None;
    }
    CORE.packages
        .iter()
        .chain(STD.packages)
        .find(|source| source.id == package.as_str())
        .and_then(|source| source.alias)
}

pub(crate) fn reserved(name: &str) -> bool {
    name.starts_with("kagari-core:")
        || name.starts_with("kagari-std:")
        || ROOT
            .as_ref()
            .is_some_and(|root| Path::new(name).starts_with(root))
}

pub(crate) fn source(name: &str) -> Option<Arc<SourceFile>> {
    if !reserved(name) {
        return None;
    }
    if let Some(relative) = ROOT
        .as_ref()
        .and_then(|root| Path::new(name).strip_prefix(root).ok())
    {
        return CATALOG.sources.get(relative).cloned();
    }
    CATALOG
        .sources
        .values()
        .find(|file| file.name() == name)
        .cloned()
}

pub(crate) fn document_uri(file: &SourceFile) -> Option<Uri> {
    if reserved(file.name())
        && let Some(embedded) = CATALOG.files.get(&file.id())
        && let Some(root) = ROOT.as_ref()
    {
        let target = root.join(&embedded.relative);
        match materialize(root, &embedded.relative, file.text()) {
            Ok(()) => return source_uri(target.to_str()?),
            Err(error) => eprintln!("kagari-analyzer: cannot cache {}: {error}", file.name()),
        }
    }
    source_uri(file.name())
}

fn materialize(root: &Path, relative: &Path, text: &str) -> io::Result<()> {
    let base = root.parent().and_then(Path::parent).expect("user cache");
    fs::create_dir_all(base)?;
    let mut directory = base.to_owned();
    for part in root
        .strip_prefix(base)
        .expect("library directory")
        .iter()
        .chain(relative.parent().expect("library origin").iter())
    {
        directory.push(part);
        match fs::create_dir(&directory) {
            Ok(()) => {}
            Err(error)
                if error.kind() == ErrorKind::AlreadyExists
                    && fs::symlink_metadata(&directory)?.is_dir() => {}
            Err(error) => return Err(error),
        }
    }
    let path = root.join(relative);
    let previous = match fs::symlink_metadata(&path) {
        Ok(metadata) if !metadata.is_file() => {
            return Err(Error::other("expected a regular library file"));
        }
        Ok(metadata) => {
            if metadata.len() == text.len() as u64 && fs::read(&path)? == text.as_bytes() {
                return protect(&path, metadata.permissions());
            }
            Some(metadata.permissions())
        }
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut pending = NamedTempFile::new_in(directory)?;
    pending.write_all(text.as_bytes())?;
    // Windows cannot replace a read-only file. Only make a damaged
    // destination writable once the complete replacement is ready.
    if cfg!(windows) && previous.is_some_and(|permissions| permissions.readonly()) {
        fs::set_permissions(&path, pending.as_file().metadata()?.permissions())?;
    }
    let file = pending.persist(&path)?;
    protect(&path, file.metadata()?.permissions())
}

fn protect(path: &Path, mut permissions: fs::Permissions) -> io::Result<()> {
    if !permissions.readonly() {
        permissions.set_readonly(true);
        fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_reuses_exact_bytes_repairs_damage_and_rejects_collisions() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("kagari/library");
        let relative = Path::new("digest/core/array.kgr");
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "stale").unwrap();
        protect(&path, fs::metadata(&path).unwrap().permissions()).unwrap();
        materialize(&root, relative, "fresh").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "fresh");
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        materialize(&root, relative, "fresh").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
        assert!(materialize(&root, Path::new("digest/core"), "data").is_err());
        assert!(path.is_file());
    }
}
