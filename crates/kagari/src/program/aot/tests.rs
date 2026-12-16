use super::{AotBuild, AotError, Export, Product};
use crate::aot::TestDirectory;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact,
    native::jit::{CallPolicy, project_image},
};
use kagari_codegen::object::{NativeObjectProduct, ObjectBody};
use kagari_codegen_llvm::{Unsupported, emit_ir};
use kagari_exec::native_bundle::IMAGE_FILE;
use std::fs;

impl AotBuild {
    // Keep mixed deployments independent of which operations LLVM can lower.
    // Remove bodies before planning, so private edges cannot bypass admission.
    pub(crate) fn partial_llvm(
        artifact: &CompactArtifact,
        omitted: &[&str],
        cancel: &CancellationToken,
    ) -> Self {
        let program = artifact.program();
        let mut bodies = project_image(program, CallPolicy::Canonical, cancel).unwrap();
        for (function, body) in program.program().functions.iter().zip(&mut bodies) {
            if let Some(name) = function.identity.declaration.name()
                && omitted.contains(&name)
            {
                assert!(body.take().is_some());
            }
        }
        let module = emit_ir(&bodies, Unsupported::Reject, cancel).unwrap();
        Self::from_product(artifact, Product::Llvm(module), cancel)
            .unwrap()
            .unwrap()
    }
}

fn build() -> AotBuild {
    let body = |code_bytes| {
        Some(ObjectBody {
            stack_bytes: 128,
            code_bytes,
        })
    };
    AotBuild {
        product: Product::Cranelift(NativeObjectProduct {
            bytes: vec![1, 2],
            bodies: vec![body(2), None, body(3)],
        }),
        bytecode: vec![3, 4],
        exports: [0, 2]
            .map(|function| Export {
                function,
                module: 0,
                entry_pc: 0,
            })
            .into(),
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
        .publish_with(&output, &cancel, |work, probe, image| {
            assert!(!probe);
            assert_eq!(fs::read(work.join("program.obj"))?, [1, 2]);
            assert_eq!(
                fs::read_to_string(work.join("program.def"))?,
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
