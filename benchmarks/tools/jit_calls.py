"""Check the warmed physical call protocol without using timing as an oracle."""
import argparse
import os
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory

import storage_windows

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "benchmarks/tests/fixtures/jit-calls.kgr"
N = 50_003
TOTAL = N * (N + 1) // 2
# Expected checksum, evaluated calls per iteration and outer forwarding calls.
CASES = {
    "direct": (TOTAL, 1, 0),
    "getter": (N, 1, 0),
    "wide": (TOTAL, 1, 1),
    "forwarded": (TOTAL, 1, 2),
    # Joining before forwarding and switching on a backedge use the
    # same two callbacks. Only the first switched call adds the bias.
    "chosen": (TOTAL - 2 * N, 1, 2),
    "switched": (TOTAL - 2 * N + 2, 1, 0),
    "writer": (TOTAL, 1, 0),
    "pairs": (TOTAL - N, 3, 0),
    "storage": (TOTAL - N, 1, 0),
    "sampled": (sum(range(0, N, 2)) - N // 2, 1, 0),
    "tuples": (TOTAL, 3, 0),
    "nested": (TOTAL - N, 1, 0),
    "mixed": (TOTAL - N, 3, 0),
    "scoring": (TOTAL - N, 2, 0),
    "flow": (TOTAL - N, 3, 0),
}


def probe(worker, artifact, name, summaries, regions, *, n, total, observed, expected, limit=None):
    env = dict(os.environ, KAGARI_JIT_METRICS="1")
    if name == "many":
        dump = artifact.with_suffix(".dump")
        env["KAGARI_JIT_DUMP"] = str(dump)
    if limit is None:
        env.pop("KAGARI_JIT_REGION_LIMIT", None)
    else:
        env["KAGARI_JIT_REGION_LIMIT"] = str(limit)
    for key, enabled in (("KAGARI_JIT_NO_SUMMARY", summaries), ("KAGARI_JIT_NO_REGIONS", regions)):
        if enabled:
            env.pop(key, None)
        else:
            env[key] = "1"
    result = subprocess.run(
        [worker, "jit-calls", artifact, name, str(n), str(total)],
        capture_output=True, env=env, text=True,
    )
    # Observation forces the canonical call. The unobserved warmup can grow
    # Scratch. Only the final invocation represents warmed dispatch.
    warm = result.stderr.rpartition("JIT_ENTRIES,")[2]
    entries = re.match(r"outer=(\d+),direct=(\d+),", warm)
    label = f"{artifact.stem}/{name}({n}) summaries={summaries} regions={regions}"
    if limit is not None:
        label += f" limit={limit}"
    call_helpers = [line for line in warm.splitlines() if line.startswith("JIT_HELPER,Call")]
    expected_helpers = []
    outer_calls = 0
    wide_array = name in ("readings", "intervals")
    wide_buffer = name in ("buffered", "latency", "receipts")
    if wide_array or wide_buffer or name in ("flags", "fixed", "niche", "plain", "seating"):
        # Only allocation crosses the Native boundary. At these aligned
        # capacities the entire owner charge is the header plus the tail.
        stride = 9 if wide_array or wide_buffer else (4 if name == "plain" else 1)
        capacity = n // 2 if name in ("intervals", "latency") else n
        owners = 2 if name == "seating" else 1
        if f"JIT_HEAP,objects={owners},bytes={owners * (8 + capacity * stride)}," not in warm:
            raise SystemExit(f"{label} unexpected array storage\n{warm}")
        if name in ("fixed", "niche", "seating"):
            if "JIT_HELPER,ArrayRepeatRef,1" not in warm.splitlines():
                raise SystemExit(f"{label} expected one repeat constructor\n{warm}")
        if not wide_array and name not in ("fixed", "niche"):
            expected_helpers = ["JIT_HELPER,CallNative,1"]
        if wide_array or wide_buffer:
            allocation = "CallNative" if wide_buffer else "ArrayRepeatRef"
            if re.findall(r"^JIT_HELPER,.*$", warm, re.MULTILINE) != [f"JIT_HELPER,{allocation},1"]:
                raise SystemExit(f"{label} expected only the wide tail allocation\n{warm}")
        # These tails exceed the largest existing-slot class. Only the
        # constructor tries the noncollecting callback before its miss.
        if wide_buffer and not re.search(r"^JIT_HEAP,.*leaf=1$", warm, re.MULTILINE):
            raise SystemExit(f"{label} expected one Buffer leaf attempt\n{warm}")
    if name in ("filtered", "push", "update"):
        # Keep the receiver, including ordinary Vec growth and Guard costs.
        owners, helpers = {"filtered": (1, 0), "push": (18, 13), "update": (4, 2)}[name]
        if f"JIT_HEAP,objects={owners}," not in warm:
            raise SystemExit(f"{label} unexpected receiver or element allocation\n{warm}")
        if helpers:
            expected_helpers = [f"JIT_HELPER,CallNative,{helpers}"]
    if name in ("weekly", "snapshots"):
        # Both layouts fit the same page class. The page-opening path
        # can use a helper. Reject one Runtime transfer per iteration.
        op = "MakeArrayRef" if name == "weekly" else "MakeClosure"
        helpers = re.findall(r"^JIT_HELPER,(\w+),(\d+)$", warm, re.MULTILINE)
        if (f"JIT_HEAP,objects={n},bytes={128 * n}," not in warm
                or (name == "snapshots" and f",reserve={n}," not in warm)
                or any(kind != op or int(count) >= n for kind, count in helpers)):
            raise SystemExit(f"{label} unexpected construction work\n{warm}")
    if name == "history":
        if "JIT_HEAP,objects=2,bytes=80," not in warm or "JIT_HELPER," in warm:
            raise SystemExit(f"{label} expected the sample and its sensor only\n{warm}")
    if name == "archive":
        if (f"JIT_HEAP,objects={n + 3},bytes={64 * n + 128}," not in warm
                or re.search(r"^JIT_HELPER,(?!MakeStruct,)", warm, re.MULTILINE)):
            raise SystemExit(f"{label} unexpected per-sample carrier or transfer\n{warm}")
    if name == "cursor":
        # Includes MAX, exhausts the cursor and checks a second empty result.
        # Each successful interface return still needs a managed carrier.
        if (f"JIT_HEAP,objects={n + 6}," not in warm
                or re.search(r"^JIT_HELPER,(Get|Set)StructField", warm, re.MULTILINE)):
            raise SystemExit(f"{label} rematerialized the cursor field\n{warm}")
        outer_calls = n + 3
        expected_helpers = [f"JIT_HELPER,CallInterface,{outer_calls}"]
    if name in ("running", "gaps"):
        # One shared cell and one closure survive the entire loop.
        if ("JIT_HEAP,objects=2,bytes=48," not in warm
                or re.findall(r"^JIT_HELPER,.*$", warm, re.MULTILINE) != ["JIT_HELPER,MakeCellRef,1"]):
            raise SystemExit(f"{label} unexpected cell storage or transfer\n{warm}")
    if name in ("copied", "quotes"):
        if (f"JIT_HEAP,objects={n},bytes={32 * n}," not in warm
                or re.search(r"^JIT_HELPER,(?!Call|MakeClosure,)", warm, re.MULTILINE)):
            raise SystemExit(f"{label} unexpected immutable capture storage\n{warm}")
        if name == "quotes" and regions:
            # Only a failed reservation in the expanded snapshot may
            # replay the factory. Every retry must construct one closure.
            slow = re.search(r"^JIT_SITE,1,9,11,MakeClosure,(\d+)$", warm, re.MULTILINE)
            if slow:
                outer_calls = int(slow[1])
                if not 0 < outer_calls <= n or f"JIT_SITE,1,10,6,CallDirect,{outer_calls}" not in warm.splitlines():
                    raise SystemExit(f"{label} inconsistent factory recovery\n{warm}")
                expected_helpers = [f"JIT_HELPER,CallDirect,{outer_calls}"]
    if name == "catalog":
        # Each query visits the same ordered keys. Only the two arrays
        # survive as heap objects. Every comparison still enters its leaf.
        if not re.search(r"JIT_HEAP,objects=2,.*leaf=28750$", warm, re.MULTILINE):
            raise SystemExit(f"{label} expected 28750 comparisons and two arrays\n{warm}")
    if name == "keys" and n > 0 and regions:
        # A failed reservation may replay only keys -> offset (wire 3,
        # PC 38). Every replay must reach offset's original MakeStruct.
        slow = re.search(r"^JIT_SITE,1,0,16,MakeStruct,(\d+)$", warm, re.MULTILINE)
        if slow:
            outer_calls = int(slow[1])
            site = f"JIT_SITE,1,3,38,CallDirect,{outer_calls}"
            if not 0 < outer_calls <= n // 4 or site not in warm.splitlines():
                raise SystemExit(f"{label} inconsistent factory recovery\n{warm}")
            expected_helpers = [f"JIT_HELPER,CallDirect,{outer_calls}"]
    if (result.returncode or not entries or call_helpers != expected_helpers
            or int(entries[1]) != 1 + outer_calls
            or f"OBSERVED,{1 + observed}" not in result.stdout.splitlines()):
        raise SystemExit(f"{label}\n{result.stdout}\n{result.stderr}")
    if name in ("pairs", "tuples", "nested", "flow", "storage") and "JIT_HEAP,objects=0,bytes=0," not in warm:
        raise SystemExit(f"{label} allocated a wrapper\n{warm}")
    players = {"mixed": 1, "known": 1, "joined": 2, "quote": 0}.get(name)
    if players is not None and f"JIT_HEAP,objects={players}," not in warm:
        raise SystemExit(f"{label} expected only {players} player allocations\n{warm}")
    # A dynamic index retains the physical literal but no element boxes.
    if name == "sampled" and f"JIT_HEAP,objects={n},bytes={32 * n}," not in warm:
        raise SystemExit(f"{label} expected one two-slot array per iteration\n{warm}")
    if name == "positions" and "JIT_HEAP,objects=3," not in warm:
        raise SystemExit(f"{label} materialized a rejected point\n{warm}")
    if name == "keys":
        # Origin, initial receipt and index. Each accepted key is published
        # twice and adds one receipt. Only region expansion can defer keys.
        accepted = max(n, 0) // 4
        keys = accepted if regions else abs(n)
        objects = 3 + accepted + keys
        if f"JIT_HEAP,objects={objects}," not in warm:
            raise SystemExit(f"{label} expected {keys} keys and {objects} total objects\n{warm}")
    actual = int(entries[2])
    if actual != expected or f"PHYSICAL,{actual + 1 + outer_calls}" not in result.stdout.splitlines():
        raise SystemExit(f"{label} expected {expected} private calls\n{result.stdout}\n{warm}")
    if name == "many":
        width = int(artifact.stem.removeprefix("many")) + 2
        if (f"JIT_HEAP,objects=1,bytes={8 * (1 + width)}," not in warm
                or re.findall(r"^JIT_HELPER,.*$", warm, re.MULTILINE) != ["JIT_HELPER,MakeClosure,1"]):
            raise SystemExit(f"{label} unexpected environment\n{warm}")
        check_environment(dump, width)
    print(f"{label} private={actual} outer_calls={outer_calls}")


def modes(worker, artifact, name, n, total, calls, expanded):
    for summaries in (True, False):
        for regions in (True, False):
            expected = expanded if regions else calls
            if name == "getter":
                expected = 0 if summaries else calls
            probe(worker, artifact, name, summaries, regions, n=n, total=total,
                  observed=calls, expected=expected)


def check_environment(dump, width):
    # Dynamic and known calls both increment the private counter. Check
    # that the direct edge survives and cold captures stay off the hot path.
    images = {p: p.read_text() for p in dump.rglob("*.projected")}
    if not any("Direct(" in body and "ClosureInputs {" in body and "Dispatch(" not in body
               for body in images.values()):
        raise SystemExit(f"{width} captures lost the known target")
    [child] = [p for p, body in images.items() if f"param_count: {width + 1}," in body]
    entry, branch, _ = child.with_suffix(".after").read_text().partition("brif ")
    # Context, two borrowed banks, explicit i32. A context load is OK.
    if (not branch or "(i64, i64, i64, i32)" not in entry.splitlines()[0]
            or entry.count(" = load.") > 1):
        raise SystemExit(f"{width} captures copied before the first branch")


def capture_source(count, name="many"):
    fresh = name == "snapshots"
    bindings = "\n".join(f"val v{i} = n + {i};" for i in range(count))
    uses = " ".join(f"r += v{i};" for i in range(count))
    # Give the same closure a lifetime of one loop or one iteration.
    value = "i" if fresh else "n"
    create = f"""
    val option = Some({value} as i64);
    {bindings}
    val calc = |i: i32| {{
        if i < 0 {{
            var r = 0;
            {uses}
            r
        }} else {{
            match option {{ Some(x) => x as i32, None => 0, }}
        }}
    }};
"""
    before = "" if fresh else create
    if name == "forward":
        before += """    relay(calc, n)
}

fn relay(calc: fn(i32) -> i32, n: i32) -> i32 {
"""
    return f"""use core::option::{{Option, Some, None}};

pub fn {name}(n: i32) -> i32 {{
    {before}
    var i = 0;
    var sum = 0;
    while i < n {{
        {create if fresh else ""}
        sum += calc(i);
        i += 1;
    }}
    sum
}}

fn main() -> i32 {{ {name}(100) }}
"""


def dynamic_source(count, route):
    # Every caller supplies a different constructor to the same formal.
    # A factory also hides the selected constructor from region expansion.
    loop = """use core::cmp::PartialOrd;
fn walk(n: i32, f: fn(i32) -> i32) -> i32 {
    var i = 0;
    var total = 0;
    while i < n {
        total += f(i);
        i += 1;
    }
    total
}
"""
    others = "".join(
        f"pub fn extra{k}(n: i32) -> i32 {{ walk(n, |i| i - {k}) }}\n"
        for k in range(1, count)
    )
    body = """fn apply(n: i32, x: i32) -> i32 { walk(n, |i| i + x) }
pub fn run(n: i32) -> i32 { apply(n, 1) }
"""
    if route == "factory":
        body = """fn getter(x: i32) -> fn(i32) -> i32 { |i| i + x }
pub fn run(n: i32) -> i32 { walk(n, getter(1)) }
"""
    return loop + (body + others if route == "early" else others + body)


def pressure_source(width):
    # The same six checked operations straddle the old 32-definition
    # budget at 26/27 parameters. Keep the last two operands live.
    params = ", ".join(f"x{i}: i32" for i in range(width))
    args = ", ".join(str(i) for i in range(1, width))
    return f"""use core::cmp::PartialOrd;

fn step({params}) -> i32 {{
    x0 + x7 - x6 + x{width - 1} - x{width - 2} + x3 - x4
}}

fn increment(i: i32) -> i32 {{ i + 1 }}

pub fn run(n: i32) -> i32 {{
    var i = 0;
    var total = 0;
    while i < n {{
        total += step(i, {args});
        i += 1;
    }}
    total
}}

pub fn cold(n: i32) -> i32 {{
    if n < 0 {{ return step(n, {args}); }}
    var i = 0;
    var total = 0;
    while i < n {{
        total += increment(i);
        i += 1;
    }}
    total
}}
"""


def compile_source(worker, path, directory):
    artifact = directory / path.with_suffix(".kbc").name
    subprocess.run([worker, "jit-calls", "compile", path, artifact], check=True)
    return artifact


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("worker", type=Path, help="kagari-bench built with jit-dump")
    worker = parser.parse_args().worker.resolve()
    with TemporaryDirectory(dir=ROOT / "target") as directory:
        base = Path(directory)
        artifact = compile_source(worker, SOURCE, base)
        for name, (total, per_item, wrappers) in CASES.items():
            calls = per_item * N + wrappers
            if name == "flow":
                # Odd iterations also dispatch FromResidual.
                calls += N // 2
            # The forwarding chain retains both outer calls. The writer
            # and scoring method retain a physical call each iteration.
            expanded = {"forwarded": 2, "chosen": 2, "writer": N, "scoring": N}.get(name, 0)
            modes(worker, artifact, name, N, total, calls, expanded)

        # Projection is a MIR decision. Check the result on stripped
        # programs without either native substitution mechanism.
        components = compile_source(
            worker, ROOT / "crates/kagari-compiler/tests/fixtures/private-components.kgr", base)
        shipping = compile_source(worker, SOURCE.with_name("jit-shipping.kgr"), base)
        for product, name, total in (
            (components, "known", N),
            (components, "joined", 275_024),
            (shipping, "quote", 36_945_455),
        ):
            probe(worker, product, name, False, False, n=N, total=total, observed=0, expected=0)

        # Eight corner heights precede seven interpolations per sample.
        # At 128 the loop must displace three one-time initializers.
        terrain = compile_source(worker, SOURCE.with_name("jit-terrain.kgr"), base)
        calls = 8 + 7 * N
        modes(worker, terrain, "run", N, 5_096_623, calls, 0)
        probe(worker, terrain, "run", True, True, n=N, total=5_096_623,
              observed=calls, expected=3, limit=128)

        elements = compile_source(worker, SOURCE.with_name("jit-flags.kgr"), base)
        for n in (1_000, 10_000):
            probe(worker, elements, "flags", True, True, n=n, total=n, observed=0, expected=0)
            probe(worker, elements, "fixed", True, True, n=n, total=n, observed=0, expected=0)
        probe(worker, elements, "flags", False, False, n=n, total=n, observed=0, expected=0)
        probe(worker, elements, "fixed", False, False, n=n, total=n, observed=0, expected=0)
        probe(worker, elements, "plain", True, True, n=n, total=n * (n - 1) // 2,
              observed=0, expected=0)

        nested = compile_source(worker, SOURCE.with_name("jit-niche.kgr"), base)
        for enabled in (True, False):
            probe(worker, nested, "niche", enabled, enabled,
                  n=10_000, total=20_000, observed=0, expected=0)
            probe(worker, nested, "catalog", enabled, enabled,
                  n=10_000, total=40_000, observed=0, expected=0)

        readings = compile_source(worker, SOURCE.with_name("jit-readings.kgr"), base)
        for name in ("readings", "intervals", "buffered", "latency", "receipts"):
            total = 49_995_000 if name == "buffered" else 25_000_000
            for enabled in (True, False):
                probe(worker, readings, name, enabled, enabled,
                      n=10_000, total=total, observed=0, expected=0)

        weekly = sum(i + i % 7 for i in range(10_000) if i % 7 not in (2, 5))
        probe(worker, readings, "weekly", True, True, n=10_000,
              total=weekly, observed=0, expected=0)
        for count in (10, 11):
            path = base / f"snapshots{count}.kgr"
            path.write_text(capture_source(count, "snapshots"))
            artifact = compile_source(worker, path, base)
            probe(worker, artifact, "snapshots", False, False, n=10_000,
                  total=49_995_000, observed=10_000, expected=10_000)

        # Saturate dispatch predictions at the formal. The actual argument
        # still supplies one exact body even above twelve input words.
        path = base / "forward.kgr"
        path.write_text(capture_source(11, "forward") + "".join(
            f"pub fn extra{i}(n: i32) -> i32 {{ relay(|x| x + {i}, n) }}\n" for i in range(10)
        ))
        forwarded = compile_source(worker, path, base)
        probe(worker, forwarded, "forward", True, True, n=100, total=10_000,
              observed=101, expected=0)
        history = compile_source(worker, SOURCE.with_name("jit-history.kgr"), base)
        probe(worker, history, "archive", True, True, n=10_000,
              total=49_995_000, observed=0, expected=0)
        for enabled in (True, False):
            probe(worker, history, "history", enabled, enabled, n=10_000,
                  total=49_995_000, observed=10_000, expected=0 if enabled else 10_000)
            probe(worker, history, "cursor", enabled, enabled, n=10_000,
                  total=50_005_000, observed=20_007, expected=4 if enabled else 10_004)
        captures = compile_source(worker, SOURCE.with_name("jit-capture.kgr"), base)
        for enabled in (True, False):
            for name, calls in (("copied", 10_000), ("quotes", 20_000)):
                probe(worker, captures, name, enabled, enabled, n=10_000,
                      total=49_995_000, observed=calls, expected=0 if enabled else calls)
        for count in (253, 254):
            path = base / f"many{count}.kgr"
            path.write_text(capture_source(count))
            many = compile_source(worker, path, base)
            probe(worker, many, "many", False, False, n=100, total=10_000,
                  observed=100, expected=100)

        cell = compile_source(worker, SOURCE.with_name("jit-cell.kgr"), base)
        for enabled in (True, False):
            for name, total, factory in (("running", 49_995_000, 0), ("gaps", 169_983, 1)):
                calls = 10_000 + factory
                probe(worker, cell, name, enabled, enabled, n=10_000,
                      total=total, observed=calls, expected=factory if enabled else calls)

        receiver = compile_source(worker, SOURCE.with_name("jit-receiver.kgr"), base)
        for name, observed, expanded in (
            ("filtered", 10_000, 0), ("push", 50_032, 46), ("update", 50_002, 1),
        ):
            for enabled in (True, False):
                probe(worker, receiver, name, enabled, enabled, n=10_000,
                      total=49_995_000, observed=observed,
                      expected=expanded if enabled else observed)

        # Per row, 19 checks of the left seat, 9 of its neighbour and
        # 16 against the original reservation list after the trial.
        seats = compile_source(worker, SOURCE.with_name("jit-seating.kgr"), base)
        for enabled in (True, False):
            probe(worker, seats, "seating", enabled, enabled, n=10_000, total=8_000,
                  observed=44 * 500, expected=0 if enabled else 44 * 500)

        # Every sample evaluates the predicate. The framed consumer only
        # needs to run on success when its factory can defer materialization.
        keys = compile_source(worker, SOURCE.with_name("jit-keys.kgr"), base)
        modes(worker, keys, "keys", N, N // 4, 3 * N, N + N // 4)
        # Negative input masks out the second coordinate for the same
        # number of samples. No candidate can reach the first publication.
        probe(worker, keys, "keys", True, True, n=-N, total=0, observed=3 * N, expected=N)

        # A single predicate receives scalar-only factories on opposite
        # parameters. No call order can give both sites the same parameter.
        positions = compile_source(
            worker, ROOT / "crates/kagari/tests/fixtures/embedding/jit/key-positions.kgr", base)
        probe(worker, positions, "positions", True, True, n=N, total=N,
              observed=6 * N, expected=2 * N)

        for count, route in ((8, "early"), (9, "early"), (90, "late"), (9, "factory")):
            source = base / f"{route}{count}.kgr"
            source.write_text(dynamic_source(count, route), encoding="utf-8")
            artifact = compile_source(worker, source, base)
            modes(worker, artifact, "run", N, TOTAL, N + 2, N + 1 if route == "factory" else 1)

        for width in (26, 27):
            source = base / f"pressure{width}.kgr"
            source.write_text(pressure_source(width), encoding="utf-8")
            artifact = compile_source(worker, source, base)
            modes(worker, artifact, "run", N, TOTAL, N, 0)
            modes(worker, artifact, "cold", N, TOTAL, N, 0)
            modes(worker, artifact, "cold", -1, 0, 1, 0)

            # Original Storage boundary. No leaf takes the wide arm.
            source = base / f"storage{width}.kgr"
            source.write_text(storage_windows.source(width, False, True), encoding="utf-8")
            modes(worker, compile_source(worker, source, base), "run", 1, 1, 9560, 5462)


if __name__ == "__main__":
    main()
