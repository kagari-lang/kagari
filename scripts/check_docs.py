# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Check repository documentation links, anchors, layout and crate coverage."""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
import urllib.parse

ALLOWED_DOCS_SUBDIRS = {"architecture", "performance", "plans", "review", "spec"}
FORBIDDEN_DOCS_ROOT_PATTERNS = (
    re.compile(r".*-plan\.md$"),
    re.compile(r".*-design\.md$"),
    re.compile(r".*-review\.md$"),
    re.compile(r".*-audit(?:\.md)?$"),
)
LINK_RE = re.compile(r"!?\[[^\]]*\]\(([^)]+)\)")
SITE_DOC_LINK_RE = re.compile(
    r"(?:blob/main/|tree/main/|\.\./)+?(docs/[A-Za-z0-9_./-]+)(?:#([A-Za-z0-9_.-]+))?"
)
LINE_ANCHOR_RE = re.compile(r"^l\d+(-l\d+)?$")


def gfm_slugify(heading: str) -> str:
    """Compute a GitHub-Flavored Markdown heading slug."""
    s = heading.strip().lower()
    s = re.sub(r"\[([^\]]+)\]\([^)]+\)", r"\1", s)
    parts = re.split(r"(`[^`]*`)", s)
    cleaned = [
        part.strip("`") if i % 2 == 1 else re.sub(r"<[^>]+>", "", part)
        for i, part in enumerate(parts)
    ]
    s = "".join(cleaned)
    return "".join(ch for ch in s if ch.isalnum() or ch in (" ", "-", "_")).replace(" ", "-")


def extract_headings(text: str) -> set[str]:
    """Return all GFM heading slugs and explicit HTML anchors in a Markdown file."""
    in_fence = False
    slugs: set[str] = set()
    counts: dict[str, int] = {}
    for line in text.splitlines():
        if re.match(r"^\s*```|^\s*~~~", line):
            in_fence = not in_fence
            continue
        if in_fence:
            continue
        match = re.match(r"^#{1,6}\s+(.*)$", line)
        if match:
            raw = re.sub(r"\s+#+\s*$", "", match.group(1))
            base = gfm_slugify(raw)
            counts[base] = counts.get(base, -1) + 1
            slugs.add(base if counts[base] == 0 else f"{base}-{counts[base]}")
        for anchor_match in re.finditer(r'<a\s+(?:id|name)=["\']([^"\']+)["\']', line):
            slugs.add(anchor_match.group(1).lower())
    return slugs


def list_repo_files(root: Path) -> list[str]:
    """List tracked and untracked non-ignored files in a Git repo, or walk fallback."""
    if (root / ".git").exists():
        result = subprocess.run(
            ["git", "-C", str(root), "ls-files", "--cached", "--others",
             "--exclude-standard", "-z"],
            check=True,
            capture_output=True,
        )
        raw_paths = [p.decode("utf-8") for p in result.stdout.split(b"\0") if p]
        return sorted({p for p in raw_paths if (root / p).is_file()})
    return sorted(
        p.relative_to(root).as_posix() for p in root.rglob("*") if p.is_file()
    )


