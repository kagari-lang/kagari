//! Exact package nodes own semantic bindings, not editable copies of their files.

use super::{
    discovery::DiscoveryError,
    physical::{routes::Candidates, saved::SavedInputs},
    project::{display_error, path_text},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_package::{
    error::PackageError,
    filesystem::FilesystemSources,
    graph::ResolvedPackage,
    identity::PackageSelection,
    manifest::DependencySource,
    modules::{ModuleDiscovery, ModuleOutline, SourceInput, SourceText},
};
use kagari_source::{
    identity::FileId,
    source::SourceFile,
    source_database::{SourceDatabase, normalize_source_name},
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) struct LocalGraph {
    pub(super) volume: PathBuf,
    pub(super) input: FilesystemSources,
    pub(super) packages: PackageGraph<FileId>,
}

pub(super) struct PackageGraph<K> {
    pub(super) nodes: BTreeMap<PackageSelection, Node<K>>,
    pub(super) owners: BTreeMap<K, Vec<PackageSelection>>,
}

pub(super) struct Node<K> {
    root: String,
    pub(super) member: bool,
    pub(super) files: BTreeMap<K, ModuleIdentity>,
    pub(super) local: BTreeMap<String, PackageSelection>,
    pub(super) exported: BTreeMap<String, PackageId>,
}

/// The lookup route and selected source key differ only for proven aliases.
#[derive(Default)]
pub(super) struct Lookups {
    pub(super) aliases: BTreeMap<String, String>,
    pub(super) bytes: BTreeMap<String, Option<usize>>,
    pub(super) covered_bases: BTreeMap<String, Arc<str>>,
}

/// Detached acquisition observes disk even when editor text wins. The
/// synchronous adapter instead keeps its previously loaded physical bases.
pub(super) struct EffectiveSources<'a> {
    pub(super) disk: &'a FilesystemSources,
    pub(super) volume: &'a Path,
    pub(super) overlays: &'a BTreeMap<String, Arc<SourceFile>>,
    pub(super) previous: Option<&'a SourceCapture>,
    pub(super) candidates: Option<Candidates<'a>>,
    pub(super) saved: Option<RefCell<&'a mut SavedInputs>>,
    pub(super) lookups: RefCell<Lookups>,
    pub(super) read_error: RefCell<Option<DiscoveryError>>,
}

impl SourceInput for EffectiveSources<'_> {
    fn previous_outline(&self, path: &str) -> Option<&ModuleOutline> {
        let previous = self.previous?;
        previous.get(&self.bound_name(path).ok()?)
    }

    fn read(
        &self,
        path: &str,
        max_bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<SourceText>, PackageError> {
        let result = self.read_effective(path, max_bytes, cancel);
        if let Err(error) = &result {
            self.read_error
                .borrow_mut()
                .get_or_insert_with(|| error.to_string().into());
        }
        result
    }
}

impl EffectiveSources<'_> {
    fn bound_name(&self, path: &str) -> Result<String, String> {
        let name =
            normalize_source_name(path_text(&self.volume.join(path))?).map_err(display_error)?;
        Ok(self
            .lookups
            .borrow()
            .aliases
            .get(&name)
            .cloned()
            .unwrap_or(name))
    }

    fn read_effective(
        &self,
        path: &str,
        max_bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<SourceText>, PackageError> {
        cancel.check()?;
        let joined = self.volume.join(path);
        let text_path = joined.to_str().ok_or_else(|| PackageError::Input {
            origin: path.into(),
            range: None,
            message: "source path is not UTF-8".into(),
        })?;
        let name = normalize_source_name(text_path).map_err(|error| PackageError::Input {
            origin: path.into(),
            range: None,
            message: error.to_string(),
        })?;
        let disk = if self.candidates.is_some() || !self.overlays.contains_key(&name) {
            self.disk.read_file(path, max_bytes, cancel)?
        } else {
            None
        };
        let name = if let (Some(candidates), Some((base, handle))) = (&self.candidates, &disk) {
            // FilesystemSources::read obtained this key through canonical_path.
            let selected = candidates
                .select(self.disk, &name, Path::new(&base.key), cancel)
                .map_err(|error| {
                    let message = error.message.clone();
                    self.read_error.borrow_mut().get_or_insert(error);
                    PackageError::Input {
                        origin: name.clone(),
                        range: None,
                        message,
                    }
                })?;
            if let Some(saved) = &self.saved
                && let Some(open) = self.overlays.get(&selected)
            {
                saved
                    .borrow_mut()
                    .observe(&name, &selected, open.revision(), base, handle);
            }
            if selected != name {
                self.lookups
                    .borrow_mut()
                    .aliases
                    .insert(name, selected.clone());
            }
            selected
        } else {
            name
        };
        let disk = disk.map(|(text, _)| text);
        let source = if let Some(file) = self.overlays.get(&name) {
            let text = file.text();
            if text.len() > max_bytes {
                return Err(PackageError::Input {
                    origin: path.into(),
                    range: None,
                    message: "source exceeds byte limit".into(),
                });
            }
            let key = if let Some(base) = disk {
                self.lookups
                    .borrow_mut()
                    .covered_bases
                    .insert(name.clone(), base.text);
                base.key
            } else {
                name.clone()
            };
            Some(SourceText {
                key,
                origin: file.name().into(),
                text: Arc::from(text),
            })
        } else {
            disk
        };
        if self.candidates.is_some() {
            let observed = source.as_ref().map(|source| source.text.len());
            let previous = self.lookups.borrow_mut().bytes.insert(name, observed);
            if previous.is_some_and(|previous| previous != observed) {
                return Err(PackageError::Input {
                    origin: path.into(),
                    range: None,
                    message: "module lookup changed during capture".into(),
                });
            }
        }
        Ok(source)
    }
}

