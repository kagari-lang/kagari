"""LA00 Windows x64 machine controls. Inspect generated files without loading them."""

import argparse
from pathlib import Path
import re
import subprocess
import tempfile
import time


ROOT = Path(__file__).resolve().parents[1]
MAJOR = "23"
SEMVER_RE = re.compile(rf"^{MAJOR}\.[0-9]+\.[0-9]+$")
TRIPLE = "x86_64-pc-windows-msvc"
LAYOUT = "e-m:w-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128"


def controls() -> dict[str, str]:
    # Volatile outputs force every input to survive the call. Reducing
    # them to a sum would let O2 keep just one partial result live.
    loads = "\n".join(f"  %v{i} = load volatile i64, ptr %in" for i in range(32))
    stores = "\n".join(f"  store volatile i64 %v{i}, ptr %out" for i in range(32))
    return {
        "leaf": """  %x = load i64, ptr %in
  %y = add i64 %x, 34""",
        "outgoing": """  %fp = load ptr, ptr %c
  %x = load i64, ptr %in
  %y = call i64 %fp(i64 %x, i64 %x, i64 %x, i64 %x, i64 %x, i64 %x)""",
        "spill": f"""  %fp = load ptr, ptr %c
{loads}
  %y = call i64 %fp()
{stores}""",
        "large": """  %fp = load ptr, ptr %c
  %a = alloca [8192 x i8], align 16
  %y = call i64 %fp(ptr %a)""",
    }


def run(*args: Path | str) -> str:
    return subprocess.run(args, text=True, check=True, stdout=subprocess.PIPE).stdout


def capture(pattern: str, text: str) -> str:
    matches = re.findall(pattern, text, re.MULTILINE)
    if len(matches) != 1:
        raise ValueError(f"expected one {pattern!r}, got {matches!r}")
    return matches[0]


def machine_code(text: str) -> bytes:
    # Each inspected extent has exactly one final return.
    chunks = re.findall(r"^\s*[0-9a-f]+: ((?:[0-9a-f]{2} )+).*", text, re.MULTILINE)
    code = bytes.fromhex("".join(chunks))
    assert code.endswith(b"\xc3") and text.count("retq") == 1
    return code


def stack_size(remarks: str, name: str) -> int:
    # LLVM emits a tagged YAML document per remark. Only consume the
    # simple scalar fields in the StackSize record for this control.
    records = [
        record for record in re.split(r"(?m)^---", remarks)
        if re.search(r"(?m)^Name:[ \t]+StackSize\s*$", record)
        and capture(r"^Pass:[ \t]+(\S+)$", record) == "prolog-epilog"
    ]
    if len(records) != 1 or capture(r"^Function:[ \t]+(\w+)$", records[0]) != name:
        raise ValueError(f"expected one StackSize for {name}")
    return int(capture(r"NumStackBytes:\s+'(\d+)'", records[0]))


def check_probe(code: bytes) -> None:
    # Interpret the actual AMD64 leaf bytes. Reject any instruction
    # outside this subset, including writes to RAX or RSP.
    for size in (4095, 4096, 4097, 3 * 4096, 5 * 4096 + 37):
        top = 0x100000000
        rsp = top - 8
        assert code.startswith(bytes.fromhex("4c8d542408 4d89d3 4929c3"))
        r10 = rsp + 8
        r11 = r10 - size
        pc = 11
        touches = []
        for _ in range(64):
            if code.startswith(b"\x49\x81\xea", pc):
                r10 -= int.from_bytes(code[pc + 3:pc + 7], "little", signed=True)
                pc += 7
            elif code.startswith(b"\x4d\x39\xda\x76", pc):
                pc += 5
                if r10 <= r11:
                    pc += int.from_bytes(code[pc - 1:pc], "little", signed=True)
            elif code.startswith(b"\xeb", pc):
                pc += 2 + int.from_bytes(code[pc + 1:pc + 2], "little", signed=True)
            elif code[pc:pc + 3] in (b"\x41\x84\x02", b"\x41\x84\x03"):
                touches.append(r10 if code[pc + 2] == 2 else r11)
                pc += 3
            else:
                assert code[pc:] == b"\xc3"
                break
        else:
            raise ValueError("stack probe did not return")
        assert touches == [top - n for n in range(4096, size, 4096)] + [top - size]
        assert rsp + 8 - size == touches[-1]


