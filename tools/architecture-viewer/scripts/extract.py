# /// script
# requires-python = ">=3.11"
# ///
"""Extract 100% automated architecture data (call spines, type pipeline, data structures + methods, git diff, bloat radar) from Git."""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import tomllib
from collections import Counter, defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]

STAGE_BY_CRATE: dict[str, str] = {
    "kagari-base": "foundation",
    "kagari-types": "foundation",
    "kagari-source": "foundation",
    "kagari-package": "frontend",
    "kagari-syntax": "frontend",
    "kagari-hir": "frontend",
    "kagari-sema": "sema",
    "kagari-compiler": "compiler",
    "kagari-mir": "compiler",
    "kagari-exec": "bytecode",
    "kagari-bytecode": "bytecode",
    "kagari-image-data": "bytecode",
    "kagari-core-image": "bytecode",
    "kagari-runtime": "runtime",
    "kagari-codegen": "codegen",
    "kagari-codegen-cranelift": "codegen",
    "kagari-codegen-llvm": "codegen",
    "kagari-core-source": "stdlib",
    "kagari-std-source": "stdlib",
    "kagari-std-profile": "stdlib",
    "kagari-stdlib": "stdlib",
    "kagari": "host",
    "kagari-derive": "host",
    "kagari-cli": "host",
    "kagari-web": "host",
    "kagari-analyzer": "tools",
    "kagari-format": "tools",
    "kagari-lint": "tools",
    "kagari-bench": "tools",
    "kagari-syntax-fuzz": "tools",
}

NOISE_TYPE_SUFFIXES = (
    "Error",
    "Fault",
    "Diagnostic",
    "Options",
    "Config",
    "Settings",
    "Builder",
    "Id",
    "Ref",
    "Span",
    "Kind",
    "Tag",
    "Mode",
    "Policy",
    "Flags",
    "Index",
    "Offset",
    "Key",
    "Stats",
    "Statistics",
    "Metrics",
    "Summary",
    "Report",
    "Reason",
    "Status",
    "State",
    "Token",
    "Iter",
    "Iterator",
    "Visitor",
)

RADAR_SUFFIXES = [
    "Root",
    "Contract",
    "Wire",
    "Record",
    "Adapter",
    "Options",
    "Config",
    "Policy",
    "Schema",
    "Handle",
    "Context",
    "Builder",
    "Cache",
    "Table",
    "Fault",
    "Error",
]

RUST_BUILTINS = {
    "Self",
    "Option",
    "Result",
    "Vec",
    "Box",
    "Arc",
    "Rc",
    "Cow",
    "String",
    "HashMap",
    "HashSet",
    "BTreeMap",
    "BTreeSet",
    "FxHashMap",
    "FxHashSet",
    "IndexMap",
    "SmallVec",
    "PathBuf",
    "Path",
    "PhantomData",
    "Cell",
    "RefCell",
    "Mutex",
    "RwLock",
    "OnceLock",
    "AtomicU64",
    "AtomicU32",
    "AtomicUsize",
    "AtomicBool",
    "NonZeroU32",
    "NonZeroUsize",
    "Range",
    "RangeInclusive",
    "Pin",
    "Future",
    "Send",
    "Sync",
    "Clone",
    "Copy",
    "Debug",
    "Default",
    "PartialEq",
    "Eq",
    "Hash",
    "Ord",
    "PartialOrd",
    "Display",
    "From",
    "Into",
    "AsRef",
    "Deref",
    "Drop",
    "Iterator",
    "IntoIterator",
}

IGNORED_CALL_NAMES = {
    "new",
    "default",
    "clone",
    "fmt",
    "from",
    "into",
    "as_ref",
    "as_str",
    "as_slice",
    "as_bytes",
    "len",
    "is_empty",
    "push",
    "pop",
    "insert",
    "remove",
    "get",
    "get_mut",
    "contains",
    "contains_key",
    "iter",
    "into_iter",
    "iter_mut",
    "map",
    "and_then",
    "ok_or",
    "ok_or_else",
    "map_err",
    "unwrap",
    "unwrap_or",
    "unwrap_or_else",
    "unwrap_or_default",
    "expect",
    "ok",
    "err",
    "some",
    "none",
    "collect",
    "extend",
    "reserve",
    "clear",
    "truncate",
    "sort",
    "sort_by",
    "sort_by_key",
    "dedup",
    "retain",
    "filter",
    "any",
    "all",
    "find",
    "position",
    "enumerate",
    "zip",
    "cloned",
    "copied",
    "to_vec",
    "to_string",
    "to_owned",
    "into_boxed_slice",
    "with_capacity",
    "borrow",
    "borrow_mut",
    "lock",
    "read",
    "write",
    "load",
    "store",
    "fetch_add",
    "swap",
    "replace",
    "take",
    "entry",
    "or_default",
    "or_insert",
    "or_insert_with",
    "min",
    "max",
    "clamp",
    "checked_add",
    "checked_sub",
    "checked_mul",
    "saturating_add",
    "saturating_sub",
    "try_into",
    "try_from",
    "is_some",
    "is_none",
    "is_ok",
    "is_err",
    "as_deref",
    "deref",
    "first",
    "last",
    "split",
    "join",
    "starts_with",
    "ends_with",
    "trim",
    "check_cancelled",
    "is_cancelled",
    "span",
    "id",
    "name",
    "kind",
}

STRUCT_PAT = re.compile(r"\b(pub(?:\([^)]*\))?\s+)?struct\s+([A-Z][A-Za-z0-9_]*)\b([^{;]*)\{")
TUPLE_STRUCT_PAT = re.compile(r"\b(pub(?:\([^)]*\))?\s+)?struct\s+([A-Z][A-Za-z0-9_]*)\b([^;(]*)\(([^)]*)\)\s*;")
ENUM_PAT = re.compile(r"\b(pub(?:\([^)]*\))?\s+)?enum\s+([A-Z][A-Za-z0-9_]*)\b([^{;]*)\{")
TRAIT_PAT = re.compile(r"\b(pub(?:\([^)]*\))?\s+)?(?:unsafe\s+)?trait\s+([A-Z][A-Za-z0-9_]*)\b")
IMPL_TRAIT_PAT = re.compile(
    r"\bimpl(?:\s*<[^>]*>)?\s+(?:[a-zA-Z0-9_]+::)*([A-Z][A-Za-z0-9_]*)(?:\s*<[^>]*>)?\s+for\b"
)
IMPL_INHERENT_PAT = re.compile(
    r"\bimpl(?:\s*<[^>]*>)?\s+(?:[a-zA-Z0-9_]+::)*([A-Z][A-Za-z0-9_]*)(?:\s*<[^>]*>)?(?:\s+where[^{]*)?\s*\{"
)
ANY_FN_PAT = re.compile(
    r"\b(pub(?:\([^)]*\))?\s+)?(?:(async)\s+)?(?:const\s+)?(?:unsafe\s+)?fn\s+([a-zA-Z_][a-zA-Z0-9_]*)(?:\s*<[^>]*>)?\s*\("
)
PUB_USE_PAT = re.compile(r"\bpub(?:\([^)]*\))?\s+use\b")
UNSAFE_PAT = re.compile(r"\bunsafe\b")
UPPER_IDENT_PAT = re.compile(r"\b([A-Z][A-Za-z0-9_]*)\b")
BRANCH_PAT = re.compile(r"\b(?:if|match|while|for|loop)\b")
QUAL_CALL_PAT = re.compile(r"\b((?:[a-zA-Z_][a-zA-Z0-9_]*::)+)([a-z_][a-zA-Z0-9_]*)\s*(?:::<[^>]*>)?\s*\(")
METHOD_CALL_PAT = re.compile(r"\.\s*([a-z_][a-zA-Z0-9_]*)\s*(?:::<[^>]*>)?\s*\(")
FREE_CALL_PAT = re.compile(r"(?<![.\w:])([a-z_][a-zA-Z0-9_]{2,})\s*(?:::<[^>]*>)?\s*\(")


def git(*args: str, data: bytes | None = None) -> bytes:
    return subprocess.check_output(["git", *args], cwd=ROOT, input=data)


def git_try(*args: str) -> str | None:
    try:
        return git(*args).decode("utf-8", errors="replace").strip()
    except subprocess.CalledProcessError:
        return None


def cat_blobs(rev: str, paths: list[str]) -> dict[str, str]:
    if not paths:
        return {}
    request = "".join(f"{rev}:{p}\n" for p in paths).encode("utf-8")
    stream = git("cat-file", "--batch", data=request)
    pos = 0
    out: dict[str, str] = {}
    for p in paths:
        nl = stream.index(b"\n", pos)
        meta = stream[pos:nl].split()
        if len(meta) != 3 or meta[1] != b"blob":
            pos = nl + 1
            continue
        size = int(meta[2])
        start = nl + 1
        end = start + size
        out[p] = stream[start:end].decode("utf-8", errors="replace")
        pos = end + 1
    return out


