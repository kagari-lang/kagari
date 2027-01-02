//! External tools for one offline Windows x64 module.
use super::STACK_PROBE;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::check_cancel,
    diagnostic::{BackendCompileError, BackendDiagnostic, BackendDiagnosticKind},
};
use object::{
    FileKind, Object, ObjectSymbol,
    read::coff::{CoffBigFile, CoffFile},
};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const MAJOR: &str = "23";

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
    require_version(path, &String::from_utf8_lossy(&text))
}

fn matches_major(word: &str) -> bool {
    let mut parts = word.split('.');
    let Some(major) = parts.next() else {
        return false;
    };
    let Some(minor) = parts.next() else {
        return false;
    };
    let Some(patch) = parts.next() else {
        return false;
    };
    parts.next().is_none()
        && major == MAJOR
        && !minor.is_empty()
        && !patch.is_empty()
        && minor.bytes().all(|b| b.is_ascii_digit())
        && patch.bytes().all(|b| b.is_ascii_digit())
}

fn require_version(path: &Path, text: &str) -> Result<(), BackendCompileError> {
    // The official Windows tools print a banner before the release. LLD does not.
    let mut lines = text.lines();
    let line = match lines.next() {
        Some("LLVM (http://llvm.org/):") => lines.next(),
        first => first,
    }
    .unwrap_or_default();
    if !line.split_whitespace().any(matches_major) {
        return Err(failure(format!(
            "{} requires LLVM/LLD {MAJOR}.x, got {line}",
            path.display()
        )));
    }
    Ok(())
}

fn needs_probe<'a>(file: impl Object<'a>) -> bool {
    file.symbols()
        .any(|s| s.is_undefined() && s.name() == Ok("__chkstk"))
}

/// Use the same link driver for the SDK and the cross-target harness.
pub fn linker() -> PathBuf {
    env::var_os("KAGARI_AOT_LINKER")
        .or_else(|| env::var_os("KAGARI_LLD_LINK"))
        .map(PathBuf::from)
        .unwrap_or_else(|| "lld-link".into())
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
                "set KAGARI_LLVM_BIN to the LLVM {MAJOR}.x bin directory"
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
            "-pass-remarks-filter=prolog-epilog",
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
    let probe = match FileKind::parse(&*object).map_err(failure)? {
        FileKind::Coff => needs_probe(CoffFile::<&[u8]>::parse(&*object).map_err(failure)?),
        FileKind::CoffBig => needs_probe(CoffBigFile::parse(&*object).map_err(failure)?),
        _ => return Err(failure("expected COFF or BigObj")),
    };
    let probe_object = if probe {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_must_match_pinned_major_semver_token_on_the_version_line() {
        let tool = Path::new("llc");
        let banner = "LLVM (http://llvm.org/):\r\n  LLVM version ";
        require_version(tool, &format!("{banner}{MAJOR}.0.0\r\n  Optimized build.")).unwrap();
        require_version(tool, &format!("{banner}{MAJOR}.1.7\r\n  Optimized build.")).unwrap();
        require_version(Path::new("lld-link"), &format!("LLD {MAJOR}.1.7 (build)")).unwrap();
        for bad in [
            format!("{banner}22.1.8\r\n  Optimized build."),
            format!("{banner}{MAJOR}.1.7git\r\nother release {MAJOR}.1.7"),
            format!("{banner}{MAJOR}0.1.0\r\n  Optimized build."),
            format!("{banner}{MAJOR}.1\r\n  Optimized build."),
        ] {
            assert!(
                require_version(tool, &bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }
    }
}