def frame(assembly: str, info: str, large: bool) -> int:
    # Independent oracle for these four controls only. Do not use this
    # instruction subset as a general-purpose stack verifier.
    saves = re.findall(r"pushq\s+%(\w+)", assembly)
    assert re.findall(r"popq\s+%(\w+)", assembly) == saves[::-1]
    amount = r"movl\s+\$(0x\w+), %eax" if large else r"subq\s+\$(0x\w+), %rsp"
    allocation = int(capture(amount, assembly), 16) if "subq" in assembly else 0
    if large:
        assert re.search(r"subq\s+%rax, %rsp", assembly) and allocation > 4096
    if allocation:
        assert int(capture(r"addq\s+\$(0x\w+), %rsp", assembly), 16) == allocation
    if not saves and not allocation:
        assert "RuntimeFunction {" not in info and "%rsp" not in assembly
        return 0
    assert info.count("RuntimeFunction {") == 1
    assert [s.lower() for s in re.findall(r"PUSH_NONVOL reg=(\w+)", info)] == saves[::-1]
    assert int(capture(r"ALLOC_(?:SMALL|LARGE) size=(\d+)", info)) == allocation
    return len(saves) * 8 + allocation


def inspect(tools: dict[str, Path], folder: Path, level: int, name: str, body: str) -> None:
    source = folder / f"{name}.ll"
    optimized = source.with_suffix(".opt.ll")
    obj = source.with_suffix(".obj")
    report = source.with_suffix(".yaml")
    dll = source.with_suffix(".dll")
    source.write_text(f'''target datalayout = "{LAYOUT}"
target triple = "{TRIPLE}"
define i32 @{name}(ptr %c, ptr %in, ptr %out) nounwind uwtable {{
{body}
  store i64 %y, ptr %out
  ret i32 0
}}
''', encoding="ascii")
    start = time.perf_counter()
    run(tools["opt"], "-S", "-verify-each", f"-passes=default<O{level}>", source, "-o", optimized)
    run(tools["llc"], f"-O{level}", f"-mtriple={TRIPLE}", "-mcpu=x86-64", "-mattr=+sse2",
        "-function-sections", "-filetype=obj", f"-pass-remarks-output={report}",
        "-pass-remarks-filter=prolog-epilog", optimized, "-o", obj)
    elapsed = time.perf_counter() - start
    stack = stack_size(report.read_text(), name)
    asm = run(tools["llvm-objdump"], "-dr", obj)
    headers = run(tools["llvm-readobj"], "--symbols", "--unwind", obj)
    code = machine_code(asm)
    text_sizes = re.findall(r"Name: \.text\n[^}]+?Length: (\d+)", headers)
    assert [int(n) for n in text_sizes if int(n)] == [len(code)]
    large = name == "large"
    assert frame(asm, headers, large) == stack
    assert asm.count("callq") == {"leaf": 0, "outgoing": 1, "spill": 1, "large": 2}[name]
    if stack:
        extent = capture(rf"EndAddress: {name} \+(0x\w+)", headers)
        assert int(extent, 16) == len(code)
    if name == "spill":
        assert stack >= 32 * 8
    if name == "outgoing":
        assert stack >= 48
    exports = source.with_suffix(".def")
    exports.write_text(f"EXPORTS\n{name}\n", encoding="ascii")
    link = [tools["lld-link"], "/dll", "/noentry", "/nodefaultlib", "/machine:x64",
            "/noimplib", f"/out:{dll}", f"/def:{exports}", obj]
    print(f"O{level} {name} frame={stack} text={len(code)} opt+llc={elapsed * 1000:.1f} ms", end=" ")
    if large:
        assert asm.count("IMAGE_REL_") == 1
        relocation = int(capture(r"([0-9a-f]+):\s+IMAGE_REL_AMD64_REL32\s+__chkstk", asm), 16)
        assert code[relocation - 1:relocation + 4] == b"\xe8\0\0\0\0"
        missing = subprocess.run(link, capture_output=True, text=True)
        assert missing.returncode and "undefined symbol: __chkstk" in missing.stderr + missing.stdout
        assert not dll.exists()
        probe = folder / "chkstk.obj"
        run(tools["llvm-mc"], f"-triple={TRIPLE}", "-filetype=obj",
            ROOT / "crates/kagari-codegen-llvm/src/win64/chkstk.s", "-o", probe)
        helper = run(tools["llvm-objdump"], "-dr", probe)
        assert "IMAGE_REL_" not in helper
        helper_code = machine_code(helper)
        check_probe(helper_code)
        link.append(probe)
    else:
        assert "IMAGE_REL_" not in asm
    run(*link)
    image = run(tools["llvm-readobj"], "--file-headers", "--unwind", "--coff-exports", dll)
    assert int(capture(r"AddressOfEntryPoint: (0x\w+)", image), 16) == 0
    assert int(capture(r"\bImportTableRVA: (0x\w+)", image), 16) == 0
    assert capture(r"^  Name: (\w+)$", image) == name
    address = int(capture(r"ImageBase: (0x\w+)", image), 16) + int(capture(r"^  RVA: (0x\w+)$", image), 16)

    def disassemble(start: int, size: int) -> str:
        return run(tools["llvm-objdump"], "-d", f"--start-address={start}",
                   f"--stop-address={start + size}", dll)

    linked = disassemble(address, len(code))
    assert int(capture(rf"^([0-9a-f]+) <{name}>:", linked), 16) == address
    if large:
        # Check every byte except the one REL32 field. Follow that field
        # to the actual helper, independently of section order and padding.
        displacement = machine_code(linked)[relocation:relocation + 4]
        target = address + relocation + 4 + int.from_bytes(displacement, "little", signed=True)
        assert target + len(helper_code) <= address or address + len(code) <= target
        assert machine_code(disassemble(target, len(helper_code))) == helper_code
        code = code[:relocation] + displacement + code[relocation + 4:]
    assert machine_code(linked) == code and frame(linked, image, large) == stack
    if stack:
        assert int(capture(r"StartAddress: \((0x\w+)\)", image), 16) == address
        assert int(capture(r"EndAddress: \((0x\w+)\)", image), 16) == address + len(code)
    print("linked bytes match")


def main() -> None:
    if not __debug__:
        raise RuntimeError("The frame controls require Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--llvm-bin", type=Path, required=True)
    parser.add_argument("--lld-link", type=Path, required=True)
    args = parser.parse_args()
    names = ["opt", "llc", "llvm-mc", "llvm-readobj", "llvm-objdump"]
    tools = {name: args.llvm_bin / name for name in names}
    tools["lld-link"] = args.lld_link
    for path in tools.values():
        lines = run(path, "--version").splitlines()
        line = lines[1] if lines and lines[0].strip() == "LLVM (http://llvm.org/):" and len(lines) > 1 else (lines[0] if lines else "")
        if not any(SEMVER_RE.match(word) for word in line.split()):
            raise ValueError(f"{path} needs LLVM/LLD {MAJOR}.x, got {line}")
    print(f"LLVM and LLD {MAJOR}.x, {TRIPLE}, x86-64 +sse2")
    (ROOT / "target").mkdir(exist_ok=True)
    for level in (0, 2):
        with tempfile.TemporaryDirectory(dir=ROOT / "target") as folder:
            for name, body in controls().items():
                inspect(tools, Path(folder), level, name, body)


if __name__ == "__main__":
    main()
