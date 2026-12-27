use kagari_base::decode_limits::bounded_unique_map;
use kagari_source::{line_index::PositionEncoding, source::SourceFile};
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor, value::MapAccessDeserializer},
};
use std::{collections::BTreeMap, fmt, marker::PhantomData, process::Output};

// Serde structs and internally tagged enums also accept positional sequences. CLI
// records, locations and labels are objects; MapAccess preserves derive's field checks.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(ObjectVisitor(PhantomData))
    }
}

struct ObjectVisitor<T>(PhantomData<T>);

impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
    type Value = Object<T>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a CLI diagnostic object")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        T::deserialize(MapAccessDeserializer::new(map)).map(Object)
    }
}

fn object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<T, D::Error> {
    Object::<T>::deserialize(deserializer).map(|object| object.0)
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Position {
    line: usize,
    column: usize,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Location {
    pub path: String,
    revision: u64,
    pub byte_start: usize,
    pub byte_end: usize,
    #[serde(deserialize_with = "object")]
    start: Position,
    #[serde(deserialize_with = "object")]
    end: Position,
}

fn nullable<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Location>, D::Error> {
    Option::<Object<Location>>::deserialize(deserializer)
        .map(|location| location.map(|location| location.0))
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Style {
    Primary,
    Secondary,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Label {
    #[serde(deserialize_with = "nullable")]
    location: Option<Location>,
    style: Style,
    message: String,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Applicability {
    MachineApplicable,
    MaybeIncorrect,
    HasPlaceholders,
    Unspecified,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Edit {
    #[serde(deserialize_with = "object")]
    location: Location,
    replacement: String,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Suggestion {
    message: String,
    applicability: Applicability,
    #[serde(deserialize_with = "objects")]
    edits: Vec<Edit>,
}

fn objects<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Vec<T>, D::Error> {
    Vec::<Object<T>>::deserialize(deserializer)
        .map(|items| items.into_iter().map(|item| item.0).collect())
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Diagnostic {
    pub context: String,
    pub mode: Option<String>,
    pub code: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub slug: Option<String>,
    pub severity: String,
    pub message: String,
    #[serde(deserialize_with = "nullable")]
    pub location: Option<Location>,
    #[serde(deserialize_with = "objects")]
    labels: Vec<Label>,
    pub notes: Vec<String>,
    helps: Vec<String>,
    #[serde(deserialize_with = "objects")]
    suggestions: Vec<Suggestion>,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Artifact {
    pub context: String,
    pub kind: String,
    pub path: String,
    pub dependencies: Vec<String>,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Declaration {
    pub path: String,
    pub byte_start: usize,
    pub byte_end: usize,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Failure {
    pub kind: String,
    pub code: String,
    pub message: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub location: Option<Declaration>,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Test {
    pub context: String,
    pub name: String,
    #[serde(deserialize_with = "object")]
    pub location: Declaration,
    pub status: String,
    pub elapsed_ns: Option<u64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub error: Option<Failure>,
    pub output: String,
    pub output_truncated: bool,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Record {
    Diagnostic(Box<Diagnostic>),
    Artifact(Artifact),
    Test(Box<Test>),
    Summary(Summary),
}

type Counts = BTreeMap<String, usize>;

fn counts<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Counts, D::Error> {
    bounded_unique_map(deserializer, usize::MAX, "diagnostic counts")
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Summary {
    command: String,
    succeeded: usize,
    failed: usize,
    incomplete: usize,
    errors: usize,
    warnings: usize,
    #[serde(deserialize_with = "counts")]
    errors_by_code: Counts,
    #[serde(deserialize_with = "counts")]
    warnings_by_code: Counts,
    truncated: bool,
    exit_code: u8,
    cases: Option<Counts>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Report {
    pub diagnostics: Vec<Diagnostic>,
    pub artifacts: Vec<Artifact>,
    pub tests: Vec<Test>,
    pub filtered_out: usize,
    summary: Summary,
}

fn decode(bytes: &[u8]) -> Result<Report, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    if !text.ends_with('\n') {
        return Err("JSON stream must end with LF".into());
    }
    let mut diagnostics = Vec::new();
    let mut artifacts = Vec::new();
    let mut tests = Vec::new();
    let mut summary = None;
    let mut errors = Counts::new();
    let mut warnings = Counts::new();
    for line in text.split_terminator('\n') {
        if line.is_empty() || line.bytes().any(|byte| byte.is_ascii_control()) {
            return Err("blank JSON record or unexpected control byte".into());
        }
        if summary.is_some() {
            return Err("record after terminal summary".into());
        }
        let Object(record) =
            serde_json::from_str::<Object<Record>>(line).map_err(|e| e.to_string())?;
        match record {
            Record::Diagnostic(diagnostic) => {
                if !artifacts.is_empty() || diagnostic.code.is_empty() {
                    return Err("diagnostic after artifact or missing code".into());
                }
                let counts = match diagnostic.severity.as_str() {
                    "error" => &mut errors,
                    "warning" => &mut warnings,
                    _ => return Err("unknown severity".into()),
                };
                *counts.entry(diagnostic.code.clone()).or_default() += 1;
                diagnostics.push(*diagnostic);
            }
            Record::Artifact(artifact) => artifacts.push(artifact),
            Record::Test(test) => tests.push(*test),
            Record::Summary(record) => summary = Some(record),
        }
    }
    let summary = summary.ok_or("missing terminal summary")?;
    if !artifacts.is_empty() && summary.command != "build" {
        return Err("artifact outside a build".into());
    }
    let filtered_out = match &summary.cases {
        Some(counts) if summary.command == "test" => {
            let statuses = ["listed", "passed", "failed", "cancelled", "not_run"];
            if counts.len() != statuses.len() + 1
                || statuses.iter().any(|&s| {
                    counts.get(s).copied() != Some(tests.iter().filter(|t| t.status == s).count())
                })
                || tests.iter().any(|t| !statuses.contains(&t.status.as_str()))
            {
                return Err("case summary disagrees with test records".into());
            }
            *counts
                .get("filtered_out")
                .ok_or("missing filtered_out count")?
        }
        None if tests.is_empty() && summary.command != "test" => 0,
        _ => return Err("missing test summary or tests outside a test command".into()),
    };
    if summary.errors_by_code != errors
        || summary.warnings_by_code != warnings
        || summary.errors != errors.values().sum::<usize>()
        || summary.warnings != warnings.values().sum::<usize>()
    {
        return Err("summary counts disagree with emitted diagnostics".into());
    }
    Ok(Report {
        diagnostics,
        artifacts,
        tests,
        filtered_out,
        summary,
    })
}

/// Check the process envelope before a scenario inspects its own records.
pub(crate) fn report(output: &Output, command: &str, roots: [usize; 3]) -> Report {
    assert!(output.stderr.is_empty(), "{output:?}");
    let report = decode(&output.stdout).expect("strict JSON records");
    let summary = &report.summary;
    assert_eq!(summary.command, command);
    assert_eq!(
        [summary.succeeded, summary.failed, summary.incomplete],
        roots,
        "{output:?}"
    );
    assert_eq!(Some(i32::from(summary.exit_code)), output.status.code());
    assert!(!summary.truncated, "{summary:?}");
    report
}

fn validate(report: &Report, source: &str, exit: i32) -> Result<(), String> {
    let summary = &report.summary;
    if summary.command != "lint"
        || i32::from(summary.exit_code) != exit
        || report.diagnostics.is_empty()
    {
        return Err("wrong command, summary exit or missing diagnostic".into());
    }
    if summary.truncated {
        return Err("unexpected truncation in lint fixture".into());
    }
    let source = SourceFile::new("script.kgr", source);
    let check = |location: &Location| -> Result<(), String> {
        if location.path != "$FIXTURE/script.kgr" || location.revision != 1 {
            return Err("unexpected source path or revision".into());
        }
        if source
            .text()
            .get(location.byte_start..location.byte_end)
            .is_none()
        {
            return Err("invalid source byte range".into());
        }
        for (byte, expected) in [
            (location.byte_start, &location.start),
            (location.byte_end, &location.end),
        ] {
            let actual = source
                .position(byte, PositionEncoding::Utf8)
                .ok_or("invalid source position")?;
            if (actual.line, actual.character) != (expected.line, expected.column) {
                return Err("source position does not match byte range".into());
            }
        }
        Ok(())
    };
    for diagnostic in &report.diagnostics {
        if diagnostic.context != "script.kgr" {
            return Err("invalid diagnostic context".into());
        }
        if let Some(location) = &diagnostic.location {
            check(location)?;
        }
        for label in &diagnostic.labels {
            if let Some(location) = &label.location {
                if label.style == Style::Primary && Some(location) != diagnostic.location.as_ref() {
                    return Err("primary label differs from diagnostic location".into());
                }
                check(location)?;
            }
        }
        for suggestion in &diagnostic.suggestions {
            if suggestion.edits.is_empty() {
                return Err("empty suggestion".into());
            }
            for edit in &suggestion.edits {
                check(&edit.location)?;
            }
        }
    }
    Ok(())
}

fn map_paths(report: &mut Report, root: &str) -> Result<(), String> {
    let expected = format!("{root}/script.kgr");
    for diagnostic in &mut report.diagnostics {
        let labels = diagnostic
            .labels
            .iter_mut()
            .filter_map(|label| label.location.as_mut());
        let edits = diagnostic
            .suggestions
            .iter_mut()
            .flat_map(|suggestion| &mut suggestion.edits)
            .map(|edit| &mut edit.location);
        for location in diagnostic.location.iter_mut().chain(labels).chain(edits) {
            if location.path != expected {
                return Err(format!("unreviewed diagnostic path: {:?}", location.path));
            }
            location.path = "$FIXTURE/script.kgr".into();
        }
    }
    Ok(())
}

pub(super) fn expected(bytes: &[u8], source: &str, exit: i32) -> Result<(), String> {
    validate(&decode(bytes)?, source, exit)
}

pub(super) fn compare(
    actual: &[u8],
    expected: &[u8],
    root: &str,
    source: &str,
    exit: i32,
) -> Result<(), String> {
    let mut actual = decode(actual)?;
    map_paths(&mut actual, root)?;
    validate(&actual, source, exit)?;
    let expected = decode(expected)?;
    validate(&expected, source, exit)?;
    if actual != expected {
        return Err(format!(
            "JSON records differ\nactual: {actual:#?}\nexpected: {expected:#?}"
        ));
    }
    Ok(())
}

pub(super) fn human(bytes: &[u8], root: &str) -> Result<Vec<u8>, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    let expected = format!("{root}/script.kgr");
    let mut result = String::new();
    for line in text.split_inclusive('\n') {
        if let Some(location) = line.strip_prefix("  --> ") {
            let (path_line, column) = location.rsplit_once(':').ok_or("missing display column")?;
            let (path, number) = path_line.rsplit_once(':').ok_or("missing display line")?;
            if path != expected
                || number.parse::<usize>().is_err()
                || column
                    .strip_suffix('\n')
                    .unwrap_or(column)
                    .parse::<usize>()
                    .is_err()
            {
                return Err("unreviewed human source location".into());
            }
            result.push_str("  --> $FIXTURE/script.kgr:");
            result.push_str(number);
            result.push(':');
            result.push_str(column);
        } else {
            result.push_str(line);
        }
    }
    Ok(result.into_bytes())
}
