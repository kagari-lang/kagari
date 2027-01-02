"""Check workspace crate/feature boundaries, or run standalone SDK consumer tests.

Run with `uv run python scripts/check_features.py` for fast parallel workspace
dependency-boundary checks without compiling Rust code (the default).
Pass `--full-matrix` (used by CI) to build and run the full standalone consumer
feature matrix under `target/`. Use `--core-only`, `--numeric-only`,
`--standard-only`, `--jit-only`, `--derive-only`, `--std-modules-only`, or
`--async-only` to run one focused consumer slice locally.
"""
from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / "target" / "architecture-features"


def write_if_changed(path: Path, data: str | bytes) -> bool:
    payload = data.encode("utf-8") if isinstance(data, str) else data
    if path.is_file() and path.read_bytes() == payload:
        return False
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(payload)
    return True


def default_jobs() -> int:
    return max(1, min(4, os.cpu_count() or 1))


def quiet_cargo_env() -> dict[str, str]:
    env = os.environ.copy()
    env.setdefault("CARGO_TERM_QUIET", "true")
    return env


def run_parallel(tasks, *, jobs: int = 1):
    if jobs <= 1 or len(tasks) <= 1:
        return [task() for task in tasks]
    with ThreadPoolExecutor(max_workers=min(jobs, len(tasks))) as pool:
        futures = [pool.submit(task) for task in tasks]
        return [future.result() for future in futures]


def read_workspace_graph(
    output: Path, label: str, package: str, *, edges: str = "normal",
    features: tuple[str, ...] = ("--no-default-features",),
    all_targets: bool = False, offline: bool = True,
) -> set[str]:
    graph = subprocess.check_output([
        "cargo", "tree", "--locked", *(["--offline"] if offline else []), "-p", package,
        "--edges", edges, "--prefix", "none", *features,
        *(["--target", "all"] if all_targets else []),
    ], cwd=ROOT, env=quiet_cargo_env(), text=True)
    (output / f"{label}-graph.log").write_text(graph)
    packages = {line.split()[0] for line in graph.splitlines() if line.strip()}
    assert package in packages, (label, f"missing graph root {package}")
    return packages


def check_library_source_boundaries(output: Path, *, jobs: int = 1) -> None:
    cases = {
        "package": ([], set(), {"kagari-core-source", "kagari-std-source"}),
        "core-source": (["--all-features"], {"kagari-source"}, {"kagari-package", "kagari-std-source"}),
        "std-source": (["--all-features"], {"kagari-source"}, {"kagari-core-source"}),
        "compiler": (["--features", "source"], {"kagari-core-image"}, {"kagari-core-source", "kagari-package", "kagari-std-source", "kagari-stdlib"}),
        "analyzer": ([], {"kagari-core-source", "kagari-std-source"}, {"kagari-runtime", "kagari-stdlib"}),
        "stdlib": ([], {"kagari-runtime"}, {"kagari-source", "kagari-core-source", "kagari-std-source"}),
        "sdk-source": (["--features", "source"], {"kagari-core-source"}, {"kagari-std-source", "kagari-stdlib"}),
        "sdk-artifact": ([], {"kagari-runtime", "kagari-core-image"}, {"kagari-source", "kagari-core-source", "kagari-std-source"}),
    }

    def check_case(name: str, spec):
        features, required, forbidden = spec
        package = "kagari" if name.startswith("sdk-") else f"kagari-{name}"
        feature_args = tuple(features) if "--all-features" in features else ("--no-default-features", *features)
        packages = read_workspace_graph(output, f"{name}-library-source", package, features=feature_args)
        assert required <= packages and not forbidden & packages, (name, required - packages, forbidden & packages)

    run_parallel([lambda n=n, s=s: check_case(n, s) for n, s in cases.items()], jobs=jobs)
    print("Library source, project acquisition and source-free dependency graphs pass", flush=True)


def check_shared_layer_boundaries(output: Path, workspace: dict[str, dict], *, jobs: int = 1) -> None:
    base_tools = {"syntax", "source", "package", "format", "core-source", "std-source", "syntax-fuzz"}
    base_layer = base_tools | {"base"}
    hir_layer = {"base", "types", "syntax", "source", "hir"}
    sema_layer = hir_layer | {"sema"}
    frontend_layer = base_layer | sema_layer | {"analyzer", "lint"}
    # "Base-only" restricts the shared layer; peers such as format still use syntax.
    allowed = {
        "base": {"base"},
        "image-data": {"image-data"},
        "std-profile": {"std-profile"},
        "types": {"base", "types"},
        "exec": {"base", "types", "exec"},
        **dict.fromkeys(sorted(base_tools - {"format", "std-source"}), base_layer),
        "std-source": base_layer | {"std-profile"},
        "format": {"base", "format", "source", "syntax"},
        "hir": hir_layer,
        "sema": sema_layer,
        "reflect": sema_layer | {"reflect"},
        "analyzer": frontend_layer | {"std-profile"},
        "lint": frontend_layer - {"format"},
    }

    def check_crate(crate: str, allowed_crates: set[str]):
        label = f"{crate}-production"
        # Optional or non-host dependencies may not be cached by host-only builds.
        features = ("--no-default-features", "--features", "fuzzing") if crate == "syntax-fuzz" else ("--all-features",)
        packages = read_workspace_graph(
            output, label, f"kagari-{crate}", edges="normal,build",
            features=features, all_targets=True, offline=False,
        )
        restricted = (packages & workspace.keys()) | {name for name in packages if name.startswith("kagari-")}
        # Sema already persists checked bodies with the slice-only codec.
        # Its consumers may reach that dependency only through Sema.
        if crate != "exec" and "kagari-sema" not in packages:
            restricted |= packages & {"postcard"}
        if crate not in {"sema", "exec"}:
            owner = workspace[f"kagari-{crate}"]
            assert not any(d["name"] == "postcard" and d["kind"] != "dev" for d in owner["dependencies"]), crate
        unexpected = restricted - {f"kagari-{name}" for name in allowed_crates}
        if unexpected:
            raise SystemExit(f"{label}: forbidden dependencies: {', '.join(sorted(unexpected))}")

    def check_compact_fuzz():
        compact = read_workspace_graph(
            output, "compact-fuzz-production", "kagari-syntax-fuzz", edges="normal,build",
            features=("--no-default-features", "--features", "compact,fuzzing"), all_targets=True, offline=False,
        )
        permitted = {f"kagari-{name}" for name in base_layer | {"bytecode", "types", "exec", "image-data"}}
        unexpected = {name for name in compact if name.startswith("kagari-")} - permitted
        assert "kagari-bytecode" in compact and not unexpected, ("compact-fuzz", unexpected)

    tasks = [lambda c=c, a=a: check_crate(c, a) for c, a in allowed.items()]
    tasks.append(check_compact_fuzz)
    run_parallel(tasks, jobs=jobs)
    print(f"{len(allowed) + 1} base, frontend, fuzz and Exec normal/build dependency graphs pass", flush=True)


