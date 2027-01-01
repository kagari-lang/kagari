//! Cursor projections borrowing exact semantic facts at the requested depth.

use crate::{
    declarations::DeclarationQueries, scope::ScopeIndex, sites::SourceSites, staged::body_at,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, definition::DefinitionId},
    span::Span,
};
use kagari_hir::{
    hir::{
        expr::ExprKind,
        ids::{BodyOwner, ExprId, HirOwner, PatternId},
        item::Item,
        place::PlaceKind,
    },
    lower::LoweredModule,
};
use kagari_sema::{
    AnalyzedModule,
    aggregates::AggregateCatalog,
    analysis::error::AnalysisError,
    db::{BodyView, ModuleView},
    declarations::{Declaration, DeclarationId, Declarations},
    resolver::resolved::{ResolvedName, ResolvedNames, project_name},
    semantic::body::ModuleFacts,
    typeck::table::{CallTarget, ResolvedTypeTarget, TypeReferenceFacts, TypeTable},
    typed_imports::{
        constants::ImportedConstants,
        functions::{ImportedFunctions, SourceFunction},
        statics::ImportedStatics,
    },
};
use kagari_types::ty::{NominalTy, Ty};
use std::{cell::OnceCell, collections::HashSet};

pub(crate) struct TraitDispatch {
    pub(crate) owner: BodyOwner,
    pub(crate) interface: NominalTy,
    pub(crate) receiver: Ty,
}

pub(crate) enum LabelOwner {
    Constructor(ExprId),
    Pattern(PatternId),
}

/// A visible lexical declaration paired with its checked type in this snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleBinding {
    /// Type checked in the originating file analysis.
    pub ty: Ty,
    /// Binding declaration valid only in the originating file analysis.
    pub declaration: Declaration,
}

/// Even an inaccessible outer binding blocks module fallback in a local function.
#[derive(Default)]
pub(crate) struct BindingScope<'a> {
    pub(crate) visible: Vec<VisibleBinding>,
    pub(crate) occupied: HashSet<&'a str>,
}

/// Editor queries over one module or a selected body in its exact lowering.
///
/// Offsets are UTF-8 byte offsets in the retained source, including CRLF bytes.
/// Named declarations use canonical IDs; binding IDs are local to the analysis.
/// Recovery facts remain queryable after source errors without conferring compilation authority.
#[derive(Debug)]
pub struct FileQueries<'a> {
    pub(crate) module: ModuleView<'a>,
    facts: FileFacts<'a>,
    cancel: CancellationToken,
    selection: Option<(BodyOwner, usize)>,
    sites: OnceCell<SourceSites<'a>>,
}

#[derive(Debug)]
pub(crate) struct SelectedBody<'a> {
    module: ModuleView<'a>,
    checked: Checked<'a>,
    offset: usize,
}

#[derive(Debug)]
enum Checked<'a> {
    Module(&'a AnalyzedModule, BodyOwner),
    Body(Box<BodyView<'a>>),
}

/// Common facts consumed by the same cursor projections at either body depth.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FileFacts<'a> {
    pub(crate) lowered: &'a LoweredModule,
    pub(crate) typed: &'a ModuleFacts,
    pub(crate) names: &'a ResolvedNames,
    pub(crate) declarations: &'a Declarations,
    pub(crate) aggregates: &'a AggregateCatalog,
    pub(crate) imported_functions: &'a ImportedFunctions,
    pub(crate) imported_statics: &'a ImportedStatics,
    pub(crate) imported_constants: &'a ImportedConstants,
}

impl<'a> SelectedBody<'a> {
    /// Checks only the body containing the cursor, including its prerequisites.
    pub(crate) fn at(
        module: ModuleView<'a>,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, AnalysisError> {
        let Some(owner) = body_at(module.lowered(), offset, cancel)? else {
            return Ok(None);
        };
        Self::for_owner(module, owner, offset, cancel)
    }

