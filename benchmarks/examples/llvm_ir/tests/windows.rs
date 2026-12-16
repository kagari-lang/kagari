//! Cross-target object and linked evidence. Only load the scalar fixture.
use super::scalar_bodies;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen_llvm::{
    emit_ir,
    win64::{MachineOutput, STACK_PROBE},
};
use kagari_exec::{jit::JitBody, native_bundle::symbol};
use libloading::Library;
use std::{env, fs, path::Path, process::Command};

fn tool(dir: &Path, name: &str, args: &[&str]) -> Vec<u8> {
    let bin = env::var_os("KAGARI_LLVM_BIN").expect("path to LLVM 22.1.8 bin");
    let default = Path::new(&bin).join(name);
    let path = if name == "lld-link" {
        env::var_os("KAGARI_LLD_LINK")
            .map(Into::into)
            .unwrap_or(default)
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

fn build(dir: &Path, ir: &str, extra: &[&str]) -> String {
    fs::write(dir.join("scalar.ll"), ir).unwrap();
    tool(
        dir,
        "opt",
        &[
            "-verify-each",
            "-passes=default<O2>",
            "-S",
            "scalar.ll",
            "-o",
            "checked.ll",
        ],
    );
    tool(
        dir,
        "llc",
        &[
            "-mcpu=x86-64",
            "-mattr=+sse2",
            "-O2",
            "-filetype=obj",
            "-function-sections",
            "-data-sections",
            "-pass-remarks-output=stack.yaml",
            "-pass-remarks-filter=prologepilog",
            "checked.ll",
            "-o",
            "scalar.obj",
        ],
    );
    let mut link = vec![
        "/dll",
        "/noentry",
        "/nodefaultlib",
        "/machine:x64",
        "/noimplib",
        "/opt:noicf",
        "/out:scalar.dll",
        "scalar.obj",
    ];
    link.extend_from_slice(extra);
    tool(dir, "lld-link", &link);
    let csv = tool(
        dir,
        "llvm-remarkutil",
        &[
            "count",
            "--group-by=function",
            "--count-by=arg",
            "--remark-name=StackSize",
            "--remark-type=analysis",
            "stack.yaml",
        ],
    );
    String::from_utf8(csv).unwrap()
}

pub(super) fn compile(
    dir: &Path,
    selected: &[Option<JitBody>],
    cancel: &CancellationToken,
) -> (Library, Vec<Option<u32>>) {
    let ir = emit_ir(selected, cancel).unwrap();
    let exports: Vec<_> = selected
        .iter()
        .enumerate()
        .filter_map(|(wire, body)| {
            body.as_ref()
                .map(|_| format!("/export:{}", symbol(wire as u32)))
        })
        .collect();
    let args: Vec<_> = exports.iter().map(String::as_str).collect();
    let stack_sizes = build(dir, &ir, &args);
    let object = fs::read(dir.join("scalar.obj")).unwrap();
    let dll = fs::read(dir.join("scalar.dll")).unwrap();
    let output = MachineOutput {
        object: &object,
        dll: &dll,
        stack_sizes: &stack_sizes,
        probe_object: None,
    };
    let evidence = output.reconcile(selected, cancel).unwrap();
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
    (library, bounds)
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 22.1.8 and lld-link"]
fn relocated_large_frame() {
    let cancel = CancellationToken::default();
    let mut selected = scalar_bodies(&cancel);
    selected[0] = None;
    selected[2] = None;
    let temp = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../target")).unwrap();
    let dir = temp.path();
    fs::write(dir.join("probe.s"), STACK_PROBE).unwrap();
    tool(
        dir,
        "llvm-mc",
        &[
            "-triple=x86_64-pc-windows-msvc",
            "-filetype=obj",
            "probe.s",
            "-o",
            "probe.obj",
        ],
    );
    let probe = fs::read(dir.join("probe.obj")).unwrap();
    // Machine-only control. Escape an 8 KiB local and vary a code immediate
    // and a constant pool entry independently. Never invoke as a Kagari entry.
    let ir = r#"target triple = "x86_64-pc-windows-msvc"
@_fltused = constant i32 0
define i32 @kagari_compact_1(ptr %callback, ptr %in, ptr %out) nounwind uwtable {
  %a = alloca [8192 x i8], align 16
  %val = call double %callback(ptr %a)
  %scaled = fmul double %val, 3.25
  %raw = bitcast double %scaled to i64
  %y = trunc i64 %raw to i32
  %z = add i32 %y, 71
  ret i32 %z
}
"#;
    let args = ["/export:kagari_compact_1", "probe.obj"];
    let sizes = build(dir, ir, &args);
    let object = fs::read(dir.join("scalar.obj")).unwrap();
    let dll = fs::read(dir.join("scalar.dll")).unwrap();
    let output = MachineOutput {
        object: &object,
        dll: &dll,
        stack_sizes: &sizes,
        probe_object: Some(&probe),
    };
    let evidence = output.reconcile(&selected, &cancel).unwrap();
    assert!(evidence[0].is_none() && evidence[2].is_none());
    assert!(evidence[1].unwrap().stack_bytes >= 8192 + 32 + 16);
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
        .reconcile(&selected, &cancel)
        .unwrap_err();
        assert!(error.diagnostics[0].message.contains(expected), "{error:?}");
    }
    for (changed, expected) in [
        (ir.replace("71", "72"), "linked text differs"),
        (ir.replace("3.25", "4.25"), "wrong linked relocation target"),
    ] {
        assert_eq!(build(dir, &changed, &args), sizes);
        let other = fs::read(dir.join("scalar.dll")).unwrap();
        let error = MachineOutput {
            dll: &other,
            ..output
        }
        .reconcile(&selected, &cancel)
        .unwrap_err();
        assert!(error.diagnostics[0].message.contains(expected), "{error:?}");
    }
}
