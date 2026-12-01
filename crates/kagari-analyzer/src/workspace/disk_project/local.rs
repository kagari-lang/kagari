//! Exact package nodes own semantic bindings, not editable copies of their files.

use super::{display_error, path_text};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_package::{
    error::PackageError,
    filesystem::FilesystemSources,
    graph::ResolvedPackage,
    identity::PackageSelection,
    manifest::DependencySource,
    modules::{ModuleDiscovery, ModuleLimits, SourceInput, SourceText},
};
use kagari_source::{
    identity::FileId,
    source_database::{CapturedSource, SourceDatabase, SourceLayer, SourceSnapshot},
};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) struct LocalGraph {
    volume: PathBuf,
    input: FilesystemSources,
    pub(super) nodes: BTreeMap<PackageSelection, Node>,
    pub(super) owners: BTreeMap<FileId, Vec<PackageSelection>>,
}

pub(super) struct Node {
    root: String,
    logical_count: usize,
    pub(super) files: BTreeMap<FileId, ModuleIdentity>,
    pub(super) local: BTreeMap<String, PackageSelection>,
    pub(super) exported: BTreeMap<String, PackageId>,
}

/// Reads open editor overlays first, falling back to the approved disk root for closed files.
struct EffectiveSources<'a> {
    disk: &'a FilesystemSources,
    volume: &'a Path,
    sources: &'a SourceDatabase,
    snapshot: &'a SourceSnapshot,
    buffers: &'a BTreeSet<String>,
}

impl SourceInput for EffectiveSources<'_> {
    fn read(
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
        let name = self
            .sources
            .source_name(text_path)
            .map_err(|error| PackageError::Input {
                origin: path.into(),
                range: None,
                message: error.to_string(),
            })?;
        if self.buffers.contains(&name)
            && let Some(id) = self.sources.file_id(&name)
            && let Some(file) = self.snapshot.file(id)
        {
            let text = file.text();
            if text.len() > max_bytes {
                return Err(PackageError::Input {
                    origin: path.into(),
                    range: None,
                    message: "source exceeds byte limit".into(),
                });
            }
            return Ok(Some(SourceText {
                key: name.clone(),
                origin: name,
                text: Arc::from(text),
            }));
        }
        self.disk.read(path, max_bytes, cancel)
    }
}

/// Acquisition data shared by all selections whose manifests specify the same root.
struct PhysicalTree {
    modules: BTreeMap<String, Vec<String>>,
    logical_count: usize,
}

impl PhysicalTree {
    fn discover(
        input: &impl SourceInput,
        root: &str,
        volume: &Path,
        sources: &SourceDatabase,
        documents: &mut BTreeMap<String, CapturedSource>,
        limits: &mut ModuleLimits,
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        let discovery =
            ModuleDiscovery::load(input, root, *limits, cancel).map_err(display_error)?;
        let mut modules = BTreeMap::new();
        for (path, module) in discovery.modules() {
            if module.inline_range.is_some() {
                continue;
            }
            let Some(file) = discovery.files().get(&module.file) else {
                continue;
            };
            let name = sources
                .source_name(path_text(&volume.join(&module.file))?)
                .map_err(display_error)?;
            if modules.insert(name.clone(), path.clone()).is_some() {
                return Err(format!(
                    "{name}: physical source bound twice within a package"
                ));
            }
            match documents.entry(file.key.clone()) {
                Entry::Vacant(entry) => {
                    limits.max_total_bytes = limits.max_total_bytes.saturating_sub(file.text.len());
                    entry.insert(CapturedSource {
                        key: name.clone(),
                        module: ModuleIdentity::single_file(&name),
                        display_name: name,
                        text: file.text.to_string(),
                    });
                }
                Entry::Occupied(entry)
                    if entry.get().key != name || entry.get().text != file.text.as_ref() =>
                {
                    return Err(format!(
                        "{name}: inconsistent physical source path or contents during capture"
                    ));
                }
                Entry::Occupied(_) => {}
            }
        }
        // Reserve the root even when its first text arrives via an unsaved buffer.
        let name = sources
            .source_name(path_text(&volume.join(root))?)
            .map_err(display_error)?;
        modules.entry(name).or_default();
        for error in discovery.errors() {
            eprintln!("kagari-analyzer: {error}");
        }
        Ok(Self {
            modules,
            logical_count: discovery.modules().len().max(1),
        })
    }
}

