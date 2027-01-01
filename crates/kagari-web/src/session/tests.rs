use crate::{
    ARTIFACT_BYTES, BrowserSession,
    tests::{PRINT, artifact, assert_printed, finish, response},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::{CompactArtifact, CompactArtifactError, encode_unverified},
    word::CompactOp,
};
use kagari_runtime::compact::{DriveStatus, FutureRoot};
use kagari_stdlib::portable;
use serde_json::{Value, json};

const LOOP: &str = include_str!("../../tests/fixtures/compact-loop.kgr");
const UNIT: &str = include_str!("../../tests/fixtures/protocol-owner.kgr");

#[test]
fn compact_artifact_load_checks_non_entry_code_and_source_before_replacing_actor() {
    let cancel = CancellationToken::default();
    let printed = artifact(PRINT, false);
    let retained = artifact(PRINT, true);
    let intact = CompactArtifact::from_bytes(&retained, &cancel).unwrap();
    assert!(intact.source_package().is_some());
    let mut corrupted_source = retained.clone();
    let source_start = 12 + u32::from_le_bytes(retained[4..8].try_into().unwrap()) as usize;
    corrupted_source[source_start] ^= 1; // Change the document count, not the outer length.
    let loaded = CompactArtifact::from_bytes(&corrupted_source, &cancel).unwrap();
    assert!(loaded.source_package().is_none());
    assert_eq!(
        loaded.executable_fingerprint(&cancel).unwrap(),
        intact.executable_fingerprint(&cancel).unwrap()
    );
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
    let corrupt_body = encode_unverified(&draft, &cancel).unwrap();
    assert!(matches!(
        CompactArtifact::from_bytes(&corrupt_body, &cancel),
        Err(CompactArtifactError::Verification(_))
    ));

    let mut browser = BrowserSession::new().unwrap();
    for bytes in [&retained, &printed, &corrupted_source] {
        let result = response(browser.load_artifact(bytes));
        assert_eq!(result["status"], "ready", "{result}");
    }
    let runtime = browser.session.runtime.as_mut().unwrap();
    let marker = runtime
        .root_string_with_cancel("original actor", &cancel)
        .unwrap();
    for (bytes, expected) in [
        (&b"not an artifact"[..], "WEB_ARTIFACT_DECODE"),
        (&retained[..retained.len() - 1], "WEB_ARTIFACT_DECODE"),
        (&corrupt_body, "WEB_ARTIFACT_VALIDATION"),
    ] {
        let result = response(browser.load_artifact(bytes));
        assert_eq!(result["error"]["code"], expected, "{result}");
        let runtime = browser.session.runtime.as_mut().unwrap();
        assert_eq!(runtime.borrow(&marker).unwrap(), "original actor");
    }
    let started = response(browser.start());
    assert_eq!(started["status"], "runnable");
    assert_eq!(started["output"], json!([]));
    assert_printed(&finish(&mut browser));
    assert_eq!(response(browser.drain_output())["output"], json!([]));
}

#[test]
fn owned_string_response_does_not_keep_the_actors_result_root() {
    use kagari_runtime::compact::RuntimeLimits;

    let cancel = CancellationToken::default();
    let text = include_str!("../../tests/fixtures/compact-output.kgr");
    let bytes = artifact(text, false);
    let verified = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts()
        .0;
    let mut browser = BrowserSession::new().unwrap();
    let program = browser.session.engine.link(verified, &cancel).unwrap();
    let limit = 128 * 1024;
    browser.session.runtime = Some(program.runtime(RuntimeLimits {
        max_heap_bytes: limit,
        ..RuntimeLimits::default()
    }));
    assert_eq!(response(browser.start())["status"], "runnable");
    let complete = finish(&mut browser);
    assert_eq!(complete["status"], "complete", "{complete}");

    // This allocation fits the actor only once the returned 16 KiB String is
    // collectible. Keep the JSON result alive across that collection.
    let ballast = "x".repeat(limit - 4096);
    let runtime = browser.session.runtime.as_mut().unwrap();
    let root = runtime.root_string_with_cancel(&ballast, &cancel).unwrap();
    assert_eq!(runtime.borrow(&root).unwrap(), ballast);
    assert_eq!(
        complete["result"],
        json!({"tag":"string", "value":"x".repeat(crate::protocol::RESULT_BYTES - 1), "truncated":true})
    );
}

