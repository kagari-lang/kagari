"""Sample only the benchmark's main thread, using local PDBs and no ETW privileges."""
import argparse
from collections import Counter
import ctypes as c
from ctypes import wintypes as w
from datetime import datetime, timezone
import json
from pathlib import Path
import random
import hashlib
import os
import platform
import shutil
import subprocess
import threading
import time

from benchmark_lua import machine
from benchmark_results import FORMS, MICRO_CASES, ORIGINAL

if os.name != "nt" or c.sizeof(c.c_void_p) != 8 or platform.machine().lower() not in {"amd64", "x86_64"}:
    raise SystemExit("This sampler requires 64-bit Python on x64 Windows.")

K = c.WinDLL("kernel32", use_last_error=True)
D = c.WinDLL("dbghelp", use_last_error=True)
K.OpenProcess.argtypes = [w.DWORD, w.BOOL, w.DWORD]
K.OpenProcess.restype = w.HANDLE
K.K32EnumProcessModules.argtypes = [w.HANDLE, c.POINTER(w.HMODULE), w.DWORD, w.LPDWORD]
K.K32EnumProcessModules.restype = w.BOOL
K.OpenThread.argtypes = [w.DWORD, w.BOOL, w.DWORD]
K.OpenThread.restype = w.HANDLE
K.CreateToolhelp32Snapshot.argtypes = [w.DWORD, w.DWORD]
K.CreateToolhelp32Snapshot.restype = w.HANDLE
K.SuspendThread.argtypes = [w.HANDLE]
K.SuspendThread.restype = w.DWORD
K.ResumeThread.argtypes = [w.HANDLE]
K.ResumeThread.restype = w.DWORD
K.GetThreadContext.argtypes = [w.HANDLE, c.c_void_p]
K.GetThreadContext.restype = w.BOOL
K.CloseHandle.argtypes = [w.HANDLE]
K.QueryThreadCycleTime.argtypes = [w.HANDLE, c.POINTER(c.c_uint64)]
K.QueryThreadCycleTime.restype = w.BOOL
D.SymSetOptions.argtypes = [w.DWORD]
D.SymInitializeW.argtypes = [w.HANDLE, w.LPCWSTR, w.BOOL]
D.SymInitializeW.restype = w.BOOL
D.SymCleanup.argtypes = [w.HANDLE]

class ThreadEntry(c.Structure):
    _fields_ = [("size", w.DWORD), ("usage", w.DWORD), ("tid", w.DWORD),
                ("pid", w.DWORD), ("base_priority", w.LONG), ("delta", w.LONG),
                ("flags", w.DWORD)]

K.Thread32First.argtypes = [w.HANDLE, c.POINTER(ThreadEntry)]
K.Thread32Next.argtypes = [w.HANDLE, c.POINTER(ThreadEntry)]

class Symbol(c.Structure):
    _fields_ = [("SizeOfStruct", w.ULONG), ("TypeIndex", w.ULONG),
                ("Reserved", c.c_uint64 * 2), ("Index", w.ULONG), ("Size", w.ULONG),
                ("ModBase", c.c_uint64), ("Flags", w.ULONG), ("Value", c.c_uint64),
                ("Address", c.c_uint64), ("Register", w.ULONG), ("Scope", w.ULONG),
                ("Tag", w.ULONG), ("NameLen", w.ULONG), ("MaxNameLen", w.ULONG),
                ("Name", c.c_wchar * 1)]

class Line(c.Structure):
    _fields_ = [("SizeOfStruct", w.DWORD), ("Key", c.c_void_p), ("LineNumber", w.DWORD),
                ("FileName", w.LPWSTR), ("Address", c.c_uint64)]

D.SymFromAddrW.argtypes = [w.HANDLE, c.c_uint64, c.POINTER(c.c_uint64), c.POINTER(Symbol)]
D.SymFromAddrW.restype = w.BOOL
D.SymGetLineFromAddrW64.argtypes = [w.HANDLE, c.c_uint64, w.LPDWORD, c.POINTER(Line)]
D.SymGetLineFromAddrW64.restype = w.BOOL
D.SymAddrIncludeInlineTrace.argtypes = [w.HANDLE, c.c_uint64]
D.SymAddrIncludeInlineTrace.restype = w.DWORD
D.SymQueryInlineTrace.argtypes = [w.HANDLE, c.c_uint64, w.DWORD, c.c_uint64, c.c_uint64,
                                  w.LPDWORD, w.LPDWORD]
