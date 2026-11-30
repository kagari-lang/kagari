//! Capture example entrypoints and their exact authored provider documents.
use kagari::declaration_export::ModuleDecl;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_source::{
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase, SourceDatabaseError, SourceSnapshot},
};

pub fn module(package: &str, path: &[&str]) -> ModuleIdentity {
    ModuleIdentity {
        package: PackageId(package.into()),
        path: path.iter().map(|&name| name.into()).collect(),
    }
}

pub fn depends_on<const N: usize>(imports: [(&str, &PackageId); N]) -> PackageScope {
    PackageScope {
        dependency_aliases: imports
            .into_iter()
            .map(|(alias, owner)| (alias.into(), owner.clone()))
            .collect(),
        ..Default::default()
    }
}

pub fn capture(
    root: &ModuleIdentity,
    script: &str,
    declarations: &[ModuleDecl],
    packages: PackageEnvironment,
    cancel: &CancellationToken,
) -> Result<(SourceSnapshot, FileId), SourceDatabaseError> {
    let files = [(root, script)]
        .into_iter()
        .chain(declarations.iter().map(|doc| (doc.identity(), doc.text())))
        .enumerate()
        .map(|(index, (module, text))| CapturedSource {
            key: format!("memory://example/{index}.kgr"),
            display_name: format!("{module}.kgr"),
            module: module.clone(),
            text: text.into(),
        })
        .collect();
    let snapshot = SourceDatabase::default().replace_captured(files, packages, cancel)?;
    let file = snapshot
        .module(root)
        .expect("captured example entrypoint")
        .id();
    Ok((snapshot, file))
}
