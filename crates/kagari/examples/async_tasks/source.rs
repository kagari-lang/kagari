//! Compile against the authored contracts and emit an executable without source text.
use kagari::engine::source::{SourceSession, export};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};

use super::{HostResult, provider};

pub fn artifact_bytes(cancel: &CancellationToken) -> HostResult<Vec<u8>> {
    let contracts = provider::contracts();
    let demo = contracts[0].identity.package().clone();
    let client = ModuleIdentity::root("async-tasks-client");
    let packages = PackageEnvironment::new(
        [
            (demo.clone(), PackageScope::default()),
            (
                client.package().clone(),
                PackageScope {
                    dependency_aliases: [("demo".into(), demo)].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )?;
    let services = contracts
        .iter()
        .zip(["rpc.kgr", "database.kgr"])
        .map(|(module, file)| CapturedSource {
            key: file.into(),
            display_name: file.into(),
            module: module.identity.clone(),
            text: include_str!("request.kgr").into(),
        })
        .collect();
    let providers =
        SourceDatabase::default().replace_captured(services, packages.clone(), cancel)?;
    let application = SourceDatabase::default().replace_captured(
        vec![CapturedSource {
            key: "script.kgr".into(),
            display_name: "script.kgr".into(),
            module: client.clone(),
            text: include_str!("script.kgr").into(),
        }],
        packages,
        cancel,
    )?;
    let entry = application.module(&client).expect("captured client").id();
    let session = SourceSession::standard(None, cancel)
        .and_then(|session| session.with_providers(providers, Vec::from(contracts), cancel))
        .map_err(|error| format!("{error:?}"))?;
    let checked = session
        .compile_snapshot(application, entry, cancel)
        .map_err(|error| format!("{error:?}"))?;
    Ok(export(&checked, Default::default())?.to_bytes(cancel)?)
}