def check_semantic_feature_boundaries(output: Path, *, jobs: int = 1) -> None:
    semantic = {"kagari-hir", "kagari-sema"}
    cases = [
        ("hir-tests", "kagari-hir", ("--all-features",), "normal,build,dev",
         {"kagari-hir"}, {"kagari-sema", "kagari-analyzer", "kagari-exec", "postcard"}),
        ("compiler-artifact", "kagari-compiler", ("--no-default-features",), "normal,build",
         set(), semantic | {"kagari-source", "kagari-syntax"}),
        ("compiler-source", "kagari-compiler", ("--no-default-features", "--features", "source"), "normal,build",
         semantic | {"kagari-source", "kagari-syntax", "kagari-core-image"},
         {"kagari-core-source", "kagari-stdlib", "kagari-std-source"}),
        ("sdk-artifact", "kagari", ("--no-default-features",), "normal,build",
         set(), semantic | {"kagari-source", "kagari-syntax", "kagari-package"}),
        ("sdk-native-artifact", "kagari", ("--no-default-features", "--features", "native,aot-load"), "normal,build",
         {"kagari-compiler"}, semantic | {"kagari-source", "kagari-syntax", "kagari-package"}),
        ("sdk-source", "kagari", ("--no-default-features", "--features", "source"), "normal,build",
         semantic | {"kagari-source", "kagari-syntax", "kagari-package"}, {"kagari-stdlib", "kagari-std-source"}),
        ("sdk-stdlib", "kagari", ("--no-default-features", "--features", "stdlib"), "normal,build",
         {"kagari-stdlib", "serde_json"}, semantic | {"kagari-std-source", "kagari-source", "kagari-compiler"}),
        ("sdk-std-math", "kagari", ("--no-default-features", "--features", "std-math"), "normal,build",
         {"kagari-stdlib"}, semantic | {"kagari-std-source", "kagari-source", "kagari-compiler", "serde_json"}),
        ("sdk-source-stdlib", "kagari", ("--no-default-features", "--features", "source,stdlib"), "normal,build",
         semantic | {"kagari-stdlib", "kagari-std-source"}, set()),
    ]

    def check_case(case):
        label, package, features, edges, required, forbidden = case
        packages = read_workspace_graph(
            output, f"{label}-semantic-features", package, edges=edges, features=features,
            all_targets=True, offline=False,
        )
        assert required <= packages and not forbidden & packages, (label, required - packages, forbidden & packages)

    run_parallel([lambda c=c: check_case(c) for c in cases], jobs=jobs)
    print(f"{len(cases)} semantic feature and test dependency graphs pass", flush=True)


def read_feature_graph(
    output: Path, label: str, package: str | None, features: tuple[str, ...], *,
    target: str = "all", edges: str = "normal,build,features", workspace: Path = ROOT,
) -> dict[str, set[str]]:
    # No package selector resolves default-members together, including feature unification.
    selection = ["-p", package] if package is not None else []
    graph = subprocess.check_output([
        "cargo", "tree", "--locked", *(["--offline"] if workspace == ROOT else []),
        *selection, *features, "--target", target,
        "--edges", edges, "--prefix", "none", "--format", "{p}|{f}",
    ], cwd=workspace, env=quiet_cargo_env(), text=True, timeout=120)
    (output / f"{label}-graph.log").write_text(graph)
    enabled: dict[str, set[str]] = {}
    for line in graph.splitlines():
        owner, separator, names = line.partition("|")
        if separator:
            enabled.setdefault(owner.split()[0], set()).update(
                filter(None, names.removesuffix(" (*)").split(",")))
    roots = (package,) if package is not None else ("kagari-cli", "kagari")
    for root in roots:
        if root not in enabled:
            raise AssertionError(f"{label}: missing graph root {root}")
    return enabled


def check_dap_boundary(output: Path, workspace: dict[str, dict]) -> None:
    # Inspect declarations too: a tree alone misses inactive edges and merges duplicates.
    if "kagari-dap" not in workspace:
        raise AssertionError("missing kagari-dap workspace member")
    deps = workspace["kagari-dap"]["dependencies"]
    expected = {"kagari-runtime", "serde", "serde_json"}
    if len(deps) != len(expected) or {d["name"] for d in deps} != expected:
        raise AssertionError(f"kagari-dap: unexpected direct dependencies {deps}")
    for dep in deps:
        if dep["kind"] is not None or dep["optional"] or dep["target"] is not None:
            raise AssertionError(f"kagari-dap: expected unconditional normal dependency {dep}")
        if dep["name"] == "kagari-runtime" and set(dep["features"]) != {"debugger"}:
            raise AssertionError(f"kagari-dap: expected only kagari-runtime/debugger, got {dep['features']}")
    enabled = read_feature_graph(output, "dap-all", "kagari-dap", ("--all-features",),
                                 edges="normal,build,dev,features")
    leaked = {"kagari", "kagari-cli", "kagari-compiler", "kagari-stdlib"} & enabled.keys()
    if leaked:
        raise AssertionError(f"kagari-dap: forbidden dependencies {sorted(leaked)}")
    runtime = enabled.get("kagari-runtime", set())
    if runtime - {"default"} != {"debugger"}:
        raise AssertionError(f"kagari-dap: expected resolved kagari-runtime/debugger only, got {sorted(runtime)}")


def check_debugger_isolation(
    label: str, enabled: dict[str, set[str]], *, mode: str | None = None,
    wasm: bool = False, cancellation: bool = False,
) -> None:
    needs_dap = mode == "debug-server" and not wasm
    if ("kagari-dap" in enabled) != needs_dap:
        problem = "missing" if needs_dap else "unexpected"
        raise AssertionError(f"{label}: {problem} kagari-dap dependency")
    if "kagari-runtime" not in enabled:
        raise AssertionError(f"{label}: kagari-runtime missing package")
    expected = {}
    if mode:
        expected = {"kagari": {"debugger", mode}, "kagari-runtime": {"debugger"}}
        if "kagari-cli" in enabled:
            expected["kagari-cli"] = {mode}
    for name, required in expected.items():
        missing = required - enabled.get(name, set())
        if missing:
            raise AssertionError(f"{label}: {name} missing features {sorted(missing)}")

    controlled = {"debugger", "debug-server"}
    if not cancellation:
        controlled.add("cancellation")
    for name, features in enabled.items():
        if name == "kagari" or name.startswith("kagari-"):
            for feature in sorted((features & controlled) - expected.get(name, set())):
                raise AssertionError(f"{label}: {name} {feature} unexpectedly enabled")