impl LocalGraph {
    pub(super) fn capture(
        packages: BTreeMap<PackageSelection, ResolvedPackage>,
        input: FilesystemSources,
        volume: PathBuf,
        sources: &mut SourceDatabase,
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        let mut documents = BTreeMap::<String, CapturedSource>::new();
        let mut roots = BTreeMap::new();
        let mut limits = ModuleLimits::default();
        for package in packages.values() {
            let root = &package.manifest().root;
            let tree = match roots.entry(root.clone()) {
                Entry::Vacant(entry) => entry.insert(PhysicalTree::discover(
                    &input,
                    root,
                    &volume,
                    sources,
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
        sources
            .replace_captured(
                documents.into_values().collect(),
                Default::default(),
                cancel,
            )
            .map_err(display_error)?;
        let mut nodes = BTreeMap::new();
        let mut owners = BTreeMap::<_, Vec<_>>::new();
        for (selection, package) in packages {
            cancel.check().map_err(|_| "project capture cancelled")?;
            let mut files = BTreeMap::new();
            let family = selection.family.package_id();
            let root = package.manifest().root.clone();
            let tree = &roots[&root];
            for (name, path) in &tree.modules {
                let id = match sources.file_id(name) {
                    Some(id) => id,
                    None => sources
                        .bind_module(name, ModuleIdentity::single_file(name))
                        .map_err(display_error)?,
                };
                owners.entry(id).or_default().push(selection.clone());
                files.insert(
                    id,
                    ModuleIdentity {
                        package: family.clone(),
                        path: path.clone(),
                    },
                );
            }
            let exported = package
                .manifest()
                .dependencies
                .iter()
                .filter_map(|(alias, req)| match &req.source {
                    DependencySource::Host(key) => Some((alias.clone(), PackageId(key.clone()))),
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
        Ok(Self {
            volume,
            input,
            nodes,
            owners,
        })
    }

    /// Re-discovers only the package trees that currently own `file`, reading open
    /// overlays without replacing them or rescanning unaffected packages.
    pub(super) fn refresh_file(
        &mut self,
        file: FileId,
        sources: &mut SourceDatabase,
        buffers: &BTreeSet<String>,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let Some(affected) = self.owners.get(&file) else {
            return Ok(());
        };
        let affected_roots: BTreeSet<String> = affected
            .iter()
            .map(|selection| self.nodes[selection].root.clone())
            .collect();
        let mut limits = ModuleLimits::default();
        for node in self.nodes.values() {
            if !affected_roots.contains(&node.root) {
                limits.max_modules = limits.max_modules.saturating_sub(node.logical_count);
            }
        }
        let mut documents = BTreeMap::<String, CapturedSource>::new();
        let mut trees = BTreeMap::new();
        {
            let snapshot = sources.snapshot();
            let effective = EffectiveSources {
                disk: &self.input,
                volume: &self.volume,
                sources,
                snapshot: &snapshot,
                buffers,
            };
            for root in &affected_roots {
                let tree = PhysicalTree::discover(
                    &effective,
                    root,
                    &self.volume,
                    sources,
                    &mut documents,
                    &mut limits,
                    cancel,
                )?;
                trees.insert(root.clone(), tree);
            }
        }
        for node in self.nodes.values() {
            if let Some(tree) = trees.get(&node.root) {
                limits.max_modules = limits
                    .max_modules
                    .checked_sub(tree.logical_count)
                    .ok_or("project exceeds module binding limit")?;
            }
        }
        let texts_by_name: BTreeMap<String, String> = documents
            .into_values()
            .map(|document| (document.key, document.text))
            .collect();
        for (selection, node) in &mut self.nodes {
            let Some(tree) = trees.get(&node.root) else {
                continue;
            };
            cancel.check().map_err(|_| "project refresh cancelled")?;
            for old_file in node.files.keys() {
                if let Some(list) = self.owners.get_mut(old_file) {
                    list.retain(|owner| owner != selection);
                    if list.is_empty() {
                        self.owners.remove(old_file);
                    }
                }
            }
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
                self.owners.entry(id).or_default().push(selection.clone());
                files.insert(
                    id,
                    ModuleIdentity {
                        package: family.clone(),
                        path: path.clone(),
                    },
                );
            }
            node.logical_count = tree.logical_count;
            node.files = files;
        }
        Ok(())
    }

    pub(super) fn closure<'a>(
        &'a self,
        root: &'a PackageSelection,
        cancel: &CancellationToken,
    ) -> Result<BTreeSet<&'a PackageSelection>, String> {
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
    ) -> Result<BTreeMap<FileId, &'a ModuleIdentity>, String> {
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
                if let Some(previous) = files.insert(*file, module) {
                    return Err(format!(
                        "physical source shared by {previous} and {module} in one analysis context"
                    ));
                }
            }
        }
        Ok(files)
    }
}
