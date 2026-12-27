use crate::{
    error::PackageError,
    identity::PackageFamily,
    input::InputTree,
    manifest::{MANIFEST_NAME, MAX_MANIFEST_BYTES, Manifest},
    modules::{ModuleOutline, SourceInput, SourceText},
    path,
};
use kagari_base::{cancellation::CancellationToken, observe};
use kagari_source::declaration_tree::DEFAULT_DIRECTORY;
use kagari_syntax::parser::Parse;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, ErrorKind, Read},
    mem,
    num::NonZeroUsize,
    path::{MAIN_SEPARATOR, Path, PathBuf, absolute},
    sync::{Arc, Mutex},
};

/// Reads the selected `Kagari.toml` and resolves its declaration directory without
/// loading sources, workspace members or dependencies. An omitted override uses
/// the project default; an absent or malformed manifest is an error.
///
/// Paths are relative to the selected manifest, not the process working directory.
/// Like local package acquisition, an explicit relative path may name a sibling
/// on the same volume. The returned directory need not exist.
pub fn read_declaration_project(
    manifest_path: &Path,
    cancel: &CancellationToken,
) -> Result<(Manifest, PathBuf), PackageError> {
    let origin = manifest_path.display().to_string();
    if manifest_path
        .file_name()
        .is_none_or(|name| name != MANIFEST_NAME)
    {
        return Err(PackageError::input(
            &origin,
            format!("expected {MANIFEST_NAME}"),
        ));
    }
    let manifest_path =
        absolute(manifest_path).map_err(|error| PackageError::input(&origin, error.to_string()))?;
    let volume = manifest_path
        .ancestors()
        .last()
        .expect("absolute path has a root");
    let directory = manifest_path
        .parent()
        .expect("named manifest has a parent")
        .strip_prefix(volume)
        .expect("ancestor of manifest")
        .to_str()
        .ok_or_else(|| PackageError::input(&origin, "non-UTF-8 manifest path"))?;
    let directory = directory.replace(MAIN_SEPARATOR, "/");
    let input = FilesystemSources::new(volume)?;
    let name = path::join(&directory, MANIFEST_NAME, &origin)?;
    let source = input
        .read(&name, MAX_MANIFEST_BYTES, cancel)?
        .ok_or_else(|| PackageError::input(&origin, "manifest unavailable"))?;
    let manifest = Manifest::parse(&source.origin, &source.text, cancel)?;
    let directory = path::join(
        &directory,
        manifest
            .declarations_dir
            .as_deref()
            .unwrap_or(DEFAULT_DIRECTORY),
        &source.origin,
    )?;
    Ok((manifest, volume.join(directory)))
}

/// An explicitly approved filesystem input root, captured independently of cwd.
///
/// Canonicalized paths and symlinks must stay below this root. Internal symlinks
/// retain their canonical key for duplicate-source detection. This loader assumes
/// the host controls concurrent filesystem mutations; it is not an OS sandbox.
#[derive(Debug, Clone)]
pub struct FilesystemSources {
    root: PathBuf,
    outlines: Option<Arc<BTreeMap<String, ModuleOutline>>>,
    parses: Option<Arc<Mutex<Vec<Parse>>>>,
    jobs: NonZeroUsize,
}

impl InputTree for FilesystemSources {
    fn stable_during_capture(&self) -> bool {
        // The host controls concurrent mutation for this one acquisition.
        true
    }

    fn package_family(
        &self,
        manifest_key: &str,
        name: &str,
    ) -> Result<PackageFamily, PackageError> {
        PackageFamily::filesystem(manifest_key, name)
    }

    fn directories(
        &self,
        directory: &str,
        max_entries: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, PackageError> {
        self.list_directories(directory, max_entries, cancel, |_| {})
    }
}

impl FilesystemSources {
    /// List child directories, reporting the approved directory before enumeration
    /// so a watcher can route changes even when reading the listing fails.
    pub fn list_directories(
        &self,
        directory: &str,
        max_entries: usize,
        cancel: &CancellationToken,
        observe: impl FnOnce(&Path),
    ) -> Result<Vec<String>, PackageError> {
        cancel.check()?;
        let Some(canonical) =
            self.canonical_path(if directory.is_empty() { "." } else { directory })?
        else {
            return Ok(Vec::new());
        };
        observe(&canonical);
        let origin = canonical.display().to_string();
        let entries = fs::read_dir(canonical)
            .map_err(|error| PackageError::input(&origin, error.to_string()))?;
        let mut directories = Vec::new();
        for (visited, entry) in entries.enumerate() {
            cancel.check()?;
            if visited >= max_entries {
                return Err(PackageError::input(
                    &origin,
                    "directory discovery exceeds limit",
                ));
            }
            let entry = entry.map_err(|error| PackageError::input(&origin, error.to_string()))?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| PackageError::input(&origin, "non-UTF-8 input name"))?;
            let relative = path::join(directory, &name, &origin)?;
            if let Some(canonical) = self.canonical_path(&relative)?
                && canonical.is_dir()
            {
                directories.push(name);
            }
        }
        directories.sort();
        cancel.check()?;
        Ok(directories)
    }