def strip_comments_and_strings(src: str) -> tuple[str, int]:
    """Blank comments and string contents (preserving line breaks/offsets) and count effective LOC."""
    n = len(src)
    i = 0
    out: list[str] = []
    effective_loc = 0
    line_has_code = False
    block_depth = 0

    while i < n:
        ch = src[i]
        nxt = src[i + 1] if i + 1 < n else ""

        if block_depth > 0:
            if ch == "/" and nxt == "*":
                block_depth += 1
                out.append("  ")
                i += 2
            elif ch == "*" and nxt == "/":
                block_depth -= 1
                out.append("  ")
                i += 2
            elif ch == "\n":
                if line_has_code:
                    effective_loc += 1
                    line_has_code = False
                out.append("\n")
                i += 1
            else:
                out.append(" ")
                i += 1
            continue

        if ch == "/" and nxt == "/":
            while i < n and src[i] != "\n":
                out.append(" ")
                i += 1
            continue

        if ch == "/" and nxt == "*":
            block_depth = 1
            out.append("  ")
            i += 2
            continue

        if (ch == "r" or (ch == "b" and nxt == "r")) and i + 1 < n:
            j = i + (2 if ch == "b" else 1)
            hashes = 0
            while j < n and src[j] == "#":
                hashes += 1
                j += 1
            if j < n and src[j] == '"':
                prev_ok = i == 0 or not (src[i - 1].isalnum() or src[i - 1] == "_")
                if prev_ok:
                    line_has_code = True
                    out.append(" " * (j - i + 1))
                    i = j + 1
                    closing = '"' + "#" * hashes
                    while i < n:
                        if src.startswith(closing, i):
                            out.append(" " * len(closing))
                            i += len(closing)
                            break
                        if src[i] == "\n":
                            effective_loc += 1
                            line_has_code = True
                            out.append("\n")
                        else:
                            out.append(" ")
                        i += 1
                    continue

        if ch == '"':
            line_has_code = True
            out.append('"')
            i += 1
            while i < n:
                c = src[i]
                if c == "\\" and i + 1 < n:
                    if src[i + 1] == "\n":
                        effective_loc += 1
                        out.append(" \n")
                    else:
                        out.append("  ")
                    i += 2
                    continue
                if c == '"':
                    out.append('"')
                    i += 1
                    break
                if c == "\n":
                    effective_loc += 1
                    out.append("\n")
                else:
                    out.append(" ")
                i += 1
            continue

        if ch == "'":
            if i + 2 < n and src[i + 1] != "\\" and src[i + 2] == "'":
                line_has_code = True
                out.append("   ")
                i += 3
                continue
            if i + 2 < n and src[i + 1] == "\\":
                end_q = src.find("'", i + 2, min(n, i + 12))
                if end_q != -1:
                    line_has_code = True
                    out.append(" " * (end_q - i + 1))
                    i = end_q + 1
                    continue

        if ch == "\n":
            if line_has_code:
                effective_loc += 1
                line_has_code = False
            out.append("\n")
            i += 1
            continue

        if not ch.isspace():
            line_has_code = True
        out.append(ch)
        i += 1

    if line_has_code:
        effective_loc += 1

    return "".join(out), effective_loc


def split_cfg_test_sections(clean: str) -> tuple[str, str]:
    pat = re.compile(r"#\s*\[\s*cfg\s*\(\s*(?:test|all\s*\(\s*test\b[^)]*\))\s*\)\s*\]")
    prod_chars = list(clean)
    test_chunks: list[str] = []
    n = len(clean)
    pos = 0
    while True:
        m = pat.search(clean, pos)
        if not m:
            break
        start = m.start()
        j = m.end()
        while j < n:
            while j < n and clean[j].isspace():
                j += 1
            if clean.startswith("#[", j):
                end_attr = clean.find("]", j)
                if end_attr == -1:
                    break
                j = end_attr + 1
                continue
            break
        brace = clean.find("{", j)
        semi = clean.find(";", j)
        if semi != -1 and (brace == -1 or semi < brace):
            end = semi + 1
        elif brace != -1:
            depth = 0
            k = brace
            while k < n:
                if clean[k] == "{":
                    depth += 1
                elif clean[k] == "}":
                    depth -= 1
                    if depth == 0:
                        k += 1
                        break
                k += 1
            end = k
        else:
            pos = m.end()
            continue
        test_chunks.append(clean[start:end])
        for idx in range(start, end):
            if prod_chars[idx] != "\n":
                prod_chars[idx] = " "
        pos = end
    return "".join(prod_chars), "\n".join(test_chunks)


def count_nonempty_lines(text: str) -> int:
    return sum(1 for ln in text.splitlines() if ln.strip())


def is_test_path(rel_in_crate: str) -> bool:
    parts = rel_in_crate.split("/")
    if not parts:
        return False
    if parts[0] in ("tests", "benches", "examples"):
        return True
    for part in parts[:-1]:
        if part in ("tests", "test", "benches", "examples", "test_support", "test_util", "test_utils", "test_helpers"):
            return True
    fname = parts[-1]
    return (
        fname in ("tests.rs", "test.rs", "test_support.rs", "test_util.rs", "test_utils.rs", "test_helpers.rs")
        or fname.endswith("_tests.rs")
        or fname.endswith("_test.rs")
        or fname.startswith("test_")
    )


def top_submodule(rel_in_src: str) -> str:
    parts = rel_in_src.split("/")
    if len(parts) == 1:
        return parts[0][:-3] if parts[0].endswith(".rs") else parts[0]
    return parts[0]


def mod_path_from_rel(rel_in_src: str) -> str:
    stem = rel_in_src[:-3] if rel_in_src.endswith(".rs") else rel_in_src
    if stem in ("lib", "main"):
        return ""
    return stem.replace("/", "::")


def extract_balanced(text: str, open_idx: int, open_ch: str, close_ch: str) -> tuple[str, int] | None:
    n = len(text)
    if open_idx >= n or text[open_idx] != open_ch:
        return None
    depth = 0
    for k in range(open_idx, n):
        c = text[k]
        if c == open_ch:
            depth += 1
        elif c == close_ch:
            depth -= 1
            if depth == 0:
                return text[open_idx + 1 : k], k
    return None


def split_top_level_commas(body: str) -> list[str]:
    da = dp = db = dk = 0
    parts: list[str] = []
    buf: list[str] = []
    for ch in body:
        if ch == "<":
            da += 1
        elif ch == ">" and da > 0:
            da -= 1
        elif ch == "(":
            dp += 1
        elif ch == ")" and dp > 0:
            dp -= 1
        elif ch == "{":
            db += 1
        elif ch == "}" and db > 0:
            db -= 1
        elif ch == "[":
            dk += 1
        elif ch == "]" and dk > 0:
            dk -= 1
        elif ch == "," and da == dp == db == dk == 0:
            chunk = "".join(buf).strip()
            if chunk:
                parts.append(chunk)
            buf = []
            continue
        buf.append(ch)
    tail = "".join(buf).strip()
    if tail:
        parts.append(tail)
    return parts


def strip_attributes_prefix(chunk: str) -> str:
    s = chunk.strip()
    while s.startswith("#["):
        depth = 0
        end = -1
        for idx, ch in enumerate(s):
            if ch == "[":
                depth += 1
            elif ch == "]":
                depth -= 1
                if depth == 0:
                    end = idx
                    break
        if end == -1:
            break
        s = s[end + 1 :].strip()
    return s


def extract_doc_above_line(raw_lines: list[str], line_1based: int) -> str:
    idx = line_1based - 2
    attr_depth = 0
    while idx >= 0:
        s = raw_lines[idx].strip()
        if not s:
            idx -= 1
            continue
        if s.startswith("#[") or s.endswith("]") or attr_depth > 0:
            attr_depth += s.count("]") - s.count("[")
            idx -= 1
            continue
        break
    docs: list[str] = []
    while idx >= 0:
        s = raw_lines[idx].strip()
        if s.startswith("///"):
            docs.append(s[3:].strip())
            idx -= 1
        else:
            break
    if not docs:
        return ""
    docs.reverse()
    para: list[str] = []
    for ln in docs:
        if not ln:
            if para:
                break
            continue
        if ln.startswith("```") or ln.startswith("# "):
            break
        para.append(ln)
    text = " ".join(para).strip()
    return text[:220] + ("…" if len(text) > 220 else "")


def parse_struct_fields(body_clean: str, body_start_offset: int, full_clean: str, raw_lines: list[str]) -> list[dict]:
    fields: list[dict] = []
    da = dp = db = dk = 0
    start = 0
    chunks: list[tuple[int, str]] = []
    for idx, ch in enumerate(body_clean):
        if ch == "<":
            da += 1
        elif ch == ">" and da > 0:
            da -= 1
        elif ch == "(":
            dp += 1
        elif ch == ")" and dp > 0:
            dp -= 1
        elif ch == "{":
            db += 1
        elif ch == "}" and db > 0:
            db -= 1
        elif ch == "[":
            dk += 1
        elif ch == "]" and dk > 0:
            dk -= 1
        elif ch == "," and da == dp == db == dk == 0:
            seg = body_clean[start:idx]
            if seg.strip():
                chunks.append((start, seg))
            start = idx + 1
    if body_clean[start:].strip():
        chunks.append((start, body_clean[start:]))

    for rel_off, seg in chunks:
        stripped = strip_attributes_prefix(seg)
        m = re.match(r"^(pub(?:\([^)]*\))?\s+)?([a-zA-Z_][a-zA-Z0-9_]*)\s*:\s*(.+)$", stripped, re.S)
        if not m:
            continue
        is_pub = bool(m.group(1))
        fname = m.group(2)
        ftype = " ".join(m.group(3).split())
        name_pos = seg.find(fname)
        abs_off = body_start_offset + rel_off + max(0, name_pos)
        ln = full_clean.count("\n", 0, abs_off) + 1
        doc = extract_doc_above_line(raw_lines, ln)
        fields.append({"name": fname, "type": ftype, "pub": is_pub, "doc": doc, "line": ln})
    return fields


