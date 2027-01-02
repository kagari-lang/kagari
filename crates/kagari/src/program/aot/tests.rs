use super::{AotBackend, AotBuild, AotError, Export, Product};
use crate::aot::TestDirectory;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, native::jit::project_image};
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
        let mut bodies = project_image(program, cancel).unwrap();
        for (function, body) in program.program().functions.iter().zip(&mut bodies) {
            if let Some(name) = function.identity.declaration.name()
                && omitted.contains(&name)
            {
                assert!(body.take().is_some());
            }
        }
        let module = emit_ir(&bodies, Unsupported::Reject, cancel).unwrap();
        Self::from_product(artifact, Product::Llvm(module, Default::default()), cancel)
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
        companions: Vec::new(),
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
                "EXPORTS\n  kagari_entries DATA\n"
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

#[test]
#[ignore = "requires LLVM 23.x and lld-link"]
fn static_llvm_package_inherits_core_through_private_calls() {
    let cancel = CancellationToken::default();
    let bytes = crate::Engine::builder()
        .build()
        .unwrap()
        .export_bytes(include_str!("../../../tests/fixtures/aot/installed.kgr"))
        .unwrap();
    let artifact = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    let wire = |name: &str| {
        artifact
            .program()
            .program()
            .functions
            .iter()
            .position(|f| f.identity.declaration.name() == Some(name))
            .unwrap()
    };
    let [main, relay, helper, plain] = ["main", "relay", "helper", "plain"].map(wire);
    let build = AotBuild::prepare(artifact, AotBackend::Llvm, &cancel)
        .unwrap()
        .unwrap();
    let Product::Llvm(module, _) = &build.product else {
        unreachable!()
    };
    assert!(module.ir.contains("@llvm.sqrt.f64"), "{}", module.ir);
    for id in [relay, helper] {
        assert!(
            module.ir.contains(&format!(
                "notail call fastcc {{i64, i64}} @kagari_core_{id}("
            )),
            "{}",
            module.ir
        );
    }
    assert!(
        module.requires_core[main] && module.requires_core[relay] && module.requires_core[helper]
    );
    assert!(module.selected[plain] && !module.requires_core[plain]);
    let dir = TestDirectory::new();
    let path = dir.0.join("installed");
    build.publish(&path, &cancel).unwrap();
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    installed::check(&path, &cancel);
}

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod installed {
    use super::CancellationToken;
    use crate::aot::{AotBundle, AotPolicy};
    use kagari_bytecode::artifact::CompactArtifact;
    use kagari_core_image::PAIR;
    use kagari_runtime::{
        compact::{AotAdmissionError, CompactProviders},
        native::bundled::installation::compact,
    };
    use std::path::Path;

    pub(super) fn check(path: &Path, cancel: &CancellationToken) {
        // SAFETY: the producer built this fixed fixture at a private immutable path.
        let load = || unsafe { AotBundle::load(path, cancel) }.unwrap();
        let separate = CompactArtifact::from_bytes(PAIR.0, cancel).unwrap();
        let other = compact::install((&separate, PAIR.1), None, cancel)
            .unwrap()
            .into_engine();
        assert!(matches!(
            load().link(&other, AotPolicy::RequireEntry, cancel),
            Err(AotAdmissionError::WrongEntry)
        ));
        for (engine, expected) in [
            (other, 0),
            (CompactProviders::core(cancel).unwrap().into_engine(), 1),
        ] {
            let program = load()
                .link(&engine, AotPolicy::AllowFallback, cancel)
                .unwrap();
            let mut actor = program.runtime(Default::default());
            assert_eq!(
                actor.run_entry_with_cancel(cancel).unwrap().scalar::<i32>(),
                Some(9)
            );
            assert_eq!(actor.aot_entries(), expected);
            assert_eq!(
                actor
                    .call(program.bind::<(i32,), i32>("plain").unwrap(), (1,))
                    .unwrap(),
                2
            );
            assert_eq!(actor.aot_entries(), expected + 1);
        }
    }
}

#[test]
#[ignore = "requires LLVM 23.x and lld-link"]
fn reloadable_general_calls_obey_the_deployment_boundary() {
    let cancel = CancellationToken::default();
    let bytes = crate::Engine::builder()
        .build()
        .unwrap()
        .export_bytes(include_str!("../../../tests/fixtures/aot/reload.kgr"))
        .unwrap();
    let prepare = |packages| {
        AotBuild::prepare(
            CompactArtifact::from_bytes(&bytes, &cancel).unwrap(),
            AotBackend::LlvmReloadable { packages },
            &cancel,
        )
    };
    assert!(prepare(Some(vec!["unknown".into()])).is_err());
    let dir = TestDirectory::new();
    let artifact = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    let draft = artifact.program().program();
    let package = draft.modules[draft.root.index()].identity.package();
    let damage = draft
        .functions
        .iter()
        .position(|f| f.identity.declaration.name() == Some("damage"))
        .unwrap();
    let call = format!(" = notail call fastcc {{i64, i64}} @kagari_core_{damage}(");
    for (i, packages) in [None, Some(vec![package.to_string()]), Some(vec![])]
        .into_iter()
        .enumerate()
    {
        let build = prepare(packages).unwrap().unwrap();
        let Product::Llvm(module, _) = &build.product else {
            unreachable!()
        };
        assert!(module.ir.contains("@kagari_entries = constant"));
        assert!(module.selected.iter().all(|&x| x));
        let edges = module
            .ir
            .lines()
            .filter(|line| line.starts_with("  %call") && line.contains(&call))
            .count();
        if i == 2 {
            assert_eq!(edges, 2);
        } else {
            let general = module
                .ir
                .split("define internal i32 @general_")
                .skip(1)
                .map(|s| s.split_once("\n}").unwrap().0)
                .collect::<Vec<_>>();
            assert!(!general.is_empty(), "{}", module.ir);
            assert!(general.iter().all(|body| !body.contains(&call)));
            assert_eq!(
                module
                    .ir
                    .matches("br i1 %current, label %entry, label %general")
                    .count(),
                general.len()
            );
            assert_eq!(edges, general.len());
        }
        let path = dir.0.join(i.to_string());
        build.publish(&path, &cancel).unwrap();
    }
}

impl AotBuild {
    pub(crate) fn test_ir(&self) -> &str {
        let Product::Llvm(module, _) = &self.product else {
            unreachable!()
        };
        &module.ir
    }
}
