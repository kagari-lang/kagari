//! Declared module-tree discovery shared by virtual and filesystem sources.

use crate::{
    error::PackageError,
    identity::{PackageFamily, validate_source_id},
    path,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{MAX_IDENTITY_PATH_BYTES, MAX_IDENTITY_PATH_SEGMENTS, ModuleIdentityError},
    observe,
    parallel::with_helpers,
};
use kagari_source::{
    diagnostic::Diagnostic,
    source::{MAX_SOURCE_DOCUMENT_BYTES, SourceFile},
};
use kagari_syntax::{
    ast::{borrow::Ast, item::ModuleDef, selection::test_module, views::ItemView},
    parser::{Parse, ParseOptions, parse},
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    mem,
    num::NonZeroUsize,
    ops::Range,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
    thread,
};

/// One immutable source acquired from an approved input root.
#[derive(Debug, Clone)]
pub struct SourceText {
    /// Canonical provider key for duplicate detection and manifest-based package identity.
    pub key: String,
    /// Display origin used by diagnostics, never for identity.
    pub origin: String,
    pub text: Arc<str>,
}

/// Reads relative source paths within a caller-approved input root.
///
/// Implementations must enforce their path/symlink policy and the byte limit before
/// allocating the complete file. Absence is `None`; access and decoding errors must
/// not be reported as absence. Reading has no script-visible execution side effects.
pub trait SourceInput {
    /// Permit reads to overlap child discovery and parse handoff. The reader
    /// must enforce the same path, size and identity rules as this input.
    fn concurrent(&self) -> Option<(&(dyn SourceInput + Sync), NonZeroUsize)> {
        None
    }

    /// A previous discovery result for this relative path. The loader still
    /// reads the file and compares its entire contents before using the outline.
    fn previous_outline(&self, _path: &str) -> Option<&ModuleOutline> {
        None
    }

    /// Transfer a successful physical parse to a consumer in this acquisition.
    fn parsed(&self, _parse: Parse) {}

    /// Optional syntax from a previous capture. Discovery still reads the
    /// current file and validates its bytes and parser settings before use.
    fn previous_parse(&self, _origin: &str) -> Option<&Parse> {
        None
    }

    fn read(
        &self,
        path: &str,
        max_bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<SourceText>, PackageError>;
}

/// Optional handoff from discovery to the frontend for one acquisition.
/// Readers may run concurrently. Draining one clone empties the shared queue.
#[derive(Debug, Clone, Default)]
pub(crate) struct DiscoveryParses(Option<Arc<Mutex<Vec<Parse>>>>);

impl DiscoveryParses {
    pub(crate) fn start(&mut self) {
        self.0 = Some(Arc::default());
    }

    pub(crate) fn record(&self, parse: Parse) {
        if let Some(parses) = &self.0 {
            parses.lock().unwrap().push(parse);
        }
    }

    pub(crate) fn take(&self) -> Vec<Parse> {
        self.0
            .as_ref()
            .map(|v| mem::take(&mut *v.lock().unwrap()))
            .unwrap_or_default()
    }
}

/// Host-owned source collection with canonical, relative, slash-separated keys.
#[derive(Debug, Clone, Default)]
pub struct VirtualSources {
    pub(crate) files: BTreeMap<String, Arc<str>>,
    source_id: Option<String>,
    display_prefix: Option<String>,
    parses: DiscoveryParses,
}

impl VirtualSources {
    /// Captures the supplied files, rejecting duplicate normalized paths.
    pub fn new(
        files: impl IntoIterator<Item = (String, Arc<str>)>,
        cancel: &CancellationToken,
    ) -> Result<Self, PackageError> {
        let mut result = BTreeMap::new();
        for (name, text) in files {
            cancel.check()?;
            let key = path::join("", &name, &name)?;
            if key.is_empty() || result.insert(key, text).is_some() {
                return Err(PackageError::input(
                    &name,
                    "empty or duplicate normalized source path",
                ));
            }
        }
        cancel.check()?;
        Ok(Self {
            files: result,
            source_id: None,
            display_prefix: None,
            parses: DiscoveryParses::default(),
        })
    }

    /// Retain successful physical parses from this acquisition for frontend reuse.
    pub fn collect_parses(&mut self) {
        self.parses.start();
    }

