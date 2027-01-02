//! Physical cursor routing over a retained semantic snapshot.
use crate::{
    declarations::DeclarationQueries,
    file::{FileQueries, SelectedBody, TraitDispatch, type_reference_at, type_reference_target_at},
    methods::explicit_implementation,
    namespaces::selected_targets,
    navigation::{NavigationIndex, cursor_hits},
    sites::SourceSites,
    staged::{DeclaredParameter, declared_parameter_at},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
    span::Span,
};
use kagari_hir::{
    hir::{
        attribute::AttributeTarget,
        ids::{BodyOwner, HirOwner, ModuleId},
        item::Item,
    },
    imports::{
        BindingOrigin, NamespaceId, ResolvedTarget, SourceItem, SourceUnit, declared::DeriveRequest,
    },
};
use kagari_sema::{
    aggregates::implementations::ImplementationSignature,
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::{Declaration, DeclarationId},
    resolver::resolved::{ResolvedName, ResolvedNames},
    typeck::{
        GenericBounds,
        table::{ResolvedTypeTarget, TypeReferenceFacts},
    },
};
use kagari_source::identity::{FileId, FileSpan};
use kagari_types::{
    language::Protocol,
    names::NameNamespace,
    ty::{Ty, TyKind},
};
use std::{cell::RefCell, collections::HashMap};

#[derive(Clone, Copy)]
pub(crate) enum MethodTarget {
    Contract,
    Definition,
}

pub(crate) enum CursorTarget<'a> {
    Declaration(Declaration),
    Derived(Declaration, &'a ImplementationSignature, &'a Declaration),
    Parameter(DeclaredParameter<'a>),
    Namespace(NamespaceId),
}

/// A header must select a single source module, not a namesake from a glob
/// or an implicit package binding when the child is missing.
fn module_binding(parent: ModuleView<'_>, name: &str) -> Option<(ModuleId, SourceUnit)> {
    let entry = parent.names().items.entry(name, NameNamespace::Type)?;
    let [binding] = entry.strong.as_slice() else {
        return None;
    };
    let BindingOrigin::ModuleDeclaration { module, .. } = binding.origin else {
        return None;
    };
    let ResolvedTarget::Namespace(NamespaceId::Module(child)) = binding.resolution.target()? else {
        return None;
    };
    Some((module, *child))
}

/// Editor queries and query-local indexes tied to one exact snapshot.
#[derive(Debug)]
pub struct SnapshotQueries<'a> {
    pub(crate) analysis: &'a ProjectView,
    pub(crate) navigation: RefCell<HashMap<FileId, NavigationIndex<'a>>>,
}

impl<'a> SnapshotQueries<'a> {
    /// Borrows an immutable semantic snapshot without preparing navigation.
    pub fn new(analysis: &'a ProjectView) -> Self {
        Self {
            analysis,
            navigation: RefCell::new(HashMap::new()),
        }
    }