def check_debugger_consumers(output: Path, host: str, frontend: set[str], *, jobs: int = 1) -> None:
    # An all-target union catches default leaks, but cannot prove native-only transport.
    tasks = []
    for label, package in (("cli", "kagari-cli"), ("sdk", "kagari"), ("workspace", None)):
        default = f"{label}-default"
        tasks.append(lambda d=default, p=package: check_debugger_isolation(
            d, read_feature_graph(output, d, p, ())))
    for platform, target in (("native", host), ("wasm", "wasm32-unknown-unknown")):
        for package, mode in (("kagari", "debugger"), ("kagari", "debug-server"), ("kagari-cli", "debug-server")):
            label = f"{package}-{mode}-{platform}"
            features = ("--features", mode)
            if package == "kagari":
                features = ("--no-default-features", *features)

            def check_case(l=label, p=package, f=features, t=target, m=mode, is_wasm=(platform == "wasm")):
                enabled = read_feature_graph(output, l, p, f, target=t)
                check_debugger_isolation(l, enabled, mode=m, wasm=is_wasm)
                if p == "kagari":
                    leaked = enabled.keys() & (frontend | {"kagari-cli", "kagari-stdlib", "kagari-format", "kagari-lint"})
                    if leaked:
                        raise AssertionError(f"{l}: forbidden dependencies {sorted(leaked)}")

            tasks.append(check_case)
    run_parallel(tasks, jobs=jobs)


def check_sdk_execution_boundaries(
    output: Path, source: set[str], compiling: set[str], *, jobs: int = 1,
) -> None:
    shared = {"kagari-runtime", "kagari-core-image", "kagari-image-data", "kagari-bytecode", "kagari-exec"}
    backend = {"kagari-codegen", "kagari-codegen-cranelift"}
    cases = (
        ("interpreted", (), set(), compiling | {"libloading"}),
        ("aot-load-only", ("--features", "aot-load"), {"libloading"}, compiling),
        ("source-free-jit", ("--features", "jit"), backend | {"cranelift-jit"}, (compiling - backend) | {"libloading"}),
    )

    def check_case(case):
        label, features, required, forbidden = case
        if label == "interpreted":
            enabled = read_feature_graph(output, "sdk-interpreted", "kagari", ("--no-default-features",))
            check_debugger_isolation("sdk-interpreted", enabled)
            packages = set(enabled)
        else:
            packages = read_workspace_graph(
                output, f"sdk-{label}", "kagari", edges="normal,build",
                features=("--no-default-features", *features), all_targets=True, offline=False,
            )
        missing = (shared | required) - packages
        unexpected = packages & (source | forbidden | {"kagari-stdlib", "kagari-format", "kagari-lint"})
        if label != "source-free-jit":
            unexpected |= {name for name in packages if name.startswith("cranelift-")}
        assert not missing and not unexpected, (label, missing, unexpected)

    run_parallel([lambda c=c: check_case(c) for c in cases], jobs=jobs)
    print("Interpreted, AOT-loader-only and source-free JIT normal/build graphs pass", flush=True)


def check_capi_profiles(output: Path, source: set[str], compiling: set[str], *, jobs: int) -> None:
    profiles = {
        "minimal": (), "prod": ("jit", "stdlib"), "interp": ("stdlib",),
        "full": ("source", "jit", "stdlib"), "cancel": ("cancellation",),
    }

    def check_case(case):
        label, profile = case
        flags = ("--no-default-features",)
        if profile:
            flags += ("--features", ",".join(profile))
        graph = read_feature_graph(output, f"capi-{label}", "kagari-capi", flags)
        assert set(profile) == graph["kagari-capi"], (label, graph["kagari-capi"])
        for feature in ("source", "jit", "stdlib", "cancellation", "native", "default"):
            assert (feature in profile) == (feature in graph["kagari"]), (label, feature)
        packages = set(graph)
        forbidden = {"kagari-codegen-llvm", "llvm-sys", "tokio", "kagari-dap", "libloading"}
        required = {"kagari-runtime", "kagari-bytecode"}
        if "source" not in profile:
            forbidden |= source | {"kagari-compiler", "kagari-mir"}
        else:
            required |= {"kagari-compiler", "kagari-syntax", "kagari-sema"}
        if "jit" in profile:
            required |= {"kagari-codegen-cranelift", "cranelift-jit"}
        else:
            forbidden |= compiling | {name for name in packages if name.startswith("cranelift-")}
        (required if "stdlib" in profile else forbidden).add("kagari-stdlib")
        assert required <= packages and not packages & forbidden, (
            label, required - packages, packages & forbidden)

    run_parallel([lambda c=c: check_case(c) for c in profiles.items()], jobs=jobs)
    print(f"{len(profiles)} isolated C ABI feature graphs pass", flush=True)


def check_web_cancellation_boundaries(output: Path, *, jobs: int = 1) -> None:
    frontend = {
        "kagari", "kagari-core-source", "kagari-std-source", "kagari-source",
        "kagari-hir", "kagari-sema", "kagari-syntax", "kagari-package", "kagari-analyzer",
        "kagari-compiler", "kagari-mir", "kagari-codegen", "kagari-codegen-cranelift",
        "kagari-codegen-llvm",
    }
    cases = (
        ("source", ("--no-default-features", "--features", "source"), False, True),
        ("artifact-only", ("--no-default-features",), False, False),
        ("source-cancellation", ("--no-default-features", "--features", "source,cancellation"), True, True),
        ("artifact-only-cancellation", ("--no-default-features", "--features", "cancellation"), True, False),
        ("default", (), False, True),
        ("wasm-jit", ("--features", "wasm-backend"), False, True),
        ("wasm-artifact", ("--no-default-features", "--features", "wasm-backend,cancellation"), True, False),
    )

    def check_case(case):
        label, features, expect_cancel, expect_source = case
        enabled = read_feature_graph(output, f"web-{label}-cancellation", "kagari-web", features,
                                     target="wasm32-unknown-unknown")
        required = ["kagari-runtime", "kagari-exec", "kagari-stdlib"]
        if expect_source:
            required.append("kagari")
        for package in required:
            assert package in enabled, (label, package, "missing package")
            has_cancel = "cancellation" in enabled[package]
            if expect_cancel:
                assert has_cancel, (label, package, "cancellation disabled")
            else:
                assert not has_cancel, (label, package, "cancellation unexpectedly enabled")
        check_debugger_isolation(f"web-{label}", enabled, cancellation=expect_cancel)
        jit = label.startswith("wasm-")
        assert ("wasm-backend" in enabled["kagari-runtime"]) == jit, label
        for package in ("kagari-codegen-wasm", "wasm-encoder", "wasmparser"):
            assert (package in enabled) == jit, (label, package)
        assert not {"wasmtime", "kagari-codegen-cranelift", "kagari-codegen-llvm"} & enabled.keys(), label
        if expect_source:
            assert {"kagari", "kagari-compiler", "kagari-source"} <= enabled.keys(), (label, "missing source graph")
        else:
            forbidden = frontend - {"kagari-codegen"} if jit else frontend
            assert not forbidden & enabled.keys(), (label, "frontend dependencies", forbidden & enabled.keys())

    run_parallel([lambda c=c: check_case(c) for c in cases], jobs=jobs)
    print("Web source and frontend-free artifact graphs keep cancellation opt-in", flush=True)


