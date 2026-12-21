//! Windows deployment for this process's own benchmark artifacts only.
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::{Engine, Program};

use super::Report;

pub(crate) struct Deployment {
    pub program: Program,
    #[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
    _directory: windows::TempDirectory,
}

pub(crate) fn prepare(
    engine: &Engine,
    artifact: &[u8],
    report: Report<'_>,
    cancel: &CancellationToken,
) -> Option<Deployment> {
    #[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
    {
        windows::prepare(engine, artifact, report, cancel)
    }
    #[cfg(not(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc")))]
    {
        let _ = (engine, artifact, report, cancel);
        eprintln!("AOT deployment requires x86_64 Windows MSVC");
        None
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
mod windows {
    use std::{
        fs,
        io::{self, ErrorKind},
        num::NonZeroUsize,
        path::{Path, PathBuf},
        process,
        sync::atomic::{AtomicU64, Ordering},
    };

    use kagari::{
        aot::{AotBundle, AotPolicy},
        program::aot::{AotBackend, AotBuild},
    };
    use kagari_base::cancellation::CancellationToken;
    use kagari_bytecode::artifact::CompactArtifact;
    use kagari_exec::native_bundle::BYTECODE_FILE;
    use kagari_runtime::compact::Engine;

    use super::Deployment;
    use crate::comparison::{Backend, Report};

    pub(super) fn prepare(
        engine: &Engine,
        bytes: &[u8],
        report: Report<'_>,
        cancel: &CancellationToken,
    ) -> Option<Deployment> {
        let artifact =
            CompactArtifact::from_bytes(bytes, cancel).expect("AOT artifact verification");
        let build = report.setup("aot_emit", Backend::Aot, || {
            AotBuild::prepare(
                artifact,
                AotBackend::Cranelift {
                    jobs: NonZeroUsize::MIN,
                },
                cancel,
            )
            .expect("emit AOT object")
        })?;
        let directory = TempDirectory::create().expect("create benchmark deployment directory");
        let bundle_path = directory.0.join("bundle");
        report.setup("aot_link", Backend::Aot, || {
            build
                .publish(&bundle_path, cancel)
                .expect("publish AOT bundle");
        });
        let deployed =
            fs::read(bundle_path.join(BYTECODE_FILE)).expect("read published AOT artifact");
        assert!(
            deployed == bytes,
            "AOT bundle must deploy the exact benchmark artifact"
        );
        let bundle = report.setup("aot_load", Backend::Aot, || {
            // SAFETY: The matching SDK generated the image in a freshly created directory
            // in the trusted build tree. No caller-supplied paths or images are used. The
            // directory stays unmodified until all actors and the linked program are dropped.
            unsafe { AotBundle::load(&bundle_path, cancel) }.expect("load trusted AOT bundle")
        });
        let program = report.setup("program_link", Backend::Aot, || {
            bundle
                .link(engine, AotPolicy::AllowFallback, cancel)
                .expect("link AOT program")
        });
        Some(Deployment {
            program,
            _directory: directory,
        })
    }

    pub(super) struct TempDirectory(PathBuf);

    impl TempDirectory {
        fn create() -> io::Result<Self> {
            static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);
            let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .expect("benchmark is in the workspace");
            let parent = workspace.join("target/bench/deployments");
            fs::create_dir_all(&parent)?;
            let parent = parent.canonicalize()?;
            loop {
                let sequence = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
                let path = parent.join(format!("aot-{}-{sequence}", process::id()));
                match fs::create_dir(&path) {
                    Ok(()) => return Ok(Self(path)),
                    Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error),
                }
            }
        }
    }

    impl Drop for TempDirectory {
        fn drop(&mut self) {
            if let Err(error) = fs::remove_dir_all(&self.0) {
                eprintln!(
                    "could not remove benchmark deployment {:?}: {error}",
                    self.0
                );
            }
        }
    }
}
