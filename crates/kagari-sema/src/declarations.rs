//! Declaration and binding identities owned by one semantic analysis.

use kagari_types::{
    language::role::LangRole,
    names::NameNamespace,
    ty::{GenericParam, Ty, TyKind},
};

use crate::{
    language::types::TypeConstructor,
    resolver::resolved::{ResolvedName, ResolvedNames, project_name},
    typed_imports::types::{ImportedTypes, aliases::resolved_alias},
    types::NamedGenericParam,
};
#[cfg(test)]
use kagari_base::identity::ModuleIdentity;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, definition::DefinitionId, references::DefinitionReferenceError},
    span::Span,
};
use kagari_hir::{
    collections::HashMap,
    hir::{
        ids::{BodyOwner, FieldId, GenericParamId, ImplId, NativeTypeId, TypeRefId, VariantId},
        path::PathNames,
        ty::TypeKind,
    },
    imports::{
        NamespaceId, SourceItem, SourceUnit,
        catalog::{LookupContext, LookupResult, NamespaceCatalog},
        declared::{DeriveRequest, SourceDeclarationId, SourceDeclarations, SourceKey},
        scope::{DeclarationNames, NameTable},
    },
    lower::LoweredModule,
};
use kagari_source::identity::FileSpan;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

static NEXT_ANALYSIS: AtomicU64 = AtomicU64::new(1);

/// Distinguishes analyses even when they use the same text revision with different inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AnalysisId(u64);

/// Analysis-qualified identity of a parameter or local binding for navigation.
///
/// Combines an analysis identity, a named owning-body definition and the resolved
/// local slot. Equal source text/slot numbers in another analysis do not identify
/// the same binding. Unlike a portable definition path, this is snapshot-local.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BindingId {
    /// Analysis instance that owns the binding record.
    pub analysis: AnalysisId,
    /// Named definition identity of the owning function or constant.
    pub body: DefinitionId,
    /// Parameter/local resolver handle qualified by the enclosing analysis/body.
    slot: ResolvedName,
}

/// Semantic declaration identity, distinguishing nominal definitions, binders and body locals.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DeclarationId {
    /// Canonical identity of a named definition.
    Definition(DefinitionId),
    /// A binder identified by its declaring owner and ordinal, not spelling.
    GenericParameter {
        /// Definition that declares this generic parameter.
        owner: DefinitionId,
        /// Zero-based parameter position within that owner.
        position: usize,
    },
    /// A parameter/local binding valid only in its owning analysis.
    Binding(BindingId),
}

/// Semantic identity and authoritative attribution for one declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declaration {
    /// Named definition, generic binder or analysis-local binding identity.
    pub id: DeclarationId,
    /// Display spelling; identity is carried separately.
    pub name: String,
    /// Exact source coordinates in the owning revision, including exported declaration sources.
    pub origin: FileSpan,
}

impl Declaration {
    /// Returns the exact authored navigation destination.
    pub fn source_location(&self) -> Option<FileSpan> {
        Some(self.origin)
    }

    /// Returns the declaration range used by diagnostics.
    pub(crate) fn diagnostic_span(&self) -> Span {
        self.origin.range
    }
}

/// Declaration identities and source sites collected before and during body analysis.
///
/// ```text
/// resolved local/member handle -> targets -> Declaration { id, name, origin }
/// DeclarationId               -> identities -> local/member handle -> targets
/// generic parameter           -> owner definition + ordinal
/// parameter/local binding     -> AnalysisId + named body definition + local slot
/// ```
///
/// Body analysis shares the prepared module declarations and gives newly resolved
/// parameters and locals their own analysis identity.
#[derive(Debug, Clone)]
pub struct Declarations {
    module: Arc<ModuleDecls>,
    body: BodyBindings,
}