    pub(crate) fn for_owner(
        module: ModuleView<'a>,
        owner: BodyOwner,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, AnalysisError> {
        if let Some(result) = module.checked_analysis() {
            return Ok(Some(Self {
                module,
                checked: Checked::Module(result.facts(), owner),
                offset,
            }));
        }
        let declarations = module.signature_declarations(cancel)?;
        let name = match owner {
            BodyOwner::Function(id) => ResolvedName::Function(id),
            BodyOwner::Const(id) => ResolvedName::Const(id),
            BodyOwner::Static(id) => ResolvedName::Static(id),
        };
        let Some(definition) = declarations.definition(name) else {
            return Ok(None);
        };
        Ok(module.body(definition, cancel)?.map(|body| Self {
            module,
            checked: Checked::Body(Box::new(body)),
            offset,
        }))
    }

    pub(crate) fn queries(&self, cancel: &CancellationToken) -> FileQueries<'_> {
        let (owner, facts) = match &self.checked {
            Checked::Module(facts, owner) => (*owner, FileFacts::checked(facts)),
            Checked::Body(body) => (
                body.body_owner(),
                FileFacts {
                    lowered: body.lowered(),
                    typed: body.facts(),
                    names: body.names(),
                    declarations: body.declarations(),
                    aggregates: body.aggregates(),
                    imported_functions: body.imported_functions(),
                    imported_statics: body.imported_statics(),
                    imported_constants: body.imported_constants(),
                },
            ),
        };
        FileQueries::with_facts(self.module, facts, Some((owner, self.offset)), cancel)
    }
}

impl<'a> FileFacts<'a> {
    fn checked(facts: &'a AnalyzedModule) -> Self {
        Self {
            lowered: &facts.lowered,
            typed: &facts.typed,
            names: &facts.names,
            declarations: &facts.declarations,
            aggregates: &facts.aggregates,
            imported_functions: &facts.imported_functions,
            imported_statics: &facts.imported_statics,
            imported_constants: &facts.imported_constants,
        }
    }
}

impl<'a> FileQueries<'a> {
    /// Checks the logical module and borrows its exact recoverable facts.
    pub(crate) fn new(
        module: ModuleView<'a>,
        cancel: &CancellationToken,
    ) -> Result<Self, AnalysisError> {
        Ok(Self::with_facts(
            module,
            FileFacts::checked(module.analyze(cancel)?.facts()),
            None,
            cancel,
        ))
    }

    fn with_facts(
        module: ModuleView<'a>,
        facts: FileFacts<'a>,
        selection: Option<(BodyOwner, usize)>,
        cancel: &CancellationToken,
    ) -> Self {
        Self {
            module,
            facts,
            cancel: cancel.clone(),
            selection,
            sites: OnceCell::new(),
        }
    }

    pub(crate) fn body_owner(&self) -> Option<BodyOwner> {
        self.selection.map(|(owner, _)| owner)
    }

