use kagari_source::{line_index::PositionEncoding, source::SourceFile};
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor, value::MapAccessDeserializer},
};
use std::{fmt, marker::PhantomData, process::Output};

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
    pub code: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub slug: Option<String>,
    pub severity: String,
    pub message: String,
    #[serde(deserialize_with = "nullable")]
    pub location: Option<Location>,
    #[serde(deserialize_with = "objects")]
    labels: Vec<Label>,
    notes: Vec<String>,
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
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Record {
    Diagnostic(Box<Diagnostic>),
    Artifact(Artifact),
    Summary {
        command: String,
        succeeded: usize,
        failed: usize,
        incomplete: usize,
        errors: usize,
        warnings: usize,
        exit_code: u8,
    },
}

fn decode(bytes: &[u8]) -> Result<Vec<Record>, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    if !text.ends_with('\n') {
        return Err("JSON stream must end with LF".into());
    }
    text.split_terminator('\n')
        .map(|line| {
            if line.is_empty() || line.bytes().any(|byte| byte.is_ascii_control()) {
                return Err("blank JSON record or unexpected control byte".into());
            }
            serde_json::from_str::<Object<Record>>(line)
                .map(|record| record.0)
                .map_err(|e| e.to_string())
        })
        .collect()
}

#[derive(Debug)]
pub(crate) struct Report {
    pub diagnostics: Vec<Diagnostic>,
    pub artifacts: Vec<Artifact>,
}

/// Check the process envelope before a scenario inspects its own records.
pub(crate) fn report(output: &Output, command: &str, roots: [usize; 3]) -> Report {
    assert!(output.stderr.is_empty(), "{output:?}");
    let mut records = decode(&output.stdout).expect("strict JSON records");
    let Some(Record::Summary {
        command: reported,
        succeeded,
        failed,
        incomplete,
        errors,
        warnings,
        exit_code,
    }) = records.pop()
    else {
        panic!("missing terminal summary: {output:?}");
    };
    assert_eq!(reported, command);
    assert_eq!([succeeded, failed, incomplete], roots, "{output:?}");
    assert_eq!(Some(i32::from(exit_code)), output.status.code());
    let mut diagnostics = Vec::new();
    let mut artifacts = Vec::new();
    for record in records {
        match record {
            Record::Diagnostic(diagnostic) => {
                assert!(artifacts.is_empty(), "diagnostic after artifact");
                assert!(matches!(diagnostic.severity.as_str(), "error" | "warning"));
                diagnostics.push(*diagnostic);
            }
            Record::Artifact(artifact) => {
                assert_eq!(command, "build");
                artifacts.push(artifact);
            }
            Record::Summary { .. } => panic!("multiple summaries"),
        }
    }
    assert_eq!(
        errors,
        diagnostics.iter().filter(|d| d.severity == "error").count()
    );
    assert_eq!(errors + warnings, diagnostics.len());
    Report {
        diagnostics,
        artifacts,
    }
}

fn validate(records: &[Record], source: &str, exit: i32) -> Result<(), String> {
    let Some((
        Record::Summary {
            command,
            exit_code,
            errors,
            warnings,
            ..
        },
        diagnostics,
    )) = records.split_last()
    else {
        return Err("missing terminal summary".into());
    };
    if command != "lint" || i32::from(*exit_code) != exit || diagnostics.is_empty() {
        return Err("wrong command, summary exit or missing diagnostic".into());
    }
    let mut error_count = 0;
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
    for record in diagnostics {
        let Record::Diagnostic(diagnostic) = record else {
            return Err("summary before the final record".into());
        };
        error_count += usize::from(diagnostic.severity == "error");
        if diagnostic.context != "script.kgr"
            || diagnostic.code.is_empty()
            || !matches!(diagnostic.severity.as_str(), "error" | "warning")
        {
            return Err("invalid diagnostic context/code/severity".into());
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
    if *errors != error_count || *warnings != diagnostics.len() - error_count {
        return Err("summary severity totals disagree with emitted diagnostics".into());
    }
    Ok(())
}

fn map_paths(records: &mut [Record], root: &str) -> Result<(), String> {
    let expected = format!("{root}/script.kgr");
    for record in records {
        if let Record::Diagnostic(diagnostic) = record {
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
