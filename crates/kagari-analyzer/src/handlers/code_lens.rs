//! Revision- and generation-bound LSP CodeLens issue and resolve adapters.

use crate::{
    handlers::{DocumentRequest, RequestInput},
    language::range,
    library::{self, document_uri},
    protocol::source_name,
    state::{CodeLensConfig, text::OpenDocument},
};
use kagari_analyzer::{
    ide::{
        code_lens::{self, LensKind, LensOptions, Relation, Runnable},
        references::WorkspaceQueries,
    },
    workspace::discovery::CommittedProjectGraph,
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_package::manifest::MANIFEST_NAME;
use kagari_source::{
    identity::{FileId, Revision},
    source::SourceFile,
};
use lsp_types::{CodeLens, Command, Uri};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, to_value};
use std::{
    hash::{BuildHasher, RandomState},
    path::{Path, PathBuf},
    sync::LazyLock,
};

const PEEK: &str = "kagari.peekReferences";
const RUN: &str = "kagari.run";
const DEBUG: &str = "kagari.debug";
const RUN_TESTS: &str = "kagari.runTests";
static STAMPS: LazyLock<RandomState> = LazyLock::new(RandomState::new);

#[derive(Clone, Copy, Default)]
pub(crate) struct Commands {
    peek: bool,
    run: bool,
    debug: bool,
    run_tests: bool,
}

impl Commands {
    pub(super) fn negotiate(experimental: Option<&Value>) -> Self {
        let mut commands = Self::default();
        let Some(names) = experimental
            .and_then(|value| value.pointer("/kagari/commands"))
            .and_then(Value::as_array)
        else {
            return commands;
        };
        for name in names {
            match name.as_str() {
                Some(PEEK) => commands.peek = true,
                Some(RUN) => commands.run = true,
                Some(DEBUG) => commands.debug = true,
                Some(RUN_TESTS) => commands.run_tests = true,
                Some(_) => (),
                None => return Self::default(),
            }
        }
        commands
    }