    pub fn new(root: &Path) -> Result<Self, PackageError> {
        let canonical = root
            .canonicalize()
            .map_err(|error| PackageError::input(&root.display().to_string(), error.to_string()))?;
        if !canonical.is_dir() {
            return Err(PackageError::input(
                &root.display().to_string(),
                "input root is not a directory",
            ));
        }
        Ok(Self {
            root: canonical,
            outlines: None,
            parses: None,
            jobs: NonZeroUsize::MIN,
        })
    }

    /// Share this acquisition's worker budget across sibling reads and parsing.
    pub fn set_jobs(&mut self, jobs: NonZeroUsize) {
        self.jobs = jobs;
    }

    /// Offer one prior discovery to the loader. It re-reads every file and
    /// compares the full text before reusing any declarations.
    pub fn reuse_outlines(&mut self, outlines: Arc<BTreeMap<String, ModuleOutline>>) {
        self.outlines = Some(outlines);
    }

    /// Keep successful discovery parses until the compiler accepts the batch.
    pub fn collect_parses(&mut self) {
        self.parses = Some(Arc::default());
    }

    /// Drain this acquisition's parse handoff. Other clones see an empty queue.
    pub fn take_parses(&self) -> Vec<Parse> {
        self.parses
            .as_ref()
            .map(|v| mem::take(&mut *v.lock().unwrap()))
            .unwrap_or_default()
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolves one relative path under the approved root, preserving absence.
    pub fn canonical_path(&self, relative: &str) -> Result<Option<PathBuf>, PackageError> {
        let relative = path::join("", relative, relative)?;
        let requested = self.root.join(&relative);
        let canonical = match requested.canonicalize() {
            Ok(path) => path,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(PackageError::input(
                    &requested.display().to_string(),
                    error.to_string(),
                ));
            }
        };
        if !canonical.starts_with(&self.root) {
            return Err(PackageError::input(
                &requested.display().to_string(),
                "symlink escapes the approved input root",
            ));
        }
        Ok(Some(canonical))
    }
}

impl SourceInput for FilesystemSources {
    fn previous_outline(&self, path: &str) -> Option<&ModuleOutline> {
        self.outlines.as_ref()?.get(path)
    }

    fn concurrent(&self) -> Option<(&(dyn SourceInput + Sync), NonZeroUsize)> {
        (self.jobs.get() > 1).then_some((self, self.jobs))
    }

    fn parsed(&self, parse: Parse) {
        if let Some(parses) = &self.parses {
            parses.lock().unwrap().push(parse);
        }
    }

    fn read(
        &self,
        relative: &str,
        max_bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<SourceText>, PackageError> {
        Ok(self
            .read_file(relative, max_bytes, cancel)?
            .map(|(text, _)| text))
    }
}

impl FilesystemSources {
    /// Read an approved source and return the very handle that supplied its bytes.
    /// Callers comparing filesystem identity must not reopen the path after the read.
    pub fn read_file(
        &self,
        relative: &str,
        max_bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<(SourceText, File)>, PackageError> {
        let _stage = observe::span("input.read");
        cancel.check()?;
        let Some(canonical) = self.canonical_path(relative)? else {
            return Ok(None);
        };
        let origin = canonical.display().to_string();
        let key = canonical
            .to_str()
            .ok_or_else(|| PackageError::input(&origin, "non-UTF-8 canonical source path"))?;
        let io_error = |error: io::Error| PackageError::input(&origin, error.to_string());
        let mut file = File::open(&canonical).map_err(io_error)?;
        let metadata = file.metadata().map_err(io_error)?;
        if !metadata.is_file() {
            return Err(PackageError::input(&origin, "source is not a regular file"));
        }
        if metadata.len() > max_bytes as u64 {
            return Err(PackageError::input(&origin, "source exceeds byte limit"));
        }
        let mut bytes = Vec::new();
        let mut chunk = [0; 16 * 1024];
        loop {
            cancel.check()?;
            let length = file.read(&mut chunk).map_err(io_error)?;
            if length == 0 {
                break;
            }
            if length > max_bytes.saturating_sub(bytes.len()) {
                return Err(PackageError::input(&origin, "source exceeds byte limit"));
            }
            bytes.try_reserve(length).map_err(|error| {
                PackageError::input(&origin, format!("cannot reserve source text: {error}"))
            })?;
            bytes.extend_from_slice(&chunk[..length]);
        }
        observe::count("input.read_bytes", bytes.len());
        let text = String::from_utf8(bytes)
            .map_err(|error| PackageError::input(&origin, error.to_string()))?;
        cancel.check()?;
        Ok(Some((
            SourceText {
                key: key.into(),
                origin,
                text: Arc::from(text),
            },
            file,
        )))
    }
}