#[derive(Debug)]
struct ModuleDecls {
    /// Validated language-role identities used by ordinary syntax and protocol checking.
    language_items: BTreeMap<LangRole, DefinitionId>,
    /// Type/variant projections selected by this module's resolved imports.
    imported_types: ImportedTypes,
    names: Arc<NameTable>,
    catalog: Arc<NamespaceCatalog>,
    source: Option<Arc<AuthoredDeclarations>>,
    /// Per impl, map each implicit placement back to its authored trait method.
    implicit_methods: HashMap<DefinitionId, HashMap<DefinitionId, DefinitionId>>,
}

#[derive(Debug, Clone)]
struct BodyBindings {
    analysis: AnalysisId,
    /// `None` before body binding; `Some` also marks a body pass with no locals.
    records: Option<Arc<HashMap<ResolvedName, Declaration>>>,
}

#[derive(Debug)]
pub(crate) struct AuthoredDeclarations {
    inventory: Arc<SourceDeclarations>,
    projected: HashMap<SourceKey, Declaration>,
}

impl AuthoredDeclarations {
    fn new(
        inventory: Arc<SourceDeclarations>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let projected = inventory
            .records()
            .map(|(key, record)| {
                cancel.check()?;
                let id = match &record.id {
                    SourceDeclarationId::Definition(id) => DeclarationId::Definition(id.clone()),
                    SourceDeclarationId::GenericParameter { owner, position } => {
                        DeclarationId::GenericParameter {
                            owner: owner.clone(),
                            position: *position,
                        }
                    }
                };
                Ok((
                    key,
                    Declaration {
                        id,
                        name: record.name.clone(),
                        origin: record.origin,
                    },
                ))
            })
            .collect::<Result<_, Cancelled>>()?;
        Ok(Self {
            inventory,
            projected,
        })
    }

    fn get(&self, key: SourceKey) -> Option<&Declaration> {
        self.projected.get(&key)
    }
}

impl Declarations {
    pub(crate) fn authored(&self) -> Option<Arc<AuthoredDeclarations>> {
        self.module.source.clone()
    }

    pub(crate) fn new(
        names: &DeclarationNames,
        lowered: &LoweredModule,
        authored: Option<Arc<AuthoredDeclarations>>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        cancel.check()?;
        let analysis = next_analysis();
        let source = names
            .catalog
            .unit_for_lowering(lowered)
            .and_then(|unit| names.catalog.source_declarations(&unit).cloned())
            .map(|inventory| match authored {
                Some(old) if Arc::ptr_eq(&old.inventory, &inventory) => Ok(old),
                _ => AuthoredDeclarations::new(inventory, cancel).map(Arc::new),
            })
            .transpose()?;
        Ok(Self {
            module: Arc::new(ModuleDecls {
                language_items: BTreeMap::new(),
                imported_types: Default::default(),
                names: names.items.clone(),
                catalog: names.catalog.clone(),
                source,
                implicit_methods: HashMap::default(),
            }),
            body: BodyBindings {
                analysis,
                records: None,
            },
        })
    }

    /// Prepares a module snapshot with a new import projection, leaving its header unchanged.
    pub(crate) fn with_imported_types(&self, imported_types: ImportedTypes) -> Self {
        self.bind(
            self.module.names.clone(),
            self.module.catalog.clone(),
            self.authored(),
            imported_types,
        )
    }

    /// Rebind a verified unchanged inventory to current names and sites.
    pub(crate) fn reproject(
        &self,
        names: &DeclarationNames,
        source: Option<Arc<AuthoredDeclarations>>,
        imported_types: ImportedTypes,
    ) -> Self {
        let mut result = self.bind(
            names.items.clone(),
            names.catalog.clone(),
            source,
            imported_types,
        );
        result.body.analysis = next_analysis();
        result
    }

    fn bind(
        &self,
        names: Arc<NameTable>,
        catalog: Arc<NamespaceCatalog>,
        source: Option<Arc<AuthoredDeclarations>>,
        imported_types: ImportedTypes,
    ) -> Self {
        assert!(
            self.body.records.is_none(),
            "cannot change imports after body binding"
        );
        let module = &self.module;
        Self {
            module: Arc::new(ModuleDecls {
                language_items: module.language_items.clone(),
                imported_types,
                names,
                catalog,
                source,
                implicit_methods: module.implicit_methods.clone(),
            }),
            body: BodyBindings {
                analysis: self.body.analysis,
                records: None,
            },
        }
    }

