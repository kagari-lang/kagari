# Deferred debugger extensions (D03–D04)

## Status and links

Deferred beyond the [interactive debugging contract](../../spec/debugger.md).
See [runtime ownership](../../architecture.md#debugger-and-tooling).

## Goal and non-goals

Extend evaluation and native coexistence without weakening isolation.

## Key decisions and invariants

- **Deferred `D03` (Tier 2 full expression compiler):** shares `SnippetCompiler`
  with [REPL](repl.md) above Runtime; deferred until lexical/generic recovery,
  read-only side-effect enforcement (a Watchdog alone cannot roll back
  mutations or Host effects), nested debugger suppression and fault isolation
  are designed together.
- **Deferred `D04` (per-actor exact-body JIT coexistence):** builds on existing
  `BodyId` exclusion hooks (`vm/jit.rs`) once Topic 2 GC and Topic 3 JIT settle;
  `D01`–`D02` run debugger-enabled actors in the instrumented interpreter.

## Remaining steps and acceptance

Require separate approval and isolation tests before either extension.
