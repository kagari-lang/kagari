//! External tools for one offline Windows x64 module.
use super::STACK_PROBE;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::check_cancel,
    diagnostic::{BackendCompileError, BackendDiagnostic, BackendDiagnosticKind},
};
use object::{Object, ObjectSymbol, read::coff::CoffFile};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const VERSION: &str = "22.1.8";

/// The producer retains these exact bytes for comparison after linking.
#[derive(Debug)]
pub struct Emission {
    pub object: Vec<u8>,
    pub stack_sizes: String,
    pub probe_object: Option<Vec<u8>>,
}

fn failure(error: impl ToString) -> BackendCompileError {
    BackendCompileError {
        diagnostics: vec![BackendDiagnostic {
            kind: BackendDiagnosticKind::InternalError,
            message: error.to_string(),
        }],
    }
}

fn run(command: &mut Command, cancel: &CancellationToken) -> Result<Vec<u8>, BackendCompileError> {
    check_cancel(cancel)?;
    let output = command
        .output()
        .map_err(|error| failure(format!("{command:?}: {error}")))?;
    check_cancel(cancel)?;
    if !output.status.success() {
        return Err(failure(format!(
            "{command:?} failed ({}): {}{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        )));
    }
    Ok(output.stdout)
}

/// Require the tested tool release, including the SDK-selected linker.
pub fn check_version(path: &Path, cancel: &CancellationToken) -> Result<(), BackendCompileError> {
    let text = run(Command::new(path).arg("--version"), cancel)?;
    let text = String::from_utf8_lossy(&text);
    let line = text.lines().next().unwrap_or_default();
    if !line.split_whitespace().any(|word| word == VERSION) {
        return Err(failure(format!(
            "{} requires {VERSION}, got {line}",
            path.display()
        )));
    }
    Ok(())
}

/// Optimize IR, emit COFF and collect frame evidence in a private working
/// directory owned by the caller. The linker consumes program.obj and,
/// only when referenced, probe.obj. Never load the result in the producer.
pub fn compile(
    dir: &Path,
    ir: &str,
    cancel: &CancellationToken,
) -> Result<Emission, BackendCompileError> {
    check_cancel(cancel)?;
    let bin = env::var_os("KAGARI_LLVM_BIN")
        .map(PathBuf::from)
        .ok_or_else(|| {
            failure(format!(
                "set KAGARI_LLVM_BIN to the LLVM {VERSION} bin directory"
            ))
        })?;
    let bin = bin.canonicalize().map_err(failure)?;
    let tool = |name: &str, args: &[&str]| {
        let path = bin.join(name);
        check_version(&path, cancel)?;
        run(Command::new(path).current_dir(dir).args(args), cancel)
    };
    fs::write(dir.join("program.ll"), ir).map_err(failure)?;
    tool(
        "opt",
        &[
            "-verify-each",
            "-passes=default<O2>",
            "-S",
            "program.ll",
            "-o",
            "checked.ll",
        ],
    )?;
    tool(
        "llc",
        &[
            "-mtriple=x86_64-pc-windows-msvc",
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
            "program.obj",
        ],
    )?;
    let report = tool(
        "llvm-remarkutil",
        &[
            "count",
            "--group-by=function",
            "--count-by=arg",
            "--remark-name=StackSize",
            "--remark-type=analysis",
            "stack.yaml",
        ],
    )?;
    let stack_sizes = String::from_utf8(report).map_err(failure)?;
    let object = fs::read(dir.join("program.obj")).map_err(failure)?;
    let file: CoffFile<'_> = CoffFile::parse(&*object).map_err(failure)?;
    let probe_object = if file
        .symbols()
        .any(|s| s.is_undefined() && s.name() == Ok("__chkstk"))
    {
        fs::write(dir.join("probe.s"), STACK_PROBE).map_err(failure)?;
        tool(
            "llvm-mc",
            &[
                "-triple=x86_64-pc-windows-msvc",
                "-filetype=obj",
                "probe.s",
                "-o",
                "probe.obj",
            ],
        )?;
        Some(fs::read(dir.join("probe.obj")).map_err(failure)?)
    } else {
        None
    };
    check_cancel(cancel)?;
    Ok(Emission {
        object,
        stack_sizes,
        probe_object,
    })
}