    pub(crate) fn set_language_items(&mut self, items: BTreeMap<LangRole, DefinitionId>) {
        self.module_draft().language_items = items;
    }

    fn module_draft(&mut self) -> &mut ModuleDecls {
        assert!(
            self.body.records.is_none(),
            "cannot register declarations after body binding"
        );
        Arc::get_mut(&mut self.module).expect("declaration registration requires a unique draft")
    }
}

fn next_analysis() -> AnalysisId {
    AnalysisId(
        NEXT_ANALYSIS
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .expect("analysis identity exhausted"),
    )
}

impl Declarations {
    /// Reuse already bound lexical slots only when the exact lowering and
    /// resolution inputs are unchanged. Install the new declaration catalog.
    pub(crate) fn retained_bindings(&self, earlier: &Self) -> Self {
        Self {
            module: self.module.clone(),
            body: earlier.body.clone(),
        }
    }

    /// Shares prepared module declarations and assigns a fresh identity to resolved bindings.
    pub(crate) fn with_bindings(
        &self,
        lowered: &LoweredModule,
        names: &ResolvedNames,
        cancel: &CancellationToken,
    ) -> Self {
        // Cached named declarations do not extend the lifetime of local handles.
        // Invalid source identities remain available to recovery queries, but
        // their declaration diagnostic prevents executable adoption.
        if !lowered.source.module_identity().within_path_limit() {
            return Self {
                module: self.module.clone(),
                body: BodyBindings {
                    analysis: self.body.analysis,
                    records: Some(Arc::default()),
                },
            };
        }
        let analysis = next_analysis();
        let mut records = HashMap::default();
        for binding in names.bindings() {
            if cancel.check().is_err() {
                break;
            }
            let owner = match binding.owner {
                BodyOwner::Function(id) => ResolvedName::Function(id),
                BodyOwner::Const(id) => ResolvedName::Const(id),
                BodyOwner::Static(id) => ResolvedName::Static(id),
            };
            let body = self
                .definition(owner)
                .expect("body owner is a definition")
                .clone();
            let range = match binding.resolved {
                ResolvedName::Param(id) => lowered.module.parameter_site(id).name_or_full(),
                ResolvedName::Local(id) => lowered.module.nodes.local_span(id),
                ResolvedName::Function(_) | ResolvedName::Static(_) => continue,
                _ => unreachable!("directory binds parameters, locals and named declarations"),
            };
            records.insert(
                binding.resolved.clone(),
                Declaration {
                    id: DeclarationId::Binding(BindingId {
                        analysis,
                        body,
                        slot: binding.resolved.clone(),
                    }),
                    name: binding.name.clone(),
                    origin: lowered
                        .source
                        .span(range)
                        .expect("binding site belongs to its source"),
                },
            );
        }
        Self {
            module: self.module.clone(),
            body: BodyBindings {
                analysis,
                records: Some(Arc::new(records)),
            },
        }
    }
}

#[cfg(test)]
mod tests;

impl Declarations {
    /// Canonical identity of this exact source module, when representable.
    pub fn root(&self) -> Option<&DefinitionId> {
        Some(self.module.source.as_ref()?.inventory.root())
    }

    pub(crate) fn member(
        &self,
        owner: &DefinitionId,
        kind: DefinitionKind,
        name: &str,
        occurrence: u32,
    ) -> Option<&DefinitionId> {
        if let Some(source) = &self.module.source
            && source.inventory.root().module() == owner.module()
        {
            return source.inventory.member(owner, kind, name, occurrence);
        }
        self.module.catalog.member(owner, kind, name, occurrence)
    }