    /// Drain the discovery handoff. Other clones see an empty queue.
    pub fn take_parses(&self) -> Vec<Parse> {
        self.parses.take()
    }

    /// Assigns the caller's stable identity for this virtual project tree.
    ///
    /// Raw source reads and exact host packages do not need a source ID. A project
    /// needs one; use the same ID for later captures of the same tree and a different
    /// ID for an independent tree. Returns an error for an invalid ID.
    pub fn with_source_id(mut self, source_id: &str) -> Result<Self, PackageError> {
        validate_source_id(source_id)?;
        self.source_id = Some(source_id.into());
        Ok(self)
    }

    /// Label reads for diagnostics and retained source. Keys stay tree-relative.
    /// A missing trailing slash is supplied. Empty or control-bearing labels fail.
    pub fn with_display_prefix(mut self, prefix: &str) -> Result<Self, PackageError> {
        if prefix.trim().is_empty() || prefix.chars().any(char::is_control) {
            return Err(PackageError::input(
                "virtual project",
                "invalid display prefix",
            ));
        }
        let mut label = prefix.to_owned();
        if !label.ends_with('/') {
            label.push('/');
        }
        self.display_prefix = Some(label);
        Ok(self)
    }

    pub(crate) fn host_labels(&mut self, family: &PackageFamily) {
        self.display_prefix
            .get_or_insert_with(|| format!("host://packages/{}/", family.package_id()));
    }

    pub(crate) fn project_source_id(&self) -> Result<&str, PackageError> {
        self.source_id.as_deref().ok_or_else(|| {
            PackageError::input(
                "virtual project",
                "virtual project acquisition requires a source ID",
            )
        })
    }
}

impl SourceInput for VirtualSources {
    fn parsed(&self, parse: Parse) {
        self.parses.record(parse);
    }

    fn read(
        &self,
        path: &str,
        max_bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<SourceText>, PackageError> {
        cancel.check()?;
        let key = path::join("", path, path)?;
        let Some(text) = self.files.get(&key) else {
            return Ok(None);
        };
        if text.len() > max_bytes {
            return Err(PackageError::input(path, "source exceeds byte limit"));
        }
        Ok(Some(SourceText {
            origin: self
                .display_prefix
                .as_ref()
                .map_or_else(|| key.clone(), |prefix| format!("{prefix}{key}")),
            key,
            text: text.clone(),
        }))
    }
}

/// Source acquisition options for each physical document.
#[derive(Debug, Clone, Copy)]
pub struct ModuleLimits {
    /// Host-selected byte limit, also subject to the syntax coordinate range.
    pub max_file_bytes: usize,
}

impl Default for ModuleLimits {
    fn default() -> Self {
        Self {
            max_file_bytes: MAX_SOURCE_DOCUMENT_BYTES,
        }
    }
}

/// A physical module's source location. HIR derives inline views from the containing file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSource {
    /// Key into [`ModuleTree::files`]; a portable input-root-relative source path.
    pub file: String,
}

/// A complete declared module tree, with the unnamed root at `Vec::new()`.
///
/// `mod foo;` loads `foo.kgr` or `foo/mod.kgr` relative to the module directory.
/// Both present is an error. `mod foo { mod bar; }` searches `foo/bar.kgr` and
/// `foo/bar/mod.kgr`, but only physical locations are retained in `modules`.
#[derive(Debug, Clone)]
pub struct ModuleTree {
    pub modules: BTreeMap<Vec<String>, ModuleSource>,
    pub files: BTreeMap<String, SourceText>,
}

/// One physical input and its relative module declarations. Only discovery
/// can associate these facts. Invalid syntax must reproduce its diagnostics.
#[derive(Debug, Clone)]
pub struct ModuleOutline {
    text: Arc<str>,
    declarations: ModuleDeclarations,
    valid: bool,
}

impl ModuleOutline {
    pub fn text(&self) -> &Arc<str> {
        &self.text
    }

    pub fn declarations(&self) -> &ModuleDeclarations {
        &self.declarations
    }
}

/// Syntax that can affect a physical file's declared module tree. Names are
/// relative to the physical binding, so this applies to every binding of
/// the same file. A syntax error suppresses all declarations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModuleDeclarations(Vec<Declaration>);

#[derive(Debug, Clone)]
struct Declaration {
    name: Option<String>,
    name_range: Option<Range<usize>>,
    test_only: bool,
    inline: Option<ModuleDeclarations>,
}

impl PartialEq for Declaration {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.test_only == other.test_only && self.inline == other.inline
    }
}

