//! Exact package nodes own semantic bindings, not editable copies of their files.

use super::{display_error, path_text};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_package::{
    filesystem::FilesystemSources,
    graph::ResolvedPackage,
    identity::PackageSelection,
    manifest::DependencySource,
    modules::{ModuleDiscovery, ModuleLimits},
};
use kagari_source::{
    identity::FileId,
    source_database::{CapturedSource, SourceDatabase},
};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    path::Path,
};

pub(super) struct LocalGraph {
    pub(super) nodes: BTreeMap<PackageSelection, Node>,
    pub(super) owners: BTreeMap<FileId, Vec<PackageSelection>>,
}

pub(super) struct Node {
    pub(super) files: BTreeMap<FileId, ModuleIdentity>,
    pub(super) local: BTreeMap<String, PackageSelection>,
    pub(super) exported: BTreeMap<String, PackageId>,
}

/// Acquisition data shared by all selections whose manifests specify the same root.
struct PhysicalTree {
    modules: BTreeMap<String, Vec<String>>,
    logical_count: usize,
}

impl PhysicalTree {
    fn discover(
        input: &FilesystemSources,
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
        input: &FilesystemSources,
        volume: &Path,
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
                    input,
                    root,
                    volume,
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
            for (name, path) in &roots[&package.manifest().root].modules {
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
                    files,
                    local: package.dependencies().clone(),
                    exported,
                },
            );
        }
        Ok(Self { nodes, owners })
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
