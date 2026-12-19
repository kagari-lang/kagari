//! Exact package nodes own semantic bindings, not editable copies of their files.

use super::project::{display_error, path_text};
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
    modules::{ModuleDeclarations, ModuleDiscovery, ModuleLimits, SourceInput, SourceText},
};
use kagari_source::{
    identity::FileId,
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer, normalize_source_name},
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
    logical_count: usize,
    pub(super) files: BTreeMap<K, ModuleIdentity>,
    pub(super) local: BTreeMap<String, PackageSelection>,
    pub(super) exported: BTreeMap<String, PackageId>,
}

/// Reads open editor overlays first, falling back to the approved disk root for closed files.
pub(super) struct EffectiveSources<'a> {
    pub(super) disk: &'a FilesystemSources,
    pub(super) volume: &'a Path,
    pub(super) overlays: &'a BTreeMap<String, Arc<SourceFile>>,
    pub(super) read_error: RefCell<Option<PackageError>>,
    pub(super) lookup_bytes: Option<&'a RefCell<BTreeMap<String, Option<usize>>>>,
}

impl SourceInput for EffectiveSources<'_> {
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
                .get_or_insert_with(|| error.clone());
        }
        result
    }
}

impl EffectiveSources<'_> {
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
        let source = if let Some(file) = self.overlays.get(&name) {
            let text = file.text();
            if text.len() > max_bytes {
                return Err(PackageError::Input {
                    origin: path.into(),
                    range: None,
                    message: "source exceeds byte limit".into(),
                });
            }
            Some(SourceText {
                key: name.clone(),
                origin: file.name().into(),
                text: Arc::from(text),
            })
        } else {
            self.disk.read(path, max_bytes, cancel)?
        };
        if let Some(lookups) = self.lookup_bytes {
            let observed = source.as_ref().map(|source| source.text.len());
            let previous = lookups.borrow_mut().insert(name, observed);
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
    text: Arc<str>,
    declarations: ModuleDeclarations,
}

pub(super) struct SourceCapture {
    pub(super) texts: BTreeMap<String, Arc<str>>,
    pub(super) declarations: BTreeMap<String, (usize, ModuleDeclarations)>,
    pub(super) byte_headroom: usize,
}

/// Acquisition data shared by all selections whose manifests specify the same root.
struct PhysicalTree {
    modules: BTreeMap<String, Vec<String>>,
    logical_count: usize,
    byte_headroom: usize,
}

impl PhysicalTree {
    fn discover(
        input: &impl SourceInput,
        root: &str,
        volume: &Path,
        documents: &mut BTreeMap<String, CapturedText>,
        limits: &mut ModuleLimits,
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        let discovery =
            ModuleDiscovery::load(input, root, *limits, cancel).map_err(display_error)?;
        let mut modules = BTreeMap::new();
        for (path, module) in discovery.modules() {
            let Some(file) = discovery.files().get(&module.file) else {
                continue;
            };
            let name = normalize_source_name(path_text(&volume.join(&module.file))?)
                .map_err(display_error)?;
            if modules.insert(name.clone(), path.clone()).is_some() {
                return Err(format!(
                    "{name}: physical source bound twice within a package"
                ));
            }
            match documents.entry(file.key.clone()) {
                Entry::Vacant(entry) => {
                    limits.max_total_bytes = limits.max_total_bytes.saturating_sub(file.text.len());
                    entry.insert(CapturedText {
                        name,
                        text: file.text.clone(),
                        declarations: discovery.declarations()[&module.file].clone(),
                    });
                }
                Entry::Occupied(entry)
                    if entry.get().name != name || entry.get().text != file.text =>
                {
                    return Err(format!(
                        "{name}: inconsistent physical source path or contents during capture"
                    ));
                }
                Entry::Occupied(_) => {}
            }
        }
        // Reserve the root even when its first text arrives via an unsaved buffer.
        let name = normalize_source_name(path_text(&volume.join(root))?).map_err(display_error)?;
        modules.entry(name).or_default();
        for error in discovery.errors() {
            eprintln!("kagari-analyzer: {error}");
        }
        Ok(Self {
            modules,
            logical_count: discovery.logical_module_count().max(1),
            byte_headroom: discovery.byte_headroom(),
        })
    }
}