impl Eq for Declaration {}

impl ModuleDeclarations {
    /// Inspect one immutable source without reading any child or disk input.
    pub fn inspect(file: &SourceFile, cancel: &CancellationToken) -> Result<Self, PackageError> {
        let parsed = parse(file, ParseOptions::default(), cancel)?;
        if parsed.diagnostics().is_empty() {
            Self::items(parsed.module().items(), cancel)
        } else {
            Ok(Self::default())
        }
    }

    fn items<'a>(
        items: impl Iterator<Item = ItemView<'a>>,
        cancel: &CancellationToken,
    ) -> Result<Self, PackageError> {
        let mut declarations = Vec::new();
        for item in items {
            cancel.check()?;
            if let ItemView::ModuleDef(module) = item {
                declarations.push(Declaration::new(module, cancel)?);
            }
        }
        Ok(Self(declarations))
    }
}

impl Declaration {
    fn new(module: Ast<'_, ModuleDef>, cancel: &CancellationToken) -> Result<Self, PackageError> {
        Ok(Self {
            name: module.name_text(),
            test_only: test_module(module),
            name_range: module.name().map(|name| {
                let span = name.body_span();
                span.start..span.end
            }),
            inline: module
                .body()
                .map(|block| ModuleDeclarations::items(block.items(), cancel))
                .transpose()?,
        })
    }
}

/// Recoverable source discovery; incomplete trees cannot become compilation inputs.
#[derive(Debug, Clone)]
pub struct ModuleDiscovery {
    tree: Arc<ModuleTree>,
    logical_count: usize,
    outlines: BTreeMap<String, ModuleOutline>,
    /// Syntax diagnostics paired with the exact captured source that owns their ranges.
    diagnostics: Vec<(SourceFile, Vec<Diagnostic>)>,
    /// Unavailable, ambiguous or otherwise invalid module inputs.
    errors: Vec<PackageError>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DiscoveryPurpose {
    Tree,
    Normal,
    Authored,
}

impl ModuleDiscovery {
    /// Captured files, including syntax-invalid text. No completeness is implied.
    pub fn files(&self) -> &BTreeMap<String, SourceText> {
        &self.tree.files
    }

    /// Discovered physical module locations; missing children may remain undiscovered.
    pub fn modules(&self) -> &BTreeMap<Vec<String>, ModuleSource> {
        &self.tree.modules
    }

    /// Number of distinct module paths reserved during discovery, including inline modules.
    pub fn logical_module_count(&self) -> usize {
        self.logical_count
    }

    /// Declarations read for each effective physical source, keyed like `files`.
    pub fn outlines(&self) -> &BTreeMap<String, ModuleOutline> {
        &self.outlines
    }

    pub fn diagnostics(&self) -> &[(SourceFile, Vec<Diagnostic>)] {
        &self.diagnostics
    }

    pub fn errors(&self) -> &[PackageError] {
        &self.errors
    }

    pub fn is_complete(&self) -> bool {
        self.errors.is_empty() && self.diagnostics.is_empty()
    }

    /// Converts only complete, syntax-valid discovery to a compilation tree.
    pub fn into_complete(self) -> Result<ModuleTree, PackageError> {
        self.complete_tree()?;
        Ok(Arc::unwrap_or_clone(self.tree))
    }

    pub(crate) fn complete_tree(&self) -> Result<&Arc<ModuleTree>, PackageError> {
        if let Some(error) = self.errors.first() {
            return Err(error.clone());
        }
        if let Some((source, diagnostics)) = self.diagnostics.first() {
            let diagnostic = &diagnostics[0];
            return Err(PackageError::Input {
                origin: source.name().into(),
                range: diagnostic.span.map(|span| span.start..span.end),
                message: diagnostic.to_string(),
            });
        }
        Ok(&self.tree)
    }

    /// Reads declared modules while retaining independent siblings after local failures.
    /// Syntax-invalid files retain their text but do not authorize child discovery.
    /// Cancellation is returned immediately; no partial result is published for it.
    pub fn load(
        input: &impl SourceInput,
        root: &str,
        limits: ModuleLimits,
        cancel: &CancellationToken,
    ) -> Result<Self, PackageError> {
        Self::load_inner(input, root, limits, DiscoveryPurpose::Normal, cancel)
    }