    pub(crate) fn register_implicit_method(
        &mut self,
        owner: &DefinitionId,
        method: &DefinitionId,
    ) -> Result<(), DefinitionReferenceError> {
        let name = method
            .name()
            .ok_or(DefinitionReferenceError::InvalidContract)?;
        let occurrence = method
            .occurrence()
            .ok_or(DefinitionReferenceError::InvalidContract)?;
        if self
            .member(owner, DefinitionKind::Method, name, occurrence)
            .is_none()
        {
            let placements = self
                .module_draft()
                .implicit_methods
                .entry(owner.clone())
                .or_default();
            let placement = owner
                .child(DefinitionKind::Method, name, occurrence)
                .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
            placements.insert(placement, method.clone());
        }
        Ok(())
    }

    pub(crate) fn implicit_methods<'a>(
        &'a self,
        owner: &DefinitionId,
    ) -> impl Iterator<Item = (DefinitionId, DefinitionId)> + 'a {
        self.module
            .implicit_methods
            .get(owner)
            .into_iter()
            .flat_map(|methods| {
                methods
                    .iter()
                    .map(|(placement, method)| (method.clone(), placement.clone()))
            })
    }

    /// Recover the canonical impl and trait method for an implicit placement.
    pub(crate) fn implicit_slot(
        &self,
        target: &DefinitionId,
    ) -> Option<(&DefinitionId, &DefinitionId)> {
        let (owner, methods) = self
            .module
            .implicit_methods
            .get_key_value(target.parent()?)?;
        Some((owner, methods.get(target)?))
    }

    pub(crate) fn owns_definition(&self, id: &DefinitionId) -> bool {
        let Some(source) = &self.module.source else {
            return false;
        };
        if source.inventory.root().module() != id.module() {
            return false;
        }
        if id.is_root() {
            return true;
        }
        let (Some(owner), Some(kind), Some(name), Some(occurrence)) =
            (id.parent(), id.kind(), id.name(), id.occurrence())
        else {
            return false;
        };
        source
            .inventory
            .member(owner, kind, name, occurrence)
            .is_some()
            || self.implicit_slot(id).is_some()
    }

    pub(crate) fn native_type(&self, id: NativeTypeId) -> Option<TypeConstructor> {
        let declaration = self.definition(ResolvedName::NativeType(id))?;
        TypeConstructor::declaration(declaration.clone(), self.parameters_of(declaration).len())
    }

    /// Whether anonymous implementations were realigned to a live predecessor.
    /// An export for an independent restart must use fresh source order.
    pub fn reordered_impls(&self) -> bool {
        self.module
            .source
            .as_ref()
            .is_some_and(|s| s.inventory.reordered_impls())
    }

    /// All anonymous impls in authored and then canonical request order.
    pub(crate) fn implementation_ids(&self) -> &[DefinitionId] {
        self.module
            .source
            .as_ref()
            .map_or(&[], |s| s.inventory.implementation_ids())
    }

    /// Generated implementations and their sites in canonical owner and protocol order.
    pub fn derived_impls(&self) -> impl Iterator<Item = (&DefinitionId, &DeriveRequest)> {
        self.module
            .source
            .iter()
            .flat_map(|s| s.inventory.derived_impls())
    }

    /// Restrict the canonical request sequence to one local receiver.
    pub fn derived_impls_for<'a>(
        &'a self,
        receiver: &'a DefinitionId,
    ) -> impl Iterator<Item = (&'a DefinitionId, &'a DeriveRequest)> {
        self.module
            .source
            .iter()
            .flat_map(move |s| s.inventory.derived_impls_for(receiver))
    }

    /// Finds the request for a local generated implementation identity.
    pub fn derived_impl(&self, owner: &DefinitionId) -> Option<&DeriveRequest> {
        self.module.source.as_ref()?.inventory.derived_impl(owner)
    }

    /// Maps a stable installed implementation to its current authored slot.
    pub fn impl_target(&self, owner: &DefinitionId) -> Option<ImplId> {
        self.module.source.as_ref()?.inventory.impl_target(owner)
    }

    /// Borrows the semantic identity assigned to a local implementation block.
    pub fn impl_identity(&self, id: ImplId) -> Option<&DefinitionId> {
        self.module.source.as_ref()?.inventory.impl_identity(id)
    }

    pub(crate) fn resolve_type_path(&self, path: PathNames<'_>) -> Option<ResolvedName> {
        self.lookup_type_path(path, &CancellationToken::default())
            .ok()
            .flatten()
    }

    fn lookup_type_path(
        &self,
        path: PathNames<'_>,
        cancel: &CancellationToken,
    ) -> Result<Option<ResolvedName>, Cancelled> {
        let module = &self.module;
        let result =
            module
                .catalog
                .lookup_path(&module.names, path, NameNamespace::Type, cancel)?;
        Ok(result
            .hit()
            .and_then(|hit| project_name(&module.catalog, &hit.target, module.names.source_unit())))
    }

    /// Selects a script struct through ordinary type path resolution, including aliases.
    /// Native and Host declarations are not script struct constructors.
    pub fn struct_definition(
        &self,
        path: PathNames<'_>,
        cancel: &CancellationToken,
    ) -> Result<Option<&DefinitionId>, Cancelled> {
        let Some(name) = self.lookup_type_path(path, cancel)? else {
            return Ok(None);
        };
        let definition = (|| {
            if matches!(name, ResolvedName::Struct(_)) {
                return self.definition(name);
            }
            let ty = if let Some((_, alias)) = resolved_alias(self, &name) {
                &alias.target
            } else {
                &self.imported_types().resolved(&name)?.ty
            };
            let (TyKind::Struct(nominal) | TyKind::ValueStruct(nominal)) = ty.kind() else {
                return None;
            };
            Some(&nominal.declaration)
        })();
        cancel.check()?;
        Ok(definition)
    }

    pub(crate) fn source_unit(&self, lowered: &LoweredModule) -> Option<SourceUnit> {
        let module = &self.module;
        module
            .names
            .source_unit()
            .cloned()
            .filter(|unit| unit.matches(lowered, &module.catalog))
    }

    /// Distinguish denied access from a missing or malformed written trait path.
    pub(crate) fn trait_path_inaccessible(
        &self,
        kind: TypeKind<'_>,
        cancel: &CancellationToken,
    ) -> bool {
        let Some(path) = kind.path() else {
            return false;
        };
        matches!(
            self.module
                .catalog
                .lookup_path(&self.module.names, path, NameNamespace::Type, cancel),
            Ok(LookupResult::Inaccessible(_))
        )
    }

    #[cfg(test)]
    pub(crate) fn top_level(
        &self,
        module: &ModuleIdentity,
        kind: DefinitionKind,
        name: &str,
    ) -> Option<&DefinitionId> {
        let catalog = &self.module.catalog;
        let unit = catalog.source_unit(module)?;
        let declarations = catalog.source_declarations(&unit)?;
        declarations.member(declarations.root(), kind, name, 0)
    }

    #[cfg(test)]
    pub(crate) fn source_root(&self, module: &ModuleIdentity) -> Option<&DefinitionId> {
        let catalog = &self.module.catalog;
        let unit = catalog.source_unit(module)?;
        Some(catalog.source_declarations(&unit)?.root())
    }

    pub(crate) fn canonical_source_name(&self, name: &DefinitionId) -> Option<&DefinitionId> {
        self.module.catalog.named_definition(name)
    }

    /// Resolve an implicit Native type from an actual public declaration in this request.
    pub(crate) fn language_native(
        &self,
        name: &DefinitionId,
        cancel: &CancellationToken,
    ) -> Option<DefinitionId> {
        let catalog = &self.module.catalog;
        catalog.language_native_source(name, cancel).ok()??;
        catalog.named_definition(name).cloned()
    }

    /// Check a type identity supplied by portable Native evidence against this source scope.
    pub(crate) fn resolve_definition(
        &self,
        declaration: &DefinitionId,
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Result<Option<ResolvedName>, Cancelled> {
        cancel.check()?;
        let catalog = &self.module.catalog;
        let Some(unit) = self.module.names.source_unit() else {
            return Ok(None);
        };
        if catalog.module_for_unit(unit) == Some(declaration.module()) {
            let Some(name) = declaration.name() else {
                return Ok(None);
            };
            let hit = catalog.lookup_member(
                &LookupContext::new(unit),
                &NamespaceId::Module(*unit),
                name,
                namespace,
                cancel,
            )?;
            return Ok(hit.hit().and_then(|hit| {
                let resolved = project_name(catalog, &hit.target, Some(unit))?;
                (self.definition(resolved.clone()) == Some(declaration)).then_some(resolved)
            }));
        }
        if namespace != NameNamespace::Type {
            return Ok(None);
        }
        // A supplied identity has no source spelling or resolved origin. Check
        // actual reachability, including public re-exports of otherwise hidden
        // types. The canonical type surface alone supplies no access authority.
        if self.imported_types().by_declaration(declaration).is_none() {
            return Ok(None);
        }
        Ok(catalog
            .any_exposed_type_definition(&self.module.names, |id| id == declaration, cancel)?
            .then(|| ResolvedName::Definition(declaration.clone())))
    }

    pub(crate) fn resolved_variant(&self, name: &ResolvedName) -> Option<&Declaration> {
        let ResolvedName::Definition(id) = name else {
            return None;
        };
        if id.kind() != Some(DefinitionKind::Variant) {
            return None;
        }
        self.get(&DeclarationId::Definition(id.clone()))
            .or_else(|| self.imported_types().variant(id))
    }

    /// Borrow an associated type header by its retained source type-name handle.
    pub fn associated_type(&self, name: TypeRefId) -> Option<&Declaration> {
        self.module
            .source
            .as_ref()?
            .get(SourceKey::AssociatedType(name))
    }

    /// Borrow an associated constant header, including a required member without an initializer.
    pub fn associated_const(&self, name: TypeRefId) -> Option<&Declaration> {
        self.module
            .source
            .as_ref()?
            .get(SourceKey::AssociatedConst(name))
    }

    /// Finds a local enum variant declaration by its arena/owner/slot ID.
    pub fn variant(&self, id: VariantId) -> Option<&Declaration> {
        self.module
            .source
            .as_ref()?
            .get(SourceKey::Item(SourceItem::Variant(id)))
    }

    /// Borrows canonical foreign type/variant declaration projections.
    pub fn imported_types(&self) -> &ImportedTypes {
        &self.module.imported_types
    }

    pub(crate) fn language_items(&self) -> &BTreeMap<LangRole, DefinitionId> {
        &self.module.language_items
    }

    pub(crate) fn names(&self) -> &NameTable {
        &self.module.names
    }

    /// Resolves a selected name to its canonical definition ID.
    pub fn definition(&self, name: ResolvedName) -> Option<&DefinitionId> {
        match &self.target(name)?.id {
            DeclarationId::Definition(id) => Some(id),
            _ => None,
        }
    }

    /// Finds a local name target for a definition identity; field/member-only keys return `None`.
    pub fn definition_target(&self, id: &DefinitionId) -> Option<ResolvedName> {
        let source = self.module.source.as_ref()?;
        match source
            .inventory
            .key(&SourceDeclarationId::Definition(id.clone()))?
        {
            SourceKey::Item(item) => ResolvedName::from_source_item(item),
            SourceKey::Module(id) => Some(ResolvedName::Module(id)),
            _ => None,
        }
    }

    pub(crate) fn generic_type(&self, id: GenericParamId) -> Option<NamedGenericParam> {
        let declaration = self.generic_parameter(id)?;
        let DeclarationId::GenericParameter { owner, position } = &declaration.id else {
            return None;
        };
        Some(NamedGenericParam {
            identity: GenericParam {
                owner: owner.into(),
                position: *position,
            },
            name: declaration.name.clone(),
        })
    }

    /// Looks up the spelling of an authored binder in these declaration headers.
    pub fn binder_name(&self, parameter: &GenericParam) -> Option<&str> {
        let owner = parameter.owner.authored()?;
        self.get(&DeclarationId::GenericParameter {
            owner: owner.clone(),
            position: parameter.position,
        })
        .map(|declaration| declaration.name.as_str())
    }

    /// Formats a semantic type using binder names from these source headers.
    pub fn display_type(&self, ty: &Ty) -> String {
        ty.display_with(&|parameter| self.binder_name(parameter))
    }

    /// Returns the instance identity used to prevent cross-analysis binding lookup.
    pub fn analysis_id(&self) -> AnalysisId {
        self.body.analysis
    }

    /// Authored parameter names in declaration order, excluding inherited binders.
    pub fn parameter_names<'a>(&'a self, owner: &'a DefinitionId) -> impl Iterator<Item = &'a str> {
        // HIR assigns consecutive owner-local positions to authored and rebound binders.
        (0..).map_while(move |position| {
            self.get(&DeclarationId::GenericParameter {
                owner: owner.clone(),
                position,
            })
            .map(|declaration| declaration.name.as_str())
        })
    }

    /// Parameters declared by this owner, in declaration order. Inherited method
    /// binders keep their original owner and are not included here.
    pub fn parameters_of(&self, owner: &DefinitionId) -> Vec<NamedGenericParam> {
        self.parameter_names(owner)
            .enumerate()
            .map(|(position, name)| NamedGenericParam {
                identity: GenericParam {
                    owner: owner.into(),
                    position,
                },
                name: name.to_owned(),
            })
            .collect()
    }

    /// Finds metadata for a resolved name, including local/imported constructors.
    pub fn target(&self, name: ResolvedName) -> Option<&Declaration> {
        match name {
            ResolvedName::Definition(_) => self.resolved_variant(&name),
            ResolvedName::UnitConstructor(id) => self
                .get(&DeclarationId::Definition(id.clone()))
                .or_else(|| {
                    self.imported_types()
                        .by_declaration(&id)
                        .map(|ty| &ty.declaration)
                }),
            ResolvedName::Local(_) | ResolvedName::Param(_) => {
                self.body.records.as_ref()?.get(&name)
            }
            _ => self.module.source.as_ref()?.get(name.source_key()?),
        }
    }

    /// Finds a local struct field declaration, or `None` if not recorded.
    pub fn field(&self, field: FieldId) -> Option<&Declaration> {
        self.module.source.as_ref()?.get(SourceKey::Field(field))
    }

    /// Finds the declaration-site record for a local generic-parameter handle.
    pub fn generic_parameter(&self, id: GenericParamId) -> Option<&Declaration> {
        self.module
            .source
            .as_ref()?
            .get(SourceKey::GenericParameter(id))
    }

    /// A binding from another analysis is rejected, even if its arena slot coincides.
    pub fn get(&self, id: &DeclarationId) -> Option<&Declaration> {
        let source_id = match id {
            DeclarationId::Binding(binding) => {
                return self
                    .body
                    .records
                    .as_ref()?
                    .get(&binding.slot)
                    .filter(|record| &record.id == id);
            }
            DeclarationId::Definition(id) => SourceDeclarationId::Definition(id.clone()),
            DeclarationId::GenericParameter { owner, position } => {
                SourceDeclarationId::GenericParameter {
                    owner: owner.clone(),
                    position: *position,
                }
            }
        };
        let source = self.module.source.as_ref()?;
        source.get(source.inventory.key(&source_id)?)
    }

    /// Visits stored declaration records in unspecified hash-map order.
    pub fn iter(&self) -> impl Iterator<Item = &Declaration> {
        self.module
            .source
            .iter()
            .flat_map(|source| source.projected.values())
            .chain(
                self.body
                    .records
                    .iter()
                    .flat_map(|records| records.values()),
            )
    }
}