D.SymQueryInlineTrace.restype = w.BOOL
D.SymFromInlineContextW.argtypes = [w.HANDLE, c.c_uint64, w.ULONG, c.POINTER(c.c_uint64), c.POINTER(Symbol)]
D.SymFromInlineContextW.restype = w.BOOL
D.SymGetLineFromInlineContextW.argtypes = [w.HANDLE, c.c_uint64, w.ULONG, c.c_uint64,
                                           w.LPDWORD, c.POINTER(Line)]
D.SymGetLineFromInlineContextW.restype = w.BOOL

class RuntimeFunction(c.Structure):
    _fields_ = [("begin", w.DWORD), ("end", w.DWORD), ("unwind", w.DWORD)]

D.SymFunctionTableAccess64.argtypes = [w.HANDLE, c.c_uint64]
D.SymFunctionTableAccess64.restype = c.POINTER(RuntimeFunction)
D.SymGetModuleBase64.argtypes = [w.HANDLE, c.c_uint64]
D.SymGetModuleBase64.restype = c.c_uint64

def threads(pid):
    snapshot = K.CreateToolhelp32Snapshot(4, 0)
    entry = ThreadEntry()
    entry.size = c.sizeof(entry)
    result = []
    try:
        valid = K.Thread32First(snapshot, c.byref(entry))
        while valid:
            if entry.pid == pid:
                result.append(entry.tid)
            valid = K.Thread32Next(snapshot, c.byref(entry))
    finally:
        K.CloseHandle(snapshot)
    return result

def lookup_symbol(handle, address, context=None):
    buffer = c.create_string_buffer(c.sizeof(Symbol) + 2048 * c.sizeof(c.c_wchar))
    value = c.cast(buffer, c.POINTER(Symbol))
    value.contents.SizeOfStruct = c.sizeof(Symbol)
    value.contents.MaxNameLen = 2048
    displacement = c.c_uint64()
    if context is None:
        found = D.SymFromAddrW(handle, address, c.byref(displacement), value)
    else:
        found = D.SymFromInlineContextW(handle, address, context, c.byref(displacement), value)
    if not found:
        return None
    info = value.contents
    name = c.wstring_at(c.addressof(buffer) + Symbol.Name.offset, info.NameLen)
    return name, info.Address, info.Size, displacement.value


def source_line(handle, address, module, context=None):
    line = Line()
    line.SizeOfStruct = c.sizeof(Line)
    displacement = w.DWORD()
    if context is None:
        found = D.SymGetLineFromAddrW64(handle, address, c.byref(displacement), c.byref(line))
    else:
        found = D.SymGetLineFromInlineContextW(handle, address, context, module,
                                               c.byref(displacement), c.byref(line))
    if not found or not line.FileName or not line.LineNumber:
        return None
    # DbgHelp owns the returned filename only until the next call.
    return {"file": line.FileName, "line": line.LineNumber}


def inline_frames(handle, address, module):
    depth = D.SymAddrIncludeInlineTrace(handle, address)
    context, index = w.DWORD(), w.DWORD()
    if not depth or not D.SymQueryInlineTrace(handle, address, 0, address, address,
                                              c.byref(context), c.byref(index)):
        return []
    frames = []
    for current in range(context.value, context.value + depth):
        info = lookup_symbol(handle, address, current)
        frames.append({"symbol": info[0] if info else None,
                       "source": source_line(handle, address, module, current)})
    return frames


def symbol(handle, address):
    module = D.SymGetModuleBase64(handle, address)
    entry = D.SymFunctionTableAccess64(handle, address)
    begin, end = (module + entry.contents.begin, module + entry.contents.end) if entry else (None, None)
    result = {"symbol": "unresolved", "displacement": None,
              "module_base": hex(module), "function_begin": hex(begin) if begin else None,
              "function_end": hex(end) if end else None, "range_verified": False,
              "source": None, "inline_frames": []}
    info = lookup_symbol(handle, address)
    if info:
        name, start, size, displacement = info
        # Public-only release PDBs can return a preceding symbol from a different
        # function. A successful lookup alone is not attribution evidence. Accept
        # an explicit size or a matching x64 unwind start; retain rejected names
        # only as diagnostic candidates. Leaf functions may have no unwind entry.
        verified = (size > 0 and start <= address < start + size
                    and (begin is None or begin <= start < end)) or (
                        begin == start and begin <= address < end)
        result.update(candidate_symbol=name, symbol_address=hex(start),
                      symbol_size=size, displacement=displacement,
                      range_verified=verified)
        if verified:
            result.update(symbol=name, source=source_line(handle, address, module),
                          inline_frames=inline_frames(handle, address, module))
    return result