    pub(crate) fn facts(&self) -> FileFacts<'a> {
        self.facts
    }

    pub(crate) fn sites(&self) -> Result<&SourceSites<'a>, Cancelled> {
        self.cancel.check()?;
        if let Some(sites) = self.sites.get() {
            return Ok(sites);
        }
        let syntax = self.module.syntax();
        let lowered = self.module.lowered();
        let sites = match self.selection {
            Some((_, offset)) => SourceSites::at(lowered, &syntax, offset, &self.cancel)?,
            None => SourceSites::build(lowered, &syntax, &self.cancel)?,
        };
        Ok(self.sites.get_or_init(|| sites))
    }

    /// Return the checked field identity selected at a member name.
    ///
    /// Covers reads, assignment paths, constructor labels and pattern labels.
    /// Receiver and punctuation positions have no field target. An external schema can
    /// retain an identity without a source declaration location; the owning shared
    /// type schema supplies its declaration.
    pub fn field_at(&self, offset: usize) -> Option<DefinitionId> {
        let facts = self.facts();
        let sites = self.sites().ok()?;
        let expressions = facts
            .lowered
            .module
            .nodes
            .expressions()
            .filter_map(|(id, expr)| {
                let ExprKind::Field { .. } = &expr.kind else {
                    return None;
                };
                let field = facts.typed.type_table().expr_field(id)?;
                let span = sites.expr_reference_span(id)?;
                (span.start <= offset && offset < span.end).then_some(field)
            });
        let places = facts
            .lowered
            .module
            .nodes
            .places()
            .filter_map(|(id, place)| {
                let PlaceKind::Field { .. } = &place.kind else {
                    return None;
                };
                let field = facts.typed.type_table().place_field(id)?;
                let span = sites.place_member_span(id)?;
                (span.start <= offset && offset < span.end).then_some(field)
            });
        expressions
            .chain(places)
            .next()
            .or_else(|| {
                self.field_label_at(self.owner_at(offset)?, offset)
                    .map(|(_, field, _)| field)
            })
            .cloned()
    }

    fn owner_at(&self, offset: usize) -> Option<BodyOwner> {
        self.body_owner().or_else(|| {
            body_at(self.facts.lowered, offset, &self.cancel)
                .ok()
                .flatten()
        })
    }

    fn field_label_at(
        &self,
        owner: BodyOwner,
        offset: usize,
    ) -> Option<(Span, &'a DefinitionId, LabelOwner)> {
        let facts = self.facts();
        let nodes = &facts.lowered.module.nodes;
        let table = facts.typed.type_table();
        let contains = |span: Span| span.start <= offset && offset < span.end;
        for (id, span) in nodes.body_expression_sites(owner) {
            self.cancel.check().ok()?;
            if contains(span)
                && let Some(init) = table.struct_init(id)
                && let Some(spans) = self.sites().ok()?.struct_field_spans(id)
            {
                for (span, field) in spans.iter().zip(&init.fields) {
                    if let (Some(span), Some(field)) = (span, field)
                        && contains(*span)
                    {
                        return Some((*span, field, LabelOwner::Constructor(id)));
                    }
                }
            }
        }
        for (id, span) in nodes.body_pattern_sites(owner) {
            self.cancel.check().ok()?;
            if contains(span)
                && let Some(fields) = table.pattern_fields(id)
            {
                for (span, field) in self.sites().ok()?.pattern_fields(id, fields) {
                    if contains(span) {
                        return Some((span, field, LabelOwner::Pattern(id)));
                    }
                }
            }
        }
        None
    }

    /// Projects an identity already selected by lexical resolution or call checking.
    pub(crate) fn source_function(&self, id: &DefinitionId) -> Option<SourceFunction<'a>> {
        let facts = self.facts();
        if id.kind() == Some(DefinitionKind::Method) {
            facts
                .aggregates
                .inherent_method_by_id(id)
                .map(SourceFunction::from)
        } else {
            facts
                .imported_functions
                .target(id)
                .map(SourceFunction::from)
        }
    }

    /// Borrows the defining contract of an imported function or inherent method at a
    /// reference, checked call or import directive. The contract is unapplied.
    pub fn source_function_at(&self, offset: usize) -> Option<SourceFunction<'a>> {
        let facts = self.facts();
        let sites = self.sites().ok()?;
        facts
            .lowered
            .module
            .nodes
            .expressions()
            .filter_map(|(id, expr)| {
                let span = match &expr.kind {
                    ExprKind::Field { .. } | ExprKind::Name { .. } => {
                        sites.expr_reference_span(id)?
                    }
                    _ => facts.lowered.module.expr_span(id),
                };
                if !(span.start <= offset && offset < span.end) {
                    return None;
                }
                let ResolvedName::Definition(id) = facts.names.expr_resolution(id)? else {
                    return None;
                };
                let function = self.source_function(&id)?;
                Some((span.end - span.start, function))
            })
            .min_by_key(|(length, _)| *length)
            .map(|(_, function)| function)
            .or_else(|| {
                facts
                    .lowered
                    .module
                    .nodes
                    .expressions()
                    .filter_map(|(id, expr)| {
                        let ExprKind::Call { callee, .. } = &expr.kind else {
                            return None;
                        };
                        let CallTarget::SourceFunction(function) =
                            facts.typed.type_table().call_resolution(id)?.target
                        else {
                            return None;
                        };
                        let span = sites.expr_reference_span(*callee)?;
                        (span.start <= offset && offset < span.end)
                            .then(|| self.source_function(&function))
                            .flatten()
                    })
                    .next()
            })
            .or_else(|| {
                facts.names.imports.directives.iter().find_map(|import| {
                    let span = import.span?.range;
                    (span.start <= offset && offset < span.end)
                        .then(|| {
                            let target = project_name(
                                &facts.names.catalog,
                                import.resolution.target()?,
                                facts.names.items.source_unit(),
                            )?;
                            let ResolvedName::Definition(id) = target else {
                                return None;
                            };
                            self.source_function(&id)
                        })
                        .flatten()
                })
            })
    }

    /// Returns the most specific available checked type at a source byte offset.
    pub fn type_at(&self, offset: usize) -> Option<Ty> {
        let facts = self.facts();
        let owner = self.owner_at(offset);
        if let Some(owner) = owner
            && let Some((_, field, label)) = self.field_label_at(owner, offset)
        {
            return self.label_type(field, label, &self.cancel).ok().flatten();
        }
        type_at_in(facts.lowered, facts.typed.type_table(), owner, offset)
    }

    /// Returns the checked receiver type for member access at this byte offset.
    pub fn member_receiver_type(&self, offset: usize) -> Option<Ty> {
        self.member_receiver(offset).map(|(_, ty)| ty)
    }

    pub(crate) fn member_receiver(&self, offset: usize) -> Option<(BodyOwner, Ty)> {
        let facts = self.facts();
        member_receiver_in(facts.lowered, facts.typed.type_table(), offset)
    }

    /// Finds a declaration site or the declaration selected by a checked source reference.
    pub fn definition_at(&self, offset: usize) -> Option<&'a Declaration> {
        self.definition_with_receiver(offset).map(|(decl, _)| decl)
    }

    /// Preserve the applied Self type for cross-module implementation navigation.
    pub(crate) fn definition_with_receiver(
        &self,
        offset: usize,
    ) -> Option<(&'a Declaration, Option<TraitDispatch>)> {
        let facts = self.facts();
        if let Some(declaration) =
            DeclarationQueries::new(facts.lowered, facts.declarations).site_at(offset)
        {
            return Some((declaration, None));
        }
        if let Some(member) = facts
            .aggregates
            .traits()
            .flat_map(|contract| contract.associated_consts.values())
            .find(|member| {
                member
                    .declaration
                    .source_location()
                    .is_some_and(|location| {
                        location.file == self.module.source().id()
                            && location.range.start <= offset
                            && offset < location.range.end
                    })
            })
        {
            return Some((&member.declaration, None));
        }
        let sites = self.sites().ok()?;
        let declaration = |target: ResolvedName| {
            if let ResolvedName::Definition(id) = &target
                && let Some(item) = facts.imported_statics.get(id)
            {
                return Some(&item.site);
            }
            if let ResolvedName::Definition(id) = &target
                && let Some(item) = facts.imported_constants.get(id)
            {
                return Some(&item.site);
            }
            facts.declarations.target(target)
        };
        let expressions = facts
            .lowered
            .module
            .nodes
            .expressions()
            .filter_map(|(id, expr)| {
                if let Some((span, binder)) = sites.generic_expr_receiver(
                    id,
                    &expr.kind,
                    facts.typed.type_table(),
                    facts.declarations,
                ) && span.start <= offset
                    && offset < span.end
                {
                    return Some((span, binder));
                }
                let span = match &expr.kind {
                    ExprKind::Field { .. }
                    | ExprKind::Name { .. }
                    | ExprKind::StructInit { .. } => sites.expr_reference_span(id)?,
                    _ => facts.lowered.module.expr_span(id),
                };
                let target = facts
                    .names
                    .expr_resolution(id)
                    .and_then(declaration)
                    .or_else(|| {
                        let fact = facts.typed.type_table().associated_const(id)?;
                        let Some(interface) = &fact.interface else {
                            return facts.aggregates.inherent_const_site(fact.member.clone());
                        };
                        Some(
                            &facts
                                .aggregates
                                .trait_(&interface.declaration)?
                                .associated_consts
                                .get(&fact.member)?
                                .declaration,
                        )
                    })
                    .or_else(|| {
                        facts.typed.type_table().expr_field(id).and_then(|field| {
                            facts
                                .aggregates
                                .field(field)
                                .map(|field| &field.declaration)
                        })
                    })
                    .or_else(|| {
                        facts
                            .typed
                            .type_table()
                            .enum_constructor(id)
                            .filter(|_| {
                                matches!(facts.lowered.module.expr(id).kind, ExprKind::Name { .. })
                            })
                            .and_then(|target| target.variant.as_ref())
                            .and_then(|variant| facts.aggregates.variant(variant))
                            .map(|variant| &variant.declaration)
                    })
                    .or_else(|| {
                        facts
                            .typed
                            .type_table()
                            .struct_init(id)
                            .filter(|_| matches!(expr.kind, ExprKind::StructInit { .. }))
                            .and_then(|target| facts.aggregates.structure(&target.structure))
                            .map(|structure| &structure.declaration)
                    })?;
                Some((span, target))
            });
        let places = facts.lowered.module.nodes.places().filter_map(|(id, _)| {
            let target = facts
                .names
                .place_resolution(id)
                .and_then(declaration)
                .or_else(|| {
                    facts.typed.type_table().place_field(id).and_then(|field| {
                        facts
                            .aggregates
                            .field(field)
                            .map(|field| &field.declaration)
                    })
                })?;
            let span = match &facts.lowered.module.place(id).kind {
                PlaceKind::Field { .. } => sites.place_member_span(id)?,
                _ => facts.lowered.module.place_span(id),
            };
            Some((span, target))
        });
        let label = self
            .owner_at(offset)
            .and_then(|owner| self.field_label_at(owner, offset))
            .and_then(|(span, id, _)| Some((span, &facts.aggregates.field(id)?.declaration)));
        let enum_owners = facts
            .lowered
            .module
            .nodes
            .expressions()
            .filter_map(|(id, expr)| {
                let ExprKind::Name { .. } = &expr.kind else {
                    return None;
                };
                let span = sites.expr_owner_span(id)?;
                if !(span.start <= offset && offset < span.end) {
                    return None;
                }
                let constructor = facts.typed.type_table().enum_constructor(id)?;
                let enumeration = facts.aggregates.enumeration(&constructor.enumeration)?;
                Some((span, &enumeration.declaration))
            });
        let calls = facts
            .lowered
            .module
            .nodes
            .expressions()
            .filter_map(|(id, expr)| {
                let ExprKind::Call { callee, .. } = &expr.kind else {
                    return None;
                };
                let callee_span = sites.expr_reference_span(*callee)?;
                if !(callee_span.start <= offset && offset < callee_span.end) {
                    return None;
                }
                let table = facts.typed.type_table();
                let call = table.call_resolution(id)?;
                match call.target {
                    CallTarget::Function(function) => Some((
                        callee_span,
                        facts
                            .declarations
                            .target(ResolvedName::Function(function))?,
                        None,
                    )),
                    CallTarget::SourceFunction(function) => {
                        Some((callee_span, self.source_function(&function)?.site, None))
                    }
                    CallTarget::TraitMethod { method, interface }
                        if call.receiver != Some(*callee) =>
                    {
                        let receiver = match call.receiver {
                            Some(expr) => table.expr_type(expr),
                            None => table.protocol_receiver(id).cloned(),
                        };
                        Some((
                            callee_span,
                            &facts.aggregates.trait_method(&method)?.declaration,
                            receiver.and_then(|receiver| {
                                let HirOwner::Body(owner) = id.owner() else {
                                    return None;
                                };
                                Some(TraitDispatch {
                                    owner,
                                    interface,
                                    receiver,
                                })
                            }),
                        ))
                    }
                    _ => None,
                }
            });
        let patterns = facts.lowered.module.nodes.patterns().filter_map(|(id, _)| {
            let span = sites.pattern_reference_span(id)?;
            let target = match facts.names.pattern_constructor(id) {
                Some(ResolvedName::UnitConstructor(structure)) => {
                    &facts.aggregates.structure(structure)?.declaration
                }
                _ => {
                    let variant = facts.typed.type_table().pattern_variant(id)?;
                    &facts.aggregates.variant(variant)?.declaration
                }
            };
            Some((span, target))
        });
        expressions
            .chain(patterns)
            .chain(places)
            .chain(label)
            .chain(enum_owners)
            .map(|(span, target)| (span, target, None))
            .chain(calls)
            .filter(|(span, ..)| span.start <= offset && offset < span.end)
            .min_by_key(|(span, ..)| span.end - span.start)
            .map(|(_, target, receiver)| (target, receiver))
            .or_else(|| {
                type_reference_at(
                    facts.lowered,
                    sites,
                    facts.typed.type_table(),
                    facts.declarations,
                    offset,
                )
                .flatten()
                .map(|target| (target, None))
            })
    }

    /// Collects visible lexical bindings and their checked types at a source byte offset.
    pub fn visible_bindings(&self, offset: usize) -> Vec<VisibleBinding> {
        self.bindings_in_scope(offset, offset).visible
    }

    pub(crate) fn bindings_in_scope(&self, anchor: usize, offset: usize) -> BindingScope<'a> {
        let facts = self.facts();
        let (bindings, occupied) =
            ScopeIndex::at(facts.lowered, facts.names, anchor, offset, &self.cancel);
        let visible = bindings
            .into_iter()
            .filter_map(|binding| {
                let declaration = facts.declarations.target(binding.resolved.clone())?.clone();
                let ty = match binding.resolved {
                    ResolvedName::Local(id) => facts.typed.type_table().local_type(id),
                    ResolvedName::Static(id) => facts.typed.signatures().static_type(id).cloned(),
                    ResolvedName::Param(id) => facts
                        .typed
                        .signatures()
                        .parameter(id)
                        .map(|param| param.ty.clone()),
                    _ => None,
                }
                .unwrap_or(Ty::unknown());
                Some(VisibleBinding { declaration, ty })
            })
            .collect();
        BindingScope { visible, occupied }
    }
}

