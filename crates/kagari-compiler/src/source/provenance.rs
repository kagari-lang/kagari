//! Complete checked declaration extents and their retained physical source owners.
//!
//! This is a preparation/tooling index, not an execution lease or edit capability.
//! For `mod m { fn f() {} }`, `f` belongs to `m`, but its range is in the original
//! containing document. Named locals are indexed independently of reachability.

use self::update::SourceBodyKind;
use crate::source::admission::{CheckedCompilation, CheckedModule};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
    span::Span,
};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::{ids::FunctionId, item::Item},
    imports::{SourceItem, declared::DeriveRequest},
};
use kagari_sema::{
    CheckedAnalysis,
    aggregates::{CatalogView, implementations::ImplementationSignature},
    resolver::resolved::ResolvedName,
    semantic::signatures::FunctionImplementation,
};
use kagari_source::{
    identity::{FileId, Revision},
    source::SourceFile,
};
use std::sync::Arc;

pub mod update;

/// One physical declaration, including its signature and body when present.
/// Generated implementations point to the request. A method also covers its member sites.
#[derive(Debug, Clone)]
pub struct AuthoredSource {
    pub declaration: DefinitionId,
    /// None denotes a non-body declaration, such as a type or impl block.
    pub kind: Option<SourceBodyKind>,
    pub document: usize,
    pub range: Span,
}

/// Physical documents are deduplicated by retained source identity, not URI alone.
#[derive(Debug, Clone, Default)]
pub struct AuthoredSourceIndex {
    pub documents: Vec<Arc<SourceFile>>,
    pub declarations: Vec<AuthoredSource>,
}

impl DefinitionReferences for AuthoredSourceIndex {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        for record in &self.declarations {
            check_cancel(cancel)?;
            visit(&record.declaration)?;
        }
        Ok(())
    }
}

/// Visit checked local implementations in request order without acquiring a
/// catalog filter for modules with only authored headers.
fn visit_derived(
    module: &CheckedAnalysis,
    cancel: &CancellationToken,
    mut visit: impl FnMut(
        &CatalogView<'_>,
        &ImplementationSignature,
        &DeriveRequest,
    ) -> Result<(), DefinitionReferenceError>,
) -> Result<(), DefinitionReferenceError> {
    let mut requests = module.declarations.derived_impls().peekable();
    if requests.peek().is_none() {
        return Ok(());
    }
    let catalog = module
        .aggregates
        .scope(cancel)
        .map_err(|_| DefinitionReferenceError::Cancelled)?;
    for (owner, request) in requests {
        check_cancel(cancel)?;
        let implementation = catalog
            .implementation_signature(owner)
            .ok_or(DefinitionReferenceError::InvalidContract)?;
        visit(&catalog, implementation, request)?;
    }
    Ok(())
}

// The method starts at its requested name. Its instruction origins can
// point into any field or variant of the declaration carrying that list.
fn method_extent(
    module: &CheckedModule<'_>,
    request: &DeriveRequest,
) -> Result<Span, DefinitionReferenceError> {
    let item = match request.owner {
        SourceItem::Struct(id) => Item::Struct(id),
        SourceItem::Enum(id) => Item::Enum(id),
        _ => unreachable!("checked derive owner"),
    };
    let owner = module
        .declaration_span(item)
        .ok_or(DefinitionReferenceError::InvalidContract)?;
    Ok(Span::new(request.site.start, owner.end))
}

/// Collect exact full syntax extents for selected owners in checked program order.
///
/// Fails on source-less declarations, missing identities, invalid physical/UTF-8
/// ranges, cancellation or storage failure.
/// This complete-source index never substitutes registration graph keys for text.
/// No disk/editor lookup occurs.
pub fn collect_authored_sources(
    program: &CheckedCompilation<'_>,
    selected: impl Fn(&ModuleIdentity) -> bool,
    cancel: &CancellationToken,
) -> Result<AuthoredSourceIndex, DefinitionReferenceError> {
    let mut collector = Collector::default();
    for module in program.modules() {
        check_cancel(cancel)?;
        if !selected(module.source().module_identity()) {
            continue;
        }
        let headers = module.headers();
        for function in &headers.functions {
            collector.function(module, function.id, cancel)?;
        }
        for item in &headers.consts {
            collector.named(
                module,
                ResolvedName::Const(item.id),
                module
                    .declaration_span(Item::Const(item.id))
                    .ok_or(DefinitionReferenceError::InvalidContract)?,
                Some(SourceBodyKind::Constant),
                cancel,
            )?;
        }
        for item in &headers.statics {
            collector.named(
                module,
                ResolvedName::Static(item.id),
                module
                    .declaration_span(Item::Static(item.id))
                    .ok_or(DefinitionReferenceError::InvalidContract)?,
                Some(SourceBodyKind::StaticInitializer),
                cancel,
            )?;
        }
        for item in &headers.items {
            let name = match *item {
                Item::Function(_) | Item::Const(_) | Item::Static(_) => continue,
                Item::Struct(id) => ResolvedName::Struct(id),
                Item::Enum(id) => ResolvedName::Enum(id),
                Item::Trait(id) => ResolvedName::Trait(id),
                Item::NativeType(id) => ResolvedName::NativeType(id),
                Item::TypeAlias(id) => ResolvedName::TypeAlias(id),
                Item::Module(_) => continue,
                Item::Impl(id) => {
                    let declaration = module
                        .environment()
                        .declarations()
                        .impl_identity(id)
                        .ok_or(DefinitionReferenceError::InvalidContract)?
                        .clone();
                    collector.add(
                        module,
                        declaration,
                        module
                            .declaration_span(*item)
                            .ok_or(DefinitionReferenceError::InvalidContract)?,
                        None,
                        cancel,
                    )?;
                    continue;
                }
            };
            collector.named(
                module,
                name,
                module
                    .declaration_span(*item)
                    .ok_or(DefinitionReferenceError::InvalidContract)?,
                None,
                cancel,
            )?;
        }
        visit_derived(
            module.checked_analysis(),
            cancel,
            |_, implementation, request| {
                collector.add(
                    module,
                    implementation.id.clone(),
                    request.site,
                    None,
                    cancel,
                )?;
                for target in implementation.methods.values() {
                    collector.add(
                        module,
                        target.clone(),
                        method_extent(module, request)?,
                        Some(SourceBodyKind::Function),
                        cancel,
                    )?;
                }
                Ok(())
            },
        )?;
    }
    check_cancel(cancel)?;
    Ok(collector.index)
}

