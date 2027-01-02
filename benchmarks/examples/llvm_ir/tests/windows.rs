//! Cross-target object and linked evidence. Only load the scalar fixture.
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, native::jit::project_image};
use kagari_codegen_llvm::{
    Module, Unsupported, emit_ir,
    win64::{MachineOutput, tools},
};
use kagari_exec::{
    abi::native::NativeCodeOwner,
    ids::FunctionRef,
    jit::{JitEntry, JitEntryFn, JitImage},
    native_bundle::{UpdateMode, static_symbol},
};
use kagari_runtime::compact::{CompactProviders, Engine, Program};
use libloading::Library;
use std::{env, fs, path::Path, process::Command, sync::Arc};

fn tool(dir: &Path, name: &str, args: &[&str]) -> Vec<u8> {
    let bin = env::var_os("KAGARI_LLVM_BIN").expect("path to LLVM 23.x bin");
    let default = Path::new(&bin).join(name);
    let path = if name == "lld-link" {
        tools::linker()
    } else {
        default
    };
    let output = Command::new(path)
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn build(dir: &Path, ir: &str, extra: &[&str], cancel: &CancellationToken) -> tools::Emission {
    let emission = tools::compile(dir, ir, cancel).unwrap();
    let mut link = vec![
        "/dll",
        "/noentry",
        "/nodefaultlib",
        "/machine:x64",
        "/noimplib",
        "/opt:noicf",
        "/out:scalar.dll",
        "program.obj",
    ];
    if emission.probe_object.is_some() {
        link.push("probe.obj");
    }
    link.extend_from_slice(extra);
    tool(dir, "lld-link", &link);
    emission
}

pub(super) fn compile(
    dir: &Path,
    module: &Module,
    cancel: &CancellationToken,
) -> (Library, Vec<Option<u32>>, String) {
    let exports: Vec<_> = module
        .selected
        .iter()
        .enumerate()
        .filter(|(_, selected)| **selected)
        .map(|(wire, _)| {
            format!(
                "/export:{}",
                static_symbol(wire as u32, module.requires_core[wire])
            )
        })
        .collect();
    let args: Vec<_> = exports.iter().map(String::as_str).collect();
    let emission = build(dir, &module.ir, &args, cancel);
    let dll = fs::read(dir.join("scalar.dll")).unwrap();
    let output = MachineOutput {
        object: &emission.object,
        dll: &dll,
        stack_sizes: &emission.stack_sizes,
        probe_object: emission.probe_object.as_deref(),
    };
    let evidence = output
        .reconcile(
            module.updates,
            &module.selected,
            &module.requires_core,
            cancel,
        )
        .unwrap();
    let bounds = evidence
        .into_iter()
        .map(|entry| {
            entry.map(|body| {
                assert!(body.code_bytes > 0);
                body.stack_bytes
            })
        })
        .collect();
    let path = if cfg!(all(
        target_os = "windows",
        target_arch = "x86_64",
        target_env = "msvc"
    )) {
        "scalar.dll"
    } else {
        // Retarget only the test module to the local 64-bit C ABI.
        tool(
            dir,
            "clang",
            &[
                "-O2",
                "-shared",
                "-Wno-override-module",
                "checked.ll",
                "-o",
                "local.dll",
            ],
        );
        "local.dll"
    };
    // SAFETY: the library is built locally from the fixed scalar fixture
    // inside a fresh private directory and has no user-defined constructors.
    let library = unsafe { Library::new(dir.join(path)).unwrap() };
    (library, bounds, emission.stack_sizes)
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 23.x and lld-link"]
fn relocated_large_frame() {
    let cancel = CancellationToken::default();
    let selected = [false, true, false];
    let temp = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../target")).unwrap();
    let dir = temp.path();
    // Machine-only control. Escape an 8 KiB local and vary a code immediate
    // and a constant pool entry independently. Never invoke as a Kagari entry.
    let ir = r#"target triple = "x86_64-pc-windows-msvc"
@_fltused = constant i32 0
define i32 @kagari_compact_1(ptr %callback, ptr %in, ptr %out) nounwind uwtable {
  %sum = notail call fastcc i32 @kagari_core_1(ptr %callback)
  ret i32 %sum
}
define internal fastcc i32 @kagari_core_1(ptr %callback) nounwind noinline uwtable {
  %a = alloca [8192 x i8], align 16
  %val = call double %callback(ptr %a)
  %scaled = fmul double %val, 3.25
  %raw = bitcast double %scaled to i64
  %y = trunc i64 %raw to i32
  %z = add i32 %y, 71
  ret i32 %z
}
"#;
    let table = format!(
        "{ir}\n@kagari_entries = constant {{i64, i32, i32, ptr}} {{i64 1, i32 1, i32 0, ptr @kagari_compact_1}}, align 8\n"
    );
    for fixed in [false, true] {
        let mut args = vec!["/export:kagari_entries,DATA"];
        if fixed {
            args.push("/fixed");
        }
        let linked = build(dir, &table, &args, &cancel);
        let bytes = fs::read(dir.join("scalar.dll")).unwrap();
        let out = MachineOutput {
            object: &linked.object,
            dll: &bytes,
            stack_sizes: &linked.stack_sizes,
            probe_object: linked.probe_object.as_deref(),
        };
        let result = out.reconcile(UpdateMode::Reloadable, &selected, &[false; 3], &cancel);
        if fixed {
            assert!(
                result.unwrap_err().diagnostics[0]
                    .message
                    .contains("base relocations")
            );
        } else {
            let rows = result.unwrap();
            assert!(rows[0].is_none() && rows[2].is_none());
            assert_eq!(rows[1].unwrap().stack_bytes, 40 + 8192 + 40 + 24);
            assert!(
                out.reconcile(UpdateMode::Reloadable, &selected, &[true; 3], &cancel)
                    .is_err()
            );
        }
    }
    let args = ["/export:kagari_compact_1"];
    let emission = build(dir, ir, &args, &cancel);
    let sizes = emission.stack_sizes;
    let probe = emission.probe_object.unwrap();
    let dll = fs::read(dir.join("scalar.dll")).unwrap();
    let output = MachineOutput {
        object: &emission.object,
        dll: &dll,
        stack_sizes: &sizes,
        probe_object: Some(&probe),
    };
    let evidence = output
        .reconcile(UpdateMode::Static, &selected, &[false; 3], &cancel)
        .unwrap();
    assert!(evidence[0].is_none() && evidence[2].is_none());
    // Wrapper: 40 bytes including home space. Core: 8192 + 40.
    // Two saved return addresses and one more for the callback.
    assert_eq!(evidence[1].unwrap().stack_bytes, 40 + 8192 + 40 + 24);
    let missing = "Function,NumStackBytes".to_owned();
    let wrong = "Function,NumStackBytes\nkagari_compact_1,0".to_owned();
    for (report, expected) in [
        (&missing, "incomplete machine evidence"),
        (&wrong, "disagrees with DLL"),
    ] {
        let error = MachineOutput {
            stack_sizes: report,
            ..output
        }
        .reconcile(UpdateMode::Static, &selected, &[false; 3], &cancel)
        .unwrap_err();
        assert!(error.diagnostics[0].message.contains(expected), "{error:?}");
    }
    for (changed, expected) in [
        (ir.replace("71", "72"), "linked text differs"),
        (ir.replace("3.25", "4.25"), "wrong linked relocation target"),
    ] {
        assert_eq!(build(dir, &changed, &args, &cancel).stack_sizes, sizes);
        let other = fs::read(dir.join("scalar.dll")).unwrap();
        let error = MachineOutput {
            dll: &other,
            ..output
        }
        .reconcile(UpdateMode::Static, &selected, &[false; 3], &cancel)
        .unwrap_err();
        assert!(error.diagnostics[0].message.contains(expected), "{error:?}");
    }
}

#[derive(Debug)]
struct Owner {
    _library: Library,
}

impl NativeCodeOwner for Owner {}

pub(super) fn mount(
    engine: &Engine,
    artifact: CompactArtifact,
    cancel: &CancellationToken,
) -> Program {
    let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../target")).unwrap();
    let (verified, source) = artifact.into_parts();
    assert!(source.is_none());
    let mut bodies = project_image(&verified, cancel).unwrap();
    let providers = CompactProviders::core(cancel).unwrap();
    for (i, body) in bodies.iter_mut().enumerate() {
        if let Some(body) = body {
            providers
                .specialize_core_body(&verified, FunctionRef::new(i), body, cancel)
                .unwrap();
        }
    }
    let module = emit_ir(&bodies, Unsupported::Reject, cancel).unwrap();
    let (library, bounds, _) = compile(dir.path(), &module, cancel);
    let entries = bounds
        .into_iter()
        .enumerate()
        .map(|(index, bound)| {
            bound
                .filter(|_| !module.requires_core[index] || engine.has_bundled_core())
                .map(|bound| {
                    let roots = bodies[index]
                        .as_ref()
                        .unwrap()
                        .ssa
                        .local_roots
                        .as_ref()
                        .map(|r| r.map.clone());
                    // SAFETY: fixed small test functions, with no stack allocations except
                    // scalar spills and call arguments. Reserve 32 KiB per host invocation
                    // independently of the checked Win64 bound on the other target.
                    unsafe {
                        let entry = *library
                            .get::<JitEntryFn>(
                                static_symbol(index as u32, module.requires_core[index]).as_bytes(),
                            )
                            .unwrap();
                        JitEntry::new(entry, (32 * 1024).max(bound as usize), 1)
                            .with_linkage(roots, None)
                    }
                })
        })
        .collect();
    // SAFETY: the library owns the entries for this exact verified fixture.
    unsafe {
        let image = JitImage::new(entries, Arc::new(Owner { _library: library }));
        engine
            .link_aot(
                verified,
                image,
                UpdateMode::Static,
                Default::default(),
                false,
                cancel,
            )
            .unwrap()
    }
}
