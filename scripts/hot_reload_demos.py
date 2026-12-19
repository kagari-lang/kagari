"""Generate the 13-module shader and eight-actor rules replay control."""


def demos(directory, rounds, write, run):
    src = directory / "src"
    src.mkdir(parents=True, exist_ok=True)
    write(directory / "Kagari.toml", "[package]\nname = 'scene'\nversion = '1.0.0'\n")
    valid = "pub fn score() -> i32 { 10 }\n"
    write(directory / "valid.kgr", valid)
    write(directory / "invalid.kgr", "pub fn score() -> i64 { 11i64 }\n")
    root = "".join(f"mod tile{i};\n" for i in range(9))
    for i in range(9):
        write(src / f"tile{i}.kgr", "".join(
            f"pub fn sample{j}(x: i32) -> i32 {{ x + {i * 32 + j} }}\n"
            for j in range(32)
        ))
    write(src / "lib.kgr", root + """mod shader;
mod rules;
mod signature;
pub use crate::signature::score;
use core::option::Option;
static var VISITS: i32 = 0;
static var SAVED: Option<fn() -> i32> = Option::None;
pub fn save(id: i32) {
    val seed = id * 100 + shader::shade() + rules::step();
    SAVED = Option::Some(|| seed + shader::shade() + rules::step());
}
pub fn tick() -> i32 {
    VISITS += 1;
    match SAVED {
        Option::Some(f) => f(),
        Option::None => -1
    }
}
pub fn visits() -> i32 { VISITS }
""")
    for index in (0, 1):
        write(directory / f"shader-{index}.kgr",
              f"pub fn shade() -> i32 {{ {20 + index} }}\n")
        write(directory / f"rules-{index}.kgr",
              f"pub fn step() -> i32 {{ {22 + 2 * index} }}\n")
    for route in ("files", "package"):
        for mode in ("vm", "eager", "parallel"):
            write(src / "signature.kgr", valid)
            for name in ("shader", "rules"):
                write(src / f"{name}.kgr", (directory / f"{name}-0.kgr").read_text())
            run(directory, "demos", mode, route, rounds)