def check_executable_boundaries(output: Path = OUTPUT, *, jobs: int = 1) -> set[str]:
    source = {
        "kagari-core-source", "kagari-std-source", "kagari-source", "kagari-hir", "kagari-sema",
        "kagari-syntax", "kagari-package", "kagari-analyzer", "kagari-syntax-fuzz",
    }

    def check_crate(crate: str):
        packages = read_workspace_graph(
            output, f"{crate}-all-production", f"kagari-{crate}", edges="normal,build",
            features=("--all-features",), all_targets=True,
        )
        leaked = packages & (source | {"kagari-mir", "kagari-compiler", "kagari-format", "kagari-lint", "kagari-dap"})
        if leaked:
            raise RuntimeError(f"{crate} links forbidden crates {sorted(leaked)}")

    # Every production feature of the three executable owners must work
    # without a frontend. Test fixtures may depend on the source compiler.
    run_parallel([lambda c=c: check_crate(c) for c in ("exec", "bytecode", "runtime")], jobs=jobs)
    return source


def check_direct_binding(output: Path, language: str, bridge: str, source: set[str]) -> None:
    directory = ROOT / "bindings" / language
    manifest = json.loads(subprocess.check_output([
        "cargo", "metadata", "--locked", "--format-version", "1", "--no-deps",
    ], cwd=directory, text=True))
    binding, = manifest["packages"]
    direct = [d for d in binding["dependencies"] if d["name"].startswith("kagari")]
    assert [(d["name"], d["uses_default_features"]) for d in direct] == [("kagari", False)]
    assert Path(direct[0]["path"]) == ROOT / "crates" / "kagari"
    for profile, flags in (("minimal", ("--no-default-features",)), ("full", ())):
        graph = read_feature_graph(output, f"{language}-{profile}", binding["name"], flags, workspace=directory)
        assert bridge in graph and "kagari-capi" not in graph, (language, profile)
        expected = {"source", "stdlib", "jit", "cancellation"} if profile == "full" else set()
        assert graph["kagari"] & {"source", "stdlib", "jit", "cancellation", "default"} == expected
        if profile == "minimal":
            assert not graph.keys() & (source | {"kagari-compiler", "kagari-stdlib", "cranelift-jit"})
    print(f"Isolated {language} minimal and full SDK graphs pass", flush=True)


def check_crate_boundaries(output: Path = OUTPUT, *, jobs: int = 1) -> None:
    source = check_executable_boundaries(output, jobs=jobs)
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--locked", "--offline", "--format-version", "1", "--no-deps",
    ], cwd=ROOT, text=True))
    workspace = {item["name"]: item for item in metadata["packages"]}
    # Foreign bindings and their generators have separate toolchains and lockfiles.
    bindings = ROOT / "bindings"
    for item in workspace.values():
        assert not Path(item["manifest_path"]).is_relative_to(bindings), item["name"]
    check_dap_boundary(output, workspace)

    check_shared_layer_boundaries(output, workspace, jobs=jobs)
    check_semantic_feature_boundaries(output, jobs=jobs)
    check_library_source_boundaries(output, jobs=jobs)
    wasm_tests = {"wasmparser", "wasmtime"}
    wasm = wasm_tests | {"kagari-codegen-wasm", "wasm-encoder", "wasm-bindgen"}
    for package in ("kagari-cli", "kagari", "kagari-capi", "kagari-runtime"):
        graph = read_workspace_graph(
            output, f"{package}-default-native", package, edges="normal,build", features=(),
        )
        assert not graph & wasm, (package, graph & wasm)
        assert not graph & {"csbindgen", "pyo3", "pyo3-ffi", "napi", "napi-sys", "napi-build"}, package
    check_direct_binding(output, "python", "pyo3", source)
    check_direct_binding(output, "node", "napi", source)
    print("Default CLI, SDK, C API and Runtime graphs exclude Wasm producers and engines", flush=True)
    backends = {"kagari-codegen-cranelift", "kagari-codegen-llvm", "kagari-codegen-wasm"}
    compiling = backends | {"kagari-mir", "kagari-compiler", "kagari-codegen"}
    loader = read_feature_graph(
        output, "wasm-static-loader", "kagari-wasm-aot", ("--all-features",),
        edges="normal,build,dev",
    )
    forbidden = source | compiling | {"kagari", "kagari-runtime", "kagari-wasm-pack"}
    assert not forbidden & loader.keys(), ("Wasm loader", forbidden & loader.keys())
    assert {"wasmtime", "wasmparser", "kagari-bytecode"} <= loader.keys()
    print("Static Wasmtime loader and tests exclude Kagari compilers and producers", flush=True)
    check_sdk_execution_boundaries(output, source, compiling, jobs=jobs)
    capi = workspace["kagari-capi"]
    assert capi["features"]["default"] == []
    assert [(dep["name"], dep["uses_default_features"]) for dep in capi["dependencies"]] == [("kagari", False)]
    check_capi_profiles(output, source, compiling, jobs=jobs)
    execution = {"kagari-runtime", "kagari", "kagari-bytecode", "kagari-core-image", "kagari-image-data"}
    constraints = {
        "mir": source | execution | backends | {"kagari-compiler", "kagari-codegen"},
        "bytecode": source | compiling | {"kagari-core-image"},
        "core-image": source | compiling | {"kagari-runtime", "kagari"},
        "runtime": source | compiling,
        "compiler": source | backends | {"kagari-runtime", "kagari", "kagari-core-image"},
        "codegen": source | execution | backends | {"kagari-compiler"},
        "codegen-cranelift": source | execution | wasm | {"kagari-compiler", "kagari-codegen-llvm"},
        "codegen-wasm": source | execution | wasm_tests | {"kagari-compiler", "kagari-codegen-cranelift", "kagari-codegen-llvm"},
        "codegen-llvm": source | execution | wasm | {"kagari-compiler", "kagari-codegen-cranelift"},
    }
    tools = {"kagari-format", "kagari-lint"}
    for forbidden in constraints.values():
        forbidden.update(tools | {"kagari-stdlib", "kagari-vm"})
    constraints["stdlib"] = source | compiling | {"kagari"}
    constraints["stdlib"].update(tools)

    def check_constraint(crate: str, forbidden: set[str]):
        packages = read_workspace_graph(output, f"{crate}-production", f"kagari-{crate}", edges="normal,build")
        assert not packages & forbidden, (crate, packages & forbidden)

    run_parallel([lambda c=c, f=f: check_constraint(c, f) for c, f in constraints.items()], jobs=jobs)

    host = next(line.removeprefix("host: ") for line in subprocess.check_output(
        ["rustc", "-vV"], cwd=ROOT, text=True,
    ).splitlines() if line.startswith("host: "))
    check_debugger_consumers(output, host, source | compiling, jobs=jobs)
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--locked", "--offline", "--format-version", "1",
        "--filter-platform", host,
    ], cwd=ROOT, text=True))
    packages = {item["id"]: item for item in metadata["packages"]}
    assert all(item["name"] != "bincode" for item in packages.values()), "retired bincode dependency"
    retired = {"kagari-common", "kagari-contract", "kagari-abi"} & {item["name"] for item in packages.values()}
    assert not retired, ("retired Kagari packages", sorted(retired))
    nodes = {item["id"]: item for item in metadata["resolve"]["nodes"]}
    runtime = next(key for key, item in packages.items() if item["name"] == "kagari-runtime")
    assert all(dependency["name"] != "kagari-stdlib" for dependency in packages[runtime]["dependencies"])
    # Check the host test graph, including the root's dev dependencies, but not
    # their own dev dependencies. Other target/backend matrices remain CI scope.
    pending = [runtime]
    seen = set()
    while pending:
        package = pending.pop()
        if package in seen:
            continue
        seen.add(package)
        assert packages[package]["name"] != "kagari-stdlib", "Runtime test/build graph reaches stdlib"
        for dependency in nodes[package]["deps"]:
            if package == runtime or any(kind["kind"] != "dev" for kind in dependency["dep_kinds"]):
                pending.append(dependency["pkg"])
    (output / "runtime-test-graph.json").write_text(json.dumps(sorted(
        packages[package]["name"] for package in seen
    ), indent=2))
    print("Runtime production, build and test dependencies exclude stdlib", flush=True)
    print(f"{len(constraints)} production crate boundaries pass", flush=True)


