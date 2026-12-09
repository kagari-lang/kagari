//! External checks opt in to a versioned frozen-input and digest-receipt protocol.

use super::{
    CheckFile, check_cancel,
    process::{self, Output},
};
use crate::{language, state::ExternalCheckCommand};
use blake3::{Hash as BlakeDigest, hash};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity, span::Span};
use kagari_sema::db::ProjectView;
use kagari_source::{
    identity::FileId, package::PackageEnvironment, source::SourceFile,
    source_database::SourceSnapshot,
};
use lsp_types::{Diagnostic, DiagnosticSeverity, NumberOrString};
use serde::{Deserialize, Serialize};
use serde_json::{from_slice, to_vec, to_writer};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, BufWriter, Error, Seek, Write},
    path::Path,
    sync::Arc,
};

use tempfile::tempfile;

const PROTOCOL: &str = "kagari-check-v1";

/// Minted only after the worker has verified the complete input receipt. The
/// immutable allocation is the captured physical source, not a projected copy.
pub(crate) struct VerifiedSource(Arc<SourceFile>);

impl VerifiedSource {
    pub(crate) fn matches(&self, live: &Arc<SourceFile>) -> bool {
        Arc::ptr_eq(&self.0, live)
    }
}

pub(super) type Verified = BTreeMap<FileId, (VerifiedSource, Vec<Diagnostic>)>;

pub(super) fn verify(
    command: &ExternalCheckCommand,
    directory: &Path,
    view: &ProjectView,
    files: &[CheckFile],
    cancel: &CancellationToken,
) -> Result<Verified, String> {
    let input = FrozenInput::capture(view.physical_sources(), cancel)?;
    let output = process::execute(command, directory, Some(input.file(cancel)?), cancel)
        .map_err(|error| error.to_string())?;
    if !matches!(output.status.code(), Some(0 | 1)) {
        return Err(command_failure(directory, &output));
    }
    let report = from_slice::<Report>(&output.stdout)
        .map_err(|error| format!("invalid external check report: {error}"))?;
    input.verified_report(report, files, cancel)
}

pub(super) fn unverified(
    command: &ExternalCheckCommand,
    directory: &Path,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let output =
        process::execute(command, directory, None, cancel).map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(command_failure(directory, &output))
    }
}

fn command_failure(directory: &Path, output: &Output) -> String {
    let message = if output.stderr.is_empty() {
        &output.stdout
    } else {
        &output.stderr
    };
    let message = String::from_utf8_lossy(&message[..message.len().min(1024)]);
    format!(
        "external check at {} returned {}: {}",
        directory.display(),
        output.status,
        message.trim()
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FrozenInput<'a> {
    protocol: &'static str,
    bindings: String,
    packages: BTreeMap<&'a str, Scope<'a>>,
    files: BTreeMap<&'a str, FrozenFile<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Scope<'a> {
    aliases: BTreeMap<&'a str, &'a str>,
    prelude: Option<Module<'a>>,
    selection: Option<String>,
}

#[derive(Serialize)]
struct Module<'a> {
    package: &'a str,
    path: Vec<&'a str>,
}

impl<'a> Module<'a> {
    fn from_identity(identity: &'a ModuleIdentity) -> Self {
        Self {
            package: identity.package().as_str(),
            path: identity.segments().collect(),
        }
    }
}

#[derive(Serialize)]
struct FrozenFile<'a> {
    module: Module<'a>,
    text: &'a str,
    digest: String,
}

impl<'a> FrozenInput<'a> {
    fn capture(sources: &'a SourceSnapshot, cancel: &CancellationToken) -> Result<Self, String> {
        let packages = package_scopes(sources.packages());
        let mut files = BTreeMap::new();
        for source in sources.files() {
            check_cancel(cancel)?;
            let file = FrozenFile {
                module: Module::from_identity(source.module_identity()),
                text: source.text(),
                digest: hash(source.text().as_bytes()).to_hex().to_string(),
            };
            if files.insert(source.name(), file).is_some() {
                return Err("external check received duplicate frozen source paths".into());
            }
        }
        let modules: BTreeMap<_, _> = files
            .iter()
            .map(|(&path, file)| (path, &file.module))
            .collect();
        let bindings = to_vec(&(&packages, modules)).map_err(|error| error.to_string())?;
        Ok(Self {
            protocol: PROTOCOL,
            bindings: hash(&bindings).to_hex().to_string(),
            packages,
            files,
        })
    }

    fn file(&self, cancel: &CancellationToken) -> Result<File, String> {
        let mut file = tempfile().map_err(|error| error.to_string())?;
        let mut writer = SnapshotWriter {
            output: BufWriter::new(&mut file),
            cancel,
        };
        to_writer(&mut writer, self).map_err(|error| error.to_string())?;
        writer.flush().map_err(|error| error.to_string())?;
        drop(writer);
        file.rewind().map_err(|error| error.to_string())?;
        Ok(file)
    }

