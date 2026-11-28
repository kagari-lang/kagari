//! Standalone spellings from scoped identities, without solving a project import graph.
use super::check_cancel;
use crate::{
    analysis::core_source::{packaged_modules, resource},
    hir::item::Item,
    imports::bindings::PerNamespace,
    lower::lower_module_controlled,
    native::paths::legal_name,
};
use kagari_common::{
    cancellation::{CancellationToken, Cancelled},
    identity::{
        DefinitionKind, DefinitionPath, ModuleIdentity, PackageId, metadata::DefinitionMetadata,
        table::DefinitionId,
    },
};

use kagari_syntax::parser::{ParseOptions, parse};
use kagari_types::declaration::{
    TypeDefKind,
    module::{DeclarationError, ModuleDecl},
    names::{ExportName, NameNamespace},
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fmt::Display,
    ops::Bound::{Included, Unbounded},
    sync::Arc,
};

pub(super) struct ExportPaths<'a> {
    owner: &'a ModuleIdentity,
    dependencies: &'a BTreeMap<String, PackageId>,
    names: BTreeSet<&'a str>,
    state: RefCell<Spellings>,
}

struct Spellings {
    next_import: usize,
    imports: BTreeMap<String, String>,
    references: BTreeMap<(String, NameNamespace), DefinitionPath>,
}

impl<'a> ExportPaths<'a> {
    pub(super) fn new(
        module: &'a ModuleDecl,
        dependencies: &'a BTreeMap<String, PackageId>,
    ) -> Self {
        let names = module
            .types
            .iter()
            .map(|ty| ty.name.as_str())
            .chain(module.traits.iter().map(|item| item.name.as_str()))
            .chain(module.functions.iter().map(|item| item.name.as_str()))
            .chain(module.exports.keys().map(|key| key.name.as_str()))
            .chain(
                module
                    .types
                    .iter()
                    .filter(|ty| module.variant_exports.contains(&ty.name))
                    .flat_map(|ty| ty.variants.iter().map(|variant| variant.name.as_str())),
            )
            .collect();
        Self {
            owner: &module.identity,
            dependencies,
            names,
            state: RefCell::new(Spellings {
                next_import: 0,
                imports: BTreeMap::new(),
                references: BTreeMap::new(),
            }),
        }
    }

    pub(super) fn reference(
        &self,
        target: &DefinitionPath,
        namespace: NameNamespace,
        short_available: impl Fn(&str) -> Result<bool, DeclarationError>,
        cancel: &CancellationToken,
    ) -> Result<String, DeclarationError> {
        let (module, name) = self.parts(target, namespace, cancel)?;
        self.remember(&format!("{module}::{name}"), namespace, target)?;
        if target.module == *self.owner {
            if namespace == NameNamespace::Type && target.path.len() == 1 && short_available(&name)?
            {
                return Ok(name);
            }
            return Ok(format!("self::{name}"));
        }
        if target.module.package == self.owner.package {
            return Ok(format!("{module}::{name}"));
        }
        // An absolute `use` leaf selects a package before local lookup. Referring
        // through a fresh module alias avoids shadowing by local types or a prelude.
        let mut state = self.state.borrow_mut();
        if let Some(alias) = state.imports.get(&module) {
            return Ok(format!("{alias}::{name}"));
        }
        let alias = loop {
            check_cancel(cancel)?;
            let alias = format!("__kagari_export_{}", state.next_import);
            state.next_import += 1;
            if !self.names.contains(alias.as_str()) {
                break alias;
            }
        };
        let spelling = format!("{alias}::{name}");
        state.imports.insert(module, alias);
        Ok(spelling)
    }

    pub(super) fn write_imports(
        &self,
        text: &mut String,
        cancel: &CancellationToken,
    ) -> Result<(), DeclarationError> {
        let state = self.state.borrow();
        if !state.imports.is_empty() {
            // Imports are order-independent. Keep declaration byte sites unchanged.
            text.push('\n');
            for (path, alias) in &state.imports {
                check_cancel(cancel)?;
                text.push_str(&format!("use {path} as {alias};\n"));
            }
        }
        Ok(())
    }