def write_consumer_manifest(output: Path, mode: str) -> Path:
    lines = [
        '[workspace]', '[package]', 'name = "kagari-feature-consumer"',
        'version = "0.0.0"', 'edition = "2024"', '[features]', 'default = []',
    ]
    minimal = mode in {"numeric", "core", "conversions", "standard", "native-enums", "jit"}
    if mode == "jit":
        # jit_artifact asserts both the Runtime entry and the private machine
        # call to answer. Only this diagnostic consumer counts private calls.
        lines += ['jit = ["kagari/jit", "kagari/jit-entry-counts"]',
                  'cancellation = ["kagari/cancellation"]']
    if mode == "conversions":
        lines += ['stdlib = ["kagari/source", "kagari/stdlib", "dep:kagari-source"]']
    if mode == "native-enums":
        lines += ['source = ["kagari/source", "dep:kagari-source"]']
    if not minimal:
        lines += [
            'source = ["kagari/source", "dep:kagari-source"]',
            'stdlib = ["source", "kagari/stdlib"]',
            'native = ["kagari/native", "dep:kagari-codegen", "dep:kagari-mir", "dep:kagari-codegen-cranelift"]',
        ]
    lines.append('[dependencies]')
    dependencies = ["kagari", "kagari-base", "kagari-bytecode"]
    if mode not in {"core", "jit"}:
        dependencies.append("kagari-runtime")
    if mode not in {"core", "native-enums", "jit"}:
        dependencies.append("kagari-stdlib")
    if mode in {"conversions", "native-enums"}:
        dependencies += ["kagari-exec", "kagari-types", "kagari-source"]
    if mode in {"standard", "jit"}:
        dependencies.append("kagari-exec")
    if not minimal:
        dependencies += [
            "kagari-source", "kagari-exec", "kagari-types",
            "kagari-codegen", "kagari-mir", "kagari-codegen-cranelift",
        ]
    for name in dependencies:
        options = [f'path = {json.dumps(str(ROOT / "crates" / name))}']
        if name == "kagari":
            options.append('default-features = false')
        if name == "kagari-stdlib":
            options.append('features = ["full"]')
        if name in {"kagari-source", "kagari-codegen", "kagari-mir", "kagari-codegen-cranelift"}:
            options.append('optional = true')
        lines.append(f'{name} = {{ {", ".join(options)} }}')
    if not minimal:
        lines += [
            '[dev-dependencies]', 'tokio = { version = "1", features = ["rt"] }',
            'rstest = { version = "0.28.0", default-features = false }',
        ]
    if mode == "core":
        targets = {"core_artifacts": "artifact_features/core_artifacts.rs"}
    elif mode == "numeric":
        targets = {"numeric_artifact": "artifact_features/numeric.rs"}
    elif mode == "conversions":
        targets = {"reverse_conversions": "artifact_features/reverse_conversions.rs"}
    elif mode == "standard":
        targets = {"standard_contracts": "artifact_features/standard_contracts.rs"}
    elif mode == "native-enums":
        targets = {"native_enums": "artifact_features/native_enums.rs"}
    elif mode == "jit":
        targets = {"jit_artifact": "artifact_features/jit.rs"}
    elif mode == "async":
        targets = {
            "async_execution": "async_execution.rs",
            "async_tasks": "artifact_features/async_tasks.rs",
        }
    else:
        targets = {"artifact_features": "artifact_features.rs", "async_execution": "async_execution.rs"}
    for target, path in targets.items():
        lines += ['[[test]]', f'name = "{target}"',
                  f'path = {json.dumps(str(ROOT / "crates/kagari/tests" / path))}']
    lines += ['[profile.dev]', 'opt-level = 1']
    manifest = output / "Cargo.toml"
    write_if_changed(manifest, "\n".join(lines) + "\n")
    return manifest


def emit_fixture(source: Path, name: str, *, provider_flag: str | None = None) -> Path:
    # Never accept a stale product after a failed producer invocation.
    artifact = ROOT / "target/fixtures" / name
    artifact.unlink(missing_ok=True)
    subprocess.run([
        "cargo", "run", "--locked", "--offline", "-p", "kagari",
        "--no-default-features", "--features",
        "source" if provider_flag else "source,stdlib",
        "--example", "regenerate_feature_artifact", "--",
        *([provider_flag] if provider_flag else []), str(source), str(artifact),
    ], cwd=ROOT, check=True)
    return artifact


def emit_mixed_fixture() -> None:
    emit_fixture(ROOT / "crates/kagari/tests/fixtures/feature_artifact.kgr",
                 "feature_artifact.kbc", provider_flag="--fixture")


