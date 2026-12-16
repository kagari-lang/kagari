use super::{AotBuild, AotError, BUILD_CONTRACT};
use crate::aot::TestDirectory;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::native_bundle::{IMAGE_FILE, NativeBody, NativeBundleManifest, UpdateMode};
use std::fs;

fn build() -> AotBuild {
    AotBuild {
        object: vec![1, 2],
        bytecode: vec![3, 4],
        manifest: NativeBundleManifest::new(
            BUILD_CONTRACT,
            UpdateMode::Reloadable,
            [0; 32],
            vec![
                NativeBody {
                    function: 0,
                    module: 0,
                    entry_pc: 0,
                    stack_bytes: 128,
                    code_bytes: 2,
                },
                NativeBody {
                    function: 2,
                    module: 0,
                    entry_pc: 0,
                    stack_bytes: 128,
                    code_bytes: 3,
                },
            ],
        ),
        has_normal_entry: true,
    }
}

#[test]
fn failed_link_and_cancellation_leave_no_partial_deployment() {
    let directory = TestDirectory::new();
    let output = directory.0.join("bundle");
    let cancel = CancellationToken::default();
    let failed = build().publish_with(&output, &cancel, |_, _, image| {
        fs::write(image, b"partial")?;
        Err(AotError("link failed".into()))
    });
    assert!(failed.is_err());
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 0);
    let stopped = CancellationToken::default();
    let cancelled = build().publish_with(&output, &stopped, |_, _, image| {
        fs::write(image, b"complete")?;
        stopped.cancel();
        Ok(())
    });
    assert!(cancelled.is_err());
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 0);
    build()
        .publish_with(&output, &cancel, |object, exports, image| {
            assert_eq!(fs::read(object)?, [1, 2]);
            assert_eq!(
                fs::read_to_string(exports)?,
                "EXPORTS\n  kagari_compact_0\n  kagari_compact_2\n"
            );
            fs::write(image, b"original")?;
            Ok(())
        })
        .unwrap();
    assert!(
        build()
            .publish_with(&output, &cancel, |_, _, _| panic!(
                "must not relink an existing directory"
            ))
            .is_err()
    );
    assert_eq!(fs::read(output.join(IMAGE_FILE)).unwrap(), b"original");
    assert_eq!(fs::read_dir(output).unwrap().count(), 3);
}
