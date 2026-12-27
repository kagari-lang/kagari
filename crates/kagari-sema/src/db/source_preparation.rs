//! Physical parse retention and logical inline source preparation.

use super::{
    SourceCacheStats, SourceReuse,
    error_boundaries::PhysicalParse,
    source_cache::{CachedDocument, CachedLowering, SourceCache},
};
use crate::{analysis::error::AnalysisError, declarations::AuthoredDeclarations};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{MAX_IDENTITY_PATH_BYTES, ModuleIdentityError},
    observe,
    parallel::try_for_each_ordered,
};
use kagari_hir::{
    collections::{HashMap, HashSet},
    lower::supplied_module_syntax,
};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind},
    identity::FileId,
    source::SourceFile,
    source_database::SourceSnapshot,
};
use kagari_syntax::{
    ast::{
        module::{ModuleLocation, ModuleSyntax},
        selection::test_module,
        views::ItemView,
    },
    parser::{Parse, ParseLimits},
};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

/// Source limits and the identity allocator for logical inline modules.
pub(super) struct SourcePreparer<'a> {
    pub(super) inline_ids: &'a mut HashMap<(FileId, String), FileId>,
    pub(super) limits: ParseLimits,
    pub(super) prior: Option<&'a SourceReuse>,
    /// Only the diagnostics query may continue without an unrepresentable child.
    pub(super) invalid_children: Option<&'a mut BTreeMap<FileId, Vec<Diagnostic>>>,
}

/// A logical view paired with the exact immutable parse that owns its locator.
#[derive(Debug, Clone)]
pub(crate) struct ParsedModule {
    physical: Arc<PhysicalParse>,
    location: ModuleLocation,
    diagnostics: Arc<[usize]>,
}

impl ParsedModule {
    /// Isolated recovery has no sibling views to own the other parser diagnostics.
    pub(super) fn with_all_diagnostics(parsed: Parse, location: ModuleLocation) -> Self {
        Self {
            diagnostics: (0..parsed.diagnostics().len()).collect(),
            physical: Arc::new(PhysicalParse::new(parsed)),
            location,
        }
    }

    pub(super) fn syntax(&self) -> ModuleSyntax {
        self.location
            .resolve(self.physical())
            .expect("retained module locator")
    }

    pub(crate) fn diagnostics(&self) -> impl ExactSizeIterator<Item = &Diagnostic> {
        self.diagnostics
            .iter()
            .map(|index| &self.physical_diagnostics()[*index])
    }

    pub(crate) fn physical(&self) -> &Parse {
        &self.physical.parse
    }

    pub(super) fn physical_diagnostics(&self) -> &[Diagnostic] {
        self.physical().diagnostics().as_slice()
    }

    pub(super) fn has_header_errors(
        &self,
        declarations: &[Diagnostic],
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        self.physical.has_header_errors(declarations, cancel)
    }
}

#[derive(Debug, Clone)]
pub(super) struct PreparedSource {
    pub(super) parsed: ParsedModule,
    pub(super) lowering: CachedLowering,
    pub(super) authored: Option<Arc<AuthoredDeclarations>>,
}

struct LogicalSource {
    source: Arc<SourceFile>,
    syntax: ModuleSyntax,
    diagnostics: Vec<usize>,
}

/// Discovers and lowers logical modules one supplied document at a time.
///
/// Each document's logical modules share its parse and retain their original byte
/// coordinates and assigned parser diagnostics.
///
/// Cancellation and invalid supplied inline ranges always abort. An unrepresentable
/// child aborts unless the diagnostics-only caller retains its declaration error.
pub(super) fn prepare(
    preparer: SourcePreparer<'_>,
    cache: &mut SourceCache,
    sources: &SourceSnapshot,
    cancel: &CancellationToken,
) -> Result<BTreeMap<FileId, PreparedSource>, AnalysisError> {
    let _stage = observe::span("syntax.prepare");
    let files = prepare_active_sources(preparer, cache, sources, sources.files(), cancel);
    cache.finish_prepare(sources.files().len());
    files
}

