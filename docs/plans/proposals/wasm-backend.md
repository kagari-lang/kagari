# Tier 1 WebAssembly deployment

## Status and links

The [backend contract](../../spec/codegen-backend.md#core-webassembly-scalar-producer)
covers fixed-frame execution, managed access and browser reload. [Static AOT](../../spec/aot.md#portable-wasm-bundles)
owns portable deployment.
See [architecture](../../architecture.md#browser-hosting) and the
[roadmap](../../implementation-roadmap.md#other-queued-designs).

## Goal and non-goals

Support asynchronous entry and cross-platform
measurement. The same memory32 actor must own the heap and execution
banks in every deployment. Native-host heap sharing and WasmGC are outside
this design.

## Key decisions and invariants

- **Async (`WA07b`):** Keep `Await` and resume scheduling in the interpreter
  until [NA08](../../plans/native-execution.md#async-native-lowering) lands the
  verified state-machine contract, then lower explicit `entry`/`resume`
  functions directly without suspending across a live Wasm stack frame.

## Remaining steps and acceptance

| Phase | Scope | Acceptance evidence before advancing |
| --- | --- | --- |
| **WA07b** | NA08 async `entry`/`resume` lowering. | Compiled async suspension/wake/GC/reload differential tests on stripped input. |
| **WA08** | Benchmarks and CI matrix (`kagari-web` Chromium suite + Wasmtime Linux/Windows/macOS). | Separate reporting of artifact size, compile peak memory, compile time, instantiate time, and warm throughput vs VM across AWFY and game-logic kernels. |