def check_docs(root: Path) -> dict[str, object]:
    """Run all documentation structure, link, anchor and coverage checks."""
    root = root.resolve()
    files = list_repo_files(root)
    findings: list[dict[str, object]] = []

    def add(path: str, line: int, rule: str, message: str) -> None:
        findings.append({"path": path, "line": line, "rule": rule, "message": message})

    headings_cache: dict[Path, set[str]] = {}

    def get_headings(path: Path) -> set[str]:
        if path not in headings_cache:
            if path.is_file():
                headings_cache[path] = extract_headings(
                    path.read_text(encoding="utf-8", errors="replace")
                )
            else:
                headings_cache[path] = set()
        return headings_cache[path]

    doc_files = [f for f in files if f.startswith("docs/")]
    incoming: dict[Path, set[str]] = {(root / f).resolve(): set() for f in doc_files}

    # 1. Markdown relative links & anchors
    md_files = [f for f in files if f.endswith(".md")]
    for rel in md_files:
        md_path = root / rel
        text = md_path.read_text(encoding="utf-8", errors="replace")
        in_fence = False
        for lineno, line in enumerate(text.splitlines(), 1):
            if re.match(r"^\s*```|^\s*~~~", line):
                in_fence = not in_fence
                continue
            if in_fence:
                continue
            clean = re.sub(r"`[^`]+`", "", line)
            for match in LINK_RE.finditer(clean):
                target = match.group(1).strip()
                if not target or target.startswith(
                    ("http://", "https://", "mailto:", "data:")
                ):
                    continue
                target = target.split()[0].strip("<>")
                if "#" in target:
                    path_part, anchor = target.split("#", 1)
                else:
                    path_part, anchor = target, None
                path_part = urllib.parse.unquote(path_part)
                if path_part == "":
                    dest = md_path
                elif path_part.startswith("/"):
                    dest = root / path_part.lstrip("/")
                else:
                    dest = md_path.parent / path_part
                if not dest.exists():
                    add(rel, lineno, "broken-link", f"target does not exist: {target}")
                    continue
                resolved = dest.resolve()
                if resolved in incoming:
                    incoming[resolved].add(rel)
                if anchor and dest.is_file() and dest.suffix == ".md":
                    anchor_dec = urllib.parse.unquote(anchor).lower()
                    if not LINE_ANCHOR_RE.match(anchor_dec) and anchor_dec not in get_headings(dest):
                        add(
                            rel,
                            lineno,
                            "broken-anchor",
                            f"anchor '#{anchor}' not found in {resolved.relative_to(root).as_posix()}",
                        )

    # 2. Site MDX links to docs/ + EN/ZH locale parity
    site_prefix = "site/src/content/docs/"
    site_files = [
        f for f in files if f.startswith(site_prefix) and f.endswith((".md", ".mdx"))
    ]
    if site_files:
        en_pages = {
            f[len(site_prefix):]
            for f in site_files
            if not f.startswith(site_prefix + "zh/")
        }
        zh_pages = {
            f[len(site_prefix) + 3:]
            for f in site_files
            if f.startswith(site_prefix + "zh/")
        }
        for missing in sorted(en_pages - zh_pages):
            add(
                f"{site_prefix}{missing}",
                1,
                "site-locale-parity",
                f"missing Chinese mirror: {site_prefix}zh/{missing}",
            )
        for missing in sorted(zh_pages - en_pages):
            add(
                f"{site_prefix}zh/{missing}",
                1,
                "site-locale-parity",
                f"missing English mirror: {site_prefix}{missing}",
            )
        for rel in site_files:
            text = (root / rel).read_text(encoding="utf-8", errors="replace")
            for lineno, line in enumerate(text.splitlines(), 1):
                for match in SITE_DOC_LINK_RE.finditer(line):
                    doc_path, anchor = match.group(1), match.group(2)
                    dest = root / doc_path
                    if not dest.exists():
                        add(rel, lineno, "broken-link", f"target does not exist: {doc_path}")
                        continue
                    resolved = dest.resolve()
                    if resolved in incoming:
                        incoming[resolved].add(rel)
                    if anchor and dest.is_file() and dest.suffix == ".md":
                        anchor_dec = urllib.parse.unquote(anchor).lower()
                        if (
                            not LINE_ANCHOR_RE.match(anchor_dec)
                            and anchor_dec not in get_headings(dest)
                        ):
                            add(
                                rel,
                                lineno,
                                "broken-anchor",
                                f"anchor '#{anchor}' not found in {doc_path}",
                            )

    # 3. Record code/config references to docs/ (so test-input fixtures count as referenced)
    for rel in files:
        if rel.startswith("docs/") or rel.endswith(
            (".md", ".mdx", ".png", ".svg", ".kbc", ".kapp", ".wasm", ".ico", ".woff2")
        ):
            continue
        text = (root / rel).read_text(encoding="utf-8", errors="replace")
        for match in re.finditer(r"docs/[A-Za-z0-9_./-]+", text):
            candidate = (root / match.group(0).rstrip('.,;:)"\'`')).resolve()
            if candidate in incoming:
                incoming[candidate].add(rel)

    # 4. Orphan docs check
    for doc_rel in doc_files:
        if not incoming[(root / doc_rel).resolve()]:
            add(
                doc_rel,
                1,
                "orphan-doc",
                "file under docs/ has no incoming link from repository documentation or code",
            )

    # 5. Top-level docs/ layout policy
    docs_dir = root / "docs"
    if docs_dir.is_dir():
        for doc_rel in doc_files:
            parts = Path(doc_rel).parts
            if len(parts) == 2:
                name = parts[1]
                for pattern in FORBIDDEN_DOCS_ROOT_PATTERNS:
                    if pattern.match(name):
                        add(
                            doc_rel,
                            1,
                            "docs-root-policy",
                            "place plans in docs/plans/ (or proposals/) and reviews in docs/review/",
                        )
                        break
            elif len(parts) >= 3 and parts[1] not in ALLOWED_DOCS_SUBDIRS:
                add(
                    doc_rel,
                    1,
                    "docs-root-policy",
                    f"unexpected top-level docs/ subdirectory '{parts[1]}' "
                    f"(allowed: {', '.join(sorted(ALLOWED_DOCS_SUBDIRS))})",
                )

    # 6. Crate coverage in docs/architecture.md
    arch_path = root / "docs/architecture.md"
    crates_dir = root / "crates"
    if arch_path.is_file() and crates_dir.is_dir():
        arch_text = arch_path.read_text(encoding="utf-8", errors="replace")
        for crate_dir in sorted(p for p in crates_dir.iterdir() if p.is_dir()):
            if (crate_dir / "Cargo.toml").is_file() and crate_dir.name not in arch_text:
                add(
                    "docs/architecture.md",
                    1,
                    "architecture-crate-coverage",
                    f"workspace crate '{crate_dir.name}' is not documented in docs/architecture.md",
                )

    return {
        "markdown_files": len(md_files),
        "docs_files": len(doc_files),
        "findings": findings,
    }


