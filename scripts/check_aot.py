"""Windows deployment proof: separate producer and compiler-free consumer processes."""
from pathlib import Path
import json
import os
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parent.parent


def run(
    *args: str, check: bool = True, timeout: int = 30, **kwargs: object
) -> subprocess.CompletedProcess[str]:
    try:
        return subprocess.run(args, cwd=ROOT, check=check, timeout=timeout, text=True, **kwargs)
    except subprocess.CalledProcessError as error:
        if error.stdout:
            print(error.stdout, file=sys.stderr)
        if error.stderr:
            print(error.stderr, file=sys.stderr)
        raise


def write_if_changed(path: Path, data: str | bytes) -> bool:
    payload = data.encode("utf-8") if isinstance(data, str) else data
    if path.is_file() and path.read_bytes() == payload:
        return False
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(payload)
    return True


def write_consumer_manifest(output: Path) -> None:
    manifest = ["[workspace]", "[package]", 'name = "kagari-aot-consumer"',
                'version = "0.0.0"', 'edition = "2024"', "[dependencies]"]
    sdk_path = json.dumps(str(ROOT / "crates" / "kagari"))
    manifest.append(f'kagari = {{ path = {sdk_path}, default-features = false, features = ["aot-load", "stdlib"] }}')
    manifest += ['[[bin]]', 'name = "kagari-aot-consumer"',
                 f'path = {json.dumps(str(ROOT / "crates/kagari/examples/aot_host.rs"))}',
                 "[profile.dev]", "opt-level = 1"]
    write_if_changed(output / "Cargo.toml", "\n".join(manifest) + "\n")


def write_wide_call_source(output: Path) -> None:
    # A wide literal-only call cannot exceed one page within the source
    # evidence limit. These nonconstant f64s stay live until staging, so main
    # needs spill slots in addition to its 320-word outgoing argument area.
    parameters = [f"_a{index}: f64" for index in range(320)]
    arguments = [f"seed + {index}.0" for index in range(len(parameters))]
    for index, name, argument in [
        (0, "first", "seed"),
        (160, "middle", "seed + 159.0"),
        (318, "divisor", "seed + 41.0"),
        (319, "dividend", "seed + 124.5"),
    ]:
        parameters[index] = f"{name}: f64"
        arguments[index] = argument
    params = ",\n    ".join(parameters)
    args = ",\n        ".join(arguments)
    output.write_text(
        f"fn checksum(\n    {params}\n) -> i32 {{\n"
        "    if dividend % divisor == 41.5 && middle == 160.0 {\n"
        "        first as i32 + 41\n"
        "    } else {\n"
        "        -1\n"
        "    }\n"
        "}\n\n"
        "fn main() -> i32 {\n"
        "    var seed = 0.0;\n"
        "    while seed < 1.0 {\n"
        "        seed += 1.0;\n"
        "    }\n"
        f"    checksum(\n        {args}\n    )\n"
        "}\n",
        encoding="utf-8",
    )