fn includes_tests(sources: &SourceSnapshot, source: &SourceFile) -> bool {
    sources
        .packages()
        .scope(source.module_identity().package())
        .is_some_and(|scope| scope.test)
}

pub(super) fn prepare_active_sources<'a>(
    mut preparer: SourcePreparer<'_>,
    cache: &mut SourceCache,
    sources: &SourceSnapshot,
    selected: impl Iterator<Item = &'a Arc<SourceFile>>,
    cancel: &CancellationToken,
) -> Result<BTreeMap<FileId, PreparedSource>, AnalysisError> {
    let mut files = BTreeMap::new();
    let mut pending = Vec::new();
    for source in selected {
        cancel.check()?;
        if let Some(prior) = preparer.prior
            && prior.inputs.parse_limits() == preparer.limits
            && let Some(logical) = prior.documents.get(&source.id())
            && logical[0].lowering.lowered.test == includes_tests(sources, source)
            // A synthetic child can itself become a supplied input. Give
            // its newly discovered counterpart a distinct ID in this case.
            && logical.iter().all(|item| {
                let id = item.lowering.lowered.source.id();
                id == source.id() || sources.file(id).is_none()
            })
            && logical
                .iter()
                .any(|item| Arc::ptr_eq(source, &item.lowering.lowered.source))
        {
            observe::count("syntax.prior_modules", logical.len());
            for item in logical {
                cancel.check()?;
                files.insert(item.lowering.lowered.source.id(), item.clone());
            }
            continue;
        }
        if let Some((_, parsed)) = &mut cache.batch {
            pending.push((source, parsed.remove(source.name())));
            continue;
        }
        let (document, stats) = cache.document(source, preparer.limits, cancel)?;
        prepare_document(
            &mut files,
            sources,
            source,
            (document, None),
            stats,
            &mut preparer,
            cancel,
        )?;
    }
    if let Some((jobs, _)) = &cache.batch {
        // Physical roots are independent. Publish in source order so inline
        // identities, diagnostic ownership and the first failure stay serial.
        let limits = preparer.limits;
        let workers = try_for_each_ordered(
            *jobs,
            pending.into_iter(),
            |_: &mut (), (source, parsed)| {
                let document = CachedDocument::prepare(source, limits, parsed, cancel)?;
                let syntax = supplied_module_syntax(&document.physical.parse)
                    .ok_or(AnalysisError::InvalidSourceRange(source.id()))?;
                let mut stats = SourceCacheStats::default();
                let root = CachedLowering::new(
                    source.clone(),
                    &syntax,
                    includes_tests(sources, source),
                    &mut stats,
                    cancel,
                )?;
                Ok((source, document, root, stats))
            },
            |(source, mut document, root, mut stats)| {
                prepare_document(
                    &mut files,
                    sources,
                    source,
                    (&mut document, Some(root)),
                    &mut stats,
                    &mut preparer,
                    cancel,
                )?;
                cache.stats.misses += 1;
                cache.stats.lowerings += stats.lowerings;
                Ok::<_, AnalysisError>(())
            },
        )?;
        observe::peak("syntax.workers", workers);
    }
    cancel.check()?;
    Ok(files)
}