class CheckDocsSelfTest(unittest.TestCase):
    def test_gfm_slugify_handles_code_spans_and_punctuation(self) -> None:
        self.assertEqual(gfm_slugify("`VecDeque<T>`"), "vecdequet")
        self.assertEqual(gfm_slugify("R13 — Type and layout"), "r13--type-and-layout")
        self.assertEqual(gfm_slugify("P1 · SSA budget"), "p1--ssa-budget")
        self.assertEqual(
            extract_headings("# Dup\n## Dup\n### [Link](x.md) `A<B>`\n"),
            {"dup", "dup-1", "link-ab"},
        )

    def test_detects_broken_links_anchors_orphans_policy_and_crates(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "docs").mkdir()
            (root / "crates/demo-crate").mkdir(parents=True)
            (root / "crates/demo-crate/Cargo.toml").write_text("[package]\nname='demo-crate'\n", encoding="utf-8")
            (root / "site/src/content/docs").mkdir(parents=True)
            (root / "site/src/content/docs/zh").mkdir(parents=True)

            (root / "README.md").write_text(
                "[Index](docs/README.md)\n[Missing](docs/nope.md)\n[BadAnchor](docs/README.md#missing)\n",
                encoding="utf-8",
            )
            (root / "docs/README.md").write_text(
                "# Docs\n[Arch](architecture.md)\n[BadPlan](foo-plan.md)\n",
                encoding="utf-8",
            )
            (root / "docs/architecture.md").write_text("# Arch\n", encoding="utf-8")
            (root / "docs/foo-plan.md").write_text("# Bad\n", encoding="utf-8")
            (root / "docs/orphan.md").write_text("# Orphan\n", encoding="utf-8")
            (root / "site/src/content/docs/intro.mdx").write_text("# Intro\n", encoding="utf-8")

            report = check_docs(root)
            rules = {f["rule"] for f in report["findings"]}
            self.assertEqual(
                rules,
                {
                    "broken-link",
                    "broken-anchor",
                    "orphan-doc",
                    "docs-root-policy",
                    "site-locale-parity",
                    "architecture-crate-coverage",
                },
            )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--json", action="store_true", help="Emit a machine-readable report")
    parser.add_argument("--self-test", action="store_true", help="Run checker regression tests")
    args = parser.parse_args()
    if args.self_test:
        suite = unittest.defaultTestLoader.loadTestsFromTestCase(CheckDocsSelfTest)
        return 0 if unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful() else 1
    try:
        report = check_docs(args.root)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"check-docs: {error}", file=sys.stderr)
        return 2
    if args.json:
        print(json.dumps(report, indent=2, ensure_ascii=False))
    else:
        for finding in report["findings"]:
            print(
                f"{finding['path']}:{finding['line']}: "
                f"{finding['rule']}: {finding['message']}"
            )
        print(
            f"Checked {report['markdown_files']} Markdown files ({report['docs_files']} under docs/); "
            f"{len(report['findings'])} violations."
        )
    return 1 if report["findings"] else 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    raise SystemExit(main())