#[test]
fn compact_artifact_does_not_supply_missing_provider() {
    let mut browser = BrowserSession::new().unwrap();
    browser.session.engine =
        portable::installation(Default::default(), &CancellationToken::default())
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
fn compact_queued_entry_cancels_and_reset_discards_queued_work() {
    let bytes = artifact(LOOP, false);
    let mut browser = BrowserSession::new().unwrap();
    assert_eq!(response(browser.start())["error"]["code"], "WEB_NO_PROGRAM");
    browser.cancel();
    assert_eq!(response(browser.drive())["error"]["code"], "WEB_NO_RUN");
    let oversized = vec![0; ARTIFACT_BYTES + 1];
    assert_eq!(
        response(browser.load_artifact(&oversized))["error"]["code"],
        "WEB_ARTIFACT_LIMIT"
    );
    assert_eq!(response(browser.load_artifact(&bytes))["status"], "ready");
    assert_eq!(response(browser.start())["status"], "runnable");

    assert_eq!(response(browser.start())["error"]["code"], "WEB_BUSY");
    assert_eq!(
        response(browser.load_artifact(&[]))["error"]["code"],
        "WEB_BUSY"
    );
    #[cfg(feature = "source")]
    assert_eq!(response(browser.compile(UNIT))["error"]["code"], "WEB_BUSY");
    // Never drive this infinite entry before cancelling: drive is synchronous.
    browser.cancel();
    let terminal = response(browser.drive());
    assert_eq!(
        terminal["error"]["code"], "KG_RUNTIME_CANCELLED",
        "{terminal}"
    );
    assert_eq!(terminal["result"], Value::Null);
    assert_eq!(terminal["output"], json!([]));
    assert_eq!(response(browser.start())["status"], "runnable");
    let other = browser
        .session
        .runtime
        .as_mut()
        .unwrap()
        .start_entry(&CancellationToken::default())
        .unwrap();
    let reset = response(browser.reset());
    assert_eq!(reset["status"], "idle");
    assert_eq!(reset["output"], json!([]));
    let retired = other.outcome().expect("reset retires the old actor's work");
    assert_eq!(
        retired.result().err().unwrap().code(),
        "KG_RUNTIME_CANCELLED"
    );
    assert_eq!(response(browser.start())["error"]["code"], "WEB_NO_PROGRAM");
    assert_eq!(response(browser.drive())["error"]["code"], "WEB_NO_RUN");
    assert_eq!(response(browser.load_artifact(&bytes))["status"], "ready");
}

#[test]
fn entry_outcome_is_independent_of_a_real_waiting_task() {
    let cancel = CancellationToken::default();
    let bytes = artifact(
        include_str!("../../tests/fixtures/compact-waiting.kgr"),
        false,
    );
    let verified = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts()
        .0;
    let mut browser = BrowserSession::new().unwrap();
    let program = browser.session.engine.link(verified, &cancel).unwrap();
    let wait = program
        .bind_async::<(FutureRoot<i32>,), i32>("wait")
        .unwrap();
    let mut runtime = program.runtime(Default::default());
    let (pending, complete) = runtime.pending::<i32>().unwrap();
    let waiter = runtime
        .submit_with_cancel(wait, (&pending,), &cancel)
        .unwrap();
    drop(pending);
    browser.session.runtime = Some(runtime);
    assert_eq!(response(browser.start())["status"], "runnable");
    let terminal = response(browser.drive());
    assert_eq!(terminal["status"], "complete", "{terminal}");
    assert_eq!(terminal["result"], json!({"tag":"i32", "value":"42"}));
    assert_eq!(
        browser
            .session
            .runtime
            .as_mut()
            .unwrap()
            .drive_ready()
            .unwrap(),
        DriveStatus::Waiting
    );
    assert!(waiter.outcome().is_none());
    assert_eq!(response(browser.start())["status"], "runnable");
    browser.cancel();
    let cancelled = response(browser.drive());
    assert_eq!(cancelled["error"]["code"], "KG_RUNTIME_CANCELLED");
    let runtime = browser.session.runtime.as_mut().unwrap();
    assert_eq!(runtime.drive_ready().unwrap(), DriveStatus::Waiting);
    waiter.cancel();
    assert_eq!(runtime.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(
        waiter.outcome().unwrap().result().unwrap_err().code(),
        "KG_RUNTIME_CANCELLED"
    );
    assert!(!complete.complete(7).unwrap());

    let (pending, complete) = runtime.pending::<i32>().unwrap();
    let retired = runtime
        .submit_with_cancel(wait, (&pending,), &cancel)
        .unwrap();
    drop(pending);
    assert_eq!(runtime.drive_ready().unwrap(), DriveStatus::Waiting);
    assert_eq!(response(browser.reset())["status"], "idle");
    assert_eq!(
        retired.outcome().unwrap().result().unwrap_err().code(),
        "KG_RUNTIME_CANCELLED"
    );
    assert!(!complete.complete(9).unwrap());
}

#[cfg(feature = "source")]
#[test]
fn compact_source_runs_bounded_stdout_and_string_and_reports_diagnostics() {
    use crate::{SOURCE_BYTES, output::MESSAGE_BYTES, protocol::RESULT_BYTES};

    let mut browser = BrowserSession::new().unwrap();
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
    assert_eq!(failed["error"]["message"], "source diagnostics emitted");
    let diagnostic = &failed["diagnostics"][0];
    assert_eq!(diagnostic["severity"], "error");
    assert_eq!(diagnostic["code"], failed["error"]["code"]);
    let location = &diagnostic["location"];
    assert_eq!(diagnostic["labels"][0]["location"], *location);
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
fn protocol_uses_lossless_integer_and_opaque_tags() {
    let mut browser = BrowserSession::new().unwrap();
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
            "fn main() -> i64 { -9223372036854775808i64 }",
            json!({"tag":"i64", "value":"-9223372036854775808"}),
        ),
        (
            "fn main() -> i64 { 9223372036854775807i64 }",
            json!({"tag":"i64", "value":"9223372036854775807"}),
        ),
        (
            "fn main() -> i32 { -7 }",
            json!({"tag":"i32", "value":"-7"}),
        ),
        (
            "fn main() -> (i32, i32) { (1, 2) }",
            json!({"tag":"opaque", "kind":"tuple"}),
        ),
        (
            "value struct Id { val value: i32 } fn main() -> Id { Id { value: 42 } }",
            json!({"tag":"opaque", "kind":"value_struct"}),
        ),
        (
            "fn main() -> core::ops::RangeInclusive<String> { \"a\"..=\"z\" }",
            json!({"tag":"opaque", "kind":"value_struct"}),
        ),
        (
            "fn main() -> core::ops::RangeFull { .. }",
            json!({"tag":"opaque", "kind":"value_struct"}),
        ),
        (
            "fn main() -> char { '😀' }",
            json!({"tag":"opaque", "kind":"char"}),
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
