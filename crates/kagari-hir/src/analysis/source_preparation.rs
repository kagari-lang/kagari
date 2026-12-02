//! Physical parse retention and logical inline source preparation.

use crate::{
    analysis::error::AnalysisError,
    collections::{HashMap, HashSet},
    lower::{LoweredModule, lower_module_controlled, supplied_module_syntax},
};
use kagari_common::{
    cancellation::{CancellationToken, Cancelled},
    identity::{MAX_IDENTITY_PATH_BYTES, ModuleIdentityError},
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
        views::ItemView,
    },
    parser::{Parse, ParseLimits, ParseOptions, parse},
};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

/// Source limits and the identity allocator for logical inline modules.
pub(super) struct SourcePreparer<'a> {
    pub(super) inline_ids: &'a mut HashMap<(FileId, String), FileId>,
    pub(super) limits: ParseLimits,
    /// Only the diagnostics query may continue without an unrepresentable child.
    pub(super) invalid_children: Option<&'a mut BTreeMap<FileId, Vec<Diagnostic>>>,
}

/// A logical view paired with the exact immutable parse that owns its locator.
#[derive(Debug, Clone)]
pub(crate) struct ParsedModule {
    physical: Arc<Parse>,
    location: ModuleLocation,
    diagnostics: Arc<[usize]>,
}

impl ParsedModule {
    /// Isolated recovery has no sibling views to own the other parser diagnostics.
    pub(super) fn with_all_diagnostics(parsed: Parse, location: ModuleLocation) -> Self {
        Self {
            diagnostics: (0..parsed.diagnostics().len()).collect(),
            physical: Arc::new(parsed),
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
        &self.physical
    }

    pub(super) fn physical_diagnostics(&self) -> &[Diagnostic] {
        self.physical.diagnostics().as_slice()
    }
}

/// One owned logical source entry, independent of any HIR lowering or arena.
pub(super) struct PreparedSyntax {
    pub(super) source: Arc<SourceFile>,
    pub(super) parsed: ParsedModule,
}

pub(super) struct PreparedSource {
    pub(super) parsed: ParsedModule,
    pub(super) lowered: Arc<LoweredModule>,
}

impl PreparedSyntax {
    /// Lowers this logical view from its physical parse.
    fn lower(self, cancel: &CancellationToken) -> Result<PreparedSource, AnalysisError> {
        cancel.check()?;
        let syntax = self.parsed.syntax();
        let lowered = lower_module_controlled(self.source, &syntax, cancel);
        cancel.check()?;
        Ok(PreparedSource {
            parsed: self.parsed,
            lowered: Arc::new(lowered),
        })
    }
}

struct LogicalSource {
    source: Arc<SourceFile>,
    syntax: ModuleSyntax,
    diagnostics: Vec<usize>,
}

pub(super) fn prepare(
    mut preparer: SourcePreparer<'_>,
    sources: &SourceSnapshot,
    cancel: &CancellationToken,
) -> Result<BTreeMap<FileId, PreparedSource>, AnalysisError> {
    let syntax = prepare_syntax(&mut preparer, sources, cancel)?;
    let files = syntax
        .into_iter()
        .map(|(id, input)| Ok((id, input.lower(cancel)?)))
        .collect::<Result<_, AnalysisError>>()?;
    cancel.check()?;
    Ok(files)
}

/// Prepares an owned manifest of supplied sources and their discovered inline modules.
///
/// Physical parses are shared; logical sources retain original byte coordinates and
/// their assigned parser diagnostics. No HIR is constructed.
///
/// Cancellation and invalid supplied inline ranges always abort. An unrepresentable
/// child aborts unless the diagnostics-only caller retains its declaration error.
pub(super) fn prepare_syntax(
    preparer: &mut SourcePreparer<'_>,
    sources: &SourceSnapshot,
    cancel: &CancellationToken,
) -> Result<BTreeMap<FileId, PreparedSyntax>, AnalysisError> {
    let mut files = BTreeMap::new();
    for source in sources.files() {
        cancel.check()?;
        let options = ParseOptions {
            limits: preparer.limits,
        };
        let physical = Arc::new(parse(source, options, cancel)?);
        for logical in discover_modules(source, &physical, preparer, cancel)? {
            cancel.check()?;
            let file = logical.source.id();
            let parsed = ParsedModule {
                physical: physical.clone(),
                location: logical.syntax.location(),
                diagnostics: logical.diagnostics.into(),
            };
            let prepared = PreparedSyntax {
                source: logical.source,
                parsed,
            };
            files.insert(file, prepared);
        }
    }
    cancel.check()?;
    Ok(files)
}

/// Enumerates logical modules from one parse and assigns physical diagnostics.
fn discover_modules(
    source: &Arc<SourceFile>,
    parsed: &Parse,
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
            let (Some(name), Some(child)) = (module.name_text(), module.body()) else {
                continue;
            };
            let Some(range) = child.content_range() else {
                continue;
            };
            if !generated.insert((source.id(), name.clone())) {
                continue;
            }
            let id = *preparer
                .inline_ids
                .entry((source.id(), name.clone()))
                .or_insert_with(FileId::fresh);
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