fn prepare_document(
    files: &mut BTreeMap<FileId, PreparedSource>,
    sources: &SourceSnapshot,
    source: &Arc<SourceFile>,
    (document, mut root): (&mut CachedDocument, Option<CachedLowering>),
    stats: &mut SourceCacheStats,
    preparer: &mut SourcePreparer<'_>,
    cancel: &CancellationToken,
) -> Result<(), AnalysisError> {
    // Discovery and diagnostic assignment belong to the active request, including
    // its choice to reject or report over-limit inline identities.
    let test = includes_tests(sources, source);
    for logical in discover_modules(
        sources,
        source,
        &document.physical.parse,
        test,
        preparer,
        cancel,
    )? {
        cancel.check()?;
        let file = logical.source.id();
        let location = logical.syntax.location();
        let lowering = if file == source.id()
            && let Some(root) = root.take()
        {
            root
        } else {
            document.lower(
                logical.source,
                &logical.syntax,
                &location,
                test,
                stats,
                cancel,
            )?
        };
        let parsed = ParsedModule {
            physical: document.physical.clone(),
            location,
            diagnostics: logical.diagnostics.into(),
        };
        files.insert(
            file,
            PreparedSource {
                parsed,
                lowering,
                authored: None,
            },
        );
    }
    Ok(())
}

/// Enumerates logical modules from one parse and assigns physical diagnostics.
fn discover_modules(
    sources: &SourceSnapshot,
    source: &Arc<SourceFile>,
    parsed: &Parse,
    test: bool,
    preparer: &mut SourcePreparer<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<LogicalSource>, AnalysisError> {
    let root =
        supplied_module_syntax(parsed).ok_or(AnalysisError::InvalidSourceRange(source.id()))?;
    let mut pending = VecDeque::from([(source.clone(), root)]);
    let mut generated = HashSet::default();
    let mut logical = Vec::new();
    while let Some((source, syntax)) = pending.pop_front() {
        cancel.check()?;
        for item in syntax.items() {
            cancel.check()?;
            let ItemView::ModuleDef(module) = item else {
                continue;
            };
            if !test && test_module(module) {
                continue;
            }
            let (Some(name), Some(child)) = (module.name_text(), module.body()) else {
                continue;
            };
            let Some(range) = child.content_range() else {
                continue;
            };
            if !generated.insert((source.id(), name.clone())) {
                continue;
            }
            let id = preparer
                .inline_ids
                .entry((source.id(), name.clone()))
                .or_insert_with(FileId::fresh);
            if sources.file(*id).is_some() {
                *id = FileId::fresh();
            }
            let id = *id;
            match SourceFile::inline_module(&source, &name, id, range) {
                Ok(file) => pending.push_back((Arc::new(file), child)),
                Err(ModuleIdentityError::PathByteLimit)
                    if let Some(errors) = &mut preparer.invalid_children =>
                {
                    let span = module.name().expect("named inline module").body_span();
                    errors.entry(source.origin_id()).or_default().push(
                        Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                            resource: "module identity path bytes",
                            limit: MAX_IDENTITY_PATH_BYTES,
                        })
                        .with_span(span),
                    );
                }
                Err(error) => return Err(error.into()),
            }
        }
        logical.push(LogicalSource {
            source,
            syntax,
            diagnostics: Vec::new(),
        });
    }
    distribute_diagnostics(parsed, &mut logical, cancel)?;
    Ok(logical)
}

fn distribute_diagnostics(
    parsed: &Parse,
    sources: &mut [LogicalSource],
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    for (index, diagnostic) in parsed.diagnostics().iter().enumerate() {
        cancel.check()?;
        let mut owner = 0;
        let mut size = usize::MAX;
        if !matches!(diagnostic.kind, DiagnosticKind::CompileLimitExceeded { .. })
            && let Some(span) = diagnostic.span
        {
            for (candidate, source) in sources.iter().enumerate().skip(1) {
                cancel.check()?;
                let range = source.source.inline_range().expect("inline source");
                // An end-delimiter failure can close several nested recovered blocks.
                // The flat parser diagnostics cannot disambiguate that ownership.
                if matches!(diagnostic.kind, DiagnosticKind::ExpectedBlockEnd)
                    && span.start == range.end
                {
                    owner = 0;
                    break;
                }
                if range.start <= span.start
                    && span.end <= range.end
                    && range.end - range.start < size
                {
                    owner = candidate;
                    size = range.end - range.start;
                }
            }
        }
        sources[owner].diagnostics.push(index);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