    pub(super) fn reexports(
        &self,
        metadata: &DefinitionMetadata<ModuleDecl>,
        owners: &BTreeMap<ModuleIdentity, Arc<DefinitionMetadata<ModuleDecl>>>,
        cancel: &CancellationToken,
    ) -> Result<Vec<(String, String)>, DeclarationError> {
        let mut scope = ExportScope {
            importer: metadata,
            owners,
            bundled: BTreeMap::new(),
            cancel,
        };
        let mut requested = BTreeMap::<_, PerNamespace<Option<DefinitionPath>>>::new();
        for (key, id) in &metadata.records().exports {
            check_cancel(cancel)?;
            let target = definition_path(metadata, *id)?;
            if !is_name(&key.name, cancel)? {
                return Err(
                    self.unspellable(&target, format!("invalid export alias {:?}", key.name))
                );
            }
            if scope
                .direct_binding(metadata, &key.name, key.namespace)?
                .is_some()
            {
                return Err(self.unspellable(
                    &target,
                    format!(
                        "export alias {:?} conflicts with a local {:?} declaration",
                        key.name, key.namespace
                    ),
                ));
            }
            requested.entry(key.name.as_str()).or_default()[key.namespace] = Some(target);
        }
        let mut exports = Vec::new();
        for (alias, expected) in requested {
            let mut singles = Vec::new();
            let mut failure = None;
            let mut pair = None;
            for (namespace, target) in expected.iter() {
                let Some(target) = target else { continue };
                check_cancel(cancel)?;
                match self.export_leaf(&mut scope, alias, &expected, namespace, target) {
                    Ok((path, true)) => {
                        pair = Some(path);
                        break;
                    }
                    Ok((path, false)) => singles.push(path),
                    Err(error) => {
                        failure.get_or_insert(error);
                    }
                }
            }
            check_cancel(cancel)?;
            if let Some(path) = pair {
                exports.push((alias.to_owned(), path));
            } else if let Some(error) = failure {
                return Err(error);
            } else {
                exports.extend(singles.into_iter().map(|path| (alias.to_owned(), path)));
            }
        }
        Ok(exports)
    }

    fn export_leaf(
        &self,
        scope: &mut ExportScope<'_>,
        alias: &str,
        expected: &PerNamespace<Option<DefinitionPath>>,
        namespace: NameNamespace,
        target: &DefinitionPath,
    ) -> Result<(String, bool), DeclarationError> {
        let (module, name) = self.parts(target, namespace, scope.cancel)?;
        let actual = scope.bindings(target, namespace, alias)?;
        if actual[namespace].as_ref() != Some(target) {
            return Err(self.unspellable(
                target,
                format!("registered path {module}::{name} does not name the requested {namespace:?} declaration (found {:?})", actual[namespace]),
            ));
        }
        let other = match namespace {
            NameNamespace::Type => NameNamespace::Value,
            NameNamespace::Value => NameNamespace::Type,
        };
        let dual = actual[other].is_some();
        if dual && actual[other] != expected[other] {
            return Err(self.unspellable(
                target,
                format!("pub use {module}::{name} as {alias:?} would bind {other:?} to {:?}, expected {:?}", actual[other], expected[other]),
            ));
        }
        let path = format!("{module}::{name}");
        for (ns, bound) in actual.iter() {
            if let Some(bound) = bound {
                self.remember(&path, ns, bound)?;
            }
        }
        Ok((path, dual))
    }

    fn parts(
        &self,
        target: &DefinitionPath,
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Result<(String, String), DeclarationError> {
        if target
            .path
            .last()
            .and_then(|part| NameNamespace::of_definition(part.kind))
            != Some(namespace)
        {
            return Err(self.unspellable(target, format!("not a {namespace:?} name")));
        }
        for part in &target.path {
            if part.occurrence != 0 {
                return Err(self.unspellable(target, "source cannot select a nonzero occurrence"));
            }
            if !is_name(&part.name, cancel)? {
                return Err(self.unspellable(target, format!("invalid name {:?}", part.name)));
            }
        }
        let owner = &target.module;
        let name = target
            .path
            .iter()
            .map(|part| part.name.as_str())
            .collect::<Vec<_>>()
            .join("::");
        let module = if owner == self.owner {
            "self".to_owned()
        } else {
            let root = if owner.package == self.owner.package {
                "crate"
            } else if let Some((name, _)) = self
                .dependencies
                .iter()
                .find(|(_, target)| **target == owner.package)
            {
                name.as_str()
            } else if let Some(core) = resource(owner)
                && !self.dependencies.contains_key(core.package_alias)
            {
                core.package_alias
            } else {
                return Err(self.unspellable(
                    target,
                    "importing package has no dependency name for target",
                ));
            };
            let mut module = root.to_owned();
            for segment in &owner.path {
                if !is_name(segment, cancel)? {
                    return Err(
                        self.unspellable(target, format!("invalid module segment {segment:?}"))
                    );
                }
                module.push_str("::");
                module.push_str(segment);
            }
            module
        };
        Ok((module, name))
    }

    fn remember(
        &self,
        spelling: &str,
        namespace: NameNamespace,
        target: &DefinitionPath,
    ) -> Result<(), DeclarationError> {
        match self
            .state
            .borrow_mut()
            .references
            .entry((spelling.to_owned(), namespace))
        {
            Entry::Vacant(entry) => {
                entry.insert(target.clone());
            }
            Entry::Occupied(entry) if entry.get() != target => {
                return Err(self.unspellable(
                    target,
                    format!(
                        "ambiguous source spelling {:?} also denotes {:?}",
                        entry.key().0,
                        entry.get()
                    ),
                ));
            }
            Entry::Occupied(_) => {}
        }
        Ok(())
    }

    fn unspellable(&self, target: &DefinitionPath, reason: impl Display) -> DeclarationError {
        DeclarationError(format!(
            "{}: cannot export reference to {target:?}: {reason}",
            self.owner
        ))
    }
}

struct ExportScope<'a> {
    importer: &'a DefinitionMetadata<ModuleDecl>,
    owners: &'a BTreeMap<ModuleIdentity, Arc<DefinitionMetadata<ModuleDecl>>>,
    bundled: BTreeMap<ModuleIdentity, Option<BundledNames>>,
    cancel: &'a CancellationToken,
}

