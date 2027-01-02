# Tier 1 WebAssembly deployment

## Status and links

The [backend contract](../../spec/codegen-backend.md#core-webassembly-scalar-producer)
covers fixed-frame execution, managed access and browser reload.
See [architecture](../../architecture.md#browser-hosting) and the
[roadmap](../../implementation-roadmap.md#other-queued-designs).

## Goal and non-goals

Support portable static deployment, asynchronous entry and cross-platform
measurement. The same memory32 actor must own the heap and execution
banks in every deployment. Native-host heap sharing and WasmGC are outside
this design.

## Key decisions and invariants

- **Async (`WA07b`):** Keep `Await` and resume scheduling in the interpreter
  until [NA08](../../plans/native-execution.md#async-native-lowering) lands the
  verified state-machine contract, then lower explicit `entry`/`resume`
  functions directly without suspending across a live Wasm stack frame.

### Portable WASI / Wasmtime AOT (`WA06`)

- **Target-neutral manifest split:** `kagari-exec::native_bundle` is currently
  Windows PE/COFF specific (`program.dll`, `MAX_PE_IMAGE_BYTES`, `stack_bytes`).
  Split common verified identity (bytecode digest, build contract, Runtime/helper
  ABI, update/cancellation policy, body table) from a Wasm deployment record
  (Runtime Wasm digest, required Wasm features, memory/table/context ABI,
  import/export layout).
- **Distinguish `.wasm` vs `.cwasm`:** Portable `.wasm` eliminates the Kagari
  compiler at deploy time (Wasmtime still compiles Wasm to native); Wasmtime
  precompiled `.cwasm` eliminates Wasm compilation too, at the cost of
  engine/CPU/version coupling. State explicitly which compiler is excluded in
  each acceptance test.
- **Wasmtime `Store` instance lifetime:** In Wasmtime, instances created in a
  `Store` are reclaimed only when the entire `Store` is dropped. Therefore
  **WA06 initially scopes Wasmtime AOT to `UpdateMode::Static`** (single actor,
  bounded WASI capabilities, explicit `Store` lifetime). Long-lived reloadable
  Wasmtime deployment requires a separate store-recycling/instance-reclamation
  design rather than a naive 100-generation soak in one `Store`.

## Remaining steps and acceptance

| Phase | Scope | Acceptance evidence before advancing |
| --- | --- | --- |
| **WA06** | Target-neutral manifest split + WASI / Wasmtime **`UpdateMode::Static`** bundle (distinguishing portable `.wasm` vs precompiled `.cwasm`, optional pre-digest `wasm-opt`, trusted-producer validation). | Independent Wasmtime host verifies `.kbc` + `.wasm` + manifest; rejects tampered digest, policy, features, imports/exports, or active segments; enforces explicit `Store` teardown. |
| **WA07b** | NA08 async `entry`/`resume` lowering. | Compiled async suspension/wake/GC/reload differential tests on stripped input. |
| **WA08** | Benchmarks and CI matrix (`kagari-web` Chromium suite + Wasmtime Linux/Windows/macOS). | Separate reporting of artifact size, compile peak memory, compile time, instantiate time, and warm throughput vs VM across AWFY and game-logic kernels. |