impl PackageGraph<String> {
    pub(super) fn discover(
        packages: BTreeMap<PackageSelection, ResolvedPackage>,
        input: &impl SourceInput,
        volume: &Path,
        cancel: &CancellationToken,
    ) -> Result<(Self, SourceCapture), String> {
        let mut documents = BTreeMap::new();
        let mut roots = BTreeMap::new();
        let mut limits = ModuleLimits::default();
        for package in packages.values() {
            let root = &package.manifest().root;
            let tree = match roots.entry(root.clone()) {
                Entry::Vacant(entry) => entry.insert(PhysicalTree::discover(
                    input,
                    root,
                    volume,
                    &mut documents,
                    &mut limits,
                    cancel,
                )?),
                Entry::Occupied(entry) => entry.into_mut(),
            };
            limits.max_modules = limits
                .max_modules
                .checked_sub(tree.logical_count)
                .ok_or("project exceeds module binding limit")?;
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
            nodes.insert(
                selection,
                Node {
                    root,
                    logical_count: tree.logical_count,
                    files,
                    local: package.dependencies().clone(),
                    exported,
                },
            );
        }
        let mut capture = SourceCapture {
            texts: BTreeMap::new(),
            declarations: BTreeMap::new(),
            byte_headroom: limits.max_total_bytes,
        };
        for tree in roots.values() {
            capture.byte_headroom = capture.byte_headroom.min(tree.byte_headroom);
        }
        for doc in documents.into_values() {
            capture
                .declarations
                .insert(doc.name.clone(), (doc.text.len(), doc.declarations));
            capture.texts.insert(doc.name, doc.text);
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
                            logical_count: node.logical_count,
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
        let mut limits = ModuleLimits::default();
        for node in self.packages.nodes.values() {
            if !affected_roots.contains(&node.root) {
                limits.max_modules = limits.max_modules.saturating_sub(node.logical_count);
            }
        }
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
                lookup_bytes: None,
            };
            for root in &affected_roots {
                let tree = PhysicalTree::discover(
                    &effective,
                    root,
                    &self.volume,
                    &mut documents,
                    &mut limits,
                    cancel,
                )?;
                trees.insert(root.clone(), tree);
            }
        }
        for node in self.packages.nodes.values() {
            if let Some(tree) = trees.get(&node.root) {
                limits.max_modules = limits
                    .max_modules
                    .checked_sub(tree.logical_count)
                    .ok_or("project exceeds module binding limit")?;
            }
        }
        let texts_by_name: BTreeMap<String, String> = documents
            .into_values()
            .map(|document| (document.name, document.text.to_string()))
            .collect();
        for (selection, node) in &mut self.packages.nodes {
            let Some(tree) = trees.get(&node.root) else {
                continue;
            };
            cancel.check().map_err(|_| "project refresh cancelled")?;
            let mut files = BTreeMap::new();
            let family = selection.family.package_id();
            for (name, path) in &tree.modules {
                let id = match sources.file_id(name) {
                    Some(id) => {
                        if sources.snapshot().file(id).is_none()
                            && !buffers.contains(name)
                            && let Some(text) = texts_by_name.get(name)
                        {
                            sources
                                .set(name, text.clone(), SourceLayer::Base)
                                .map_err(display_error)?;
                        }
                        id
                    }
                    None => match texts_by_name.get(name) {
                        Some(text) if !buffers.contains(name) => sources
                            .set(name, text.clone(), SourceLayer::Base)
                            .map_err(display_error)?,
                        _ => sources
                            .bind_module(name, ModuleIdentity::single_file(name))
                            .map_err(display_error)?,
                    },
                };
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
            node.logical_count = tree.logical_count;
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
