//! Bind captured SDK inputs to the running compiler and effective output options.

use crate::{CliError, args::ScriptBuild, embedding_error};
use blake3::{Hash, Hasher};
use kagari::{
    engine::source::driver::{Profile, incremental::QueryInputs},
    error::EmbeddingError,
};
use kagari_base::{cancellation::CancellationToken, identity::PackageId, observe};
use kagari_bytecode::artifact::ArtifactKind;
use kagari_package::snapshot::ProgramInputs;
#[cfg(not(target_os = "linux"))]
use std::env;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::{
    collections::BTreeMap,
    env::consts,
    fs::{self, OpenOptions},
    io::{self, Read},
    path::PathBuf,
};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

pub(super) struct Toolchain(Hash);

impl Toolchain {
    /// Hash once per request, including the linked compiler and its fixed
    /// lowering defaults. A workspace version alone cannot identify local builds.
    pub(super) fn capture(cancel: &CancellationToken) -> Result<Self, CliError> {
        let _stage = observe::span("input.toolchain");
        check(cancel)?;
        // Linux binds the loaded image even after a rename. Other platforms
        // assume a trusted installation that remains in place while kg runs.
        #[cfg(target_os = "linux")]
        let path = PathBuf::from("/proc/self/exe");
        #[cfg(not(target_os = "linux"))]
        let path: PathBuf = env::current_exe().map_err(image_error)?;
        let mut open = OpenOptions::new();
        open.read(true);
        #[cfg(windows)]
        open.share_mode(FILE_SHARE_READ);
        let mut file = open.open(&path).map_err(image_error)?;
        let before = file.metadata().map_err(image_error)?;
        if !before.is_file() || before.len() == 0 {
            return Err(CliError::message(1, "invalid compiler executable"));
        }

        let mut hash = Hasher::new();
        let mut buffer = [0; 64 * 1024];
        let mut remaining = before.len();
        observe::count("input.executable_bytes", remaining as usize);
        while remaining != 0 {
            check(cancel)?;
            let n = remaining.min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..n]).map_err(image_error)?;
            hash.update(&buffer[..n]);
            remaining -= n as u64;
        }
        check(cancel)?;
        let after = fs::metadata(path).map_err(image_error)?;
        #[cfg(unix)]
        let replaced = (before.dev(), before.ino()) != (after.dev(), after.ino());
        #[cfg(not(unix))]
        let replaced = before.created().ok() != after.created().ok();
        if replaced
            || before.len() != after.len()
            || before.modified().map_err(image_error)? != after.modified().map_err(image_error)?
        {
            return Err(CliError::message(
                1,
                "compiler executable changed during capture",
            ));
        }
        Ok(Self(hash.finalize()))
    }

    pub(super) fn key(
        &self,
        domain: &'static str,
        package: &str,
        script: ScriptBuild,
        format: &'static str,
        retain_source: bool,
        cancel: &CancellationToken,
    ) -> Hasher {
        let mut hash = Hasher::new_derive_key(domain);
        hash.update(self.0.as_bytes());
        let profile = match script.profile() {
            Profile::Dev => "dev",
            Profile::Release => "release",
        };
        for value in [consts::ARCH, consts::OS, package, profile, format] {
            field(&mut hash, value);
        }
        let options = script.options(cancel);
        hash.update(&[
            u8::from(options.lowering.overflow.is_checked()),
            u8::from(retain_source),
        ]);

        hash
    }

    pub(super) fn queries(
        &self,
        script: ScriptBuild,
        suppliers: BTreeMap<PackageId, Vec<Vec<u8>>>,
        cancel: &CancellationToken,
    ) -> QueryInputs<'static> {
        // The semantic domain is independent of the requested envelope.
        let key = self.key(
            "kagari CLI package queries v1",
            "workspace",
            script,
            "source",
            false,
            cancel,
        );
        QueryInputs {
            toolchain: *key.finalize().as_bytes(),
            previous: Default::default(),
            suppliers,
        }
    }

    pub(super) fn fingerprint(
        &self,
        inputs: &ProgramInputs,
        package: &str,
        script: ScriptBuild,
        kind: ArtifactKind,
        cancel: &CancellationToken,
    ) -> Result<String, CliError> {
        let _stage = observe::span("input.match");
        check(cancel)?;
        let mut hash = self.key(
            "kagari CLI project build input v1",
            package,
            script,
            kind.extension(),
            script.options(cancel).retain_source,
            cancel,
        );

        // Mirror ProgramInputs::source_snapshot. Origins can change without
        // changing package bytes, but belong to debug and diagnostic evidence.
        for (selection, captured) in inputs.packages() {
            check(cancel)?;
            field(&mut hash, selection.family.package_id().as_str());
            let tree = captured.tree();
            hash.update(&(tree.modules.len() as u64).to_le_bytes());
            for (module, location) in &tree.modules {
                check(cancel)?;
                hash.update(&(module.len() as u64).to_le_bytes());
                for segment in module {
                    field(&mut hash, segment);
                }
                field(&mut hash, &tree.files[&location.file].origin);
            }
        }
        check(cancel)?;
        Ok(hash.finalize().to_hex().to_string())
    }
}