def complete_inlines(exe, image_base, addresses, symbolizer):
    # Windows DbgHelp can return zero inline depth even when the same PDB
    # contains inline sites. Only query verified RIPs from this exact image.
    pending = {int(row["pc"], 16) - image_base: row for row in addresses
               if row["range_verified"] and not row["inline_frames"]
               and int(row["module_base"], 16) == image_base}
    if not pending:
        return 0
    result = subprocess.run(
        [symbolizer, "--relative-address", "--inlines", "--output-style=JSON", f"--obj={exe}"],
        input="".join(f"{rva:#x}\n" for rva in pending), encoding="utf-8",
        capture_output=True, check=True, timeout=60,
    )
    updates = []
    for line in result.stdout.splitlines():
        record = json.loads(line)
        row = pending.pop(int(record["Address"], 16))
        frames = record.get("Symbol", [])
        if len(frames) < 2:
            continue
        # Demanglers can spell the same function differently. Require either
        # its name or the outer call site to corroborate DbgHelp's result.
        outer = frames[-1]
        if (outer["FunctionName"] != row["symbol"] and
                row["source"] != {"file": outer["FileName"], "line": outer["Line"]}):
            continue
        chain = []
        for frame in frames[:-1]:
            location = None
            if frame["FileName"] and frame["Line"]:
                location = {"file": frame["FileName"], "line": frame["Line"]}
            chain.append({"symbol": frame["FunctionName"], "source": location})
        updates.append((row, chain))
    if pending:
        raise ValueError("Incomplete llvm-symbolizer address output")
    for row, chain in updates:
        row.update(inline_frames=chain, inline_provider="llvm-symbolizer")
    return sum(row["count"] for row, _ in updates)


def hotspots(addresses):
    functions, lines, inlines = Counter(), Counter(), Counter()
    total = missing = 0
    for row in addresses:
        count = row["count"]
        total += count
        functions[row["symbol"]] += count
        source = row["source"]
        if source:
            lines[(source["file"], source["line"])] += count
        else:
            missing += count
        # DbgHelp returns the innermost context first. Ancestors are retained
        # per address, but must not count as additional instruction samples.
        if row["inline_frames"]:
            leaf = row["inline_frames"][0]
            location = leaf["source"] or {}
            inlines[(leaf["symbol"], location.get("file"), location.get("line"))] += count
    if not total:
        raise RuntimeError("No samples collected")
    return {
        "samples": total,
        "unresolved_fraction": functions["unresolved"] / total,
        "missing_source_fraction": missing / total,
        "symbols": functions.most_common(),
        "source_lines": [{"file": path, "line": line, "count": count}
                         for (path, line), count in lines.most_common()],
        "inline_leaves": [{"symbol": name, "file": path, "line": line, "count": count}
                          for (name, path, line), count in inlines.most_common()],
    }


def print_hotspots(report):
    total = report["samples"]
    print(f"{total} samples; unresolved functions {report['unresolved_fraction']:.2%}; "
          f"missing source {report['missing_source_fraction']:.2%}")
    print("Physical functions:")
    for name, count in report["symbols"][:25]:
        print(f"{count / total:7.2%} {count:5d} {name}")
    for title, key in [("Physical source lines", "source_lines"), ("Innermost inlines", "inline_leaves")]:
        if report[key]:
            print(f"{title}:")
        for row in report[key][:15]:
            count = row["count"]
            location = f"{row['file']}:{row['line']}" if row["file"] else "?:?"
            print(f"{count / total:7.2%} {count:5d} {location} {row.get('symbol') or ''}".rstrip())