def parse_enum_variants(body_clean: str, body_start_offset: int, full_clean: str, raw_lines: list[str]) -> list[dict]:
    variants: list[dict] = []
    da = dp = db = dk = 0
    start = 0
    chunks: list[tuple[int, str]] = []
    for idx, ch in enumerate(body_clean):
        if ch == "<":
            da += 1
        elif ch == ">" and da > 0:
            da -= 1
        elif ch == "(":
            dp += 1
        elif ch == ")" and dp > 0:
            dp -= 1
        elif ch == "{":
            db += 1
        elif ch == "}" and db > 0:
            db -= 1
        elif ch == "[":
            dk += 1
        elif ch == "]" and dk > 0:
            dk -= 1
        elif ch == "," and da == dp == db == dk == 0:
            seg = body_clean[start:idx]
            if seg.strip():
                chunks.append((start, seg))
            start = idx + 1
    if body_clean[start:].strip():
        chunks.append((start, body_clean[start:]))

    for rel_off, seg in chunks:
        stripped = strip_attributes_prefix(seg)
        m = re.match(r"^([A-Z][A-Za-z0-9_]*)\s*(.*)$", stripped, re.S)
        if not m:
            continue
        vname = m.group(1)
        payload = " ".join(m.group(2).split())
        if len(payload) > 120:
            payload = payload[:117] + "..."
        name_pos = seg.find(vname)
        abs_off = body_start_offset + rel_off + max(0, name_pos)
        ln = full_clean.count("\n", 0, abs_off) + 1
        doc = extract_doc_above_line(raw_lines, ln)
        variants.append({"name": vname, "type": payload, "pub": True, "doc": doc, "line": ln})
    return variants


def extract_use_imports(text: str, crate_ident_map: dict[str, str], self_crate: str) -> tuple[list[tuple[str, str]], dict[str, str]]:
    hits: list[tuple[str, str]] = []
    type_origin: dict[str, str] = {}
    use_pat = re.compile(r"\buse\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*::\s*([^;]+);")
    for m in use_pat.finditer(text):
        ident = m.group(1)
        target = crate_ident_map.get(ident)
        if target and target != self_crate:
            rest = m.group(2).strip()
            if rest.startswith("{"):
                bal = extract_balanced(rest, 0, "{", "}")
                body = bal[0] if bal else ""
                for part in split_top_level_commas(body):
                    seg = re.match(r"([a-zA-Z_][a-zA-Z0-9_]*)", part)
                    if seg:
                        hits.append((target, seg.group(1)))
            else:
                seg = re.match(r"([a-zA-Z_][a-zA-Z0-9_]*)", rest)
                if seg:
                    hits.append((target, seg.group(1)))
            for tm in UPPER_IDENT_PAT.finditer(rest):
                tname = tm.group(1)
                if tname not in RUST_BUILTINS:
                    type_origin[tname] = target
        elif ident == "crate":
            for tm in UPPER_IDENT_PAT.finditer(m.group(2)):
                tname = tm.group(1)
                if tname not in RUST_BUILTINS:
                    type_origin.setdefault(tname, self_crate)

    qual_pat = re.compile(r"(?<!::)\b(kagari(?:_[a-z0-9]+)*)\s*::\s*([a-zA-Z_][a-zA-Z0-9_]*)")
    for m in qual_pat.finditer(text):
        target = crate_ident_map.get(m.group(1))
        if target and target != self_crate:
            hits.append((target, m.group(2)))
    return hits, type_origin


def unwrap_primary_return_type(ret_expr: str) -> list[str]:
    """Extract primary output type name(s), unwrapping Result/*Result/Option/Box/Arc/Vec/Cow."""
    s = ret_expr.strip()
    if not s or s == "()":
        return []
    s = re.sub(r"^&(?:'[a-z_]+\s+)?(?:mut\s+)?", "", s).strip()
    m_wrap = re.match(r"^(?:[a-zA-Z0-9_]+::)*([A-Z][A-Za-z0-9_]*)\s*<", s)
    if m_wrap:
        wname = m_wrap.group(1)
        if wname in ("Result", "Option", "Box", "Arc", "Rc", "Vec", "Cow") or wname.endswith("Result"):
            lt = s.find("<")
            bal = extract_balanced(s, lt, "<", ">")
            if bal:
                inner_args = split_top_level_commas(bal[0])
                if inner_args:
                    first = inner_args[1] if (wname == "Cow" and len(inner_args) > 1) else inner_args[0]
                    return unwrap_primary_return_type(first)
    if s.startswith("(") and s.endswith(")"):
        out: list[str] = []
        for p in split_top_level_commas(s[1:-1]):
            out.extend(unwrap_primary_return_type(p))
        return out
    m = re.match(r"^(?:[a-zA-Z0-9_]+::)*([A-Z][A-Za-z0-9_]*)", s)
    if m and m.group(1) not in RUST_BUILTINS:
        return [m.group(1)]
    return []


def extract_param_types(params_str: str, owner_type: str | None) -> list[str]:
    found: list[str] = []
    for part in split_top_level_commas(params_str):
        p = part.strip()
        if not p:
            continue
        if re.match(r"^(?:&\s*(?:'[a-z_]+\s+)?)?(?:mut\s+)?self\b", p):
            if owner_type:
                found.append(owner_type)
            continue
        if ":" in p:
            ty_str = p.split(":", 1)[1].strip()
            for tok in UPPER_IDENT_PAT.findall(ty_str):
                if tok not in RUST_BUILTINS:
                    found.append(tok)
    return found


def normalize_vis(raw_vis: str) -> str:
    v = raw_vis.strip()
    if not v:
        return "priv"
    if v == "pub":
        return "pub"
    if "super" in v:
        return "pub(super)"
    if "crate" in v:
        return "pub(crate)"
    return "pub(crate)"


def keep_type(vis: str, field_count: int) -> bool:
    if vis == "pub":
        return True
    if vis in ("pub(crate)", "pub(super)"):
        return field_count >= 3
    return field_count >= 6


def load_workspace_snapshot(rev: str) -> dict:
    """Lightweight extraction of structs/enums/traits and per-crate prod LOC at a Git revision."""
    all_files = git("ls-tree", "-r", "--name-only", rev).decode().splitlines()
    root_toml = tomllib.loads(cat_blobs(rev, ["Cargo.toml"])["Cargo.toml"])
    members: list[str] = root_toml["workspace"]["members"]
    manifests = cat_blobs(rev, [f"{m}/Cargo.toml" for m in members])

    folder_to_crate: dict[str, str] = {}
    packages: dict[str, tuple[str, dict]] = {}
    for folder in members:
        manifest = tomllib.loads(manifests[f"{folder}/Cargo.toml"])
        pkg = manifest["package"]["name"]
        packages[pkg] = (folder, manifest)
        folder_to_crate[folder] = pkg

    crate_rs: dict[str, list[str]] = defaultdict(list)
    rs_paths: list[str] = []
    for path in all_files:
        if not path.endswith(".rs"):
            continue
        for folder, pkg in folder_to_crate.items():
            if path.startswith(folder + "/"):
                crate_rs[pkg].append(path)
                rs_paths.append(path)
                break
    blobs = cat_blobs(rev, rs_paths)

    types: dict[str, dict] = {}
    crate_loc: Counter[str] = Counter()
    for pkg, (folder, _) in sorted(packages.items()):
        prefix = folder + "/"
        for path in sorted(crate_rs[pkg]):
            rel = path[len(prefix) :]
            if rel == "build.rs" or is_test_path(rel):
                continue
            src = blobs.get(path, "")
            clean, _ = strip_comments_and_strings(src)
            prod_clean, _ = split_cfg_test_sections(clean)
            crate_loc[pkg] += count_nonempty_lines(prod_clean)
            mod = mod_path_from_rel(rel[4:]) if rel.startswith("src/") else ""
            raw_lines = src.splitlines()

            for m in STRUCT_PAT.finditer(prod_clean):
                vis = normalize_vis(m.group(1) or "")
                name = m.group(2)
                bal = extract_balanced(prod_clean, m.end() - 1, "{", "}")
                if not bal or "$" in bal[0]:
                    continue
                flds = parse_struct_fields(bal[0], m.end(), prod_clean, raw_lines)
                if not keep_type(vis, len(flds)):
                    continue
                key = f"{pkg}::{mod + '::' if mod else ''}{name}"
                types[key] = {
                    "id": key,
                    "crate": pkg,
                    "name": name,
                    "kind": "struct",
                    "vis": vis,
                    "fields": [f["name"] for f in flds],
                    "path": path,
                    "line": prod_clean.count("\n", 0, m.start()) + 1,
                }

            for m in ENUM_PAT.finditer(prod_clean):
                vis = normalize_vis(m.group(1) or "")
                name = m.group(2)
                bal = extract_balanced(prod_clean, m.end() - 1, "{", "}")
                if not bal or "$" in bal[0]:
                    continue
                vars_ = parse_enum_variants(bal[0], m.end(), prod_clean, raw_lines)
                if not keep_type(vis, len(vars_)):
                    continue
                key = f"{pkg}::{mod + '::' if mod else ''}{name}"
                types[key] = {
                    "id": key,
                    "crate": pkg,
                    "name": name,
                    "kind": "enum",
                    "vis": vis,
                    "fields": [v["name"] for v in vars_],
                    "path": path,
                    "line": prod_clean.count("\n", 0, m.start()) + 1,
                }

            for m in TRAIT_PAT.finditer(prod_clean):
                vis = normalize_vis(m.group(1) or "")
                if vis != "pub":
                    continue
                name = m.group(2)
                key = f"{pkg}::{mod + '::' if mod else ''}{name}"
                types[key] = {
                    "id": key,
                    "crate": pkg,
                    "name": name,
                    "kind": "trait",
                    "vis": vis,
                    "fields": [],
                    "path": path,
                    "line": prod_clean.count("\n", 0, m.start()) + 1,
                }
    return {"types": types, "crateLoc": crate_loc}