struct DirectBinding {
    id: DefinitionId,
    public: bool,
}

impl<'a> ExportScope<'a> {
    fn metadata(&self, owner: &ModuleIdentity) -> Option<&'a DefinitionMetadata<ModuleDecl>> {
        self.owners.get(owner).map(Arc::as_ref)
    }

    fn bindings(
        &mut self,
        target: &DefinitionPath,
        namespace: NameNamespace,
        alias: &str,
    ) -> Result<PerNamespace<Option<DefinitionPath>>, DeclarationError> {
        let owner = &target.module;
        let mut bindings = PerNamespace::default();
        let [first, ..] = target.path.as_slice() else {
            return Err(DeclarationError(format!(
                "{owner}: missing pub use leaf for {alias:?}"
            )));
        };
        self.check_module_path(owner, &first.name)?;
        let metadata = self.metadata(owner);
        match target.path.as_slice() {
            [item] if let Some(metadata) = metadata => {
                for ns in NameNamespace::ALL {
                    bindings[ns] = self.binding(metadata, &item.name, ns)?;
                }
            }
            [parent, variant]
                if parent.kind == DefinitionKind::Enum
                    && variant.kind == DefinitionKind::Variant =>
            {
                bindings[NameNamespace::Value] = match metadata {
                    Some(metadata) => self.variant(metadata, &parent.name, &variant.name)?,
                    // A qualified enum member has no opposite type slot. The consumer
                    // still checks the existence and visibility of an unprovided enum.
                    None => Some(target.clone()),
                };
            }
            [item] if namespace == NameNamespace::Type => {
                let names = match self.bundled.entry(owner.clone()) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => entry.insert(bundled_names(owner, self.cancel)?),
                };
                if names
                    .as_ref()
                    .is_some_and(|names| names.is_type_only(&item.name, item.kind))
                {
                    bindings[namespace] = Some(target.clone());
                } else {
                    return Err(self.insufficient(target, namespace, alias));
                }
            }
            [_] => return Err(self.insufficient(target, namespace, alias)),
            _ => {
                return Err(DeclarationError(format!(
                    "{owner}: unsupported pub use path to {target:?} as {alias:?}"
                )));
            }
        }
        Ok(bindings)
    }

    fn insufficient(
        &self,
        target: &DefinitionPath,
        namespace: NameNamespace,
        alias: &str,
    ) -> DeclarationError {
        DeclarationError(format!(
            "{}: insufficient namespace information for pub use as {alias:?} ({namespace:?}) to {target:?}; an ordinary leaf can bind both namespaces",
            self.importer.records().identity
        ))
    }

    fn check_module_path(
        &self,
        owner: &ModuleIdentity,
        name: &str,
    ) -> Result<(), DeclarationError> {
        let mut prefix = ModuleIdentity {
            package: owner.package.clone(),
            path: Vec::new(),
        };
        for segment in &owner.path {
            check_cancel(self.cancel)?;
            if let Some(metadata) = self.metadata(&prefix) {
                for namespace in NameNamespace::ALL {
                    if metadata
                        .records()
                        .exports
                        .contains_key(&ExportName::new(namespace, segment))
                        || self.direct_binding(metadata, segment, namespace)?.is_some()
                    {
                        return Err(DeclarationError(format!(
                            "{owner}: module segment {segment:?} conflicts with a registered {namespace:?} binding in {prefix}"
                        )));
                    }
                }
            }
            prefix.path.push(segment.clone());
        }
        prefix.path.push(name.to_owned());
        let descends_from = |module: &ModuleIdentity| {
            module.package == owner.package && module.path.starts_with(&prefix.path)
        };
        if self
            .owners
            .range::<ModuleIdentity, _>((Included(&prefix), Unbounded))
            .next()
            .is_some_and(|(module, _)| descends_from(module))
            || descends_from(&self.importer.records().identity)
            || packaged_modules()
                .iter()
                .any(|source| descends_from(source.module_identity()))
        {
            return Err(DeclarationError(format!(
                "{owner}: pub use path segment {name:?} conflicts with a known module namespace at {prefix}"
            )));
        }
        Ok(())
    }

    fn binding(
        &self,
        metadata: &DefinitionMetadata<ModuleDecl>,
        name: &str,
        namespace: NameNamespace,
    ) -> Result<Option<DefinitionPath>, DeclarationError> {
        let module = metadata.records();
        let direct = self.direct_binding(metadata, name, namespace)?;
        let export = module.exports.get(&ExportName::new(namespace, name));
        match (direct, export) {
            (Some(_), Some(_)) => Err(ambiguous(&module.identity, name, namespace)),
            (Some(DirectBinding { public: false, .. }), None) => Err(DeclarationError(format!(
                "{}: {namespace:?} declaration {name:?} is private and cannot be re-exported",
                module.identity
            ))),
            (Some(binding), None) => Ok(Some(definition_path(metadata, binding.id)?)),
            (None, Some(&id)) => {
                let path = definition_path(metadata, id)?;
                if path
                    .path
                    .last()
                    .and_then(|part| NameNamespace::of_definition(part.kind))
                    != Some(namespace)
                {
                    return Err(DeclarationError(format!(
                        "{}: registered {namespace:?} re-export {name:?} targets the wrong namespace: {path:?}",
                        module.identity
                    )));
                }
                Ok(Some(path))
            }
            (None, None) => Ok(None),
        }
    }

    fn direct_binding(
        &self,
        metadata: &DefinitionMetadata<ModuleDecl>,
        name: &str,
        namespace: NameNamespace,
    ) -> Result<Option<DirectBinding>, DeclarationError> {
        let module = metadata.records();
        let definitions = metadata.definitions();
        let mut binding = None;
        let mut add = |id, public| {
            if binding.replace(DirectBinding { id, public }).is_some() {
                return Err(ambiguous(&module.identity, name, namespace));
            }
            Ok(())
        };
        match namespace {
            NameNamespace::Type => {
                for ty in &module.types {
                    check_cancel(self.cancel)?;
                    if ty.name == name {
                        add(
                            module.definition(ty.kind.definition_kind(), name, definitions)?,
                            true,
                        )?;
                    }
                }
                for item in &module.traits {
                    check_cancel(self.cancel)?;
                    if item.name == name {
                        add(
                            module.definition(DefinitionKind::Trait, name, definitions)?,
                            true,
                        )?;
                    }
                }
            }
            NameNamespace::Value => {
                for function in &module.functions {
                    check_cancel(self.cancel)?;
                    if function.name == name {
                        let id = module.definition(DefinitionKind::Function, name, definitions)?;
                        add(id, !module.private_functions.contains(&id))?;
                    }
                }
                for ty in &module.types {
                    check_cancel(self.cancel)?;
                    if ty.kind != TypeDefKind::Enum || !module.variant_exports.contains(&ty.name) {
                        continue;
                    }
                    for variant in &ty.variants {
                        check_cancel(self.cancel)?;
                        if variant.name == name {
                            let id =
                                module.definition(DefinitionKind::Enum, &ty.name, definitions)?;
                            add(ModuleDecl::variant_id(id, name, definitions)?, true)?;
                        }
                    }
                }
            }
        }
        Ok(binding)
    }

    fn variant(
        &self,
        metadata: &DefinitionMetadata<ModuleDecl>,
        enum_name: &str,
        name: &str,
    ) -> Result<Option<DefinitionPath>, DeclarationError> {
        let module = metadata.records();
        let Some(parent) = self.binding(metadata, enum_name, NameNamespace::Type)? else {
            return Ok(None);
        };
        if parent.module != module.identity
            || !matches!(parent.path.as_slice(), [part] if part.kind == DefinitionKind::Enum)
        {
            return Ok(None);
        }
        let mut found = None;
        for ty in &module.types {
            check_cancel(self.cancel)?;
            if ty.name == enum_name && ty.kind == TypeDefKind::Enum {
                for variant in &ty.variants {
                    check_cancel(self.cancel)?;
                    if variant.name == name {
                        let definitions = metadata.definitions();
                        let id = module.definition(DefinitionKind::Enum, enum_name, definitions)?;
                        let path = definition_path(
                            metadata,
                            ModuleDecl::variant_id(id, name, definitions)?,
                        )?;
                        if found.replace(path).is_some() {
                            return Err(ambiguous(&module.identity, name, NameNamespace::Value));
                        }
                    }
                }
            }
        }
        Ok(found)
    }
}

