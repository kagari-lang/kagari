"""Count tracked Rust in the compiler and execution stack with the structure checker."""
from collections import Counter
from pathlib import Path
import re
import subprocess

from structure_check import rust

CRATES = ("kagari-exec", "kagari-bytecode", "kagari-mir", "kagari-compiler",
          "kagari-runtime", "kagari-codegen", "kagari-codegen-cranelift", "kagari")
TEST = re.compile(rb"#\[\s*(?:test|rstest(?:::\w+)?|(?:tokio|async_std)::test)(?:\(.*?\))?\s*\]", re.S)


def mask_tests(node, data):
    if node.type in rust.OPAQUE:
        return
    for child, test_only, attrs in rust.items(node, False):
        if test_only or any(TEST.fullmatch(attr.text) for attr in attrs):
            start = (attrs[0] if attrs else child).start_byte
            span = slice(start, child.end_byte)
            data[span] = re.sub(rb"[^\n\r]", b" ", data[span])
        else:
            mask_tests(child, data)


def main():
    paths = subprocess.check_output(
        ["git", "ls-files", "-z", "--", *(f"crates/{name}" for name in CRATES)]
    ).decode().split("\0")
    files = {p: Path(p).read_bytes() for p in paths if p.endswith(".rs")}
    manifests = {p: Path(p).read_bytes() for p in paths if p.endswith("/Cargo.toml")}
    roots, deps = rust.manifest_context(manifests, set(files))
    parser = rust.Parser(rust.LANGUAGE)
    sources = {p: rust.Source(p, data, parser.parse(data), deps[p]) for p, data in files.items()}
    tests = rust.test_files(sources, roots)
    counts = {name: Counter() for name in CRATES}
    for path, source in sources.items():
        _, name, folder, *_ = path.split("/")
        root = source.tree.root_node
        total = rust.effective_loc(source.data, root)
        non_test = 0
        if path not in tests and "/tests/" not in path:
            data = bytearray(source.data)
            mask_tests(root, data)
            non_test = rust.effective_loc(data, root)
        counts[name]["src" if folder == "src" else "other"] += non_test
        counts[name]["test"] += total - non_test
    print("crate,src_non_test,test,other,total")
    for name, row in [*counts.items(), ("all", sum(counts.values(), Counter()))]:
        print(name, row["src"], row["test"], row["other"], row.total(), sep=",")


if __name__ == "__main__":
    main()