def main() -> None:
    if not __debug__:
        raise RuntimeError("AOT verification requires Python assertions")
    if sys.platform != "win32":
        raise SystemExit("AOT deployment acceptance currently requires Windows x64 MSVC")
    run("cargo", "build", "--locked", "-p", "kagari-cli", "--bin", "kg", "--features", "aot", timeout=900)
    output = ROOT / "target" / "aot-consumer"
    output.mkdir(parents=True, exist_ok=True)
    write_consumer_manifest(output)
    write_if_changed(output / "Cargo.lock", (ROOT / "Cargo.lock").read_bytes())
    args = ["--manifest-path", str(output / "Cargo.toml")]
    graph = run("cargo", "tree", "--offline", *args, "--edges", "normal,build", "--prefix", "none", capture_output=True, timeout=120).stdout
    names = {line.split()[0] for line in graph.splitlines() if line}
    forbidden = {"kagari-format", "kagari-lint", "kagari-core-source", "kagari-package", "kagari-source", "kagari-syntax", "kagari-hir", "kagari-sema", "kagari-mir", "kagari-compiler", "kagari-codegen", "kagari-codegen-cranelift", "kagari-codegen-llvm"}
    assert not names & forbidden, names & forbidden
    assert not any(name.startswith("cranelift-") for name in names), names
    external = lambda path: {(p["name"], p["version"]) for p in tomllib.loads(path.read_text())["package"] if "source" in p}
    assert external(output / "Cargo.lock") <= external(ROOT / "Cargo.lock")
    (output / "dependency-graph.log").write_text(graph, encoding="utf-8")
    # Share the repository's normal target/profile and default build parallelism.
    run("cargo", "build", "--locked", "--offline", *args, "--target-dir", str(ROOT / "target"), timeout=900)
    with tempfile.TemporaryDirectory(prefix="aot-deployment-", dir=ROOT / "target") as temporary:
        work = Path(temporary)
        source = work / "answer.kgr"
        write_wide_call_source(source)
        bundle = work / "bundle"
        kg = str(ROOT / "target/debug/kg.exe")
        run(kg, "build", "--aot", str(source), "-o", str(bundle))
        source.unlink()
        rejected = run(kg, "run", str(bundle), check=False, capture_output=True)
        assert rejected.returncode == 2 and not rejected.stdout, rejected
        assert "kg run --aot <BUNDLE_DIR>" in rejected.stderr, rejected.stderr
        cli = run(kg, "run", "--aot", str(bundle), check=False, capture_output=True)
        assert cli.returncode == 42, cli
        # Check CLI value rendering here; the standalone host proves native execution.
        assert cli.stdout.strip() == "Some(Native): 42", cli.stdout

        scalar = work / "scalar.kgr"
        fixtures = ROOT / "crates/kagari-cli/tests/fixtures"
        scalar.write_bytes((fixtures / "scalar-main.kgr").read_bytes())
        static_bundle = work / "static"
        run(kg, "build", "--aot=llvm", str(scalar), "-o", str(static_bundle))
        scalar.unlink()

        overflow = work / "overflow.kgr"
        overflow.write_bytes((fixtures / "scalar-overflow.kgr").read_bytes())
        artifact = work / "overflow.kbc"
        native_overflow = work / "native-overflow"
        run(kg, "build", str(overflow), "-o", str(artifact))
        static_overflow = work / "static-overflow"
        run(kg, "build", "--aot", str(overflow), "-o", str(native_overflow))
        run(kg, "build", "--aot=llvm", str(overflow), "-o", str(static_overflow))
        overflow.unlink()
        interpreted = run(kg, "run", str(artifact), check=False, capture_output=True)
        assert interpreted.returncode == 1 and not interpreted.stdout, interpreted
        assert interpreted.stderr.startswith("KG_RUNTIME_SCRIPT_TRAP: integer overflow\n"), interpreted.stderr
        assert "(word PC " in interpreted.stderr and "overflow.kgr at bytes " in interpreted.stderr, interpreted.stderr
        for candidate in (native_overflow, static_overflow):
            compiled = run(kg, "run", "--aot", str(candidate), check=False, capture_output=True)
            assert compiled.returncode == 1 and not compiled.stdout, compiled
            assert compiled.stderr == interpreted.stderr, (interpreted.stderr, compiled.stderr)

        # The launched host searches no build tool directory; its graph contains
        # neither compiler libraries nor the source frontend. Only OS tools remain.
        environment = os.environ.copy()
        environment["PATH"] = str(Path(os.environ["SystemRoot"]) / "System32")
        environment.pop("KAGARI_AOT_LINKER", None)
        environment.pop("KAGARI_LLD_LINK", None)
        environment.pop("KAGARI_LLVM_BIN", None)
        host = str(ROOT / "target/debug/kagari-aot-consumer.exe")
        for path, flags, frames in [(bundle, [], 2), (static_bundle, ["--static"], 1)]:
            result = run(host, str(path), *flags, env=environment, capture_output=True)
            assert result.stdout.strip() == (
                f"answer: 42; frames: aot={frames}, interpreted=0, jit=0 (compiler-free host)"
            ), result.stdout
            print(result.stdout.strip())
    print("AOT producer/consumer separation and dependency boundaries passed")


if __name__ == "__main__":
    main()
