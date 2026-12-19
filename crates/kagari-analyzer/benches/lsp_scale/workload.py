"""Deterministic authored inputs and source oracles for the stdio workload."""

from dataclasses import dataclass
from pathlib import Path

PACKAGES = 12
LINES_PER_FILE = 200

PROVIDER = """/// Trait reached through the workspace's provider package.
pub trait ScaleMeasure {
    fn measure(self) -> i32;
}

/// Project-owned nominal type with completion members.
pub struct ScaleItem {
    pub val length: i32,
    pub val limit: i32,
}

impl ScaleMeasure for ScaleItem {
    fn measure(self) -> i32 {
        self.length
    }
}

/// Addition used by the cross-package query oracles.
pub fn scale_target(seed: i32) -> i32 {
    seed + 2
}
"""

LOCAL = """/// Local package trait exercised by the whole-workspace check.
pub trait Measure {
    fn measure(self) -> i32;
}

pub struct Record {
    pub val value: i32,
}

impl Measure for Record {
    fn measure(self) -> i32 {
        self.value
    }
}
"""

PROBE = """use p00::{ScaleItem, scale_target};

/// Invoke a provider across the package boundary.
fn probe(items: ScaleItem) -> i32 {
    val result = items.length;
    scale_target(result)
}
"""


def position(source, offset):
    preceding = source[:offset]
    return {
        "line": preceding.count("\n"),
        "character": len(preceding.rsplit("\n", 1)[-1].encode("utf-16-le")) // 2,
    }


def found(source, literal, start=0):
    offset = source.index(literal, start)
    return {"start": position(source, offset), "end": position(source, offset + len(literal))}


def file_uri(path):
    uri = path.as_uri()
    if path.drive and len(path.drive) == 2 and path.drive.endswith(":"):
        # The server's file URLs canonicalize the drive letter to lowercase.
        drive = len("file:///")
        return uri[:drive] + uri[drive].lower() + uri[drive + 1:]
    return uri


def location(path, source, literal, start=0):
    return {"uri": file_uri(path), "range": found(source, literal, start)}


@dataclass(frozen=True)
class Workload:
    root: Path
    provider: Path
    probe: Path
    provider_source: str
    probe_source: str
    files: int
    lines: int
    byte_count: int
    probe_inputs: int


def body(prefix, statement, closing, lines):
    """Fill with ordinary statements so the declared line-count includes code."""
    count = lines - prefix.count("\n") - closing.count("\n")
    assert count >= 0
    return prefix + "".join(statement.format(index % 7 + 1) for index in range(count)) + closing


def generate(root, files, lines=LINES_PER_FILE):
    root.mkdir(parents=True, exist_ok=True)
    names = [f"p{index:02d}" for index in range(PACKAGES)]
    members = ", ".join(f"'{name}'" for name in names)
    (root / "Kagari.toml").write_text(f"[workspace]\nmembers = [{members}]\n", encoding="utf-8")
    counts = [files // PACKAGES + (index < files % PACKAGES) for index in range(PACKAGES)]
    assert min(counts) >= 2

    total_bytes = 0
    provider_source = None
    probe_source = None

    def write(path, text):
        nonlocal total_bytes
        assert text.count("\n") == lines, path
        encoded = text.encode()
        total_bytes += len(encoded)
        path.write_bytes(encoded)

    for package, name in enumerate(names):
        directory = root / name
        directory.mkdir(exist_ok=True)
        manifest = f"[package]\nname = '{name}'\nversion = '1.0.0'\nroot = 'root.kgr'\n"
        if package == PACKAGES - 1:
            manifest += "[dependencies]\np00 = { path = '../p00' }\n"
        (directory / "Kagari.toml").write_text(manifest, encoding="utf-8")
        modules = [f"part_{module:03d}" for module in range(1, counts[package])]
        if package == PACKAGES - 1:
            modules[0] = "probe"
        module_declarations = "".join(f"mod {module};\n" for module in modules)
        declarations = PROVIDER if package == 0 else LOCAL
        shared = """\n/// Same-package import target shared by the leaves.
pub fn seed() -> i32 {
    1
}

fn aggregate() -> i32 {
    var total = seed();
"""
        root_source = body(module_declarations + "\n" + declarations + shared, "    total += {};\n", "    total\n}\n", lines)
        write(directory / "root.kgr", root_source)
        if package == 0:
            provider_source = root_source

        for module in modules:
            prelude = "use super::seed;\n\n/// Repeated arithmetic in an authored module.\nfn accumulate() -> i32 {\n    var total = seed();\n"
            if module == "probe":
                prelude = PROBE + "\n" + prelude
            source = body(prelude, "    total += {};\n", "    total\n}\n", lines)
            write(directory / f"{module}.kgr", source)
            if module == "probe":
                probe_source = source

    assert provider_source is not None and probe_source is not None
    return Workload(
        root=root,
        provider=root / names[0] / "root.kgr",
        probe=root / names[-1] / "probe.kgr",
        provider_source=provider_source,
        probe_source=probe_source,
        files=files,
        lines=files * lines,
        byte_count=total_bytes,
        probe_inputs=counts[0] + counts[-1],
    )