fn definition_path(
    metadata: &DefinitionMetadata<ModuleDecl>,
    id: DefinitionId,
) -> Result<DefinitionPath, DeclarationError> {
    metadata
        .definitions()
        .resolve(id)
        .map(|view| view.to_path())
        .map_err(|error| DeclarationError(error.to_string()))
}

fn ambiguous(owner: &ModuleIdentity, name: &str, namespace: NameNamespace) -> DeclarationError {
    DeclarationError(format!(
        "{owner}: ambiguous registered {namespace:?} binding {name:?}"
    ))
}

fn is_name(name: &str, cancel: &CancellationToken) -> Result<bool, DeclarationError> {
    legal_name(name, cancel).map_err(cancelled)
}

fn cancelled(_: Cancelled) -> DeclarationError {
    DeclarationError("native declaration rendering cancelled".into())
}

/// A conservative proof for authored bundled core, the only external declaration
/// surface shipped with HIR. A matching import leaf (or any glob) is not proof of
/// absence. Do not attempt to reconstruct a foreign module from an interned prefix.
struct BundledNames {
    types: BTreeMap<String, DefinitionKind>,
    other: BTreeSet<String>,
    glob: bool,
}

impl BundledNames {
    fn is_type_only(&self, name: &str, kind: DefinitionKind) -> bool {
        !self.glob && !self.other.contains(name) && self.types.get(name) == Some(&kind)
    }
}

