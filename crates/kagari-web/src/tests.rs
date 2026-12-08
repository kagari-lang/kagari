//! Native fixture generation for the real-browser artifact-only product.
use crate::BrowserSession;
use kagari::engine::source::{ArtifactOptions, export, standard};
use kagari_base::cancellation::CancellationToken;
use kagari_source::source::SourceFile;
use kagari_stdlib::io;
use serde_json::{Value, json};
use std::{fs, path::Path};

pub(crate) const PRINT: &str = include_str!("../tests/fixtures/browser-artifact.kgr");

pub(crate) fn response(text: String) -> Value {
    serde_json::from_str(&text).unwrap()
}

pub(crate) fn artifact(text: &str, retain_source: bool) -> Vec<u8> {
    let cancel = CancellationToken::default();
    let (sdk, _) = standard(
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
        ArtifactOptions {
            retain_source,
            ..Default::default()
        },
    )
    .unwrap()
    .to_bytes(&cancel)
    .unwrap()
}

pub(crate) fn finish(browser: &mut BrowserSession) -> Value {
    for _ in 0..64 {
        let driven = response(browser.drive(1000));
        if driven["status"] != "runnable" {
            return driven;
        }
    }
    panic!("fixture did not finish within 64 slices");
}

pub(crate) fn assert_printed(terminal: &Value) {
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
}

#[test]
fn generate_browser_artifact() {
    let bytes = artifact(PRINT, false);
    let mut session = BrowserSession::new().unwrap();
    let loaded = response(session.load_artifact(&bytes));
    assert_eq!(loaded["status"], "ready", "{loaded}");
    assert_eq!(response(session.start())["status"], "runnable");
    assert_printed(&finish(&mut session));
    assert_eq!(response(session.drain_output())["output"], json!([]));

    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures/browser-basic.kbc");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}