def check_derives() -> None:
    """Compile macro expansions with only a renamed SDK in the extern prelude."""
    output = OUTPUT / "derive"
    (output / "src").mkdir(parents=True, exist_ok=True)
    sdk = json.dumps(str(ROOT / "crates/kagari"))
    write_if_changed(output / "Cargo.toml", f"""[workspace]
[package]
name = "renamed-sdk-derives"
version = "0.0.0"
edition = "2024"

[dependencies]
kg = {{ package = "kagari", path = {sdk}, default-features = false }}

[features]
derive = ["kg/derive"]
serde = ["kg/serde"]

[profile.dev]
opt-level = 1
""")
    write_if_changed(output / "src/lib.rs", '''use kg::prelude::*;

pub fn result() -> Result<kg::Result<()>, u8> {
    let _ = Engine::builder();
    Ok(Ok(()))
}

#[cfg(feature = "derive")]
#[derive(HostType)]
pub struct Player {
    hp: i32,
    #[kagari(readonly)]
    level: i32,
}

#[cfg(feature = "derive")]
#[derive(Clone, Copy, Debug, NativeType)]
pub struct Config {
    multiplier: i32,
}

#[cfg(feature = "derive")]
pub fn install() -> kg::Result<Engine> {
    Engine::builder().module("game::damage", |module| {
        module.host_type::<Player>()?;
        module.native_type::<Config>()?;
        module.method("multiplier", |config: &Config| config.multiplier)?;
        module.func("score", |ActorData(score): ActorData<&i32>| *score)?;
        module.value_type::<shadowed::Pick>()?;
        module.func("pick", |number: i32| shadowed::Pick::Left(number))
    })?.build()
}

#[cfg(feature = "derive")]
pub fn durable(actor: &mut Runtime, program: &Program, player: Player) -> kg::Result<()> {
    let reg: RegisteredHost<Player> = actor.register_host(player)?;
    let root: HostRoot<Player> = actor.root_host(&reg)?;
    let update = program.bind::<(HostRoot<Player>,), HostRoot<Player>>("update")?;
    actor.call(update, (&root,))?;
    actor.remove_host(&reg)?;
    Ok(())
}

#[cfg(feature = "derive")]
pub mod shadowed {
    use kg::KagariValue;
    pub type Result<T> = kg::Result<T>;
    pub type Option = ();

    #[derive(KagariValue)]
    pub enum Pick {
        Left(i32),
        None,
    }
}

#[cfg(all(feature = "derive", feature = "serde"))]
#[derive(KagariSchema)]
pub struct Score {
    pub points: i32,
}
''')
    write_if_changed(output / "Cargo.lock", (ROOT / "Cargo.lock").read_bytes())
    for features in ("", "derive", "derive,serde"):
        flags = ["--offline", "--features", features]
        graph = subprocess.check_output(
            ["cargo", "tree", "--edges", "normal,build", "--prefix", "none", *flags],
            cwd=output, text=True)
        packages = {line.split()[0] for line in graph.splitlines() if line.strip()}
        assert ("kagari-derive" in packages) == bool(features), features
        forbidden = {"kagari-source", "kagari-compiler", "kagari-sema", "kagari-codegen",
                     "unicode-width", "unicode-segmentation"}
        assert not packages & forbidden, (features, packages & forbidden)
        subprocess.run(["cargo", "check", "--locked", "--target-dir", str(ROOT / "target"),
                        *flags], cwd=output, check=True)


def check_std_modules() -> None:
    """Emit and run matching source-free SDK artifacts without workspace dev dependencies."""
    output = OUTPUT / "std-modules"
    (output / "src").mkdir(parents=True, exist_ok=True)
    manifest = output / "Cargo.toml"
    write_if_changed(manifest, f"""[workspace]
[package]
name = "kagari-std-consumer"
version = "0.0.0"
edition = "2024"

[features]
source = ["kagari/source"]
std-math = ["kagari/std-math"]
std-log = ["kagari/std-log"]
std-time = ["kagari/std-time"]
std-bytes = ["kagari/std-bytes"]
std-digest = ["kagari/std-digest"]
stdlib = ["kagari/stdlib"]

[dependencies]
kagari = {{ path = {json.dumps(str(ROOT / "crates/kagari"))}, default-features = false }}

[profile.dev]
opt-level = 1
""")
    write_if_changed(output / "Cargo.lock", (ROOT / "Cargo.lock").read_bytes())
    write_if_changed(output / "src/main.rs", """
use kagari::prelude::*;
use std::{env, fs};

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    #[cfg(feature = "stdlib")]
    let engine = Engine::builder().with_stdlib().build()?;
    #[cfg(feature = "std-log")]
    let engine = {
        use kagari::log::{Event, Level, Sink};
        struct Recorder;
        impl Sink for Recorder {
            fn enabled(&self, level: Level, _: &str) -> bool { level >= Level::Info }
            fn write(&self, event: Event) -> bool { event.level != Level::Error }
        }
        Engine::builder().with_log_sink(Recorder).build()?
    };
    #[cfg(feature = "std-math")]
    let engine = Engine::builder().with_std_modules([StdModule::Math]).build()?;
    #[cfg(feature = "std-time")]
    let engine = Engine::builder().with_std_modules([StdModule::Time]).build()?;
    #[cfg(feature = "std-bytes")]
    let engine = Engine::builder().with_std_modules([StdModule::Bytes]).build()?;
    #[cfg(feature = "std-digest")]
    let engine = Engine::builder().with_std_modules([StdModule::Digest]).build()?;
    let artifact = env::args_os().nth(1).unwrap();
    #[cfg(feature = "source")]
    fs::write(&artifact, engine.export_bytes(&fs::read_to_string(env::args_os().nth(2).unwrap())?)?)?;
    #[cfg(not(feature = "source"))]
    {
        let program = engine.load_bytes(&fs::read(artifact)?)?;
        let mut actor = program.actor();
        #[cfg(any(feature = "std-time", feature = "std-bytes", feature = "std-digest"))]
        actor.call(program.bind::<(), ()>("check")?, ())?;
        #[cfg(feature = "std-log")]
        assert!(actor.call(program.bind::<(), bool>("report")?, ())?);
        #[cfg(feature = "std-math")]
        assert_eq!(actor.call(program.bind::<(), u64>("gcd_test")?, ())?, 4);
        #[cfg(feature = "stdlib")]
        assert_eq!(actor.call(program.bind::<(), i32>("required_methods")?, ())?, 42);
    }
    Ok(())
}
""")
    standard = {"collections", "math", "json", "random", "debug", "io"}
    groups = standard | {"log", "time", "bytes", "digest"}
    image_dirs = {
        "kbc": ROOT / "crates/kagari-image-data/image",
        "map": ROOT / "crates/kagari-stdlib/image",
    }
    binary = ROOT / "target/debug" / ("kagari-std-consumer.exe" if os.name == "nt" else "kagari-std-consumer")
    args = ["--offline", "--manifest-path", str(manifest)]
    run = ["cargo", "run", *args, "--target-dir", str(ROOT / "target")]
    for feature, fixture, expected in [
        ("std-math", "sdk/gcd.kgr", {"math"}),
        ("std-log", "sdk/structured-log.kgr", {"log"}),
        ("std-time", "sdk/duration.kgr", {"time"}),
        ("std-bytes", "sdk/binary.kgr", {"bytes"}),
        ("std-digest", "sdk/digest.kgr", {"digest"}),
        ("stdlib", "standard_methods.kgr", standard),
    ]:
        graph = subprocess.check_output(
            ["cargo", "tree", *args, "--features", feature, "--edges", "normal,build", "--prefix", "none"],
            cwd=ROOT, text=True,
        )
        (output / f"{feature}-graph.log").write_text(graph)
        packages = {line.split()[0] for line in graph.splitlines() if line.strip()}
        forbidden = {"kagari-compiler", "kagari-mir", "kagari-source", "kagari-std-source", "kagari-core-source",
                     "kagari-sema", "kagari-hir", "kagari-syntax", "kagari-package"}
        assert not packages & forbidden, (feature, packages & forbidden)
        assert "kagari-stdlib" in packages and ("serde_json" in packages) == ("json" in expected), feature
        for dependency in ("sha2", "crc32fast"):
            assert (dependency in packages) == ("digest" in expected), (feature, dependency)
        artifact = output / f"{feature}.kbc"
        artifact.unlink(missing_ok=True)
        source = ROOT / "crates/kagari/tests/fixtures" / fixture
        subprocess.run([*run, "--locked", "--features", f"source,{feature}", "--", str(artifact), str(source)],
                       cwd=ROOT, check=True)
        subprocess.run([*run, "--locked", "--features", feature, "--", str(artifact)], cwd=ROOT, check=True)
        executable = binary.read_bytes()
        for extension, image_dir in image_dirs.items():
            embedded = {group for group in groups if (image_dir / f"{group}.{extension}").read_bytes() in executable}
            assert embedded == expected, (feature, extension, embedded, expected)
        print(f"{feature}: stripped artifact execution and embedded provider inventory pass", flush=True)


