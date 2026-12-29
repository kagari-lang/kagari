# Active plans and proposals

The [roadmap](../implementation-roadmap.md) sets implementation order and
acceptance gates. Listing a design here does not authorize it or describe
shipped behavior; [architecture](../architecture.md) and the
[specifications](../README.md) own the current system.

## Active plans

| Plan | Scope |
| --- | --- |
| [Incremental compilation](incremental-compilation.md) | Target reuse, invalidation and bounded parallel execution for Steps 20–23. |
| [Native compilation and JIT lifetime](native-compilation-targets.md) | Targeted emission, worker publication, invalidation and projection experiments. |
| [Native execution](native-execution.md) | NA05–09 design, large-project acceptance and compiled async resumption. |
| [Native workloads](native-workloads.md) | JIT/GC workload priorities (W1–W6) and measurement protocol. |
| [Value layout](value-layout.md) | Remaining temporary-allocation, storage and transport decisions (Steps 24–26). |
| [LLVM AOT](llvm-aot.md) | Static and reloadable LLVM deployment gates (LA02–LA09). |
| [Standard library](stdlib.md) | Everyday and application stdlib queue (SL04+) and [draft API notes](stdlib/io.md) (`stdlib/`). |
| [Native providers](native-providers.md) | Provider preparation boundaries and bundled-image workflows. |
| [Host bulk exchange](host-bulk-exchange.md) | BX01 packed UI baseline and paused BX02–BX04 exchange options. |
| [Continuous verification](continuous-verification.md) | Differential fuzzing, soak and automated regression harness (CV01–CV06). |

## Deferred and unstarted proposals (`proposals/`)

These require separate selection before implementation:

- **Tooling & embedding:** [Debugger](proposals/debugger.md), [REPL](proposals/repl.md),
  [Check and lint](proposals/check-and-lint.md), [FFI / C ABI](proposals/ffi.md),
  [Runtime observability](proposals/runtime-observability.md), [Reflection](proposals/reflection.md).
- **Language & runtime:** [Interface downcast](proposals/interface-downcast.md),
  [Reload and JIT follow-ups](proposals/reload-followups.md),
  [Transient scripts](proposals/transient-scripts.md), [Bytecode protection](proposals/bytecode-protection.md).
- **Codegen & GC research:** [Shared codegen](proposals/shared-codegen.md),
  [JIT and nursery research](proposals/jit-and-nursery.md).