def sample(workload, exe, output, suite_flag, symbolizer):
    output = output / workload
    output.mkdir()
    lines = []
    with (output / "stderr.log").open("w") as error_log:
        arguments = [str(exe), "--interpreter-only", f"--profile={workload}"]
        if suite_flag:
            arguments.append(suite_flag)
        process = subprocess.Popen(arguments, stdout=subprocess.PIPE,
                                   stderr=error_log, text=True, bufsize=1)
        try:
            for line in process.stdout:
                lines.append(line.rstrip())
                if line.startswith("PROFILE_READY,"):
                    break
            else:
                raise RuntimeError("No sampling window")
            done = threading.Event()
            def read_output():
                for line in process.stdout:
                    lines.append(line.rstrip())
                    if line.startswith("PROFILE_DONE,"):
                        done.set()
                done.set()
            reader = threading.Thread(target=read_output, daemon=True)
            reader.start()
            tids = threads(process.pid)
            cycles = {}
            for tid in tids:
                candidate = K.OpenThread(0x40, False, tid)
                try:
                    value = c.c_uint64()
                    if not candidate or not K.QueryThreadCycleTime(candidate, c.byref(value)):
                        raise c.WinError(c.get_last_error())
                    cycles[tid] = value.value
                finally:
                    if candidate:
                        K.CloseHandle(candidate)
            target_tid = max(cycles, key=cycles.get)
            handle = K.OpenProcess(0x400 | 0x10, False, process.pid)
            thread = K.OpenThread(0x2 | 0x8 | 0x40, False, target_tid)
            initialized = False
            try:
                if not handle or not thread:
                    raise c.WinError(c.get_last_error())
                image = w.HMODULE()
                if not K.K32EnumProcessModules(handle, c.byref(image), c.sizeof(image), c.byref(w.DWORD())):
                    raise c.WinError(c.get_last_error())
                # UNDNAME | DEFERRED_LOADS | LOAD_LINES | FAIL_CRITICAL_ERRORS | SECURE
                D.SymSetOptions(0x2 | 0x4 | 0x10 | 0x200 | 0x40000)
                if not D.SymInitializeW(handle, str(exe.parent), True):
                    raise c.WinError(c.get_last_error())
                initialized = True
                # AMD64 CONTEXT is 16-byte aligned; RIP is at offset 248 and
                # ContextFlags at 48. Extra buffer space covers the complete context.
                buffer = c.create_string_buffer(4096 + 16)
                context = (c.addressof(buffer) + 15) & ~15
                c.c_uint32.from_address(context + 48).value = 0x100003
                addresses = Counter()
                errors = 0
                randomizer = random.Random(0x4B4752)
                started = time.perf_counter()
                while not done.is_set() and process.poll() is None:
                    suspended = K.SuspendThread(thread)
                    if suspended == 0xFFFFFFFF:
                        errors += 1
                        break
                    try:
                        if K.GetThreadContext(thread, context):
                            addresses[c.c_uint64.from_address(context + 248).value] += 1
                        else:
                            errors += 1
                    finally:
                        if K.ResumeThread(thread) == 0xFFFFFFFF:
                            raise c.WinError(c.get_last_error())
                    time.sleep(randomizer.uniform(0.0015, 0.0025))
                duration = time.perf_counter() - started
                resolved = [{"pc": hex(address), "count": count, **symbol(handle, address)}
                            for address, count in addresses.items()]
                completed, warning = 0, None
                if symbolizer:
                    try:
                        completed = complete_inlines(exe, image.value, resolved, symbolizer)
                    except (OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError) as error:
                        warning = f"llvm-symbolizer failed; using DbgHelp only: {error}"
                        print(warning)
                report = {"workload": workload, "pid": process.pid, "thread": target_tid,
                          "symbolizer_warning": warning,
                          "image_base": hex(image.value), "llvm_inline_samples": completed,
                          "initial_thread_cycles": cycles,
                          "sample_wall_seconds": duration,
                          "errors": errors, "interval_seconds": [0.0015, 0.0025],
                          "method": "jittered main-thread RIP samples; local PDB size/unwind checks; inline contexts, not call stacks",
                          "addresses": resolved, **hotspots(resolved)}
                (output / "samples.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
                print_hotspots(report)
            finally:
                if initialized:
                    D.SymCleanup(handle)
                if thread:
                    K.CloseHandle(thread)
                if handle:
                    K.CloseHandle(handle)
            process.wait(timeout=30)
            reader.join(timeout=5)
            if process.returncode:
                raise subprocess.CalledProcessError(process.returncode, arguments)
            (output / "execution.log").write_text("\n".join(lines) + "\n", encoding="utf-8")
            for line in lines:
                if line.startswith(("PROFILE_DONE", "PROFILE_LAYOUT", "INSTRUCTION", "LUA_INSTRUCTION")):
                    print(line)
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=10)

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("workloads", nargs="+", choices=sorted(set(ORIGINAL + FORMS + tuple(MICRO_CASES))))
    suites = parser.add_mutually_exclusive_group()
    suites.add_argument("--source-forms", action="store_true", help="Sample the source-form matrix")
    suites.add_argument("--micro-ops", action="store_true", help="Sample selected micro-operation cases")
    parser.add_argument("--executable", type=Path, help="Sample an existing binary without rebuilding")
    parser.add_argument("--pdb", type=Path, help="Matching local PDB for --executable")
    args = parser.parse_args()
    if bool(args.executable) != bool(args.pdb):
        parser.error("saved sampling requires both --executable and --pdb")
    if len(set(args.workloads)) != len(args.workloads):
        parser.error("select each workload once")
    if args.micro_ops:
        cases, suite_flag = MICRO_CASES, "--micro-ops"
    elif args.source_forms:
        cases, suite_flag = FORMS, "--source-forms"
    else:
        cases, suite_flag = ORIGINAL, None
    if any(name not in cases for name in args.workloads):
        parser.error("selected workload is not in this matrix")
    root = Path(__file__).resolve().parents[1]
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    output = root / "target/lua-comparison/profile" / f"windows-{stamp}"
    output.mkdir(parents=True)
    binary = output / "symbol-bin"
    binary.mkdir()
    elapsed = 0
    if args.executable:
        executable, pdb = args.executable.resolve(), args.pdb.resolve()
        if not executable.is_file() or not pdb.is_file():
            parser.error("saved executable or PDB does not exist")
    else:
        started = time.perf_counter()
        with (output / "symbol-build.log").open("w") as log:
            subprocess.run(["cargo", "build", "--profile", "profiling", "--locked", "-p", "kagari-lua-benchmark"], cwd=root, stdout=log, stderr=subprocess.STDOUT, check=True)
        elapsed = time.perf_counter() - started
        executable = root / "target/profiling/kagari-lua-benchmark.exe"
        pdb = root / "target/profiling/kagari_lua_benchmark.pdb"
    shutil.copy2(executable, binary / "kagari-lua-benchmark.exe")
    shutil.copy2(pdb, binary / "kagari_lua_benchmark.pdb")
    symbolizer = shutil.which("llvm-symbolizer")
    print(f"Inline symbols: DbgHelp + {symbolizer}" if symbolizer else "Inline symbols: DbgHelp only (coverage may be limited)")
    metadata = {
            "llvm_symbolizer": symbolizer,
            "build_seconds": elapsed,
            "profile": "supplied executable and PDB" if args.executable else "profiling (release + debug=2)",
            "source_executable": str(executable), "source_pdb": str(pdb),
            "source_forms": args.source_forms, "micro_ops": args.micro_ops,
            "workloads": args.workloads,
            "rustc": subprocess.check_output(["rustc", "-Vv"], text=True),
            "cargo": subprocess.check_output(["cargo", "-V"], text=True),
            "machine": machine(),
            "revision": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip(),
            "git_status": subprocess.check_output(["git", "status", "--short"], cwd=root, text=True).strip(),
            "features": "unknown" if args.executable else "kagari source,jit,stdlib,aot-build; mlua lua54,vendored",
            "parallelism": "Cargo default; one target thread; workload processes sequential",
            "cache": "reuse build products; fresh process and runtime per workload; three warmups",
            "environment": {key: os.environ[key] for key in (
                "CARGO_BUILD_JOBS", "CARGO_TARGET_DIR", "CARGO_PROFILE_PROFILING_DEBUG",
                "RUSTFLAGS", "CFLAGS", "CC"
            ) if key in os.environ},
            "driver_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
            "lock_sha256": hashlib.sha256((root / "Cargo.lock").read_bytes()).hexdigest(),
            "source_sha256": {
                path.relative_to(root).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
                for path in sorted((root / "benchmarks/lua-comparison").rglob("*"))
                if path.is_file() and path.suffix in {".rs", ".lua", ".kgr", ".toml"}
            },
            "binary_sha256": hashlib.sha256((binary / "kagari-lua-benchmark.exe").read_bytes()).hexdigest(),
            "pdb_sha256": hashlib.sha256((binary / "kagari_lua_benchmark.pdb").read_bytes()).hexdigest(),
        }
    (output / "metadata.json").write_text(json.dumps(metadata, indent=2), encoding="utf-8")
    print(f"Output: {output}", flush=True)
    for workload in args.workloads:
        print(f"Sampling {workload}", flush=True)
        sample(workload, binary / "kagari-lua-benchmark.exe", output, suite_flag, symbolizer)


if __name__ == "__main__":
    main()