struct CapturedText {
    name: String,
    outline: ModuleOutline,
}

pub(super) type SourceCapture = BTreeMap<String, ModuleOutline>;

/// Acquisition data shared by all selections whose manifests specify the same root.
struct PhysicalTree {
    modules: BTreeMap<String, Vec<String>>,
}

impl PhysicalTree {
    fn discover(
        input: &EffectiveSources<'_>,
        root: &str,
        documents: &mut BTreeMap<String, CapturedText>,
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        let discovery = ModuleDiscovery::load(input, root, Default::default(), cancel)
            .map_err(display_error)?;

        let mut modules = BTreeMap::new();
        for (path, module) in discovery.modules() {
            let Some(file) = discovery.files().get(&module.file) else {
                continue;
            };
            let name = input.bound_name(&module.file)?;
            if modules.insert(name.clone(), path.clone()).is_some() {
                return Err(format!(
                    "{name}: physical source bound twice within a package"
                ));
            }
            match documents.entry(file.key.clone()) {
                Entry::Vacant(entry) => {
                    entry.insert(CapturedText {
                        name,
                        outline: discovery.outlines()[&module.file].clone(),
                    });
                }
                Entry::Occupied(entry)
                    if entry.get().name != name || entry.get().outline.text() != &file.text =>
                {
                    return Err(format!(
                        "{name}: inconsistent physical source path or contents during capture"
                    ));
                }
                Entry::Occupied(_) => {}
            }
        }
        // Reserve the root even when its first text arrives via an unsaved buffer.
        let name = input.bound_name(root)?;
        modules.entry(name).or_default();
        for error in discovery.errors() {
            eprintln!("kagari-analyzer: {error}");
        }
        Ok(Self { modules })
    }
}

impl PackageGraph<String> {
    pub(super) fn discover(
        packages: BTreeMap<PackageSelection, ResolvedPackage>,
        members: &BTreeSet<PackageSelection>,
        input: &EffectiveSources<'_>,
        cancel: &CancellationToken,
    ) -> Result<(Self, SourceCapture), String> {
        let mut documents = BTreeMap::new();
        let mut roots = BTreeMap::new();
        for package in packages.values() {
            let root = &package.manifest().root;
            if let Entry::Vacant(entry) = roots.entry(root.clone()) {
                entry.insert(PhysicalTree::discover(input, root, &mut documents, cancel)?);
            }
        }
        let mut nodes = BTreeMap::new();
        let mut owners = BTreeMap::<_, Vec<_>>::new();
        for (selection, package) in packages {
            cancel.check().map_err(|_| "project capture cancelled")?;
            let mut files = BTreeMap::new();
            let family = selection.family.package_id();
            let root = package.manifest().root.clone();
            let tree = &roots[&root];
            for (name, path) in &tree.modules {
                owners
                    .entry(name.clone())
                    .or_default()
                    .push(selection.clone());
                files.insert(
                    name.clone(),
                    ModuleIdentity::new(family.clone(), path).map_err(display_error)?,
                );
            }
            let exported = package
                .manifest()
                .dependencies
                .iter()
                .filter_map(|(alias, req)| match &req.source {
                    DependencySource::Host(key) => {
                        Some((alias.clone(), PackageId::new(key.as_str())))
                    }
                    DependencySource::Path(_) => None,
                })
                .collect();
            let member = members.contains(&selection);
            nodes.insert(
                selection,
                Node {
                    root,
                    member,
                    files,
                    local: package.dependencies().clone(),
                    exported,
                },
            );
        }
        let mut capture = SourceCapture::new();
        for doc in documents.into_values() {
            cancel.check().map_err(|_| "project capture cancelled")?;
            match capture.entry(doc.name) {
                Entry::Vacant(entry) => {
                    entry.insert(doc.outline);
                }
                Entry::Occupied(entry) => {
                    return Err(format!(
                        "{}: physical source changed during capture",
                        entry.key()
                    ));
                }
            }
        }
        Ok((Self { nodes, owners }, capture))
    }

