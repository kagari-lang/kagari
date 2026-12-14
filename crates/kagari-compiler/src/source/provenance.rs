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
use kagari_hir::{collections::HashSet, hir::item::Item};
use kagari_sema::{resolver::resolved::ResolvedName, semantic::signatures::FunctionImplementation};
use kagari_source::source::SourceFile;
use std::sync::Arc;

pub mod update;

const MAX_RECORDS: usize = 1_000_000;
const MAX_BYTES: usize = 64 * 1024 * 1024;

/// One complete declaration, including its signature and body when present.
#[derive(Debug, Clone)]
pub struct AuthoredSource {
    pub declaration: DefinitionId,
    /// None denotes a non-body declaration, such as a type or impl block.
    pub kind: Option<SourceBodyKind>,
    pub document: usize,
    pub range: Span,
}

/// Physical documents are deduplicated by retained source identity, not URI alone.
#[derive(Debug, Clone)]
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

/// Collect exact full syntax extents for selected owners in checked program order.
///
/// Fails on source-less declarations, missing identities, invalid physical/UTF-8
/// ranges, cancellation or the aggregate 64 MiB/one-million-record budget.
/// This complete-source index never substitutes registration graph keys for text.
/// No disk/editor lookup occurs.
pub fn collect_authored_sources(
    program: &CheckedCompilation<'_>,
    selected: impl Fn(&ModuleIdentity) -> bool,
    cancel: &CancellationToken,
) -> Result<AuthoredSourceIndex, DefinitionReferenceError> {
    let mut collector = Collector {
        index: AuthoredSourceIndex {
            documents: Vec::new(),
            declarations: Vec::new(),
        },
        seen: HashSet::default(),
        bytes: 0,
    };
    for module in program.modules() {
        check_cancel(cancel)?;
        if !selected(module.source().module_identity()) {
            continue;
        }
        let headers = module.headers();
        for function in &headers.functions {
            let typed = module
                .environment()
                .signatures()
                .functions()
                .iter()
                .find(|typed| typed.id == function.id)
                .ok_or(DefinitionReferenceError::InvalidContract)?;
            let kind = match typed.implementation {
                FunctionImplementation::Native => SourceBodyKind::Native,
                FunctionImplementation::Required => SourceBodyKind::Required,
                FunctionImplementation::Script if function.is_async => {
                    SourceBodyKind::AsyncFunction
                }
                FunctionImplementation::Script => SourceBodyKind::Function,
            };
            collector.named(
                module,
                ResolvedName::Function(function.id),
                module
                    .declaration_span(Item::Function(function.id))
                    .ok_or(DefinitionReferenceError::InvalidContract)?,
                Some(kind),
                cancel,
            )?;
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
    }
    check_cancel(cancel)?;
    Ok(collector.index)
}

struct Collector {
    index: AuthoredSourceIndex,
    seen: HashSet<DefinitionId>,
    bytes: usize,
}

impl Collector {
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
        if !self.seen.insert(declaration.clone()) {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        if self.seen.len() > MAX_RECORDS {
            return Err(DefinitionReferenceError::LimitExceeded);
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
        let document = match self.index.documents.iter().position(|source| {
            source.origin_id() == physical.file && source.revision() == physical.revision
        }) {
            Some(index) => index,
            None => {
                self.bytes = self
                    .bytes
                    .checked_add(origin.text().len())
                    .and_then(|n| n.checked_add(origin.name().len()))
                    .ok_or(DefinitionReferenceError::LimitExceeded)?;
                if self.bytes > MAX_BYTES {
                    return Err(DefinitionReferenceError::LimitExceeded);
                }
                let index = self.index.documents.len();
                self.index.documents.push(Arc::new(origin.clone()));
                index
            }
        };
        self.index.declarations.push(AuthoredSource {
            declaration,
            kind,
            document,
            range: physical.range,
        });
        Ok(())
    }
}