def run(mode: str, *, jobs: int | None = None) -> None:
    boundary_jobs = default_jobs() if jobs is None else max(1, jobs)
    if mode in {"matrix", "std-modules"}:
        check_std_modules()
        if mode == "std-modules":
            return
    if mode in {"matrix", "derive"}:
        check_derives()
        if mode == "derive":
            return
    if mode == "emit-mixed":
        emit_mixed_fixture()
        return
    output = OUTPUT / mode if mode in {"core", "numeric", "conversions", "standard", "native-enums", "async", "jit"} else OUTPUT
    output.mkdir(parents=True, exist_ok=True)
    if mode in {"boundaries", "jit"}:
        if jobs is None and mode == "jit":
            check_web_cancellation_boundaries(output)
        else:
            check_web_cancellation_boundaries(output, jobs=boundary_jobs)
    if mode in {"boundaries", "matrix", "async"}:
        check_crate_boundaries(output, jobs=boundary_jobs)
    if mode == "boundaries":
        return
    manifest = write_consumer_manifest(output, mode)
    # Keep the repository's external dependency resolutions. Cargo may prune unused
    # packages and add the local consumer, but must not upgrade external packages.
    write_if_changed(output / "Cargo.lock", (ROOT / "Cargo.lock").read_bytes())
    locked = tomllib.loads((ROOT / "Cargo.lock").read_text())["package"]
    external = {(item["name"], item["version"]) for item in locked if "source" in item}

    test_env = os.environ.copy()
    if mode == "core":
        test_env["KAGARI_DYNAMIC_ARTIFACT"] = str(emit_fixture(
            ROOT / "crates/kagari/tests/fixtures/embedding/jit/scalar-before.kgr",
            "dynamic_scalar.kbc", provider_flag="--core-only"))
        test_env["KAGARI_POINT_ARTIFACT"] = str(emit_fixture(
            ROOT / "crates/kagari/tests/fixtures/embedding/installation/authored-point.kgr",
            "authored_point.kbc", provider_flag="--core-only"))
        test_env["KAGARI_CORE_STRING_ARTIFACT"] = str(emit_fixture(
            ROOT / "crates/kagari/tests/fixtures/language/string_methods/ordinary/core-string-expansion.kgr",
            "core_string_expansion.kbc", provider_flag="--core-only"))
        test_env["KAGARI_CORE_POWERS_ARTIFACT"] = str(emit_fixture(
            ROOT / "crates/kagari/tests/fixtures/core_integer_powers.kgr",
            "core_integer_powers.kbc", provider_flag="--core-only"))
    elif mode == "numeric":
        test_env["KAGARI_NUMERIC_ARTIFACT"] = str(emit_fixture(
            ROOT / "examples/numeric-sampling.kgr", "numeric_sampling.kbc"))
    elif mode == "standard":
        test_env["KAGARI_STANDARD_METHODS_ARTIFACT"] = str(emit_fixture(
            ROOT / "crates/kagari/tests/fixtures/standard_methods.kgr", "standard_methods.kbc"))
    elif mode == "native-enums":
        test_env["KAGARI_NATIVE_ENUM_ARTIFACT"] = str(emit_fixture(
            ROOT / "crates/kagari/tests/fixtures/feature_providers/enum-client.kgr",
            "native_enums.kbc", provider_flag="--native-enums"))
    elif mode == "jit":
        test_env["KAGARI_JIT_ARTIFACT"] = str(emit_fixture(
            ROOT / "crates/kagari/tests/fixtures/embedding/jit/scalar-before.kgr",
            "jit_scalar.kbc", provider_flag="--core-release"))
    if mode in {"mixed", "matrix"}:
        emit_mixed_fixture()
    if mode in {"conversions", "matrix"}:
        test_env["KAGARI_CONVERSION_ARTIFACT"] = str(emit_fixture(
            ROOT / "crates/kagari/tests/fixtures/language/conversion_traits"
            / "reverse-conversions-call-the-destination-implementation.kgr",
            "reverse_conversions.kbc"))
    if mode in {"matrix", "async"}:
        test_env["KAGARI_ASYNC_PAIRS_ARTIFACT"] = str(emit_fixture(
            ROOT / "crates/kagari/tests/fixtures/async_pairs.kgr", "async_pairs.kbc"))
        async_tasks = ROOT / "target/fixtures/async_tasks.kbc"
        async_tasks.unlink(missing_ok=True)
        subprocess.run([
            "cargo", "run", "--locked", "--offline", "-p", "kagari",
            "--no-default-features", "--features", "source", "--example", "async_tasks",
            "--", str(async_tasks),
        ], cwd=ROOT, check=True)
        test_env["KAGARI_ASYNC_TASKS_ARTIFACT"] = str(async_tasks)
    if mode in {"matrix", "async"}:
        test_env["KAGARI_NATIVE_ASYNC_ARTIFACT"] = str(emit_fixture(
            ROOT / "crates/kagari/tests/fixtures/embedding/async/compact-string-consumer.kgr",
            "native_async.kbc", provider_flag="--native-async"))
    focused = mode != "matrix"
    dev_graph = {"core", "conversions", "mixed", "standard", "native-enums"}
    edges = "normal,build,dev" if mode in dev_graph else "normal,build" if mode in {"numeric", "jit"} else "normal"
    feature_sets = ["", "source", "native", "source,native"]
    if focused:
        feature_sets = {"mixed": ["", "source"], "jit": ["jit", "jit,cancellation"]}.get(mode, [""])
    for features in feature_sets:
        label = features.replace(",", "-") or "artifact-only"
        args = ["--manifest-path", str(manifest), "--no-default-features"]
        if features:
            args += ["--features", features]
        graph = subprocess.check_output(
            ["cargo", "tree", "--offline", *args, "--edges",
                         edges, "--prefix", "none"], cwd=ROOT, text=True,
        )
        resolved = tomllib.loads((output / "Cargo.lock").read_text())["package"]
        actual = {(item["name"], item["version"]) for item in resolved if "source" in item}
        assert actual <= external, (label, actual - external)
        (output / f"{label}-graph.log").write_text(graph)
        packages = {line.split()[0] for line in graph.splitlines() if line}
        forbidden = {"kagari-format", "kagari-lint", "kagari-std-source"}
        if mode in {"core", "native-enums", "jit"}:
            forbidden |= {"kagari-stdlib", "kagari-analyzer"}
            assert {"kagari", "kagari-runtime", "kagari-core-image", "kagari-bytecode"} <= packages, label
        if "source" not in features:
            forbidden |= {"kagari-core-source", "kagari-source", "kagari-hir", "kagari-sema", "kagari-syntax", "kagari-package"}
        if not features:
            forbidden |= {"kagari-compiler", "kagari-mir", "kagari-codegen", "kagari-codegen-cranelift"}
        if features == "source":
            forbidden |= {"kagari-codegen", "kagari-codegen-cranelift"}
        if mode == "jit":
            forbidden |= {"kagari-compiler", "kagari-mir", "libloading"}
            assert {"kagari-codegen", "kagari-codegen-cranelift", "cranelift-jit"} <= packages, label
        assert not packages & forbidden, (label, packages & forbidden)
        if "source" in features:
            assert {"kagari-core-source", "kagari-source", "kagari-hir", "kagari-sema", "kagari-syntax", "kagari-package"} <= packages, label
        log_label = label
        if mode == "core":
            log_label += "-core"
            selected = ["--test", "core_artifacts"]
        elif mode == "numeric":
            log_label += "-numeric"
            selected = ["--test", "numeric_artifact"]
        elif mode == "conversions":
            log_label += "-conversions"
            selected = ["--test", "reverse_conversions"]
        elif mode == "standard":
            log_label += "-standard"
            selected = ["--test", "standard_contracts"]
        elif mode == "native-enums":
            log_label += "-native-enums"
            selected = ["--test", "native_enums"]
        elif mode == "jit":
            selected = ["--test", "jit_artifact"]
        elif mode == "mixed":
            log_label += "-mixed"
            selected = ["--test", "artifact_features"]
            if features:
                selected += ["portable_fixture_matches_source_emission", "--", "--exact"]
            else:
                selected += ["--", "--skip", "async_tasks::", "--skip", "reverse_conversions::"]
        elif mode == "async":
            log_label += "-async"
            selected = ["--test", "async_execution", "--test", "async_tasks", "--no-fail-fast"]
        else:
            selected = []

        case_env = test_env.copy()
        if mode == "jit":
            case_env["KAGARI_EXPECT_EXECUTION_CANCELLATION"] = str("cancellation" in features.split(",")).lower()
        log_path = output / f"{log_label}-tests.log"
        try:
            with log_path.open("w") as log:
                subprocess.run(
                    ["cargo", "test", "--locked", "--offline", *args, "--target-dir", str(ROOT / "target"), *selected],
                    cwd=ROOT, env=case_env, stdout=log, stderr=subprocess.STDOUT, check=True,
                )
        except subprocess.CalledProcessError:
            print(log_path.read_text(), file=sys.stderr, flush=True)
            raise
        print(f"{log_label}: production graph and standalone artifact tests pass", flush=True)
    if not focused:
        run("numeric", jobs=boundary_jobs)
        run("core", jobs=boundary_jobs)
        run("standard", jobs=boundary_jobs)
        run("native-enums", jobs=boundary_jobs)
        run("jit", jobs=boundary_jobs)


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "-j", "--jobs", type=int, default=None,
        help="parallel worker threads for boundary graph queries (default: min(4, cpu_count))",
    )
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--full-matrix", dest="mode", action="store_const", const="matrix",
                      help="run the full CI standalone SDK consumer compile/test matrix")
    mode.add_argument("--std-modules-only", dest="mode", action="store_const", const="std-modules",
                      help="check SDK Std selection, stripped execution and image pruning")
    mode.add_argument("--derive-only", dest="mode", action="store_const", const="derive",
                      help="compile the renamed SDK derive consumer without source or defaults")
    mode.add_argument("--boundaries-only", dest="mode", action="store_const", const="boundaries",
                      help="check workspace dependency boundaries without compiling or running tests (default)")
    mode.add_argument("--core-only", dest="mode", action="store_const", const="core",
                      help="emit Core fixtures and run stripped KBC packages without source or stdlib")
    mode.add_argument("--async-only", dest="mode", action="store_const", const="async",
                      help="run only the source-free async consumer contract, not the CI feature matrix")
    mode.add_argument("--numeric-only", dest="mode", action="store_const", const="numeric",
                      help="emit and execute only the numeric example in a source-free consumer")
    mode.add_argument("--conversions-only", dest="mode", action="store_const", const="conversions",
                      help="emit and verify the reverse conversion fixture in the frontend-free consumer")
    mode.add_argument("--standard-only", dest="mode", action="store_const", const="standard",
                      help="verify Std method execution and installed bindings in the frontend-free consumer")
    mode.add_argument("--native-enums-only", dest="mode", action="store_const", const="native-enums",
                      help="verify nested Native enum returns and rejection in the frontend-free consumer")
    mode.add_argument("--jit-only", dest="mode", action="store_const", const="jit",
                      help="verify Web policy graphs and source-free Cranelift execution with cancellation off/on")
    mode.add_argument("--emit-mixed", dest="mode", action="store_const", const="emit-mixed",
                      help="emit the mixed-provider feature fixture before workspace tests")
    mode.add_argument("--mixed-only", dest="mode", action="store_const", const="mixed",
                      help="verify source-free linking and reproducible emission of the mixed-provider fixture")
    parser.set_defaults(mode="boundaries")
    return parser


if __name__ == "__main__":
    args = build_parser().parse_args()
    run(args.mode, jobs=args.jobs)
