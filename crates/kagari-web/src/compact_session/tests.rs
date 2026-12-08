use crate::{ARTIFACT_BYTES, tests::response};
use kagari::engine::{
    bundled_image::{CompactImage, generate_compact},
    source::compact::{CompactArtifactOptions, export, staged_standard},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::{
    artifact::{CompactArtifact, CompactArtifactError},
    wire,
    word::CompactOp,
};
use kagari_runtime::compact::DriveStatus;
use kagari_source::source::SourceFile;
use kagari_stdlib::{io, portable::compact_installation};
use serde_json::{Value, json};
use std::sync::OnceLock;

use super::Session;

const PRINT: &str = include_str!("../../tests/fixtures/browser-artifact.kgr");
const LOOP: &str = include_str!("../../tests/fixtures/compact-loop.kgr");
const UNIT: &str = include_str!("../../tests/fixtures/protocol-owner.kgr");

fn images() -> [(&'static [u8], &'static str); 2] {
    static IMAGES: OnceLock<[CompactImage; 2]> = OnceLock::new();
    IMAGES
        .get_or_init(|| {
            generate_compact(false, &CancellationToken::default())
                .unwrap()
                .try_into()
                .ok()
                .expect("Core and Std images")
        })
        .each_ref()
        .map(|image| (image.bytes.as_slice(), image.map.as_str()))
}

fn browser() -> Session {
    let [core, standard] = images();
    Session::from_images(core, standard).unwrap()
}

fn artifact(text: &str, retain_source: bool) -> Vec<u8> {
    let [core, standard] = images();
    let cancel = CancellationToken::default();
    let (sdk, _) = staged_standard(
        core,
        standard,
        io::bindings(|_, _| panic!("export must not execute application code")),
        None,
        &cancel,
    )
    .unwrap();
    let checked = sdk
        .compile_source(SourceFile::new("memory://fixture.kgr", text))
        .unwrap();
    export(
        &checked,
        CompactArtifactOptions {
            retain_source,
            ..Default::default()
        },
    )
    .unwrap()
    .to_bytes(&cancel)
    .unwrap()
}

fn finish(browser: &mut Session) -> Value {
    for _ in 0..64 {
        let driven = response(browser.drive(1000));
        if driven["status"] != "runnable" {
            return driven;
        }
    }
    panic!("fixture did not finish within 64 slices");
}

#[test]
fn compact_artifact_load_checks_non_entry_code_and_source_before_replacing_actor() {
    let cancel = CancellationToken::default();
    let printed = artifact(PRINT, false);
    let retained = artifact(PRINT, true);
    let mut corrupted_source = retained.clone();
    let source_start = 12 + u32::from_le_bytes(retained[4..8].try_into().unwrap()) as usize;
    corrupted_source[source_start] ^= 1; // SourcePackage's executable fingerprint.
    assert!(matches!(
        CompactArtifact::from_bytes(&corrupted_source, &cancel),
        Err(CompactArtifactError::Source(_))
    ));
    let mut draft = CompactArtifact::from_bytes(&artifact(LOOP, false), &cancel)
        .unwrap()
        .into_parts()
        .0
        .into_parts()
        .program;
    let spin = draft
        .functions
        .iter_mut()
        .find(|body| body.identity.declaration.name() == Some("spin"))
        .unwrap();
    spin.words[0] = CompactOp(u32::MAX);
    let executable = wire::encode(&draft, &cancel).unwrap();
    let mut corrupt_body = b"KBCE".to_vec();
    corrupt_body.extend((executable.len() as u32).to_le_bytes());
    corrupt_body.extend(0u32.to_le_bytes());
    corrupt_body.extend(executable);
    assert!(matches!(
        CompactArtifact::from_bytes(&corrupt_body, &cancel),
        Err(CompactArtifactError::Verification(_))
    ));

    let mut browser = browser();
    assert_eq!(
        response(browser.load_artifact(&retained))["status"],
        "ready"
    );
    assert_eq!(response(browser.load_artifact(&printed))["status"], "ready");
    for (bytes, expected) in [
        (&b"not an artifact"[..], "WEB_ARTIFACT_DECODE"),
        (&corrupt_body, "WEB_ARTIFACT_VALIDATION"),
        (&corrupted_source, "WEB_ARTIFACT_VALIDATION"),
    ] {
        let result = response(browser.load_artifact(bytes));
        assert_eq!(result["error"]["code"], expected, "{result}");
    }
    let started = response(browser.start());
    assert_eq!(started["status"], "runnable");
    assert_eq!(started["output"], json!([]));
    let terminal = finish(&mut browser);
    assert_eq!(terminal["version"], 1);
    assert_eq!(terminal["status"], "complete", "{terminal}");
    assert_eq!(
        terminal["result"],
        json!({"tag":"u64", "value":"18446744073709551615"})
    );
    assert_eq!(
        terminal["output"],
        json!(["artifact hello 😀", "one line\n"])
    );
    assert_eq!(terminal["output_truncated"], false);
    assert_eq!(response(browser.drain_output())["output"], json!([]));
}

#[test]
fn compact_artifact_does_not_supply_missing_provider() {
    let [core, standard] = images();
    let mut browser = browser();
    browser.engine = compact_installation(core, standard, None, &CancellationToken::default())
        .unwrap()
        .into_engine();
    assert_eq!(
        response(browser.load_artifact(&artifact(UNIT, false)))["status"],
        "ready"
    );
    let failed = response(browser.load_artifact(&artifact(PRINT, false)));
    assert_eq!(
        failed["error"]["code"], "WEB_ARTIFACT_VALIDATION",
        "{failed}"
    );
    let message = failed["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("not installed") && message.contains("print"),
        "{failed}"
    );
    assert_eq!(response(browser.start())["status"], "runnable");
    assert_eq!(finish(&mut browser)["result"], json!({"tag":"unit"}));
}

#[test]
fn compact_entry_yields_cancels_and_reset_discards_queued_work() {
    let bytes = artifact(LOOP, false);
    let mut browser = browser();
    assert_eq!(response(browser.drive(1))["error"]["code"], "WEB_NO_RUN");
    let oversized = vec![0; ARTIFACT_BYTES + 1];
    assert_eq!(
        response(browser.load_artifact(&oversized))["error"]["code"],
        "WEB_ARTIFACT_LIMIT"
    );
    assert_eq!(response(browser.load_artifact(&bytes))["status"], "ready");
    assert_eq!(response(browser.start())["status"], "runnable");
    for slice in [0, 100_001] {
        assert_eq!(
            response(browser.drive(slice))["error"]["code"],
            "WEB_SLICE_LIMIT"
        );
    }
    let first = response(browser.drive(1));
    assert_eq!(first["status"], "runnable");
    assert_eq!(first["output"], json!([]));
    let running = response(browser.drive(1000));
    assert_eq!(running["status"], "runnable");
    assert_eq!(running["output"], json!(["before spin\n"]));
    assert_eq!(response(browser.start())["error"]["code"], "WEB_BUSY");
    assert_eq!(
        response(browser.load_artifact(&[]))["error"]["code"],
        "WEB_BUSY"
    );
    #[cfg(feature = "source")]
    assert_eq!(response(browser.compile(UNIT))["error"]["code"], "WEB_BUSY");
    // Admit another real task directly to the actor so readiness cannot stand
    // in for the browser entry's outcome. The public adapter still admits one run.
    let other = browser
        .runtime
        .as_mut()
        .unwrap()
        .start_entry(&CancellationToken::default())
        .unwrap();
    browser.cancel();
    let terminal = response(browser.drive(1000));
    assert_eq!(
        terminal["error"]["code"], "KG_RUNTIME_CANCELLED",
        "{terminal}"
    );
    assert_eq!(terminal["result"], Value::Null);
    assert!(other.outcome().is_none());
    assert_eq!(
        browser.runtime.as_mut().unwrap().drive_bounded(0).unwrap(),
        DriveStatus::Runnable
    );
    assert_eq!(response(browser.start())["status"], "runnable");
    let reset = response(browser.reset());
    assert_eq!(reset["status"], "idle");
    assert_eq!(reset["output"], json!([]));
    let retired = other.outcome().expect("reset retires the old actor's work");
    assert_eq!(
        retired.result().err().unwrap().code(),
        "KG_RUNTIME_CANCELLED"
    );
    assert_eq!(response(browser.start())["error"]["code"], "WEB_NO_PROGRAM");
    assert_eq!(response(browser.drive(1))["error"]["code"], "WEB_NO_RUN");
    assert_eq!(response(browser.load_artifact(&bytes))["status"], "ready");
}

#[cfg(feature = "source")]
#[test]
fn compact_source_runs_bounded_stdout_and_string_and_reports_diagnostics() {
    use crate::{SOURCE_BYTES, output::MESSAGE_BYTES, protocol::RESULT_BYTES};

    let mut browser = browser();
    let output = "x".repeat(MESSAGE_BYTES - 1);
    let result = "x".repeat(RESULT_BYTES - 1);
    let loaded = response(browser.compile(include_str!("../../tests/fixtures/compact-output.kgr")));
    assert_eq!(loaded["status"], "ready", "{loaded}");
    assert_eq!(
        response(browser.compile(&" ".repeat(SOURCE_BYTES + 1)))["error"]["code"],
        "WEB_SOURCE_LIMIT"
    );
    let failed = response(browser.compile("// 😀\r\nfn main() -> i32 { missing }"));
    assert_eq!(failed["status"], "error");
    let diagnostic = &failed["diagnostics"][0];
    assert_eq!(diagnostic["severity"], "error");
    assert_eq!(diagnostic["code"], failed["error"]["code"]);
    let location = &diagnostic["location"];
    assert_eq!(location["origin"], "memory://main.kgr");
    assert_eq!(location["byte_start"], 28);
    assert_eq!(
        location["start"],
        json!({"line":1,"character":19,"offset":26})
    );

    assert_eq!(response(browser.start())["status"], "runnable");
    let terminal = finish(&mut browser);
    assert_eq!(terminal["status"], "complete", "{terminal}");
    assert_eq!(terminal["output"], json!([output]));
    assert_eq!(terminal["output_truncated"], true);
    assert_eq!(
        terminal["result"],
        json!({"tag":"string", "value":result, "truncated":true})
    );
    assert_eq!(response(browser.drain_output())["output"], json!([]));
}

#[cfg(feature = "source")]
#[test]
fn compact_results_keep_v1_narrow_integer_and_opaque_tags() {
    let mut browser = browser();
    for (source, expected) in [
        (
            "fn main() -> i8 { -128i8 }",
            json!({"tag":"i32", "value":"-128"}),
        ),
        (
            "fn main() -> u32 { 4294967295u32 }",
            json!({"tag":"i64", "value":"4294967295"}),
        ),
        (
            "use core::result::{Result, Err}; fn main() -> Result<i32, String> { Err(\"payload\") }",
            json!({"tag":"opaque", "kind":"enum"}),
        ),
    ] {
        let loaded = response(browser.compile(source));
        assert_eq!(loaded["status"], "ready", "{loaded}");
        assert_eq!(response(browser.start())["status"], "runnable");
        let terminal = finish(&mut browser);
        assert_eq!(terminal["status"], "complete", "{terminal}");
        assert_eq!(terminal["result"], expected);
    }
}
