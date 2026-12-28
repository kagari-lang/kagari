# Which cost would a change remove?

[Scale audit](README.md) · Use the same edited leaf for all four paths.

A private helper changes its result without changing its signature. A fresh
build reads the graph; an incremental build can rebind callers but must
refresh changed implementations. A resident compiler can already own the
inputs. A running actor can still own the previous body. Record separately
what the compiler validated, what the publisher installed and what the
actor actually entered. [Supplier selection](g-libraries.md) and [adoption](l-reload.md)
are not two names for one cache hit.

## Four proposals that fail without a second check

1. **Add workers to meet the build target.** More workers cannot shorten
   serial declaration comparisons. They can multiply body scratch while the
   batch holds completed results. First record ready width, largest task,
   retained inputs and completed result bytes. Use the serial build as a
   semantic and memory control. Keep stable demand assignment at its owner.
2. **Accept a supplier when its public hash matches.** An ordinary call can
   preserve its checked signature while a helper, constant, generic instance
   or inlined copy changes. Maintain the exact external selection contract.
   Evaluate reuse inside the trusted compiler first. Avoid two independent
   dependency graphs for reload and fresh builds.
3. **Remove the verifier ceilings after sharing tables.** Ordered arms can
   reappear in the sealed graph and multiply VM root work. Measure the last
   consumer. Preserve work, recursion, allocation and representation guards.
   Treat disabled debug capture independently from required program masks.
4. **Omit VM records for cold or native functions.** A native return, fault,
   suspended call or a fallback can use them without a corresponding hot
   entry. Count actual consumers. Delaying tiered projection can retain more
   flow data than it removes. Preserve a full eager control. Prioritize
   offline AOT for large deployments.

## Cost model and decision points

For each run record source bytes, files, unique owners, dependency edges,
candidate heads, body instances, control-flow edges, slots, live roots and
entered bodies. Vary each independently at fixed business work where possible.
Source lines alone miss wide signatures, repeated destinations and high fanout.

- **Build wall time** includes discovery, provider setup, checking, lowering,
  output, verification and publication. Time the critical path separately
  from summed worker CPU. Include supplier production exactly once in a
  clean graph. Keep prebuilt-consumer and exact-hit results separate.
- **Compiler live bytes at time t** include unique captured inputs, persistent
  semantic facts, retained IR and products, task scratch, uncommitted outputs
  and cache buffers. Count shared allocations once. Use the maximum of the
  simultaneous sum. Never add per-stage maxima.
- **Installed live bytes** combine unique shared pages, actor-private state,
  distinct older units and live application data. Report compiler Replay
  separately in source-enabled hosts. Report process working set, private
  commit, allocator live bytes and mapped residency as separate overlapping
  measurements.

Compare [build-only allocation](d-pipeline.md) with [installed ownership](j-residency.md).
The [494,852-line deployment](../performance/scale.md#mixed-package-aot-memory)
entered just 285 of 28,599 native bodies on a separate trace. The 213.21 MiB
after a short call cannot predict a fully touched image or a 10M build.
Use the [current goals](../implementation-roadmap.md#proposed-operating-targets)
rather than per-line limits inferred from earlier targets.

## External design checks

- [Rust 1.92 compiler metadata](https://github.com/rust-lang/rust/blob/1.92.0/compiler/rustc_metadata/src/rmeta/mod.rs)
  indexes distinct definition products. Reuse that separation for observed
  interface and implementation reads. External Kagari pairs also have explicit
  Host and source-free validation requirements.
- [LLVM 18.1.8 ThinLTO](https://releases.llvm.org/18.1.8/tools/clang/docs/ThinLTO.html)
  combines summaries before parallel backend transformation. Test smaller
  global inputs here. Kagari still needs precise update evidence, concrete
  demand closure and ordered failures.
- [Go 1.23 compilation](https://github.com/golang/go/blob/go1.23.0/src/cmd/compile/internal/gc/compile.go)
  separates preparation from independent function work. In Kagari include
  caller jobs, downstream buffers and cancellation in the experiment.
- [OpenJDK 21 compilation requests](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/compiler/compileBroker.cpp)
  defer compilation through a queue. Kagari must also account for projected
  SSA built before sampling and code retained through adoption.

No new cache, quota, registry or external format follows from these comparisons.
