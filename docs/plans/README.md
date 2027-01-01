# Active plans and proposals

The [roadmap](../implementation-roadmap.md) sets implementation order and
acceptance gates. Listing a design here does not authorize it or describe
shipped behavior; [architecture](../architecture.md) and the
[specifications](../README.md) own the current system.

## Active plans

| Plan | Scope |
| --- | --- |
| [Incremental compilation](incremental-compilation.md) | Target reuse, invalidation and bounded parallel execution for Steps 20–23. |
| [Native execution](native-execution.md) | NA05–09 design, large-project acceptance and compiled async resumption. |
| [Native workloads](native-workloads.md) | JIT/GC workload priorities (W1–W6) and measurement protocol. |
| [Value layout](value-layout.md) | Remaining temporary-allocation, storage and transport decisions (Steps 24–26). |
| [LLVM AOT](llvm-aot.md) | Static and reloadable LLVM deployment gates (LA02–LA09). |
| [Standard library](stdlib.md) | Everyday and application stdlib queue (SL04+) and [draft API notes](stdlib/io.md) (`stdlib/`). |
| [Stdlib and storage foundations](stdlib-and-storage-foundations.md) | Ordered `B-Full` Host capability simplification, `B2` `Buffer` foundations, `C2`/`C3`/`C4` collection cleanups and `S0`–`S4` stdlib/package delivery. |
| [Native providers](native-providers.md) | Provider preparation boundaries and bundled-image workflows. |
| [Continuous verification](continuous-verification.md) | Differential fuzzing, soak and automated regression harness (CV01–CV06). |
| [Plugin & configuration ergonomics](plugin-ergonomics.md) | Retained script `CallbackRoot` callbacks, optional `try_bind*` probing, explicit-directory loose-file cache, standalone `.kagari-host` LSP discovery and `examples/plugin_host`. |

## Deferred and unstarted proposals (`proposals/`)

These require separate selection before implementation. Start with the
[architecture review and package map](proposals/architecture-overview.md) for
14 subsystem decisions, counterexamples to earlier proposals and cross-system
checks. The review recommends discussion order, not a migration schedule.

- **Tooling & frontend:** [Frontend, Sema and LSP](proposals/frontend-sema-lsp.md),
  [10M-LOC build scale](proposals/ten-million-loc-build-scale.md),
  [Debugger extensions](proposals/debugger.md), [REPL](proposals/repl.md),
  [Check and lint](proposals/check-and-lint.md), [FFI / C ABI](proposals/ffi.md),
  [Runtime observability](proposals/runtime-observability.md), [Reflection](proposals/reflection.md).
- **Language & runtime:** [Host interop and async](proposals/host-interop-and-async.md),
  [Compact bytecode, verification, identity and startup](proposals/compact-bytecode-slimming.md),
  [Interface downcast](proposals/interface-downcast.md),
  [Reload and JIT follow-ups](proposals/reload-followups.md),
  [Transient scripts](proposals/transient-scripts.md), [Bytecode protection](proposals/bytecode-protection.md).
- **Codegen & GC research:** [WebAssembly backend (Tier 1)](proposals/wasm-backend.md),
  [Standalone JVM bytecode backend (Tier 3)](proposals/jvm-backend.md),
  [Native call ABI performance gates](proposals/native-call-abi.md),
  [GC, heap and collections](proposals/gc-heap-and-collections.md),
  [Compiler optimization](proposals/compiler-optimization.md),
  [Shared codegen](proposals/shared-codegen.md),
  [JIT and nursery research](proposals/jit-and-nursery.md),
  [Deferred complexity simplification candidates](proposals/complexity-simplification.md).
