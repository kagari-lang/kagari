//! Declaration and binding identities owned by one semantic analysis.

use kagari_types::{
    language::role::LangRole,
    names::NameNamespace,
    ty::{GenericParam, Ty},
};

use crate::{
    language::types::TypeConstructor,
    resolver::resolved::{ResolvedName, ResolvedNames, project_name},
    typed_imports::types::ImportedTypes,
    types::NamedGenericParam,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{
        DefinitionKind, ModuleIdentity, definition::DefinitionId,
        references::DefinitionReferenceError,
    },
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
        declared::{DeclarationBudget, SourceDeclarationId, SourceDeclarations, SourceKey},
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
/// The source catalog shares authored names across analysis stages. `with_bindings`
/// adds parameters and locals under those existing body identities.
/// Import lookup tables are shared inputs, not copied into every declaration.
#[derive(Debug, Clone)]
pub struct Declarations {
    /// Validated language-role identities used by ordinary syntax and protocol checking.
    pub(crate) language_items: BTreeMap<LangRole, DefinitionId>,
    /// Type/variant projections selected by this module's resolved imports.
    pub(crate) imported_types: ImportedTypes,
    /// Module-level name table used to resolve declaration references.
    pub(crate) names: Arc<NameTable>,
    /// Shared access-checked namespace catalog.
    catalog: Arc<NamespaceCatalog>,
    analysis: AnalysisId,
    source: Option<Arc<AuthoredDeclarations>>,
    bindings: HashMap<ResolvedName, Declaration>,
    /// Omitted implementation methods declared by a resolved trait header.
    implicit_methods: HashMap<DefinitionId, HashMap<DefinitionId, DefinitionId>>,
}

#[derive(Debug)]
struct AuthoredDeclarations {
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
    pub(crate) fn new(
        names: &DeclarationNames,
        lowered: &LoweredModule,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        cancel.check()?;
        Ok(Self {
            language_items: BTreeMap::new(),
            imported_types: Default::default(),
            names: names.items.clone(),
            catalog: names.catalog.clone(),
            analysis: next_analysis(),
            source: names
                .catalog
                .unit_for_lowering(lowered)
                .and_then(|unit| names.catalog.source_declarations(&unit).cloned())
                .map(|inventory| AuthoredDeclarations::new(inventory, cancel))
                .transpose()?
                .map(Arc::new),
            bindings: HashMap::default(),
            implicit_methods: HashMap::default(),
        })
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
    /// Adds resolved parameter/local declarations using this analysis and the owning body's declaration identity.
    pub(crate) fn with_bindings(
        mut self,
        lowered: &LoweredModule,
        names: &ResolvedNames,
        cancel: &CancellationToken,
    ) -> Self {
        // Cached named declarations do not extend the lifetime of local handles.
        // Invalid source identities remain available to recovery queries, but
        // their declaration diagnostic prevents executable adoption.
        if !lowered.source.module_identity().within_path_limit() {
            return self;
        }
        self.analysis = next_analysis();
        self.bindings.clear();
        let analysis = self.analysis;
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
                ResolvedName::Function(_) => continue,
                _ => unreachable!("directory binds parameters, locals and local functions"),
            };
            self.bindings.insert(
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
        self
    }
}

#[cfg(test)]
mod tests;

impl Declarations {
    /// Canonical identity of this exact source module, when representable.
    pub fn root(&self) -> Option<&DefinitionId> {
        Some(self.source.as_ref()?.inventory.root())
    }

    pub(crate) fn member(
        &self,
        owner: &DefinitionId,
        kind: DefinitionKind,
        name: &str,
        occurrence: u32,
    ) -> Option<&DefinitionId> {
        if let Some(source) = &self.source
            && source.inventory.root().module() == owner.module()
        {
            return source.inventory.member(owner, kind, name, occurrence);
        }
        self.catalog.member(owner, kind, name, occurrence)
    }

    pub(crate) fn register_implicit_method(
        &mut self,
        owner: &DefinitionId,
        method: &DefinitionId,
        budget: &mut DeclarationBudget,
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
            let placements = self.implicit_methods.entry(owner.clone()).or_default();
            if placements.contains_key(method) {
                return Ok(());
            }
            budget.reserve()?;
            let placement = owner
                .child(DefinitionKind::Method, name, occurrence)
                .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
            placements.insert(method.clone(), placement);
        }
        Ok(())
    }

    pub(crate) fn implicit_methods<'a>(
        &'a self,
        owner: &DefinitionId,
    ) -> impl Iterator<Item = (DefinitionId, DefinitionId)> + 'a {
        self.implicit_methods
            .get(owner)
            .into_iter()
            .flat_map(|methods| {
                methods
                    .iter()
                    .map(|(method, placement)| (method.clone(), placement.clone()))
            })
    }

    pub(crate) fn owns_definition(&self, id: &DefinitionId) -> bool {
        let Some(source) = &self.source else {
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
            || self
                .implicit_methods
                .get(owner)
                .is_some_and(|methods| methods.values().any(|placement| placement == id))
    }

    pub(crate) fn native_type(&self, id: NativeTypeId) -> Option<TypeConstructor> {
        let declaration = self.definition(ResolvedName::NativeType(id))?;
        TypeConstructor::declaration(declaration.clone(), self.parameters_of(declaration).len())
    }

    /// Borrows the semantic identity assigned to a local implementation block.
    pub fn impl_identity(&self, id: ImplId) -> Option<&DefinitionId> {
        self.source.as_ref()?.inventory.impl_identity(id)
    }

    pub(crate) fn resolve_type_path(&self, path: PathNames<'_>) -> Option<ResolvedName> {
        let hit = self.catalog.resolve_path(
            &self.names,
            path,
            NameNamespace::Type,
            &Default::default(),
        )?;
        project_name(&self.catalog, &hit.target, self.names.source_unit())
    }

    pub(crate) fn source_unit(&self, lowered: &LoweredModule) -> Option<SourceUnit> {
        self.names
            .source_unit()
            .cloned()
            .filter(|unit| unit.matches(lowered, &self.catalog))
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
            self.catalog
                .lookup_path(&self.names, path, NameNamespace::Type, cancel),
            Ok(LookupResult::Inaccessible(_))
        )
    }

    pub(crate) fn top_level(
        &self,
        module: &ModuleIdentity,
        kind: DefinitionKind,
        name: &str,
    ) -> Option<&DefinitionId> {
        let unit = self.catalog.source_unit(module)?;
        let declarations = self.catalog.source_declarations(&unit)?;
        declarations.member(declarations.root(), kind, name, 0)
    }

    #[cfg(test)]
    pub(crate) fn source_root(&self, module: &ModuleIdentity) -> Option<&DefinitionId> {
        let unit = self.catalog.source_unit(module)?;
        Some(self.catalog.source_declarations(&unit)?.root())
    }

    pub(crate) fn canonical_source_name(&self, name: &DefinitionId) -> Option<&DefinitionId> {
        self.catalog.named_definition(name)
    }

    /// Resolve an implicit Native type from an actual public declaration in this request.
    pub(crate) fn language_native(
        &self,
        name: &DefinitionId,
        cancel: &CancellationToken,
    ) -> Option<DefinitionId> {
        self.catalog.language_native_source(name, cancel).ok()??;
        self.catalog.named_definition(name).cloned()
    }

    /// Check a type identity supplied by portable Native evidence against this source scope.
    pub(crate) fn resolve_definition(
        &self,
        declaration: &DefinitionId,
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Result<Option<ResolvedName>, Cancelled> {
        cancel.check()?;
        let Some(unit) = self.names.source_unit() else {
            return Ok(None);
        };
        if self.catalog.module_for_unit(unit) == Some(declaration.module()) {
            let Some(name) = declaration.name() else {
                return Ok(None);
            };
            let hit = self.catalog.lookup_member(
                &LookupContext::new(unit),
                &NamespaceId::Module(*unit),
                name,
                namespace,
                cancel,
            )?;
            return Ok(hit.hit().and_then(|hit| {
                let resolved = project_name(&self.catalog, &hit.target, Some(unit))?;
                (self.definition(resolved.clone()) == Some(declaration)).then_some(resolved)
            }));
        }
        if namespace != NameNamespace::Type {
            return Ok(None);
        }
        // Some nominal surfaces are retained only for transitive checking (e.g.
        // a supertrait). Only the normal, access-checked import projection counts.
        let resolved = self
            .imported_types
            .target(declaration)
            .map(|_| ResolvedName::Definition(declaration.clone()));
        cancel.check()?;
        Ok(resolved)
    }

    pub(crate) fn resolved_variant(&self, name: &ResolvedName) -> Option<&Declaration> {
        let ResolvedName::Definition(id) = name else {
            return None;
        };
        if id.kind() != Some(DefinitionKind::Variant) {
            return None;
        }
        self.get(&DeclarationId::Definition(id.clone()))
            .or_else(|| self.imported_types.variant(id))
    }

    /// Borrow an associated type header by its retained source type-name handle.
    pub fn associated_type(&self, name: TypeRefId) -> Option<&Declaration> {
        self.source.as_ref()?.get(SourceKey::AssociatedType(name))
    }

    /// Borrow an associated constant header, including a required member without an initializer.
    pub fn associated_const(&self, name: TypeRefId) -> Option<&Declaration> {
        self.source.as_ref()?.get(SourceKey::AssociatedConst(name))
    }

    /// Finds a local enum variant declaration by its arena/owner/slot ID.
    pub fn variant(&self, id: VariantId) -> Option<&Declaration> {
        self.source
            .as_ref()?
            .get(SourceKey::Item(SourceItem::Variant(id)))
    }

    /// Borrows canonical foreign type/variant declaration projections.
    pub fn imported_types(&self) -> &ImportedTypes {
        &self.imported_types
    }

    /// Returns the authored enclosing owner when a named local has an ambiguous sibling.
    pub fn ambiguous_local_owner(&self, name: ResolvedName) -> Option<&DefinitionId> {
        let id = self.definition(name)?;
        let owner = id.parent()?;
        if id.kind() != Some(DefinitionKind::Function)
            || !matches!(
                owner.kind(),
                Some(
                    DefinitionKind::Function
                        | DefinitionKind::Method
                        | DefinitionKind::Const
                        | DefinitionKind::Static
                )
            )
        {
            return None;
        }
        self.member(owner, DefinitionKind::Function, id.name()?, 1)?;
        Some(owner)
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
        let source = self.source.as_ref()?;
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
        self.analysis
    }

    /// Parameters declared by this owner, in declaration order. Inherited method
    /// binders keep their original owner and are not included here.
    pub fn parameters_of(&self, owner: &DefinitionId) -> Vec<NamedGenericParam> {
        let mut params = self
            .iter()
            .filter_map(|declaration| {
                let DeclarationId::GenericParameter {
                    owner: declared_owner,
                    position,
                } = &declaration.id
                else {
                    return None;
                };
                (declared_owner == owner).then(|| NamedGenericParam {
                    identity: GenericParam {
                        owner: declared_owner.into(),
                        position: *position,
                    },
                    name: declaration.name.clone(),
                })
            })
            .collect::<Vec<_>>();
        params.sort_by_key(|parameter| parameter.position);
        params
    }

    /// Finds declaration metadata for a resolved name, including eligible local/imported variants.
    pub fn target(&self, name: ResolvedName) -> Option<&Declaration> {
        if matches!(name, ResolvedName::Definition(_)) {
            return self.resolved_variant(&name);
        }
        match name {
            ResolvedName::Local(_) | ResolvedName::Param(_) => self.bindings.get(&name),
            _ => self.source.as_ref()?.get(name.source_key()?),
        }
    }

    /// Finds a local struct field declaration, or `None` if not recorded.
    pub fn field(&self, field: FieldId) -> Option<&Declaration> {
        self.source.as_ref()?.get(SourceKey::Field(field))
    }

    /// Finds the declaration-site record for a local generic-parameter handle.
    pub fn generic_parameter(&self, id: GenericParamId) -> Option<&Declaration> {
        self.source.as_ref()?.get(SourceKey::GenericParameter(id))
    }

    /// A binding from another analysis is rejected, even if its arena slot coincides.
    pub fn get(&self, id: &DeclarationId) -> Option<&Declaration> {
        let source_id = match id {
            DeclarationId::Binding(binding) => {
                return self
                    .bindings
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
        let source = self.source.as_ref()?;
        source.get(source.inventory.key(&source_id)?)
    }

    /// Visits stored declaration records in unspecified hash-map order.
    pub fn iter(&self) -> impl Iterator<Item = &Declaration> {
        self.source
            .iter()
            .flat_map(|source| source.projected.values())
            .chain(self.bindings.values())
    }
}