/// An enclosing annotation claims the position even when its terminal name is
/// unresolved. This prevents an outer expression or type application target
/// from leaking into a missing nested type reference.
pub(crate) fn type_reference_at<'a>(
    lowered: &LoweredModule,
    sites: &SourceSites<'_>,
    table: &impl TypeReferenceFacts,
    declarations: &'a Declarations,
    offset: usize,
) -> Option<Option<&'a Declaration>> {
    type_reference_target_at(lowered, sites, table, declarations, offset).map(|target| {
        target.and_then(|target| match target {
            ResolvedTypeTarget::Source(id) => declarations
                .get(&DeclarationId::Definition(id.clone()))
                .or_else(|| {
                    declarations
                        .imported_types()
                        .by_declaration(&id)
                        .map(|ty| &ty.declaration)
                }),
            ResolvedTypeTarget::Generic { owner, position } => {
                declarations.get(&DeclarationId::GenericParameter { owner, position })
            }
            ResolvedTypeTarget::AssociatedType(id) => {
                declarations.get(&DeclarationId::Definition(id))
            }
        })
    })
}

pub(crate) fn type_reference_target_at(
    lowered: &LoweredModule,
    sites: &SourceSites<'_>,
    table: &impl TypeReferenceFacts,
    declarations: &Declarations,
    offset: usize,
) -> Option<Option<ResolvedTypeTarget>> {
    let (type_id, _) = lowered
        .module
        .nodes
        .type_ref_sites()
        .filter(|(_, span)| span.start <= offset && offset < span.end)
        .min_by_key(|(_, span)| span.end - span.start)?;
    let resolved = table.type_ref(type_id)?;
    if let Some((span, binder)) = resolved
        .target
        .as_ref()
        .and_then(|target| sites.generic_type_receiver(type_id, target, declarations))
        && span.start <= offset
        && offset < span.end
        && let DeclarationId::GenericParameter { owner, position } = &binder.id
    {
        return Some(Some(ResolvedTypeTarget::Generic {
            owner: owner.clone(),
            position: *position,
        }));
    }
    let target = sites
        .type_name_span(type_id)
        .filter(|span| span.start <= offset && offset < span.end)
        .and_then(|_| resolved.target.clone());
    Some(target)
}