fn bundled_names(
    owner: &ModuleIdentity,
    cancel: &CancellationToken,
) -> Result<Option<BundledNames>, DeclarationError> {
    let Some(source) = packaged_modules()
        .iter()
        .find(|file| file.module_identity() == owner)
    else {
        return Ok(None);
    };
    let parsed = parse(source, ParseOptions::default(), cancel).map_err(cancelled)?;
    if !parsed.diagnostics().is_empty() {
        return Ok(None);
    }
    let lowered = lower_module_controlled(Arc::clone(source), &parsed.module(), cancel);
    check_cancel(cancel)?;
    let module = &lowered.module;
    let mut types = BTreeMap::new();
    let mut other = BTreeSet::new();
    for item in &module.items {
        check_cancel(cancel)?;
        let (name, kind) = match *item {
            Item::Struct(id) => (&module.structs[id.index()].name, DefinitionKind::Struct),
            Item::NativeType(id) => {
                let item = &module.native_types[id.index()];
                let kind = if item.is_host {
                    DefinitionKind::Struct
                } else {
                    DefinitionKind::AssociatedType
                };
                (&item.name, kind)
            }
            Item::Enum(id) => (&module.enums[id.index()].name, DefinitionKind::Enum),
            Item::Trait(id) => (&module.traits[id.index()].name, DefinitionKind::Trait),
            Item::Function(id) => (&module.functions[id.index()].name, DefinitionKind::Function),
            Item::Const(id) => (&module.consts[id.index()].name, DefinitionKind::Const),
            Item::Static(id) => (&module.statics[id.index()].name, DefinitionKind::Static),
            Item::TypeAlias(id) => (
                &module.type_aliases[id.index()].name,
                DefinitionKind::TypeAlias,
            ),
            Item::Module(id) => (&module.modules[id.index()].name, DefinitionKind::Module),
            Item::Impl(_) => continue,
        };
        if !matches!(
            kind,
            DefinitionKind::Struct
                | DefinitionKind::Enum
                | DefinitionKind::Trait
                | DefinitionKind::AssociatedType
        ) || types.insert(name.clone(), kind).is_some()
        {
            other.insert(name.clone());
        }
    }
    let mut glob = false;
    for import in &module.imports {
        check_cancel(cancel)?;
        if let Some(name) = import.local_name() {
            other.insert(name.to_owned());
        } else {
            glob = true;
        }
    }
    Ok(Some(BundledNames { types, other, glob }))
}