    fn verified_report(
        &self,
        report: Report,
        files: &[CheckFile],
        cancel: &CancellationToken,
    ) -> Result<Verified, String> {
        if report.protocol != PROTOCOL
            || report.bindings != self.bindings
            || report.files.len() != self.files.len()
        {
            return Err("external check receipt does not identify the frozen context".into());
        }
        let mut covered = BTreeMap::new();
        for entry in report.files {
            check_cancel(cancel)?;
            if self
                .files
                .get(entry.path.as_str())
                .is_none_or(|input| entry.digest != input.digest)
                || covered.insert(entry.path, ()).is_some()
            {
                return Err("external check receipt does not match the frozen source bytes".into());
            }
        }
        let mut by_path = BTreeMap::new();
        let mut verified = BTreeMap::new();
        for file in files {
            check_cancel(cancel)?;
            let frozen = self.files.get(file.source.name());
            if frozen.is_none_or(|frozen| frozen.text != file.source.text()) {
                return Err(
                    "external check receipt does not match the captured physical source".into(),
                );
            }
            by_path.insert(file.source.name(), &file.source);
            verified.insert(
                file.source.id(),
                (VerifiedSource(file.source.clone()), Vec::new()),
            );
        }
        for diagnostic in report.diagnostics {
            check_cancel(cancel)?;
            // Bundled inputs are checked as part of the receipt but do not have an editor URI.
            let Some(file) = by_path.get(diagnostic.path.as_str()) else {
                if !self.files.contains_key(diagnostic.path.as_str()) {
                    return Err(
                        "external check reported a diagnostic outside the frozen context".into(),
                    );
                }
                continue;
            };
            let item = diagnostic.project(file)?;
            verified
                .get_mut(&file.id())
                .expect("verified source")
                .1
                .push(item);
        }
        Ok(verified)
    }
}

struct SnapshotWriter<'a> {
    output: BufWriter<&'a mut File>,
    cancel: &'a CancellationToken,
}

impl Write for SnapshotWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        check_cancel(self.cancel).map_err(Error::other)?;
        self.output.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        check_cancel(self.cancel).map_err(Error::other)?;
        self.output.flush()
    }
}

fn package_scopes(packages: &PackageEnvironment) -> BTreeMap<&str, Scope<'_>> {
    packages
        .scopes()
        .iter()
        .map(|(package, scope)| {
            let aliases = scope
                .dependency_aliases
                .iter()
                .map(|(alias, target)| (alias.as_str(), target.as_str()))
                .collect();
            let prelude = scope.prelude.as_ref().map(Module::from_identity);
            let selection = scope.selection_fingerprint.as_ref().map(|fingerprint| {
                BlakeDigest::from_bytes(*fingerprint.as_bytes())
                    .to_hex()
                    .to_string()
            });
            (
                package.as_str(),
                Scope {
                    aliases,
                    prelude,
                    selection,
                },
            )
        })
        .collect()
}

#[derive(Deserialize)]
struct Report {
    protocol: String,
    bindings: String,
    files: Vec<Receipt>,
    diagnostics: Vec<ExternalDiagnostic>,
}

#[derive(Deserialize)]
struct Receipt {
    path: String,
    digest: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExternalDiagnostic {
    path: String,
    byte_start: usize,
    byte_end: usize,
    severity: ExternalSeverity,
    code: String,
    message: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum ExternalSeverity {
    Error,
    Warning,
}

impl ExternalDiagnostic {
    fn project(self, source: &SourceFile) -> Result<Diagnostic, String> {
        if self.byte_start > self.byte_end {
            return Err("external check returned a reversed diagnostic range".into());
        }
        let range = language::range(source, Span::new(self.byte_start, self.byte_end))
            .ok_or("external check returned an invalid UTF-8 byte range")?;
        Ok(Diagnostic {
            range,
            severity: Some(match self.severity {
                ExternalSeverity::Error => DiagnosticSeverity::ERROR,
                ExternalSeverity::Warning => DiagnosticSeverity::WARNING,
            }),
            code: Some(NumberOrString::String(self.code)),
            source: Some("kagari-external-check".into()),
            message: self.message,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipt_invalidates_on_a_changed_dependency_even_when_the_reported_file_matches() {
        let cancel = CancellationToken::default();
        let app = Arc::new(SourceFile::new("app.kgr", "// app"));
        let provider = Arc::new(SourceFile::new("dep.kgr", "// current dependency"));
        let snapshot = SourceSnapshot::single_file(app.clone())
            .include_files([provider.clone()], &cancel)
            .unwrap();
        let input = FrozenInput::capture(&snapshot, &cancel).unwrap();
        let report = |dependency: &str| Report {
            protocol: PROTOCOL.into(),
            bindings: input.bindings.clone(),
            files: vec![
                Receipt {
                    path: app.name().into(),
                    digest: hash(app.text().as_bytes()).to_hex().to_string(),
                },
                Receipt {
                    path: provider.name().into(),
                    digest: hash(dependency.as_bytes()).to_hex().to_string(),
                },
            ],
            diagnostics: Vec::new(),
        };
        let visible = [CheckFile {
            source: app.clone(),
            client_version: Some(1),
        }];
        let exact = input
            .verified_report(report(provider.text()), &visible, &cancel)
            .unwrap();
        assert!(exact[&app.id()].0.matches(&app));
        assert!(matches!(
            input.verified_report(report("// old dependency"), &visible, &cancel),
            Err(error) if error == "external check receipt does not match the frozen source bytes"
        ));
    }
}