pub(crate) fn type_at_in(
    lowered: &LoweredModule,
    table: &TypeTable,
    owner: Option<BodyOwner>,
    offset: usize,
) -> Option<Ty> {
    let nodes = &lowered.module.nodes;
    let Some(owner) = owner else {
        return signature_type_at(lowered, table, offset);
    };
    // The surrounding block can produce a completely different type.
    // Bindings have their own checked sites, including closure parameters.
    for (id, span) in nodes.body_local_sites(owner) {
        if span.start <= offset
            && offset < span.end
            && let Some(ty) = table.local_type(id)
        {
            return Some(ty);
        }
    }
    let expressions = types_at(nodes.body_expression_sites(owner), offset, |id| {
        table.expr_type(id)
    });
    let annotations = types_at(nodes.body_type_ref_sites(owner), offset, |id| {
        Some(table.type_ref(id)?.ty.clone())
    });
    let places = types_at(nodes.body_place_sites(owner), offset, |id| {
        table.place_type(id)
    });
    let patterns = types_at(nodes.body_pattern_sites(owner), offset, |id| {
        table.pattern_type(id).cloned()
    });
    expressions
        .chain(annotations)
        .chain(places)
        .chain(patterns)
        .min_by_key(|(len, _)| *len)
        .map(|(_, ty)| ty)
}

