//! Capture the authored carrier independently of the linked Rust installation.
use crate::try_carrier;
use kagari::engine::source::{SourceSession, export};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};

pub fn emit(text: &str, cancel: &CancellationToken) -> Vec<u8> {
    let evidence = try_carrier::provider();
    let external = evidence.identity.package().clone();
    let app = PackageId::new(try_carrier::APPLICATION);
    let root = ModuleIdentity::root(app.clone());
    let packages = PackageEnvironment::new(
        [
            (external.clone(), PackageScope::default()),
            (
                app,
                PackageScope {
                    dependency_aliases: [("external".into(), external)].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let capture = |key: &str, module, text: &str| {
        SourceDatabase::default()
            .replace_captured(
                vec![CapturedSource {
                    key: key.into(),
                    display_name: key.into(),
                    module,
                    text: text.into(),
                }],
                packages.clone(),
                cancel,
            )
            .unwrap()
    };
    let provider = capture(
        "try-carrier.kgr",
        evidence.identity.clone(),
        include_str!("../fixtures/feature_providers/try_carrier.kgr"),
    );
    let application = capture("feature-artifact.kgr", root.clone(), text);
    let entry = application.module(&root).unwrap().id();
    let session = SourceSession::core(None, cancel)
        .unwrap()
        .with_providers(provider, vec![evidence], cancel)
        .unwrap();
    let checked = session
        .compile_snapshot(application, entry, cancel)
        .unwrap();
    export(&checked, Default::default())
        .unwrap()
        .to_bytes(cancel)
        .unwrap()
}
