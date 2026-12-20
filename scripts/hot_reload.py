"""Reproduce H0/H7 reload measurements from the repo root with uv run python."""

import argparse
import os
from pathlib import Path
import subprocess

from hot_reload_demos import demos
from hot_startup import finish, function_graph, functions

ROOT = Path("target/h0-reload")
EXE = Path("target/release/examples/hot_reload" + (".exe" if os.name == "nt" else ""))


def write(path, text):
    path.write_text(text, encoding="utf8", newline="\n")


def run(directory, *args):
    print(directory.name, *args, flush=True)
    with subprocess.Popen([EXE.resolve(), *map(str, args)], cwd=directory) as child:
        peak = finish(child)
        if child.returncode:
            raise subprocess.CalledProcessError(child.returncode, child.args)
    print(f"peak_bytes={peak}", flush=True)


def generic(last):
    # One changed declaration with 100 installed concrete applications.
    text = f"fn apply<T>(x: i32) -> i32 {{ x + {last - 22} }}\n"
    for i in range(100):
        text += f"struct Tag{i} {{ val value: i32 }}\n"
        text += f"pub fn f{i}() -> i32 {{ apply::<Tag{i}>(22) }}\n"
    return text + "pub fn high() -> i32 { f99() }\n"


def history(count, last):
    # Force the one static to Ready before publication, even without retention.
    # Otherwise a cold initializer pins the initial lease in the H0 control.
    graph = function_graph(count, last)
    return "use core::future::Future;\nuse core::option::Option;\n" + graph + """
static var SAVED: Option<fn() -> i32> = Option::None;
pub fn save() {
    val old = high();
    SAVED = Option::Some(|| old + high());
}
pub fn saved() -> i32 {
    match SAVED {
        Option::Some(f) => f(),
        Option::None => -1
    }
}

pub async fn work(input: Future<i32>) -> i32 {
    val old = high();
    val reply = input.await;
    old + reply + high()
}
"""


def physics(directory, lines):
    """Reproduce the R-3/R-4 edit shapes, without the demo's external dependencies."""
    src = directory / "src"
    src.mkdir(exist_ok=True)
    write(directory / "Kagari.toml", "[package]\nname = 'physics'\nversion = '1.0.0'\n")
    valid = "pub fn score() -> i32 { 10 }\n"
    write(directory / "valid.kgr", valid)
    write(src / "signature.kgr", valid)
    write(directory / "invalid.kgr", "pub fn score() -> i64 { 11i64 }\n")
    for i in range(2):
        for rule, base in [("leaf", 20), ("fanout", 22)]:
            body = f"pub fn impulse() -> i32 {{ {base + i} }}\n"
            write(directory / f"{rule}-{i}.kgr", body)
            if i == 0:
                write(src / f"{rule}.kgr", body)
    root = """mod leaf;
mod fanout;
mod signature;
pub use crate::signature::score;
pub fn tick() -> i32 { leaf::impulse() + contact0(0) }
"""
    count = (lines - root.count("\n") - 3) // 4
    for i in range(count):
        root += f"""pub fn contact{i}(velocity: i32) -> i32 {{
    val applied = fanout::impulse() + {i};
    velocity + applied
}}
"""
    assert root.count("\n") + 3 == lines
    write(src / "lib.kgr", root)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    cases = ["scale", "generic", "physics", "history"]
    parser.add_argument("--cases", nargs="+", choices=[*cases, "append", "demos"], default=cases)
    parser.add_argument("--sizes", nargs="+", type=int, default=[1000, 10000, 50000, 100000])
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--history", type=int, default=3, help="use 10000 at H7")
    parser.add_argument("--reuse-build", action="store_true")
    args = parser.parse_args()
    if not args.reuse_build:
        subprocess.run(["cargo", "build", "--release", "-p", "kagari", "--features",
                        "jit-entry-counts", "--example", "hot_reload"], check=True)
    for case in args.cases:
        if case == "demos":
            demos(ROOT / "demos", args.rounds, write, run)
            continue
        if case == "append":
            directory = ROOT / "append"
            directory.mkdir(parents=True, exist_ok=True)
            write(directory / "before.kgr", functions(65_536 - 5))
            run(directory, case)
            continue
        if case == "physics":
            for lines in [1500, 2900]:
                directory = ROOT / f"physics-{lines}"
                directory.mkdir(parents=True, exist_ok=True)
                for route in ["files", "package"]:
                    for mode in ["vm", "eager", "parallel"]:
                        physics(directory, lines)
                        run(directory, case, mode, route, args.rounds)
            continue
        sizes = {"scale": args.sizes, "generic": [100], "history": [max(args.sizes)]}
        for count in sizes[case]:
            directory = ROOT / f"{case}-{count}"
            directory.mkdir(parents=True, exist_ok=True)
            for name, last in [("before", 22), ("after", 23)]:
                if case == "scale":
                    text = functions(count, last)
                elif case == "generic":
                    text = generic(last)
                else:
                    text = history(count, last)
                write(directory / f"{name}.kgr", text)
            if case != "history":
                run(directory, "source", case, args.rounds)
            else:
                write(directory / "final.kgr", history(count, 24))
            run(directory, "strip", case)
            if case == "history":
                for retain in ["none", "closure", "future", "both"]:
                    run(directory, "binary", "vm", retain, args.history)
                run(directory, "binary", "tiered", "both", args.history)
            else:
                run(directory, "binary", "vm", case, args.rounds)


if __name__ == "__main__":
    main()