    fn options(self, config: CodeLensConfig) -> LensOptions {
        LensOptions {
            references: self.peek && config.references,
            implementations: self.peek && config.implementations,
            run: self.run && config.runnables,
            debug: self.debug && config.runnables,
            run_tests: self.run_tests && config.runnables,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Capture {
    pub(crate) file: FileId,
    open: Option<(u64, i32)>,
    options: LensOptions,
}

impl Capture {
    pub(crate) fn new(
        file: FileId,
        open: Option<&OpenDocument>,
        commands: Commands,
        config: CodeLensConfig,
    ) -> Self {
        Self {
            file,
            open: open.map(|doc| (doc.epoch, doc.version)),
            options: commands.options(config),
        }
    }

    pub(crate) fn current(
        self,
        open: Option<&OpenDocument>,
        commands: Commands,
        config: CodeLensConfig,
    ) -> bool {
        self.open == open.map(|doc| (doc.epoch, doc.version))
            && self.options == commands.options(config)
    }

    pub(crate) fn needs_target(self, source: &SourceFile) -> bool {
        let path = Path::new(source.name());
        (self.options.run || self.options.debug || self.options.run_tests)
            && path.is_absolute()
            && path.extension().is_some_and(|ext| ext == "kgr")
            && !library::reserved(source.name())
    }

    pub(crate) fn input<'a>(
        self,
        request: &DocumentRequest,
        source: &SourceFile,
        graphs: impl Iterator<Item = &'a CommittedProjectGraph>,
    ) -> Input {
        let navigation =
            matches!(request, DocumentRequest::ResolveLens(resolve) if resolve.navigation());
        let target = if !navigation && self.needs_target(source) {
            target(source, graphs)
        } else {
            None
        };
        let mut options = self.options;
        options.run &= target.is_some();
        options.debug &= matches!(target, Some(Target::Standalone));
        options.run_tests &= matches!(target, Some(Target::Package { .. }));
        Input {
            options,
            open: self.open,
            target,
        }
    }
}

#[derive(Default)]
pub(crate) struct Input {
    options: LensOptions,
    open: Option<(u64, i32)>,
    target: Option<Target>,
}

impl Input {
    pub(crate) fn is_empty(&self) -> bool {
        self.options == LensOptions::default()
    }
}

enum Target {
    Standalone,
    Package { manifest: PathBuf, package: String },
}

// Every binding votes, including non-members and non-root modules. Filtering
// those out first could turn a shared file into a seemingly unique entry.
fn target<'a>(
    source: &SourceFile,
    graphs: impl Iterator<Item = &'a CommittedProjectGraph>,
) -> Option<Target> {
    let mut selected = None;
    for graph in graphs {
        if graph.contains_declaration_path(source.name()) {
            return None;
        }
        for (package, module, member) in graph.authored_modules(source.id()) {
            if selected.is_some() || !member || !module.is_root() {
                return None;
            }
            selected = Some(Target::Package {
                manifest: graph.root().join(MANIFEST_NAME),
                package: package.to_owned(),
            });
        }
    }
    Some(selected.unwrap_or(Target::Standalone))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Data {
    uri: Uri,
    file: FileId,
    revision: Revision,
    generation: u64,
    open: Option<(u64, i32)>,
    kind: LensKind,
    span: Span,
    stamp: String,
}

pub(super) fn run(
    input: &SourceFile,
    request: &RequestInput<'_>,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let uri = document_uri(input).ok_or("CodeLens input has no document URI")?;
    let lenses = code_lens::sites(input, request.code_lens.options, cancel)
        .map_err(|_| "CodeLens cancelled")?;
    let mut output = Vec::with_capacity(lenses.len());
    for site in lenses {
        cancel.check().map_err(|_| "CodeLens cancelled")?;
        let mut data = Data {
            uri: uri.clone(),
            file: input.id(),
            revision: input.revision(),
            generation: request.generation,
            open: request.code_lens.open,
            kind: site.kind,
            span: site.span,
            stamp: String::new(),
        };
        data.stamp = data.signature();
        output.push(CodeLens {
            range: range(input, site.span).ok_or("CodeLens has an invalid source site")?,
            command: None,
            data: Some(to_value(data).map_err(|error| error.to_string())?),
        });
    }
    to_value(output).map_err(|error| error.to_string())
}

pub(crate) struct Resolve {
    data: Data,
    lens: CodeLens,
}

impl Resolve {
    pub(super) fn decode(lens: CodeLens) -> Result<Self, String> {
        let value = lens.data.as_ref().ok_or("missing CodeLens resolve data")?;
        let data =
            Data::deserialize(value).map_err(|error| format!("invalid CodeLens data: {error}"))?;
        if data.stamp != data.signature() || lens.command.is_some() {
            return Err("invalid CodeLens identity".into());
        }
        source_name(&data.uri)?;
        Ok(Self { data, lens })
    }

    pub(super) fn uri(&self) -> &Uri {
        &self.data.uri
    }

    pub(super) fn navigation(&self) -> bool {
        matches!(self.data.kind, LensKind::Navigation(_))
    }

    pub(super) fn run(
        self,
        input: &SourceFile,
        request: &RequestInput<'_>,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        let Self { data, mut lens } = self;
        if data.file != input.id()
            || data.revision != input.revision()
            || data.generation != request.generation
            || data.open != request.code_lens.open
            || document_uri(input).as_ref() != Some(&data.uri)
            || range(input, data.span) != Some(lens.range)
        {
            return Err("CodeLens input no longer matches the current workspace".into());
        }
        if !request.code_lens.options.allows(data.kind) {
            return Err("CodeLens command is disabled or unavailable".into());
        }
        lens.command = Some(match data.kind {
            LensKind::Navigation(relation) => navigation(request, &data, &lens, relation, cancel)?,
            LensKind::Runnable(action) => {
                let (title, command) = match action {
                    Runnable::Run => ("Run", RUN),
                    Runnable::Debug => ("Debug", DEBUG),
                    Runnable::RunTests => ("Run Tests", RUN_TESTS),
                };
                let file = input.name();
                let argument = match request
                    .code_lens
                    .target
                    .as_ref()
                    .ok_or("missing runnable target")?
                {
                    Target::Standalone => json!({"file": file}),
                    Target::Package { manifest, package } => {
                        json!({"file": file, "manifest": manifest, "package": package})
                    }
                };
                Command::new(title.into(), command.into(), Some(vec![argument]))
            }
        });
        to_value(lens).map_err(|error| error.to_string())
    }
}

fn navigation(
    request: &RequestInput<'_>,
    data: &Data,
    lens: &CodeLens,
    relation: Relation,
    cancel: &CancellationToken,
) -> Result<Command, String> {
    let workspace = request
        .workspace
        .ok_or("CodeLens resolve has no admitted workspace")?;
    let queries = WorkspaceQueries::new(
        request.views,
        &workspace.views,
        &workspace.physical,
        request.lexical,
    );
    let locations = code_lens::locations(&queries, data.file, data.span, relation, cancel)
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|site| {
            workspace
                .location(site)
                .ok_or("CodeLens site no longer matches its source")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let count = locations.len();
    let label = match (relation, count) {
        (Relation::References, 1) => "reference",
        (Relation::References, _) => "references",
        (Relation::Implementations, 1) => "implementation",
        (Relation::Implementations, _) => "implementations",
    };
    cancel.check().map_err(|_| "CodeLens cancelled")?;
    let arguments =
        to_value((&data.uri, lens.range.start, locations)).map_err(|error| error.to_string())?;
    let Value::Array(arguments) = arguments else {
        unreachable!("tuple serializes as a list")
    };
    Ok(Command::new(
        format!("{count} {label}"),
        PEEK.into(),
        Some(arguments),
    ))
}

impl Data {
    fn signature(&self) -> String {
        let stamp = STAMPS.hash_one((
            self.uri.as_str(),
            self.file,
            self.revision,
            self.generation,
            self.open,
            self.kind,
            self.span.start,
            self.span.end,
        ));
        format!("{stamp:016x}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::iter;

    #[test]
    fn navigation_resolve_never_polls_runnable_graphs_with_mixed_options() {
        let source = SourceFile::new(concat!(env!("CARGO_MANIFEST_DIR"), "/root.kgr"), "");
        let commands = Commands {
            peek: true,
            run: true,
            ..Default::default()
        };
        let config = CodeLensConfig {
            references: true,
            implementations: true,
            runnables: true,
        };
        let capture = Capture::new(source.id(), None, commands, config);
        assert!(capture.needs_target(&source));
        for relation in [Relation::References, Relation::Implementations] {
            let kind = LensKind::Navigation(relation);
            let request = DocumentRequest::ResolveLens(Box::new(Resolve {
                data: Data {
                    uri: document_uri(&source).unwrap(),
                    file: source.id(),
                    revision: source.revision(),
                    generation: 1,
                    open: None,
                    kind,
                    span: Span::new(0, 0),
                    stamp: String::new(),
                },
                lens: CodeLens {
                    range: Default::default(),
                    command: None,
                    data: None,
                },
            }));
            assert!(!request.is_text_only());
            assert!(request.needs_all_contexts());
            let graphs = iter::from_fn(|| panic!("navigation scanned runnable graphs"));
            let input = capture.input(&request, &source, graphs);
            assert!(input.options.allows(kind));
            assert!(input.target.is_none());
        }
    }
}