fn field(hash: &mut Hasher, value: &str) {
    hash.update(&(value.len() as u64).to_le_bytes());
    hash.update(value.as_bytes());
}

fn check(cancel: &CancellationToken) -> Result<(), CliError> {
    cancel
        .check()
        .map_err(|_| embedding_error(EmbeddingError::Cancelled))
}

fn image_error(error: io::Error) -> CliError {
    CliError::message(
        1,
        format!("cannot fingerprint compiler executable: {error}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compact;
    use kagari_package::{
        error::PackageError,
        modules::{ModuleLimits, SourceInput, SourceText, VirtualSources},
        project::ProjectInputs,
    };

    struct SwappedOrigins(VirtualSources);

    impl SourceInput for SwappedOrigins {
        fn read(
            &self,
            path: &str,
            max_bytes: usize,
            cancel: &CancellationToken,
        ) -> Result<Option<SourceText>, PackageError> {
            let mut file = self.0.read(path, max_bytes, cancel)?;
            if let Some(source) = &mut file {
                source.origin = match path {
                    "src/lib.kgr" => "src/bonus.kgr".into(),
                    "src/bonus.kgr" => "src/lib.kgr".into(),
                    _ => unreachable!(),
                };
            }
            Ok(file)
        }
    }

    #[test]
    fn generation_binds_each_origin_to_the_module_that_uses_it() {
        let cancel = CancellationToken::default();
        let sources = VirtualSources::new(
            [
                (
                    "Kagari.toml".into(),
                    "[package]\nname='game'\nversion='1.0.0'".into(),
                ),
                (
                    "src/lib.kgr".into(),
                    include_str!("../tests/fixtures/standalone/main.kgr").into(),
                ),
                (
                    "src/bonus.kgr".into(),
                    include_str!("../tests/fixtures/standalone/bonus.kgr").into(),
                ),
            ],
            &cancel,
        )
        .unwrap()
        .with_source_id("game")
        .unwrap();
        let project = ProjectInputs::load(&sources, "", &Default::default(), &cancel).unwrap();
        let original = project.programs().values().next().unwrap();
        let swapped = project
            .graph()
            .capture(
                &SwappedOrigins(sources),
                original.root(),
                ModuleLimits::default(),
                &cancel,
            )
            .unwrap();
        let session = compact::source_session(&cancel).unwrap();
        let package = session.package_fingerprint(original, &cancel).unwrap();
        assert_eq!(
            package,
            session.package_fingerprint(&swapped, &cancel).unwrap()
        );

        let toolchain = Toolchain(blake3::hash(b"fixed compiler"));
        let fingerprint = |inputs| {
            toolchain
                .fingerprint(
                    inputs,
                    &package,
                    ScriptBuild::default(),
                    ArtifactKind::Package,
                    &cancel,
                )
                .unwrap()
        };
        assert_ne!(fingerprint(original), fingerprint(&swapped));
    }
}