    /// Discover every authored module, including test-only children. Used by
    /// the formatter and by the selected root of a test compilation.
    pub fn load_authored(
        input: &impl SourceInput,
        root: &str,
        limits: ModuleLimits,
        cancel: &CancellationToken,
    ) -> Result<Self, PackageError> {
        Self::load_inner(input, root, limits, DiscoveryPurpose::Authored, cancel)
    }

    fn load_inner(
        input: &impl SourceInput,
        root: &str,
        limits: ModuleLimits,
        purpose: DiscoveryPurpose,
        cancel: &CancellationToken,
    ) -> Result<Self, PackageError> {
        cancel.check()?;
        let root = path::join("", root, root)?;
        let mut loader = Loader {
            input,
            limits,
            cancel,
            purpose,
            discovery: Self {
                tree: Arc::new(ModuleTree {
                    modules: BTreeMap::new(),
                    files: BTreeMap::new(),
                }),
                logical_count: 0,
                outlines: BTreeMap::new(),
                diagnostics: Vec::new(),
                errors: Vec::new(),
            },
            seen: BTreeSet::new(),
            physical: BTreeMap::new(),
        };
        let result = input
            .read(&root, loader.max_file_bytes(), cancel)
            .and_then(|source| {
                let source =
                    source.ok_or_else(|| PackageError::input(&root, "missing root module"))?;
                loader.file(Vec::new(), &root, path::parent(&root), source, None, None)
            });
        loader.retain(result)?;
        loader.discovery.logical_count = loader.seen.len();
        cancel.check()?;
        Ok(loader.discovery)
    }
}

impl ModuleTree {
    /// Loads a complete tree, rejecting every discovery failure before compilation.
    pub fn load(
        input: &impl SourceInput,
        root: &str,
        limits: ModuleLimits,
        cancel: &CancellationToken,
    ) -> Result<Self, PackageError> {
        ModuleDiscovery::load_inner(input, root, limits, DiscoveryPurpose::Tree, cancel)?
            .into_complete()
    }
}

struct Loader<'a> {
    input: &'a dyn SourceInput,
    limits: ModuleLimits,
    cancel: &'a CancellationToken,
    purpose: DiscoveryPurpose,
    discovery: ModuleDiscovery,
    seen: BTreeSet<Vec<String>>,
    physical: BTreeMap<String, String>,
}

struct Siblings<'a> {
    parent_bytes: usize,
    file: &'a str,
    origin: &'a str,
    directory: &'a str,
    limit: usize,
    cancel: &'a CancellationToken,
}

type External = Result<(String, SourceText, Option<Parse>), PackageError>;

struct Readers {
    send: Sender<Request>,
    width: usize,
}

struct Request {
    file: String,
    name: String,
    directory: String,
    reply: Sender<thread::Result<External>>,
}

enum ChildContent<'a> {
    Inline(&'a ModuleDeclarations),
    External(External),
    Pending(Receiver<thread::Result<External>>),
}

