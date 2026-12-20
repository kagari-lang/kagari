//! Revision- and generation-bound LSP CodeLens issue and resolve adapters.

use crate::{
    handlers::RequestInput, language::range, library::document_uri, protocol::source_name,
};
use kagari_analyzer::ide::{
    code_lens::{self, LensSite, Relation},
    references::WorkspaceQueries,
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_source::{
    identity::{FileId, Revision},
    source::SourceFile,
};
use lsp_types::{CodeLens, Command, Uri};
use serde::{Deserialize, Serialize};
use serde_json::{Value, to_value};
use std::{
    hash::{BuildHasher, RandomState},
    sync::LazyLock,
};

static STAMPS: LazyLock<RandomState> = LazyLock::new(RandomState::new);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Data {
    uri: Uri,
    file: FileId,
    revision: Revision,
    generation: u64,
    relation: Relation,
    span: Span,
    stamp: String,
}

pub(crate) fn run(
    input: &SourceFile,
    request: &RequestInput<'_>,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let uri = document_uri(input).ok_or("CodeLens input has no document URI")?;
    let features = request.code_lens;
    let lenses = code_lens::sites(input, features.references, features.implementations, cancel)
        .map_err(|_| "CodeLens cancelled")?;
    let mut output = Vec::with_capacity(lenses.len());
    for site in lenses {
        cancel.check().map_err(|_| "CodeLens cancelled")?;
        let mut data = Data {
            uri: uri.clone(),
            file: input.id(),
            revision: input.revision(),
            generation: request.generation,
            relation: site.relation,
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

pub(crate) fn resolve_uri(lens: &CodeLens) -> Result<Uri, String> {
    Ok(decode(lens)?.uri)
}

pub(crate) fn resolve(
    input: &SourceFile,
    request: &RequestInput<'_>,
    mut lens: CodeLens,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let data = decode(&lens)?;
    if data.file != input.id()
        || data.revision != input.revision()
        || data.generation != request.generation
        || document_uri(input).as_ref() != Some(&data.uri)
        || range(input, data.span) != Some(lens.range)
    {
        return Err("CodeLens input no longer matches the current workspace".into());
    }
    let enabled = match data.relation {
        Relation::References => request.code_lens.references,
        Relation::Implementations => request.code_lens.implementations,
    };
    if !enabled {
        return Err("CodeLens relation is disabled".into());
    }
    let workspace = request
        .workspace
        .ok_or("CodeLens resolve has no admitted workspace")?;
    let queries = WorkspaceQueries::new(
        request.views,
        &workspace.views,
        &workspace.physical,
        request.lexical,
    );
    let site = LensSite {
        span: data.span,
        relation: data.relation,
    };
    let locations = code_lens::locations(&queries, input.id(), site, cancel)
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|site| {
            workspace
                .location(site)
                .ok_or("CodeLens site no longer matches its source")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let count = locations.len();
    let label = match (data.relation, count) {
        (Relation::References, 1) => "reference",
        (Relation::References, _) => "references",
        (Relation::Implementations, 1) => "implementation",
        (Relation::Implementations, _) => "implementations",
    };
    cancel.check().map_err(|_| "CodeLens cancelled")?;
    let arguments =
        to_value((data.uri, lens.range.start, locations)).map_err(|error| error.to_string())?;
    let Value::Array(arguments) = arguments else {
        unreachable!("tuple serializes as a list")
    };
    lens.command = Some(Command::new(
        format!("{count} {label}"),
        "kagari.peekReferences".into(),
        Some(arguments),
    ));
    to_value(lens).map_err(|error| error.to_string())
}

fn decode(lens: &CodeLens) -> Result<Data, String> {
    let value = lens.data.as_ref().ok_or("missing CodeLens resolve data")?;
    let data =
        Data::deserialize(value).map_err(|error| format!("invalid CodeLens data: {error}"))?;
    if data.stamp != data.signature() {
        return Err("invalid CodeLens identity".into());
    }
    source_name(&data.uri)?;
    Ok(data)
}

impl Data {
    fn signature(&self) -> String {
        let stamp = STAMPS.hash_one((
            self.uri.as_str(),
            self.file,
            self.revision,
            self.generation,
            self.relation,
            self.span.start,
            self.span.end,
        ));
        format!("{stamp:016x}")
    }
}