    pub(super) fn bind_files(self, ids: &BTreeMap<String, FileId>) -> PackageGraph<FileId> {
        PackageGraph {
            owners: self
                .owners
                .into_iter()
                .map(|(path, owners)| (ids[&path], owners))
                .collect(),
            nodes: self
                .nodes
                .into_iter()
                .map(|(selection, node)| {
                    (
                        selection,
                        Node {
                            root: node.root,
                            member: node.member,
                            files: node
                                .files
                                .into_iter()
                                .map(|(path, module)| (ids[&path], module))
                                .collect(),
                            local: node.local,
                            exported: node.exported,
                        },
                    )
                })
                .collect(),
        }
    }
}

impl LocalGraph {
    /// Re-discovers only the package trees that currently own `file`, reading open
    /// overlays without replacing them or rescanning unaffected packages.
    pub(super) fn refresh_file(
        &mut self,
        file: FileId,
        sources: &mut SourceDatabase,
        buffers: &BTreeSet<String>,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let Some(affected) = self.packages.owners.get(&file) else {
            return Ok(());
        };
        let affected_roots: BTreeSet<String> = affected
            .iter()
            .map(|selection| self.packages.nodes[selection].root.clone())
            .collect();
        let mut documents = BTreeMap::new();
        let mut trees = BTreeMap::new();
        {
            let snapshot = sources.snapshot();
            let overlays = buffers
                .iter()
                .filter_map(|name| {
                    let file = snapshot.file(sources.file_id(name)?)?;
                    Some((name.clone(), file.clone()))
                })
                .collect();
            let effective = EffectiveSources {
                disk: &self.input,
                volume: &self.volume,
                overlays: &overlays,
                read_error: RefCell::default(),
                lookups: RefCell::default(),
                candidates: None,
                saved: None,
                previous: None,
            };
            for root in &affected_roots {
                let tree = PhysicalTree::discover(&effective, root, &mut documents, cancel)?;
                trees.insert(root.clone(), tree);
            }
        }
        // One neutral physical document per path. Reuse existing bindings
        // and submit only additions and previously absent disk bases. Open
        // text has already won discovery and must not become a disk base.
        let mut ids = BTreeMap::new();
        let mut bases = BTreeMap::new();
        let snapshot = sources.snapshot();
        for document in documents.into_values() {
            cancel.check().map_err(|_| "project refresh cancelled")?;
            let name = document.name;
            let open = buffers.contains(&name);
            if let Some(id) = sources.file_id(&name)
                && (snapshot.file(id).is_some() || open)
            {
                ids.insert(name, id);
            } else {
                bases.insert(name, (!open).then(|| document.outline.text().clone()));
            }
        }
        drop(snapshot);
        ids.extend(
            sources
                .apply_physical_bases(bases, cancel)
                .map_err(display_error)?,
        );
        for (selection, node) in &mut self.packages.nodes {
            let Some(tree) = trees.get(&node.root) else {
                continue;
            };
            cancel.check().map_err(|_| "project refresh cancelled")?;
            let mut files = BTreeMap::new();
            let family = selection.family.package_id();
            for (name, path) in &tree.modules {
                let id = ids[name];
                files.insert(
                    id,
                    ModuleIdentity::new(family.clone(), path).map_err(display_error)?,
                );
            }
            for old_file in node.files.keys() {
                if let Some(list) = self.packages.owners.get_mut(old_file) {
                    list.retain(|owner| owner != selection);
                    if list.is_empty() {
                        self.packages.owners.remove(old_file);
                    }
                }
            }
            for &id in files.keys() {
                self.packages
                    .owners
                    .entry(id)
                    .or_default()
                    .push(selection.clone());
            }
            node.files = files;
        }
        Ok(())
    }
}

impl<K: Ord + Clone> PackageGraph<K> {
    pub(super) fn closure<'a>(
        &'a self,
        root: &'a PackageSelection,
        cancel: &CancellationToken,
    ) -> Result<BTreeSet<&'a PackageSelection>, String> {
        if !self.nodes.contains_key(root) {
            return Err(format!("unknown package selection: {}", root.family.name()));
        }
        let mut seen = BTreeSet::new();
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            cancel.check().map_err(|_| "project analysis cancelled")?;
            if seen.insert(node) {
                pending.extend(self.nodes[node].local.values());
            }
        }
        Ok(seen)
    }

    pub(super) fn bindings<'a>(
        &'a self,
        selections: &BTreeSet<&PackageSelection>,
    ) -> Result<BTreeMap<K, &'a ModuleIdentity>, String> {
        let mut files = BTreeMap::new();
        let mut families = BTreeSet::new();
        for &selection in selections {
            if !families.insert(&selection.family) {
                return Err(format!(
                    "multiple selections of {}; query in the importing file's context",
                    selection.family.name()
                ));
            }
            for (file, module) in &self.nodes[selection].files {
                if let Some(previous) = files.insert(file.clone(), module) {
                    return Err(format!(
                        "physical source shared by {previous} and {module} in one analysis context"
                    ));
                }
            }
        }
        Ok(files)
    }
}
