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
    let driven = response(browser.drive());
    assert_eq!(driven["status"], "complete", "{driven}");
    driven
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

// Use the SDK's independent binary patch writer to exercise browser
// admission without a source compiler in the receiving Worker.
#[path = "../../kagari/tests/support/patch.rs"]
mod patch;

#[test]
fn generate_browser_reload() {
    use kagari_bytecode::{
        artifact::CompactArtifact, patch::Function, program::contract::BodyRole,
    };

    let cancel = CancellationToken::default();
    let (_, engine) = standard(io::bindings(|_, _| unreachable!()), None, &cancel).unwrap();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures");
    fs::create_dir_all(&dir).unwrap();
    let first = include_str!("../tests/fixtures/wasm-reload.kgr");
    let second = include_str!("../tests/fixtures/wasm-update.kgr");
    let bytes = artifact(first, false);
    fs::write(dir.join("reload.kbc"), &bytes).unwrap();
    let decode = |bytes: &[u8]| {
        CompactArtifact::from_bytes(bytes, &cancel)
            .unwrap()
            .into_parts()
            .0
    };
    let base = decode(&bytes);
    let root = &base.program().modules[base.program().root.index()]
        .identity
        .clone();
    let shared = engine.link(base, &cancel).unwrap().into_shared();
    let change = |text: &str, full: bool| {
        let candidate = decode(&artifact(text, false));
        let product = candidate.program();
        let find = |name| {
            product
                .functions
                .iter()
                .position(|f| {
                    f.identity.module() == root && f.identity.declaration.name() == Some(name)
                })
                .unwrap()
        };
        let (mut change, owners) = if full {
            let mut selected = vec![find("damage"), find("bonus"), find("make")];
            selected.extend(product.functions.iter().enumerate().filter_map(|(i, f)| {
                (f.identity.module() == root && f.role != BodyRole::Ordinary).then_some(i)
            }));
            patch::bodies(product, &selected, &cancel)
        } else {
            patch::replacement(product, find("damage"), &cancel)
        };
        if full {
            let body = change.functions[1].body().unwrap().clone();
            change.functions[1] = Function::Add(body);
        }
        let encoded = change
            .encode(shared.patch_predecessor().unwrap(), &cancel)
            .unwrap();
        let update = shared
            .patch_base()
            .prepare_bytes(&encoded, &owners, &cancel);
        (encoded, update)
    };
    let (bad, invalid) = change(
        &first
            .replace("damage(n: i32) -> i32", "damage(n: i64) -> i64")
            .replace("damage(n)", "(damage(n as i64) as i32)"),
        false,
    );
    assert!(invalid.is_err());
    fs::write(dir.join("invalid.kgp"), bad).unwrap();
    let (v2, update) = change(second, true);
    shared.publish(update.unwrap()).unwrap();
    fs::write(dir.join("second.kgp"), v2).unwrap();
    let (v3, update) = change(&first.replace("n + 1", "n + 5"), false);
    shared.publish(update.unwrap()).unwrap();
    fs::write(dir.join("fallback.kgp"), v3).unwrap();
}