    /// Select the innermost inline module at an editor position in a physical file.
    pub fn analysis_at(&self, file: FileId, offset: usize) -> Option<ModuleView<'a>> {
        let physical = self.analysis.module(file)?;
        self.analysis
            .inline_modules(file)
            .filter_map(|module| {
                let range = module.source().inline_range()?;
                (range.start <= offset && offset < range.end)
                    .then_some((range.end - range.start, module))
            })
            .min_by_key(|(width, _)| *width)
            .map(|(_, module)| module)
            .or(Some(physical))
    }

    /// Checks one logical module and opens cursor projections over its exact facts.
    pub fn module(
        &self,
        file: FileId,
        cancel: &CancellationToken,
    ) -> Result<Option<FileQueries<'a>>, AnalysisError> {
        self.analysis
            .module(file)
            .map(|module| FileQueries::new(module, cancel))
            .transpose()
    }

    /// Finds a semantic declaration at a physical use or declaration site.
    pub fn definition_at(
        &self,
        file: FileId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<Declaration>, AnalysisError> {
        let Some((module, target)) =
            self.target_at(file, offset, MethodTarget::Definition, cancel)?
        else {
            return Ok(None);
        };
        match target {
            CursorTarget::Declaration(declaration) | CursorTarget::Derived(declaration, ..) => {
                Ok(Some(declaration))
            }
            CursorTarget::Parameter(site) => {
                // A signature carries the authored parameter and its type. The
                // body owns lexical BindingIds, needed only by this identity query.
                let HirOwner::Body(BodyOwner::Function(owner)) = site.parameter.id.owner() else {
                    return Ok(None);
                };
                let body =
                    SelectedBody::for_owner(module, BodyOwner::Function(owner), offset, cancel)?;
                let declaration = body
                    .as_ref()
                    .and_then(|body| body.queries(cancel).definition_at(offset).cloned());
                cancel.check()?;
                Ok(declaration)
            }
            CursorTarget::Namespace(_) => Ok(None),
        }
    }

    /// Returns the physical definition site. External module names open the
    /// source file; inline module names select the parent's `mod` header.
    pub fn definition_location(
        &self,
        file: FileId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<FileSpan>, AnalysisError> {
        let Some((module, target)) =
            self.target_at(file, offset, MethodTarget::Definition, cancel)?
        else {
            return Ok(None);
        };
        Ok(match target {
            CursorTarget::Declaration(declaration) | CursorTarget::Derived(declaration, ..) => {
                if let DeclarationId::Definition(id) = &declaration.id
                    && id.kind() == Some(DefinitionKind::Module)
                {
                    module_binding(module, &declaration.name)
                        .and_then(|(_, unit)| self.module_location(unit))
                } else {
                    declaration.source_location()
                }
            }
            CursorTarget::Parameter(site) => Some(site.origin),
            CursorTarget::Namespace(NamespaceId::Module(unit)) => self.module_location(unit),
            CursorTarget::Namespace(_) => None,
        })
    }

    fn module_location(&self, unit: SourceUnit) -> Option<FileSpan> {
        let module = self.analysis.module(unit.file)?;
        if !unit.matches(module.lowered(), &self.analysis.module_graph().catalog) {
            return None;
        }
        if module.source().inline_range().is_none() {
            return module.source().span(Span::new(0, 0));
        }
        let identity = module.identity();
        let parent = self.analysis.module_by_identity(&identity.parent()?)?;
        let (slot, child) = module_binding(parent, identity.segments().next_back()?)?;
        if child != unit {
            return None;
        }
        parent
            .declarations()
            .target(ResolvedName::Module(slot))?
            .source_location()
    }

    pub(crate) fn target_at(
        &self,
        file: FileId,
        offset: usize,
        method: MethodTarget,
        cancel: &CancellationToken,
    ) -> Result<Option<(ModuleView<'a>, CursorTarget<'a>)>, AnalysisError> {
        let Some(module) = self.analysis_at(file, offset) else {
            return Ok(None);
        };
        let selected = SelectedBody::at(module, offset, cancel)?;
        let query = selected.as_ref().map(|body| body.queries(cancel));
        let target = self.cursor_target(module, query.as_ref(), offset, method, cancel)?;
        cancel.check()?;
        Ok(target.map(|target| (module, target)))
    }

    pub(crate) fn cursor_target(
        &self,
        module: ModuleView<'a>,
        query: Option<&FileQueries<'_>>,
        offset: usize,
        method: MethodTarget,
        cancel: &CancellationToken,
    ) -> Result<Option<CursorTarget<'a>>, AnalysisError> {
        if let Some(query) = query {
            if let Some((declaration, dispatch)) = query.definition_with_receiver(offset) {
                cancel.check()?;
                if let Some(dispatch) = dispatch {
                    if let Some(target) =
                        self.derived_method(query, declaration, &dispatch, cancel)?
                    {
                        return Ok(Some(target));
                    }
                    if matches!(method, MethodTarget::Definition)
                        && let DeclarationId::Definition(id) = &declaration.id
                        && let Some(body) = self.method_body(query, id, &dispatch, cancel)?
                    {
                        return Ok(Some(CursorTarget::Declaration(body.clone())));
                    }
                }
                return Ok(Some(CursorTarget::Declaration(declaration.clone())));
            }
            let facts = query.facts();
            return self.cursor_fallback(
                module,
                Some(facts.names),
                facts.typed.type_table(),
                query.sites()?,
                offset,
                cancel,
            );
        }
        let lowered = module.lowered();
        if let Some(declaration) =
            DeclarationQueries::new(lowered, module.declarations()).site_at(offset)
        {
            return Ok(Some(CursorTarget::Declaration(declaration.clone())));
        }
        // A request names the compiler-selected supplier, independent of lexical imports.
        if let Some((id, _)) = Self::request_at(module, offset) {
            let catalog = self.analysis.aggregates(cancel)?.scope(cancel)?;
            if let Some(header) = catalog.implementation_signature(id)
                && let Some(contract) = catalog.trait_(&header.trait_type.declaration)
            {
                return Ok(Some(CursorTarget::Derived(
                    contract.declaration.clone(),
                    header,
                    &contract.declaration,
                )));
            }
        }
        let signatures = module.signatures(cancel)?;
        if let Some(parameter) = declared_parameter_at(module, signatures, offset, cancel)? {
            return Ok(Some(CursorTarget::Parameter(parameter)));
        }
        let declarations = module.signature_declarations(cancel)?;
        if let Some(declaration) = DeclarationQueries::new(lowered, declarations).site_at(offset) {
            return Ok(Some(CursorTarget::Declaration(declaration.clone())));
        }
        let sites = SourceSites::at(lowered, &module.syntax(), offset, cancel)?;
        let table = signatures.signature_facts();
        if let Some(declaration) =
            type_reference_at(lowered, &sites, table, declarations, offset).flatten()
        {
            return Ok(Some(CursorTarget::Declaration(declaration.clone())));
        }
        self.cursor_fallback(module, None, table, &sites, offset, cancel)
    }

    /// Attribute sites follow source order. Only the selected receiver's
    /// canonical requests can contain this offset.
    pub(crate) fn request_at(
        module: ModuleView<'a>,
        offset: usize,
    ) -> Option<(&'a DefinitionId, &'a DeriveRequest)> {
        let name = match module.lowered().module.attribute_at(offset)?.target {
            AttributeTarget::Item(Item::Struct(id)) => ResolvedName::Struct(id),
            AttributeTarget::Item(Item::Enum(id)) => ResolvedName::Enum(id),
            _ => return None,
        };
        let declarations = module.declarations();
        declarations
            .derived_impls_for(declarations.definition(name)?)
            .find(|(_, request)| request.site.start <= offset && offset < request.site.end)
    }

    /// A trait call retains the applied interface, not a chosen body. Only
    /// definition navigation refines that contract to a unique source body.
    fn method_body(
        &self,
        query: &FileQueries<'_>,
        method: &DefinitionId,
        dispatch: &TraitDispatch,
        cancel: &CancellationToken,
    ) -> Result<Option<&'a Declaration>, AnalysisError> {
        let TraitDispatch {
            receiver,
            interface,
            ..
        } = dispatch;
        if !receiver.is_concrete()
            || matches!(receiver.kind(), TyKind::Trait(_))
            || !interface
                .arguments
                .iter()
                .chain(interface.associated_types.values())
                .all(Ty::is_concrete)
        {
            return Ok(None);
        }
        let catalog = query.facts().aggregates.scope(cancel)?;
        let Some(implementation) = explicit_implementation(
            &catalog,
            interface,
            receiver,
            &GenericBounds::default(),
            cancel,
        )?
        else {
            return Ok(None);
        };
        let Some(target) = catalog.implementation_method_target(implementation, method) else {
            return Ok(None);
        };
        let authored = catalog
            .default_method(target)
            .map_or(target, |(_, default)| &default.id);
        let Some(owner) = self.analysis.module_by_identity(authored.module()) else {
            return Ok(None);
        };
        let declarations = owner.declarations();
        let Some(ResolvedName::Function(id)) = declarations.definition_target(authored) else {
            return Ok(None);
        };
        Ok(owner
            .lowered()
            .module
            .function_body(id)
            .and_then(|_| declarations.target(ResolvedName::Function(id))))
    }

    fn derived_method(
        &self,
        query: &FileQueries<'_>,
        method: &Declaration,
        dispatch: &TraitDispatch,
        cancel: &CancellationToken,
    ) -> Result<Option<CursorTarget<'a>>, AnalysisError> {
        let receiver = &dispatch.receiver;
        let (
            TyKind::Struct(ty) | TyKind::ValueStruct(ty) | TyKind::Enum(ty),
            DeclarationId::Definition(method_id),
        ) = (receiver.kind(), &method.id)
        else {
            return Ok(None);
        };
        let Some(owner) = self.analysis.module_by_identity(ty.declaration.module()) else {
            return Ok(None);
        };
        let Some(interface) = method_id.parent() else {
            return Ok(None);
        };
        let catalog = self.analysis.aggregates(cancel)?.scope(cancel)?;
        for header in catalog.implementations_overlapping_receiver(interface, receiver, cancel) {
            let header = header?;
            let Some(request) = owner.declarations().derived_impl(&header.id) else {
                continue;
            };
            let Some(placement) = header.methods.get(method_id) else {
                continue;
            };
            // Other derived protocols have no fallback for a Script nominal.
            if request.protocol == Protocol::Debug
                && header.bounds.values().any(|bounds| !bounds.is_empty())
                && !query.selects_debug(header, receiver, dispatch.owner, cancel)?
            {
                return Ok(None);
            }
            if let Some(origin) = owner.source().span(request.site)
                && let Some(supplier) = catalog.trait_method(method_id)
            {
                return Ok(Some(CursorTarget::Derived(
                    Declaration {
                        id: DeclarationId::Definition(placement.clone()),
                        name: method.name.clone(),
                        origin,
                    },
                    header,
                    &supplier.declaration,
                )));
            }
        }
        Ok(None)
    }

    /// Select the receiver's checked headers in canonical protocol order.
    pub(crate) fn derived_implementations(
        &self,
        receiver: &DefinitionId,
        cancel: &CancellationToken,
    ) -> Result<Vec<&'a ImplementationSignature>, AnalysisError> {
        let Some(owner) = self.analysis.module_by_identity(receiver.module()) else {
            return Ok(Vec::new());
        };
        let mut requests = owner.declarations().derived_impls_for(receiver).peekable();
        if requests.peek().is_none() {
            return Ok(Vec::new());
        }
        let catalog = self.analysis.aggregates(cancel)?.scope(cancel)?;
        let mut headers = Vec::new();
        for (id, _) in requests {
            cancel.check()?;
            if let Some(header) = catalog.implementation_signature(id) {
                headers.push(header);
            }
        }
        Ok(headers)
    }

    fn cursor_fallback(
        &self,
        module: ModuleView<'_>,
        names: Option<&ResolvedNames>,
        table: &impl TypeReferenceFacts,
        sites: &SourceSites<'_>,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<CursorTarget<'a>>, AnalysisError> {
        if let Some(Some(ResolvedTypeTarget::AssociatedType(member))) = type_reference_target_at(
            module.lowered(),
            sites,
            table,
            module.declarations(),
            offset,
        ) {
            let Some(node) = self.analysis.module_graph().node(member.module()) else {
                return Ok(None);
            };
            let Some(target) = self.analysis.module(node.file) else {
                return Ok(None);
            };
            return Ok(target
                .signature_declarations(cancel)?
                .get(&DeclarationId::Definition(member))
                .cloned()
                .map(CursorTarget::Declaration));
        }
        let hits = cursor_hits(module, names, table, offset, sites, cancel)?;
        let targets = selected_targets(module, &hits, offset, cancel)?;
        let [target, rest @ ..] = targets.as_slice() else {
            return Ok(None);
        };
        // A unit struct imports two lookup roles but has one declaration site.
        if rest.iter().any(|other| {
            target.target.source().is_none() || target.target.source() != other.target.source()
        }) {
            return Ok(None);
        }
        let target = match target.target {
            ResolvedTarget::Namespace(namespace) => {
                return Ok(Some(CursorTarget::Namespace(namespace)));
            }
            ResolvedTarget::Source(target) | ResolvedTarget::UnitConstructor(target) => target,
        };
        let Some(target_module) = self.analysis.module(target.unit.file) else {
            return Ok(None);
        };
        if !target.unit.matches(
            target_module.lowered(),
            &self.analysis.module_graph().catalog,
        ) {
            return Ok(None);
        }
        let declarations = target_module.signature_declarations(cancel)?;
        let declaration = if let SourceItem::Variant(id) = target.item {
            declarations.variant(id)
        } else {
            ResolvedName::from_source_item(target.item).and_then(|name| declarations.target(name))
        };
        Ok(declaration.cloned().map(CursorTarget::Declaration))
    }
}