def main() -> None:
    req_rev = sys.argv[1] if len(sys.argv) > 1 and sys.argv[1] else os.environ.get("KAGARI_VIEWER_REV", "HEAD")
    full_rev = git("rev-parse", req_rev).decode().strip()
    short_rev = full_rev[:9]
    head_rev = git("rev-parse", "HEAD").decode().strip()
    rev_date = git_try("show", "-s", "--format=%cs", full_rev) or ""
    rev_subject = git_try("show", "-s", "--format=%s", full_rev) or ""

    req_base = os.environ.get("KAGARI_VIEWER_BASE", "").strip()
    base_rev = git_try("rev-parse", req_base) if req_base else None
    if not base_rev:
        base_rev = git_try("rev-parse", f"{full_rev}~30") or git_try("rev-parse", f"{full_rev}~10")
    base_short = base_rev[:9] if base_rev else ""
    base_date = git_try("show", "-s", "--format=%cs", base_rev) if base_rev else ""
    base_subject = git_try("show", "-s", "--format=%s", base_rev) if base_rev else ""
    commits_between = int(git_try("rev-list", "--count", f"{base_rev}..{full_rev}") or "0") if base_rev else 0

    all_files = git("ls-tree", "-r", "--name-only", full_rev).decode().splitlines()
    root_toml = tomllib.loads(cat_blobs(full_rev, ["Cargo.toml"])["Cargo.toml"])
    members: list[str] = root_toml["workspace"]["members"]
    manifests = cat_blobs(full_rev, [f"{m}/Cargo.toml" for m in members])

    packages: dict[str, tuple[str, dict]] = {}
    crate_ident_map: dict[str, str] = {}
    folder_to_crate: dict[str, str] = {}
    for folder in members:
        manifest = tomllib.loads(manifests[f"{folder}/Cargo.toml"])
        pkg_name = manifest["package"]["name"]
        packages[pkg_name] = (folder, manifest)
        folder_to_crate[folder] = pkg_name
        lib_name = manifest.get("lib", {}).get("name", pkg_name.replace("-", "_"))
        crate_ident_map[lib_name] = pkg_name
        crate_ident_map[pkg_name.replace("-", "_")] = pkg_name

    declared_deps: dict[str, list[str]] = {}
    for pkg_name, (_, manifest) in packages.items():
        deps: set[str] = set()
        for table in [manifest, *manifest.get("target", {}).values()]:
            for dep_key, cfg in table.get("dependencies", {}).items():
                dep_name = cfg.get("package", dep_key) if isinstance(cfg, dict) else dep_key
                if dep_name in packages:
                    deps.add(dep_name)
        declared_deps[pkg_name] = sorted(deps)

    crate_rs_files: dict[str, list[str]] = defaultdict(list)
    all_rs_paths: list[str] = []
    for path in all_files:
        if not path.endswith(".rs"):
            continue
        for folder, pkg_name in folder_to_crate.items():
            if path.startswith(folder + "/"):
                crate_rs_files[pkg_name].append(path)
                all_rs_paths.append(path)
                break
    blobs = cat_blobs(full_rev, all_rs_paths)

    crate_stats: dict[str, dict] = {}
    submod_loc: dict[str, Counter[str]] = defaultdict(Counter)
    submod_files: dict[str, Counter[str]] = defaultdict(Counter)
    submod_consumers: dict[str, dict[str, Counter[str]]] = defaultdict(lambda: defaultdict(Counter))
    prod_edge_submods: dict[tuple[str, str], Counter[str]] = defaultdict(Counter)
    test_edge_hits: Counter[tuple[str, str]] = Counter()
    crate_pub_mods: dict[str, set[str]] = defaultdict(set)

    all_types: dict[str, dict] = {}
    types_by_crate_name: dict[tuple[str, str], list[str]] = defaultdict(list)
    types_by_name: dict[str, list[str]] = defaultdict(list)
    file_type_origins: dict[str, dict[str, str]] = {}

    # All parsed functions (for call spines, methods per type, long-function radar, and type transforms)
    all_fns: dict[str, dict] = {}
    fns_by_crate_name: dict[tuple[str, str], list[str]] = defaultdict(list)
    fns_by_crate_owner_name: dict[tuple[str, str, str], list[str]] = defaultdict(list)
    fns_by_name: dict[str, list[str]] = defaultdict(list)
    type_methods: dict[tuple[str, str], list[dict]] = defaultdict(list)
    type_impl_files: dict[tuple[str, str], set[str]] = defaultdict(set)
    raw_transform_fns: list[dict] = []

    all_structs_radar: list[dict] = []
    all_enums_radar: list[dict] = []
    single_variant_enums: list[dict] = []
    pub_traits: list[dict] = []
    trait_impl_counts: Counter[str] = Counter()
    pub_types_by_suffix: dict[str, list[dict]] = defaultdict(list)
    all_large_files: list[dict] = []
    all_prod_clean_by_file: dict[str, str] = {}
    all_test_clean_by_file: dict[str, str] = {}
    pub_type_defs_radar: list[dict] = []

    for pkg_name in sorted(packages):
        folder, _ = packages[pkg_name]
        prefix = folder + "/"
        prod_files = 0
        test_files = 0
        prod_loc = 0
        test_loc = 0
        unsafe_count = 0
        pub_use_count = 0
        large_files: list[dict] = []
        decl_set = set(declared_deps[pkg_name])

        for path in sorted(crate_rs_files[pkg_name]):
            rel = path[len(prefix) :]
            if rel == "build.rs":
                continue
            src = blobs.get(path, "")
            clean, total_eff = strip_comments_and_strings(src)
            if is_test_path(rel):
                test_files += 1
                test_loc += total_eff
                all_test_clean_by_file[path] = clean
                hits, _ = extract_use_imports(clean, crate_ident_map, pkg_name)
                for target, _ in hits:
                    test_edge_hits[(pkg_name, target)] += 1
                continue

            prod_files += 1
            prod_clean, inline_test_clean = split_cfg_test_sections(clean)
            p_loc = count_nonempty_lines(prod_clean)
            t_loc = max(0, total_eff - p_loc)
            prod_loc += p_loc
            test_loc += t_loc
            all_prod_clean_by_file[path] = prod_clean
            if inline_test_clean:
                all_test_clean_by_file[path] = inline_test_clean

            u_cnt = len(UNSAFE_PAT.findall(prod_clean))
            pu_cnt = len(PUB_USE_PAT.findall(prod_clean))
            unsafe_count += u_cnt
            pub_use_count += pu_cnt

            if rel.startswith("src/"):
                sub = top_submodule(rel[4:])
                submod_loc[pkg_name][sub] += p_loc
                submod_files[pkg_name][sub] += 1
                if rel in ("src/lib.rs", "src/main.rs"):
                    for pm in re.finditer(r"\bpub\s+mod\s+([a-zA-Z_][a-zA-Z0-9_]*)\b", prod_clean):
                        crate_pub_mods[pkg_name].add(pm.group(1))

            if p_loc >= 600:
                entry = {"crate": pkg_name, "path": path, "loc": p_loc, "testLoc": t_loc, "unsafe": u_cnt}
                large_files.append(entry)
                all_large_files.append(entry)

            hits, type_origin = extract_use_imports(prod_clean, crate_ident_map, pkg_name)
            file_type_origins[path] = type_origin
            for target, sub_ident in hits:
                if target not in decl_set:
                    test_edge_hits[(pkg_name, target)] += 1
                    continue
                prod_edge_submods[(pkg_name, target)][sub_ident] += 1
                submod_consumers[target][sub_ident][pkg_name] += 1

            if inline_test_clean:
                thits, _ = extract_use_imports(inline_test_clean, crate_ident_map, pkg_name)
                for target, _ in thits:
                    test_edge_hits[(pkg_name, target)] += 1

            mod = mod_path_from_rel(rel[4:]) if rel.startswith("src/") else ""
            raw_lines = src.splitlines()

            # Structs
            for m in STRUCT_PAT.finditer(prod_clean):
                vis = normalize_vis(m.group(1) or "")
                name = m.group(2)
                bal = extract_balanced(prod_clean, m.end() - 1, "{", "}")
                if not bal or "$" in bal[0]:
                    continue
                fields = parse_struct_fields(bal[0], m.end(), prod_clean, raw_lines)
                ln = prod_clean.count("\n", 0, m.start()) + 1
                all_structs_radar.append(
                    {"crate": pkg_name, "name": name, "fields": len(fields), "pub": vis != "priv", "path": path, "line": ln}
                )
                if keep_type(vis, len(fields)):
                    doc = extract_doc_above_line(raw_lines, ln)
                    tid = f"{pkg_name}::{mod + '::' if mod else ''}{name}"
                    all_types[tid] = {
                        "id": tid,
                        "crate": pkg_name,
                        "stage": STAGE_BY_CRATE.get(pkg_name, "other"),
                        "module": mod or "lib",
                        "name": name,
                        "kind": "struct",
                        "vis": vis,
                        "doc": doc,
                        "path": path,
                        "line": ln,
                        "fields": fields,
                    }
                    types_by_crate_name[(pkg_name, name)].append(tid)
                    types_by_name[name].append(tid)
                if vis == "pub":
                    pub_type_defs_radar.append(
                        {"crate": pkg_name, "kind": "struct", "name": name, "path": path, "line": ln}
                    )
                    for suf in RADAR_SUFFIXES:
                        if name.endswith(suf) and len(name) > len(suf):
                            pub_types_by_suffix[suf].append(
                                {"crate": pkg_name, "kind": "struct", "name": name, "path": path, "line": ln}
                            )

            # Tuple structs
            for m in TUPLE_STRUCT_PAT.finditer(prod_clean):
                vis = normalize_vis(m.group(1) or "")
                if vis != "pub":
                    continue
                name = m.group(2)
                inner = " ".join(m.group(4).split())
                if "$" in inner or not inner:
                    continue
                ln = prod_clean.count("\n", 0, m.start()) + 1
                doc = extract_doc_above_line(raw_lines, ln)
                tid = f"{pkg_name}::{mod + '::' if mod else ''}{name}"
                if tid not in all_types:
                    flds = [
                        {"name": str(i), "type": p.strip(), "pub": p.strip().startswith("pub"), "doc": "", "line": ln}
                        for i, p in enumerate(split_top_level_commas(inner))
                    ]
                    all_types[tid] = {
                        "id": tid,
                        "crate": pkg_name,
                        "stage": STAGE_BY_CRATE.get(pkg_name, "other"),
                        "module": mod or "lib",
                        "name": name,
                        "kind": "struct",
                        "vis": "pub",
                        "doc": doc,
                        "path": path,
                        "line": ln,
                        "fields": flds,
                    }
                    types_by_crate_name[(pkg_name, name)].append(tid)
                    types_by_name[name].append(tid)

            # Enums
            for m in ENUM_PAT.finditer(prod_clean):
                vis = normalize_vis(m.group(1) or "")
                name = m.group(2)
                bal = extract_balanced(prod_clean, m.end() - 1, "{", "}")
                if not bal or "$" in bal[0]:
                    continue
                variants = parse_enum_variants(bal[0], m.end(), prod_clean, raw_lines)
                ln = prod_clean.count("\n", 0, m.start()) + 1
                rec = {"crate": pkg_name, "name": name, "variants": len(variants), "pub": vis != "priv", "path": path, "line": ln}
                all_enums_radar.append(rec)
                if len(variants) == 1:
                    single_variant_enums.append(rec)
                if keep_type(vis, len(variants)):
                    doc = extract_doc_above_line(raw_lines, ln)
                    tid = f"{pkg_name}::{mod + '::' if mod else ''}{name}"
                    all_types[tid] = {
                        "id": tid,
                        "crate": pkg_name,
                        "stage": STAGE_BY_CRATE.get(pkg_name, "other"),
                        "module": mod or "lib",
                        "name": name,
                        "kind": "enum",
                        "vis": vis,
                        "doc": doc,
                        "path": path,
                        "line": ln,
                        "fields": variants,
                    }
                    types_by_crate_name[(pkg_name, name)].append(tid)
                    types_by_name[name].append(tid)
                if vis == "pub":
                    pub_type_defs_radar.append(
                        {"crate": pkg_name, "kind": "enum", "name": name, "path": path, "line": ln}
                    )
                    for suf in RADAR_SUFFIXES:
                        if name.endswith(suf) and len(name) > len(suf):
                            pub_types_by_suffix[suf].append(
                                {"crate": pkg_name, "kind": "enum", "name": name, "path": path, "line": ln}
                            )

            # Traits
            for m in TRAIT_PAT.finditer(prod_clean):
                vis = normalize_vis(m.group(1) or "")
                name = m.group(2)
                ln = prod_clean.count("\n", 0, m.start()) + 1
                if vis == "pub":
                    doc = extract_doc_above_line(raw_lines, ln)
                    tid = f"{pkg_name}::{mod + '::' if mod else ''}{name}"
                    pub_traits.append({"crate": pkg_name, "name": name, "path": path, "line": ln})
                    pub_type_defs_radar.append(
                        {"crate": pkg_name, "kind": "trait", "name": name, "path": path, "line": ln}
                    )
                    if tid not in all_types:
                        all_types[tid] = {
                            "id": tid,
                            "crate": pkg_name,
                            "stage": STAGE_BY_CRATE.get(pkg_name, "other"),
                            "module": mod or "lib",
                            "name": name,
                            "kind": "trait",
                            "vis": "pub",
                            "doc": doc,
                            "path": path,
                            "line": ln,
                            "fields": [],
                        }
                        types_by_crate_name[(pkg_name, name)].append(tid)
                        types_by_name[name].append(tid)
            for m in IMPL_TRAIT_PAT.finditer(prod_clean):
                trait_impl_counts[m.group(1)] += 1

            # Inherent impl spans (track owner type + file spread)
            impl_spans: list[tuple[int, int, str]] = []
            for m in IMPL_INHERENT_PAT.finditer(prod_clean):
                head = prod_clean[m.start() : m.end()]
                if re.search(r"\bfor\b", head):
                    continue
                bal = extract_balanced(prod_clean, m.end() - 1, "{", "}")
                if bal:
                    tname = m.group(1)
                    impl_spans.append((m.end() - 1, bal[1], tname))
                    type_impl_files[(pkg_name, tname)].add(path)

            # Parse ALL functions (methods + free functions) for call spines, method counts, long-fn radar & transforms
            for m in ANY_FN_PAT.finditer(prod_clean):
                vis = normalize_vis(m.group(1) or "")
                is_async = bool(m.group(2))
                fn_name = m.group(3)
                bal_p = extract_balanced(prod_clean, m.end() - 1, "(", ")")
                if not bal_p:
                    continue
                params_str, close_p = bal_p
                tail = prod_clean[close_p + 1 : close_p + 500]
                # Find function body `{` (skip trait method `;`)
                brace_rel = tail.find("{")
                semi_rel = tail.find(";")
                if brace_rel == -1 or (semi_rel != -1 and semi_rel < brace_rel):
                    continue
                body_open = close_p + 1 + brace_rel
                bal_b = extract_balanced(prod_clean, body_open, "{", "}")
                if not bal_b:
                    continue
                body_text, _ = bal_b
                if "$" in params_str or "$" in body_text[:200]:
                    continue

                ret_header = tail[:brace_rel]
                rm = re.search(r"->\s*(.+?)(?:\bwhere\b|$)", ret_header, re.S)
                ret_str = " ".join(rm.group(1).split()) if rm else ""

                owner_type = None
                for s_off, e_off, tname in impl_spans:
                    if s_off < m.start() < e_off:
                        owner_type = tname
                        break

                ln = prod_clean.count("\n", 0, m.start()) + 1
                fn_loc = count_nonempty_lines(body_text) + 1
                branches = len(BRANCH_PAT.findall(body_text))
                doc = extract_doc_above_line(raw_lines, ln)

                sig_params = " ".join(params_str.split())
                if len(sig_params) > 88:
                    sig_params = sig_params[:85] + "..."
                sig_ret = ret_str if len(ret_str) <= 56 else ret_str[:53] + "..."
                sig = f"{'async ' if is_async else ''}fn {fn_name}({sig_params})" + (f" -> {sig_ret}" if sig_ret else "")

                display_name = f"{owner_type}::{fn_name}" if owner_type else fn_name
                fid = f"{pkg_name}::{mod + '::' if mod else ''}{display_name}"
                if fid in all_fns:
                    fid = f"{fid}@{ln}"

                # Extract raw outgoing calls from function body
                qual_calls: list[tuple[str, str]] = []
                for qm in QUAL_CALL_PAT.finditer(body_text):
                    cname = qm.group(2)
                    if cname not in IGNORED_CALL_NAMES:
                        qual_calls.append((qm.group(1).rstrip(":"), cname))
                method_calls: list[str] = []
                for mm in METHOD_CALL_PAT.finditer(body_text):
                    cname = mm.group(1)
                    if cname not in IGNORED_CALL_NAMES and cname not in method_calls:
                        method_calls.append(cname)
                free_calls: list[str] = []
                for fm in FREE_CALL_PAT.finditer(body_text):
                    cname = fm.group(1)
                    if cname not in IGNORED_CALL_NAMES and cname not in free_calls and cname not in ("if", "while", "match", "for", "return", "some", "ok", "err", "assert", "assert_eq", "debug_assert", "format", "vec", "println", "eprintln", "panic", "unreachable", "todo"):
                        free_calls.append(cname)

                fn_rec = {
                    "id": fid,
                    "crate": pkg_name,
                    "stage": STAGE_BY_CRATE.get(pkg_name, "other"),
                    "module": mod or "lib",
                    "name": fn_name,
                    "display": display_name,
                    "ownerType": owner_type,
                    "vis": vis,
                    "loc": fn_loc,
                    "branches": branches,
                    "doc": doc,
                    "sig": sig,
                    "path": path,
                    "line": ln,
                    "qualCalls": qual_calls[:24],
                    "methodCalls": method_calls[:20],
                    "freeCalls": free_calls[:16],
                }
                all_fns[fid] = fn_rec
                fns_by_crate_name[(pkg_name, fn_name)].append(fid)
                fns_by_name[fn_name].append(fid)
                if owner_type:
                    fns_by_crate_owner_name[(pkg_name, owner_type, fn_name)].append(fid)
                    type_methods[(pkg_name, owner_type)].append(
                        {
                            "name": fn_name,
                            "vis": vis,
                            "sig": sig,
                            "doc": doc,
                            "path": path,
                            "line": ln,
                            "loc": fn_loc,
                            "branches": branches,
                        }
                    )

                # Type transformation candidates (pub / pub(crate) / pub(super))
                if vis != "priv" and ret_str and fn_name not in ("fmt", "clone", "default", "eq", "hash", "cmp", "partial_cmp", "from", "into"):
                    in_names = extract_param_types(params_str, owner_type)
                    out_names = unwrap_primary_return_type(ret_str)
                    if owner_type and "Self" in ret_str:
                        out_names.append(owner_type)
                    if out_names and (in_names or owner_type):
                        raw_transform_fns.append(
                            {
                                "crate": pkg_name,
                                "stage": STAGE_BY_CRATE.get(pkg_name, "other"),
                                "path": path,
                                "line": ln,
                                "fn": display_name,
                                "ownerType": owner_type,
                                "inNames": in_names,
                                "outNames": out_names,
                                "doc": doc,
                                "sig": sig,
                            }
                        )

        large_files.sort(key=lambda x: -x["loc"])
        crate_stats[pkg_name] = {
            "folder": folder,
            "stage": STAGE_BY_CRATE.get(pkg_name, "other"),
            "prodFiles": prod_files,
            "testFiles": test_files,
            "prodLoc": prod_loc,
            "testLoc": test_loc,
            "unsafeCount": unsafe_count,
            "pubUseCount": pub_use_count,
            "oversizedCount": sum(1 for f in large_files if f["loc"] >= 800),
            "violationCount": sum(1 for f in large_files if f["loc"] > 1200),
            "largeFiles": large_files[:8],
            "declaredDeps": declared_deps[pkg_name],
        }

    def resolve_type_id(name: str, ctx_crate: str, ctx_path: str) -> str | None:
        if name in RUST_BUILTINS:
            return None
        origin_crate = file_type_origins.get(ctx_path, {}).get(name)
        if origin_crate:
            cands = types_by_crate_name.get((origin_crate, name))
            if cands:
                return cands[0]
        same = types_by_crate_name.get((ctx_crate, name))
        if same:
            for tid in same:
                if all_types[tid]["path"] == ctx_path:
                    return tid
            return same[0]
        dep_matches: list[str] = []
        for dep in declared_deps.get(ctx_crate, []):
            cands = types_by_crate_name.get((dep, name))
            if cands:
                dep_matches.extend(cands)
        if len(dep_matches) == 1:
            return dep_matches[0]
        glob = types_by_name.get(name, [])
        if len(glob) == 1:
            return glob[0]
        return None

    # Link struct/enum fields -> target types & reverse ownership
    referenced_by: dict[str, set[str]] = defaultdict(set)
    cross_crate_ref_crates: dict[str, set[str]] = defaultdict(set)
    for tid, tinfo in all_types.items():
        refs: list[str] = []
        seen_r: set[str] = set()
        for f in tinfo["fields"]:
            frefs: list[str] = []
            for tok in UPPER_IDENT_PAT.findall(f["type"]):
                target_id = resolve_type_id(tok, tinfo["crate"], tinfo["path"])
                if target_id and target_id != tid:
                    if target_id not in frefs:
                        frefs.append(target_id)
                    if target_id not in seen_r:
                        seen_r.add(target_id)
                        refs.append(target_id)
                    referenced_by[target_id].add(tid)
                    if all_types[target_id]["crate"] != tinfo["crate"]:
                        cross_crate_ref_crates[target_id].add(tinfo["crate"])
            f["refs"] = frefs
        tinfo["fieldRefs"] = refs

    # Type transformations (Type A -> Type B)
    transforms_by_pair: dict[tuple[str, str], dict] = {}
    type_produced_by: dict[str, list[dict]] = defaultdict(list)
    type_consumed_by: dict[str, list[dict]] = defaultdict(list)

    def is_noise_type(name: str) -> bool:
        return len(name) <= 2 or name.endswith(NOISE_TYPE_SUFFIXES)

    for fn in raw_transform_fns:
        out_ids = []
        for oname in fn["outNames"]:
            oid = resolve_type_id(oname, fn["crate"], fn["path"])
            if oid and oid not in out_ids and all_types[oid]["kind"] in ("struct", "enum"):
                out_ids.append(oid)
        in_ids = []
        for iname in fn["inNames"]:
            iid = resolve_type_id(iname, fn["crate"], fn["path"])
            if iid and iid not in in_ids and all_types[iid]["kind"] in ("struct", "enum"):
                in_ids.append(iid)
        for oid in out_ids:
            ot = all_types[oid]
            if ot["crate"] != fn["crate"]:
                cross_crate_ref_crates[oid].add(fn["crate"])
            for iid in in_ids:
                if iid == oid:
                    continue
                it = all_types[iid]
                if it["crate"] != fn["crate"]:
                    cross_crate_ref_crates[iid].add(fn["crate"])
                if is_noise_type(it["name"]) or is_noise_type(ot["name"]):
                    continue
                edge = {
                    "from": iid,
                    "to": oid,
                    "fn": fn["fn"],
                    "crate": fn["crate"],
                    "stage": fn["stage"],
                    "path": fn["path"],
                    "line": fn["line"],
                    "doc": fn["doc"],
                    "sig": fn["sig"],
                    "crossCrate": it["crate"] != ot["crate"],
                }
                pair = (iid, oid)
                prev = transforms_by_pair.get(pair)
                if not prev or (bool(edge["doc"]) and not prev["doc"]) or (not fn["ownerType"] and "::" in prev["fn"]):
                    transforms_by_pair[pair] = edge

    all_transforms = list(transforms_by_pair.values())
    for tr in all_transforms:
        type_produced_by[tr["to"]].append(tr)
        type_consumed_by[tr["from"]].append(tr)

    # Attach methods, impl file spread, centrality to every type
    god_objects: list[dict] = []
    for tid, tinfo in all_types.items():
        rev = sorted(referenced_by.get(tid, set()))
        methods = type_methods.get((tinfo["crate"], tinfo["name"]), [])
        # Sort methods: pub first, then longer/more substantial ones
        methods_sorted = sorted(methods, key=lambda m: (m["vis"] != "pub", -m["loc"], m["name"]))
        impl_files = sorted(type_impl_files.get((tinfo["crate"], tinfo["name"]), set()))
        tinfo["usedByTypes"] = rev[:30]
        tinfo["usedByCount"] = len(rev)
        tinfo["crossCrateRefs"] = len(cross_crate_ref_crates.get(tid, set()))
        tinfo["producedBy"] = type_produced_by.get(tid, [])[:10]
        tinfo["consumedBy"] = type_consumed_by.get(tid, [])[:10]
        tinfo["methodCount"] = len(methods)
        tinfo["pubMethodCount"] = sum(1 for m in methods if m["vis"] == "pub")
        tinfo["implFileCount"] = len(impl_files)
        tinfo["methods"] = [
            {**m, "doc": m["doc"][:130] + ("…" if len(m["doc"]) > 130 else "")}
            for m in methods_sorted[:18]
        ]
        fn_degree = len(type_produced_by.get(tid, [])) + len(type_consumed_by.get(tid, []))
        tinfo["fnDegree"] = fn_degree
        tinfo["centrality"] = (
            tinfo["crossCrateRefs"] * 12
            + fn_degree * 6
            + min(len(rev), 25) * 2
            + min(len(tinfo["fields"]), 20)
            + min(len(methods), 30)
        )
        if len(methods) >= 12 or (len(impl_files) >= 3 and len(methods) >= 8):
            god_objects.append(
                {
                    "id": tid,
                    "crate": tinfo["crate"],
                    "name": tinfo["name"],
                    "kind": tinfo["kind"],
                    "vis": tinfo["vis"],
                    "methods": len(methods),
                    "pubMethods": tinfo["pubMethodCount"],
                    "implFiles": len(impl_files),
                    "fields": len(tinfo["fields"]),
                    "path": tinfo["path"],
                    "line": tinfo["line"],
                }
            )
    god_objects.sort(key=lambda x: (-x["methods"], -x["implFiles"], x["crate"]))

    # Select top pipeline backbone types per stage (prioritize rich structs/enums including Runtime pub(super) core!)
    STAGE_ORDER = ["frontend", "sema", "compiler", "bytecode", "runtime", "codegen", "host"]
    pipeline_stages: list[dict] = []
    backbone_ids: set[str] = set()
    for st in STAGE_ORDER:
        cands = [
            t
            for t in all_types.values()
            if t["stage"] == st
            and t["kind"] in ("struct", "enum")
            and not is_noise_type(t["name"])
            and len(t["fields"]) >= 1
            and (t["fnDegree"] > 0 or t["crossCrateRefs"] > 0 or t["usedByCount"] >= 3 or t["methodCount"] >= 8)
        ]
        cands.sort(key=lambda t: (-t["centrality"], -len(t["fields"]), t["name"]))
        chosen = cands[:12]
        for t in chosen:
            backbone_ids.add(t["id"])
        pipeline_stages.append({"stage": st, "types": [t["id"] for t in chosen]})

    pipeline_edges = [
        tr
        for tr in all_transforms
        if (tr["from"] in backbone_ids and tr["to"] in backbone_ids)
        or (tr["crossCrate"] and (tr["from"] in backbone_ids or tr["to"] in backbone_ids))
    ]
    pipeline_edges.sort(key=lambda e: (not e["crossCrate"], e["from"], e["to"]))

    # Build automatic Call Spines from top-level entrypoints (depth up to 4)
    def resolve_call(caller: dict, prefix: str | None, name: str, is_method: bool) -> str | None:
        c_crate = caller["crate"]
        deps = declared_deps.get(c_crate, [])
        # 1. Explicit crate/type qualifier e.g. kagari_bytecode::verify::verify_program or Program::stage
        if prefix:
            segs = prefix.split("::")
            head = segs[0]
            tail = segs[-1]
            # Crate qualifier
            if head in crate_ident_map:
                tcrate = crate_ident_map[head]
                cands = fns_by_crate_name.get((tcrate, name), [])
                if len(cands) == 1:
                    return cands[0]
                if len(cands) > 1 and len(segs) >= 2:
                    sub = segs[1]
                    for cid in cands:
                        if all_fns[cid]["module"].startswith(sub):
                            return cid
                    return cands[0]
            # Type qualifier (UpperCamelCase)
            if tail and tail[0].isupper():
                if tail == "Self" and caller["ownerType"]:
                    cands = fns_by_crate_owner_name.get((c_crate, caller["ownerType"], name), [])
                    if cands:
                        return cands[0]
                origin = file_type_origins.get(caller["path"], {}).get(tail)
                search_crates = ([origin] if origin else []) + [c_crate] + deps
                for sc in search_crates:
                    cands = fns_by_crate_owner_name.get((sc, tail, name), [])
                    if cands:
                        return cands[0]
            # Module qualifier within same crate (e.g. verify::verify_program or super::foo)
            cands = fns_by_crate_name.get((c_crate, name), [])
            for cid in cands:
                if tail in all_fns[cid]["module"].split("::"):
                    return cid
            if len(cands) == 1:
                return cands[0]
            return None

        # 2. Method call `.foo(...)` -> same crate owner first, then same crate, then dep crates
        if is_method:
            if caller["ownerType"]:
                own = fns_by_crate_owner_name.get((c_crate, caller["ownerType"], name), [])
                if own and own[0] != caller["id"]:
                    return own[0]
            same = [cid for cid in fns_by_crate_name.get((c_crate, name), []) if cid != caller["id"] and all_fns[cid]["ownerType"]]
            if same:
                # Prefer same module or largest substantive method if few candidates
                same_mod = [cid for cid in same if all_fns[cid]["module"] == caller["module"]]
                if len(same_mod) == 1:
                    return same_mod[0]
                if len(same) <= 2:
                    same.sort(key=lambda cid: -all_fns[cid]["loc"])
                    return same[0]
            dep_hits = []
            for d in deps:
                for cid in fns_by_crate_name.get((d, name), []):
                    if all_fns[cid]["ownerType"] and all_fns[cid]["vis"] == "pub":
                        dep_hits.append(cid)
            if 1 <= len(dep_hits) <= 2:
                dep_hits.sort(key=lambda cid: -all_fns[cid]["loc"])
                return dep_hits[0]
            return None

        # 3. Free call `foo(...)` -> same file, then same crate, then declared deps
        same = [cid for cid in fns_by_crate_name.get((c_crate, name), []) if cid != caller["id"] and not all_fns[cid]["ownerType"]]
        for cid in same:
            if all_fns[cid]["path"] == caller["path"]:
                return cid
        if len(same) == 1:
            return same[0]
        dep_hits = []
        for d in deps:
            for cid in fns_by_crate_name.get((d, name), []):
                if not all_fns[cid]["ownerType"] and all_fns[cid]["vis"] == "pub":
                    dep_hits.append(cid)
        if len(dep_hits) == 1:
            return dep_hits[0]
        return None

    def expand_call_tree(root_fid: str, max_depth: int = 4) -> dict:
        visited_global: set[str] = set()

        def build(fid: str, depth: int, ancestors: set[str]) -> dict:
            fn = all_fns[fid]
            node = {
                "id": fid,
                "display": fn["display"],
                "crate": fn["crate"],
                "stage": fn["stage"],
                "loc": fn["loc"],
                "doc": fn["doc"],
                "sig": fn["sig"],
                "path": fn["path"],
                "line": fn["line"],
                "children": [],
            }
            if depth >= max_depth or len(visited_global) >= 36:
                return node
            visited_global.add(fid)

            callees: list[str] = []
            seen_local: set[str] = set()
            for pref, cname in fn["qualCalls"]:
                target = resolve_call(fn, pref, cname, False)
                if target and target not in seen_local and target not in ancestors:
                    seen_local.add(target)
                    callees.append(target)
            for cname in fn["freeCalls"]:
                target = resolve_call(fn, None, cname, False)
                if target and target not in seen_local and target not in ancestors:
                    seen_local.add(target)
                    callees.append(target)
            for cname in fn["methodCalls"]:
                target = resolve_call(fn, None, cname, True)
                if target and target not in seen_local and target not in ancestors:
                    seen_local.add(target)
                    callees.append(target)

            # Prioritize cross-crate calls and substantive functions (loc >= 8 or cross-crate)
            callees.sort(
                key=lambda cid: (
                    all_fns[cid]["crate"] == fn["crate"],
                    all_fns[cid]["loc"] < 8,
                    -all_fns[cid]["loc"],
                )
            )
            next_anc = ancestors | {fid}
            for cid in callees[:7]:
                if len(visited_global) >= 36:
                    break
                if cid in visited_global:
                    # Keep leaf reference without re-expanding
                    cfn = all_fns[cid]
                    node["children"].append(
                        {
                            "id": cid,
                            "display": cfn["display"],
                            "crate": cfn["crate"],
                            "stage": cfn["stage"],
                            "loc": cfn["loc"],
                            "doc": cfn["doc"],
                            "sig": cfn["sig"],
                            "path": cfn["path"],
                            "line": cfn["line"],
                            "children": [],
                            "repeated": True,
                        }
                    )
                else:
                    node["children"].append(build(cid, depth + 1, next_anc))
            return node

        return build(root_fid, 0, set())

    def find_entrypoint(crate: str, candidates: list[tuple[str | None, str]]) -> str | None:
        for owner, fname in candidates:
            if owner:
                hits = fns_by_crate_owner_name.get((crate, owner, fname), [])
                if hits:
                    return hits[0]
            hits = fns_by_crate_name.get((crate, fname), [])
            if hits:
                # Prefer pub and larger body
                hits_sorted = sorted(hits, key=lambda fid: (all_fns[fid]["vis"] != "pub", -all_fns[fid]["loc"]))
                return hits_sorted[0]
        return None

    spine_specs = [
        ("source", ["Source Compile & Load", "源码编译与加载"], "kagari", [("Engine", "compile_with_cancel"), ("Engine", "compile"), (None, "compile_source")]),
        ("bytecode", ["Bytecode Load & Verify", "字节码加载与验证"], "kagari", [("Engine", "load_with_cancel"), ("Engine", "load_bytes_with_cancel"), ("Engine", "load")]),
        ("reload", ["Live Hot Reload", "热更新与补丁发布"], "kagari", [("Program", "reload_source_with_cancel"), ("Program", "prepare_patch"), ("Program", "reload_source")]),
        ("verify", ["Compact Verification", "Compact 字节码验证"], "kagari-bytecode", [(None, "verify_program"), (None, "verify"), (None, "verify_compact_program")]),
        ("aot", ["AOT Native Build", "AOT 原生离线编译"], "kagari", [(None, "prepare"), ("Aot", "prepare"), (None, "compile_standalone")]),
        ("jit", ["Cranelift JIT Lowering", "Cranelift JIT 编译"], "kagari-codegen-cranelift", [(None, "compile_function"), (None, "compile"), ("CraneliftBackend", "compile")]),
    ]
    call_spines: list[dict] = []
    for sid, label, crate_nm, cands in spine_specs:
        rfid = find_entrypoint(crate_nm, cands)
        if rfid:
            call_spines.append({"id": sid, "label": label, "root": expand_call_tree(rfid, max_depth=4)})

    # Long Functions Radar (top 35 production functions by effective LOC)
    long_functions = sorted(
        (
            {
                "crate": fn["crate"],
                "display": fn["display"],
                "loc": fn["loc"],
                "branches": fn["branches"],
                "vis": fn["vis"],
                "path": fn["path"],
                "line": fn["line"],
            }
            for fn in all_fns.values()
            if fn["loc"] >= 100
        ),
        key=lambda x: (-x["loc"], -x["branches"]),
    )[:35]

    # Cross-Layer Duplicate / Wrapper-Shell Struct Detector (Jaccard similarity of field names across different crates)
    eligible_structs = [
        (tid, t, {f["name"] for f in t["fields"] if not f["name"].isdigit()})
        for tid, t in all_types.items()
        if t["kind"] == "struct"
        and len(t["fields"]) >= 4
        and not t["name"].endswith(("Error", "Options", "Config", "Builder", "Stats", "Metrics"))
    ]
    duplicate_shells: list[dict] = []
    seen_pairs: set[tuple[str, str]] = set()
    n_elig = len(eligible_structs)
    for i in range(n_elig):
        id_a, ta, set_a = eligible_structs[i]
        if len(set_a) < 4:
            continue
        for j in range(i + 1, n_elig):
            id_b, tb, set_b = eligible_structs[j]
            if ta["crate"] == tb["crate"] or len(set_b) < 4:
                continue
            inter = set_a & set_b
            if len(inter) < 3:
                continue
            union = set_a | set_b
            jaccard = len(inter) / len(union)
            overlap_small = len(inter) / min(len(set_a), len(set_b))
            if jaccard >= 0.45 or (len(inter) >= 4 and overlap_small >= 0.6):
                pk = (min(id_a, id_b), max(id_a, id_b))
                if pk in seen_pairs:
                    continue
                seen_pairs.add(pk)
                duplicate_shells.append(
                    {
                        "a": {"id": id_a, "crate": ta["crate"], "name": ta["name"], "fields": len(set_a), "path": ta["path"], "line": ta["line"]},
                        "b": {"id": id_b, "crate": tb["crate"], "name": tb["name"], "fields": len(set_b), "path": tb["path"], "line": tb["line"]},
                        "shared": sorted(inter),
                        "jaccard": round(jaccard * 100),
                    }
                )
    duplicate_shells.sort(key=lambda x: (-len(x["shared"]), -x["jaccard"]))
    duplicate_shells = duplicate_shells[:35]

    # Architecture Git Diff (BASE vs HEAD)
    diff_payload: dict = {
        "hasBase": False,
        "baseRev": base_short,
        "baseDate": base_date,
        "baseSubject": base_subject,
        "commits": commits_between,
        "addedTypes": [],
        "removedTypes": [],
        "changedTypes": [],
        "crateLocDeltas": [],
    }
    if base_rev and base_rev != full_rev:
        base_snap = load_workspace_snapshot(base_rev)
        base_types = base_snap["types"]
        base_loc = base_snap["crateLoc"]
        head_keys = set(all_types.keys())
        base_keys = set(base_types.keys())

        added_types = [
            {
                "id": k,
                "crate": all_types[k]["crate"],
                "stage": all_types[k]["stage"],
                "name": all_types[k]["name"],
                "kind": all_types[k]["kind"],
                "vis": all_types[k]["vis"],
                "fieldCount": len(all_types[k]["fields"]),
                "doc": all_types[k]["doc"],
                "path": all_types[k]["path"],
                "line": all_types[k]["line"],
            }
            for k in sorted(head_keys - base_keys)
        ]
        added_types.sort(key=lambda x: (-x["fieldCount"], x["crate"], x["name"]))

        removed_types = [
            {
                "id": k,
                "crate": base_types[k]["crate"],
                "name": base_types[k]["name"],
                "kind": base_types[k]["kind"],
                "fieldCount": len(base_types[k]["fields"]),
                "path": base_types[k]["path"],
                "line": base_types[k]["line"],
            }
            for k in sorted(base_keys - head_keys)
        ]
        removed_types.sort(key=lambda x: (-x["fieldCount"], x["crate"], x["name"]))

        changed_types = []
        for k in sorted(head_keys & base_keys):
            t = all_types[k]
            b = base_types[k]
            if t["kind"] == "trait":
                continue
            head_f = [f["name"] for f in t["fields"]]
            base_f = b["fields"]
            added_f = [f for f in head_f if f not in base_f]
            removed_f = [f for f in base_f if f not in head_f]
            if added_f or removed_f:
                changed_types.append(
                    {
                        "id": k,
                        "crate": t["crate"],
                        "stage": t["stage"],
                        "name": t["name"],
                        "kind": t["kind"],
                        "beforeCount": len(base_f),
                        "afterCount": len(head_f),
                        "delta": len(head_f) - len(base_f),
                        "addedFields": added_f,
                        "removedFields": removed_f,
                        "doc": t["doc"],
                        "path": t["path"],
                        "line": t["line"],
                    }
                )
        changed_types.sort(key=lambda x: (-abs(x["delta"]), -len(x["addedFields"]), x["crate"], x["name"]))

        loc_deltas = []
        for c in sorted(set(crate_stats.keys()) | set(base_loc.keys())):
            after = crate_stats[c]["prodLoc"] if c in crate_stats else 0
            before = base_loc.get(c, 0)
            delta = after - before
            if delta != 0:
                loc_deltas.append({"crate": c, "before": before, "after": after, "delta": delta})
        loc_deltas.sort(key=lambda x: -abs(x["delta"]))

        diff_payload = {
            "hasBase": True,
            "baseRev": base_short,
            "baseDate": base_date,
            "baseSubject": base_subject,
            "commits": commits_between,
            "addedTypes": added_types[:120],
            "addedTotal": len(added_types),
            "removedTypes": removed_types[:80],
            "removedTotal": len(removed_types),
            "changedTypes": changed_types[:100],
            "changedTotal": len(changed_types),
            "crateLocDeltas": loc_deltas,
        }

    # Zero-external-ref pub types radar
    prod_word_counts: Counter[str] = Counter()
    prod_file_spread: dict[str, set[str]] = defaultdict(set)
    test_word_counts: Counter[str] = Counter()
    ident_pat = re.compile(r"\b[A-Z][A-Za-z0-9_]{2,}\b")
    for path, text in all_prod_clean_by_file.items():
        seen_in_file: set[str] = set()
        for tok in ident_pat.findall(text):
            prod_word_counts[tok] += 1
            seen_in_file.add(tok)
        for tok in seen_in_file:
            prod_file_spread[tok].add(path)
    for text in all_test_clean_by_file.values():
        for tok in ident_pat.findall(text):
            test_word_counts[tok] += 1

    name_def_counts = Counter(d["name"] for d in pub_type_defs_radar)
    zero_external_pub_types: list[dict] = []
    for d in pub_type_defs_radar:
        nm = d["name"]
        if name_def_counts[nm] > 1:
            continue
        if len(prod_file_spread.get(nm, set())) <= 1:
            t_refs = test_word_counts.get(nm, 0)
            p_refs = max(0, prod_word_counts.get(nm, 0) - 1)
            if p_refs <= 2:
                zero_external_pub_types.append({**d, "prodRefs": p_refs, "testRefs": t_refs})
    zero_external_pub_types.sort(key=lambda x: (-x["testRefs"], x["crate"], x["name"]))

    # Crate submodules & unused manifest deps
    edges: list[dict] = []
    unused_manifest_deps: list[dict] = []
    single_consumer_submodules: list[dict] = []
    for pkg_name, stats in crate_stats.items():
        subs = []
        for sub_name, loc in submod_loc[pkg_name].most_common():
            consumers = [
                {"crate": c, "refs": cnt}
                for c, cnt in submod_consumers[pkg_name].get(sub_name, Counter()).most_common()
            ]
            is_pub_mod = sub_name in crate_pub_mods[pkg_name]
            subs.append(
                {
                    "name": sub_name,
                    "prodLoc": loc,
                    "files": submod_files[pkg_name][sub_name],
                    "pubMod": is_pub_mod,
                    "consumers": consumers,
                }
            )
            if (
                is_pub_mod
                and loc >= 350
                and len(consumers) <= 1
                and pkg_name not in ("kagari", "kagari-cli", "kagari-web", "kagari-analyzer", "kagari-bench", "kagari-syntax-fuzz")
            ):
                single_consumer_submodules.append(
                    {
                        "crate": pkg_name,
                        "submodule": sub_name,
                        "prodLoc": loc,
                        "files": submod_files[pkg_name][sub_name],
                        "consumers": consumers,
                    }
                )
        stats["submodules"] = subs

        actual_out = []
        actual_targets: set[str] = set()
        for (src_c, dst_c), sub_counts in sorted(prod_edge_submods.items()):
            if src_c != pkg_name:
                continue
            weight = sum(sub_counts.values())
            actual_targets.add(dst_c)
            top_subs = [s for s, _ in sub_counts.most_common(6)]
            actual_out.append({"to": dst_c, "refs": weight, "submodules": top_subs})
            edges.append({"from": src_c, "to": dst_c, "refs": weight, "submodules": top_subs})
        actual_out.sort(key=lambda x: -x["refs"])
        stats["actualDeps"] = actual_out

        unused = []
        for dep in declared_deps[pkg_name]:
            if dep not in actual_targets and dep not in ("kagari-derive", "kagari-image-data"):
                unused.append(dep)
                unused_manifest_deps.append(
                    {"from": pkg_name, "to": dep, "testRefs": test_edge_hits.get((pkg_name, dep), 0)}
                )
        stats["unusedManifestDeps"] = unused

    single_consumer_submodules.sort(key=lambda x: -x["prodLoc"])
    all_large_files.sort(key=lambda x: -x["loc"])
    all_structs_radar.sort(key=lambda x: (-x["fields"], x["crate"]))
    all_enums_radar.sort(key=lambda x: (-x["variants"], x["crate"]))

    single_impl_traits: list[dict] = []
    seen_tr: set[str] = set()
    for tr in pub_traits:
        if tr["name"] in seen_tr:
            continue
        seen_tr.add(tr["name"])
        impls = trait_impl_counts.get(tr["name"], 0)
        if impls <= 1:
            single_impl_traits.append({**tr, "impls": impls})
    single_impl_traits.sort(key=lambda x: (x["impls"], x["crate"], x["name"]))

    parallel_suffixes = []
    for suf in RADAR_SUFFIXES:
        items = pub_types_by_suffix.get(suf, [])
        if len(items) >= 5:
            by_crate = Counter(it["crate"] for it in items)
            parallel_suffixes.append(
                {
                    "suffix": suf,
                    "count": len(items),
                    "crates": [{"crate": c, "count": cnt} for c, cnt in by_crate.most_common(6)],
                    "samples": items[:18],
                }
            )
    parallel_suffixes.sort(key=lambda x: -x["count"])

    totals = {
        "crates": len(crate_stats),
        "prodFiles": sum(c["prodFiles"] for c in crate_stats.values()),
        "testFiles": sum(c["testFiles"] for c in crate_stats.values()),
        "prodLoc": sum(c["prodLoc"] for c in crate_stats.values()),
        "testLoc": sum(c["testLoc"] for c in crate_stats.values()),
        "unsafeCount": sum(c["unsafeCount"] for c in crate_stats.values()),
        "pubUseCount": sum(c["pubUseCount"] for c in crate_stats.values()),
        "oversizedFiles": sum(1 for f in all_large_files if f["loc"] >= 800),
        "violationFiles": sum(1 for f in all_large_files if f["loc"] > 1200),
        "pubTypes": len(all_types),
        "transforms": len(all_transforms),
        "callSpines": len(call_spines),
    }

    compact_types: dict[str, dict] = {}
    for tid, t in all_types.items():
        flds = t["fields"]
        compact_types[tid] = {
            **t,
            "fieldCount": len(flds),
            "fields": flds[:60],
            "truncatedFields": len(flds) > 60,
        }

    payload = {
        "revision": full_rev,
        "shortRev": short_rev,
        "revDate": rev_date,
        "revSubject": rev_subject,
        "isHead": full_rev == head_rev,
        "totals": totals,
        "pipeline": {
            "stages": pipeline_stages,
            "edges": pipeline_edges,
            "spines": call_spines,
        },
        "types": compact_types,
        "diff": diff_payload,
        "crates": crate_stats,
        "edges": edges,
        "radar": {
            "oversizedFiles": all_large_files[:30],
            "godStructs": all_structs_radar[:30],
            "godEnums": all_enums_radar[:30],
            "godObjects": god_objects[:30],
            "longFunctions": long_functions,
            "duplicateShells": duplicate_shells,
            "singleVariantEnums": single_variant_enums,
            "singleImplTraits": single_impl_traits[:40],
            "singleConsumerSubmodules": single_consumer_submodules,
            "unusedManifestDeps": unused_manifest_deps,
            "parallelSuffixes": parallel_suffixes,
            "zeroExternalPubTypes": zero_external_pub_types[:40],
        },
    }

    out_path = Path(__file__).resolve().parents[1] / "src" / "data.json"
    out_path.write_text(json.dumps(payload, ensure_ascii=False, separators=(",", ":")), encoding="utf-8")
    print(
        f"Extracted {short_rev}: {totals['crates']} crates, {totals['pubTypes']} types, "
        f"{len(pipeline_edges)} transforms, {len(call_spines)} call spines, "
        f"{len(god_objects[:30])} god objects, {len(long_functions)} long fns, {len(duplicate_shells)} dup shells, "
        f"size={out_path.stat().st_size // 1024} KB"
    )


if __name__ == "__main__":
    main()