impl Loader<'_> {
    fn max_file_bytes(&self) -> usize {
        self.limits.max_file_bytes.min(MAX_SOURCE_DOCUMENT_BYTES)
    }

    fn reserve(&mut self, module: &[String], file: &str) -> Result<(), PackageError> {
        self.cancel.check()?;
        if module.len() > MAX_IDENTITY_PATH_SEGMENTS {
            return Err(PackageError::input(
                file,
                ModuleIdentityError::PathLimit.to_string(),
            ));
        }
        if !self.seen.insert(module.to_vec()) {
            return Err(PackageError::input(
                file,
                format!("duplicate module {}", module.join("::")),
            ));
        }
        Ok(())
    }

    fn file(
        &mut self,
        module: Vec<String>,
        file: &str,
        directory: &str,
        source: SourceText,
        prepared: Option<Parse>,
        readers: Option<&Readers>,
    ) -> Result<(), PackageError> {
        self.reserve(&module, file)?;
        Arc::make_mut(&mut self.discovery.tree)
            .modules
            .insert(module.clone(), ModuleSource { file: file.into() });
        if let Some(previous) = self.physical.insert(source.key.clone(), file.into()) {
            return Err(PackageError::input(
                &source.origin,
                format!("source already assigned to module at {previous}"),
            ));
        }
        // Enforce the bounds even when a host provider violates its read contract.
        if source.text.len() > self.max_file_bytes() {
            return Err(PackageError::input(
                &source.origin,
                "source exceeds byte limit",
            ));
        }
        let outline = match self.input.previous_outline(file) {
            Some(old) if old.valid && old.text == source.text => {
                observe::count("input.previous_outline", 1);
                old.clone()
            }
            _ => self.inspect(&source, prepared)?,
        };
        Arc::make_mut(&mut self.discovery.tree)
            .files
            .insert(file.into(), source);
        self.items(&outline.declarations, &module, file, directory, readers)?;
        if self.purpose != DiscoveryPurpose::Tree {
            self.discovery.outlines.insert(file.into(), outline);
        }
        Ok(())
    }

    fn inspect(
        &mut self,
        source: &SourceText,
        prepared: Option<Parse>,
    ) -> Result<ModuleOutline, PackageError> {
        let options = ParseOptions::default();
        let parsed = if let Some(parsed) = prepared {
            parsed
        } else {
            match self.input.previous_parse(&source.origin) {
                Some(previous)
                    if previous.options() == options
                        && previous.diagnostics().is_empty()
                        && previous.source().text() == source.text.as_ref() =>
                {
                    observe::count("input.previous_parse", 1);
                    previous.clone()
                }
                _ => inspect_parse(source, self.cancel)?,
            }
        };
        let declarations = if parsed.diagnostics().is_empty() {
            ModuleDeclarations::items(parsed.module().items(), self.cancel)?
        } else {
            self.discovery
                .diagnostics
                .push((parsed.source().clone(), parsed.diagnostics().to_vec()));
            ModuleDeclarations::default()
        };
        let valid = parsed.diagnostics().is_empty();
        if valid {
            self.input.parsed(parsed);
        }
        Ok(ModuleOutline {
            text: source.text.clone(),
            declarations,
            valid,
        })
    }

    fn items(
        &mut self,
        items: &ModuleDeclarations,
        parent: &[String],
        file: &str,
        directory: &str,
        readers: Option<&Readers>,
    ) -> Result<(), PackageError> {
        if items.0.is_empty() {
            return Ok(());
        }
        let input = self.input;
        let parent_bytes = parent.iter().map(String::len).sum::<usize>();
        let cancel = self.cancel;
        let limit = self.max_file_bytes();
        // Outlines include both variants. Count only selected siblings when
        // deciding whether to start readers, before reserving any paths.
        let authored = self.purpose == DiscoveryPurpose::Authored;
        let selected = items
            .0
            .iter()
            .take_while(|_| cancel.check().is_ok())
            .filter(|decl| authored || !decl.test_only);
        let wide = items.0.len() >= 8 && (authored || selected.clone().nth(7).is_some());
        // Start only for a wide frontier. The caller publishes in DFS
        // order while the same helpers read this list and its descendants.
        if readers.is_none()
            && wide
            && let Some((reader, jobs)) = input.concurrent()
        {
            let (send, queue) = mpsc::channel::<Request>();
            let queue = Mutex::new(queue);
            return with_helpers(
                jobs,
                jobs.get(),
                || loop {
                    let next = queue.lock().unwrap().recv();
                    let Ok(request) = next else { break };
                    // The next DFS child may still need this helper before
                    // the caller reaches a panicking sibling.
                    let result = catch_unwind(AssertUnwindSafe(|| {
                        external(
                            reader,
                            &request.file,
                            &request.name,
                            &request.directory,
                            limit,
                            cancel,
                            true,
                        )
                    }));
                    let _ = request.reply.send(result);
                },
                move |count| {
                    let readers = Readers {
                        send,
                        width: count + 1,
                    };
                    self.items(items, parent, file, directory, Some(&readers))
                },
            )
            .0;
        }
        let origin = self.discovery.tree.files[file].origin.clone();
        let siblings = Siblings {
            parent_bytes,
            file,
            origin: &origin,
            directory,
            limit,
            cancel,
        };
        let active = readers.filter(|_| wide);
        let width = active.map_or(1, |r| r.width);
        let sender = active.filter(|r| r.width > 1).map(|r| &r.send);
        let mut children = selected.map(|decl| siblings.child(input, decl, sender));
        // Bound outstanding reads and unpublished parses by the same
        // frontier width even for repeated or aliased module declarations.
        let mut ready = VecDeque::from_iter(children.by_ref().take(width));
        while let Some(child) = ready.pop_front() {
            cancel.check()?;
            let result = child.and_then(|(name, directory, content)| {
                let mut module = parent.to_vec();
                module.push(name.to_owned());
                let external = match content {
                    ChildContent::Inline(block) => {
                        self.reserve(&module, file)?;
                        return self.items(block, &module, file, &directory, readers);
                    }
                    ChildContent::External(result) => result,
                    ChildContent::Pending(receiver) => receiver
                        .recv()
                        .expect("source reader stopped")
                        .unwrap_or_else(|panic| resume_unwind(panic)),
                };
                let (path, source, parsed) = external?;
                self.file(module, &path, &directory, source, parsed, readers)
            });
            self.retain(result)?;
            ready.extend(children.next());
        }
        cancel.check()?;
        Ok(())
    }

    fn retain(&mut self, result: Result<(), PackageError>) -> Result<(), PackageError> {
        match result {
            Err(PackageError::Cancelled) => Err(PackageError::Cancelled),
            Err(error) => {
                self.discovery.errors.push(error);
                Ok(())
            }
            Ok(()) => Ok(()),
        }
    }
}