/// Resolve emitted owners directly through the checked declaration index.
/// Child closures and concrete applications share their lexical source anchor.
pub(in crate::source) fn collect_body_sources<'a>(
    program: &CheckedCompilation<'_>,
    declarations: impl Iterator<Item = &'a DefinitionId>,
    cancel: &CancellationToken,
) -> Result<AuthoredSourceIndex, DefinitionReferenceError> {
    let mut collector = Collector::default();
    let invalid = DefinitionReferenceError::InvalidContract;
    for declaration in declarations {
        check_cancel(cancel)?;
        if collector.seen.contains(declaration) {
            continue;
        }
        let module = program.module(declaration.module()).ok_or(invalid)?;
        match module
            .environment()
            .declarations()
            .definition_target(declaration)
        {
            Some(ResolvedName::Function(id)) => collector.function(module, id, cancel)?,
            Some(ResolvedName::Static(id)) => collector.add(
                module,
                declaration.clone(),
                module.declaration_span(Item::Static(id)).ok_or(invalid)?,
                Some(SourceBodyKind::StaticInitializer),
                cancel,
            )?,
            _ => {
                let method = module.derived_method(declaration).ok_or(invalid)?;
                collector.add(
                    module,
                    declaration.clone(),
                    method_extent(module, method.request)?,
                    Some(SourceBodyKind::Function),
                    cancel,
                )?;
            }
        }
    }
    Ok(collector.index)
}

#[derive(Default)]
struct Collector {
    index: AuthoredSourceIndex,
    seen: HashSet<DefinitionId>,
    documents: HashMap<(FileId, Revision), usize>,
}

impl Collector {
    fn function(
        &mut self,
        module: &CheckedModule<'_>,
        id: FunctionId,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        let function = &module.headers().functions[id.index()];
        let typed = module
            .environment()
            .signatures()
            .function(function.id)
            .ok_or(DefinitionReferenceError::InvalidContract)?;
        let kind = match typed.implementation {
            FunctionImplementation::Native => SourceBodyKind::Native,
            FunctionImplementation::Required => SourceBodyKind::Required,
            FunctionImplementation::Script if function.is_async => SourceBodyKind::AsyncFunction,
            FunctionImplementation::Script => SourceBodyKind::Function,
        };
        self.named(
            module,
            ResolvedName::Function(function.id),
            module
                .declaration_span(Item::Function(function.id))
                .ok_or(DefinitionReferenceError::InvalidContract)?,
            Some(kind),
            cancel,
        )
    }

    fn named(
        &mut self,
        module: &CheckedModule<'_>,
        name: ResolvedName,
        range: Span,
        kind: Option<SourceBodyKind>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        let declaration = module
            .environment()
            .declarations()
            .definition(name)
            .ok_or(DefinitionReferenceError::InvalidContract)?
            .clone();
        self.add(module, declaration, range, kind, cancel)
    }

    fn add(
        &mut self,
        module: &CheckedModule<'_>,
        declaration: DefinitionId,
        range: Span,
        kind: Option<SourceBodyKind>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        let limit = DefinitionReferenceError::LimitExceeded;
        self.seen.try_reserve(1).map_err(|_| limit)?;
        if !self.seen.insert(declaration.clone()) {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        let source = module.source();
        let physical = source
            .span(range)
            .ok_or(DefinitionReferenceError::InvalidContract)?;
        let origin = if physical.file == source.origin_id() {
            source
        } else {
            source
                .copied_sources()
                .find(|source| {
                    source.id() == physical.file && source.revision() == physical.revision
                })
                .ok_or(DefinitionReferenceError::InvalidContract)?
        };
        let physical_text = origin
            .text()
            .get(physical.range.start..physical.range.end)
            .filter(|text| !text.is_empty())
            .ok_or(DefinitionReferenceError::InvalidContract)?;
        let local_text = source
            .text()
            .get(range.start..range.end)
            .ok_or(DefinitionReferenceError::InvalidContract)?;
        if physical_text != local_text {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        let key = (physical.file, physical.revision);
        let document = match self.documents.get(&key) {
            Some(&index) => index,
            None => {
                let index = self.index.documents.len();
                self.index.documents.try_reserve(1).map_err(|_| limit)?;
                self.documents.try_reserve(1).map_err(|_| limit)?;
                self.index.documents.push(Arc::new(origin.clone()));
                self.documents.insert(key, index);
                index
            }
        };
        self.index.declarations.try_reserve(1).map_err(|_| limit)?;
        self.index.declarations.push(AuthoredSource {
            declaration,
            kind,
            document,
            range: physical.range,
        });
        Ok(())
    }
}