pub(crate) fn signature_type_at(
    lowered: &LoweredModule,
    types: &impl TypeReferenceFacts,
    offset: usize,
) -> Option<Ty> {
    let module = &lowered.module;
    for alias in &module.headers.type_aliases {
        if let Some(span) = module.item_site(Item::TypeAlias(alias.id)).name
            && span.start <= offset
            && offset < span.end
        {
            return Some(types.type_ref(alias.target?)?.ty.clone());
        }
    }
    let headers = module
        .nodes
        .type_ref_sites()
        .take_while(|(id, _)| id.owner() == HirOwner::Declaration);
    types_at(headers, offset, |id| Some(types.type_ref(id)?.ty.clone()))
        .min_by_key(|(len, _)| *len)
        .map(|(_, ty)| ty)
}

fn types_at<I>(
    sites: impl Iterator<Item = (I, Span)>,
    offset: usize,
    ty: impl Fn(I) -> Option<Ty>,
) -> impl Iterator<Item = (usize, Ty)> {
    sites.filter_map(move |(id, span)| {
        if !(span.start <= offset && offset < span.end) {
            return None;
        }
        Some((span.end - span.start, ty(id)?))
    })
}

pub(crate) fn member_receiver_in(
    lowered: &LoweredModule,
    table: &TypeTable,
    offset: usize,
) -> Option<(BodyOwner, Ty)> {
    let expressions = lowered.module.nodes.expressions().filter_map(|(id, expr)| {
        let ExprKind::Field { receiver, .. } = &expr.kind else {
            return None;
        };
        let span = lowered.module.expr_span(id);
        if span.start <= offset && offset <= span.end {
            table
                .expr_type(*receiver)
                .map(|ty| (span.end - span.start, receiver.owner(), ty))
        } else {
            None
        }
    });
    let places = lowered.module.nodes.places().filter_map(|(id, place)| {
        let PlaceKind::Field { base, .. } = &place.kind else {
            return None;
        };
        let span = lowered.module.place_span(id);
        (span.start <= offset && offset <= span.end)
            .then(|| {
                table
                    .place_type(*base)
                    .map(|ty| (span.end - span.start, base.owner(), ty))
            })
            .flatten()
    });
    let (_, owner, ty) = expressions.chain(places).min_by_key(|(len, ..)| *len)?;
    let HirOwner::Body(owner) = owner else {
        return None;
    };
    Some((owner, ty))
}