impl Siblings<'_> {
    fn child<'a>(
        &self,
        input: &dyn SourceInput,
        declaration: &'a Declaration,
        helper: Option<&Sender<Request>>,
    ) -> Result<(&'a str, String, ChildContent<'a>), PackageError> {
        let Self {
            parent_bytes,
            file,
            origin,
            directory,
            limit,
            cancel,
        } = *self;
        cancel.check()?;
        let name = declaration
            .name
            .as_deref()
            .ok_or_else(|| PackageError::input(file, "module name missing"))?;
        if name.len() > MAX_IDENTITY_PATH_BYTES - parent_bytes {
            return Err(PackageError::Input {
                origin: origin.to_owned(),
                range: declaration.name_range.clone(),
                message: ModuleIdentityError::PathByteLimit.to_string(),
            });
        }
        let directory = path::join(directory, name, file)?;
        let content = if let Some(block) = &declaration.inline {
            ChildContent::Inline(block)
        } else if let Some(sender) = helper {
            let (reply, pending) = mpsc::channel();
            sender
                .send(Request {
                    file: file.to_owned(),
                    name: name.to_owned(),
                    directory: directory.clone(),
                    reply,
                })
                .expect("source readers stopped");
            ChildContent::Pending(pending)
        } else {
            ChildContent::External(external(
                input, file, name, &directory, limit, cancel, false,
            ))
        };
        Ok((name, directory, content))
    }
}

fn external(
    input: &dyn SourceInput,
    file: &str,
    name: &str,
    directory: &str,
    limit: usize,
    cancel: &CancellationToken,
    prepare: bool,
) -> External {
    cancel.check()?;
    let flat = format!("{directory}.kgr");
    let nested = format!("{directory}/mod.kgr");
    let (file, source) = match (
        input.read(&flat, limit, cancel)?,
        input.read(&nested, limit, cancel)?,
    ) {
        (Some(source), None) => (flat, source),
        (None, Some(source)) => (nested, source),
        (Some(_), Some(_)) => {
            return Err(PackageError::input(
                file,
                format!("ambiguous module {name}: both {flat} and {nested} exist"),
            ));
        }
        (None, None) => {
            return Err(PackageError::input(
                file,
                format!("missing module {name}: expected {flat} or {nested}"),
            ));
        }
    };
    // Let the loader compare a previous outline before paying for a parse.
    let parsed = (prepare && source.text.len() <= limit && input.previous_outline(&file).is_none())
        .then(|| inspect_parse(&source, cancel))
        .transpose()?;
    Ok((file, source, parsed))
}

fn inspect_parse(source: &SourceText, cancel: &CancellationToken) -> Result<Parse, PackageError> {
    let _stage = observe::span("input.parse");
    let captured = SourceFile::new(&source.origin, source.text.as_ref());
    Ok(parse(&captured, ParseOptions::default(), cancel)?)
}

#[cfg(test)]
mod input_tests;
