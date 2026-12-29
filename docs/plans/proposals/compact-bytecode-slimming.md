# Compact bytecode slimming, linear verification and precompiled stdlib interfaces

## Status and links

Design proposal only, based on `main @ 16f48867e`.
[Architecture](../../architecture.md), [Compact bytecode](../../spec/bytecode.md),
[artifacts](../../spec/artifacts.md) and
[module activation](../../spec/module-activation.md) own shipped contracts.
Coordinate with [compiler optimization](compiler-optimization.md),
[10M-LOC build scale](ten-million-loc-build-scale.md) and
[native providers](../native-providers.md).

## Goal and non-goals

Shrink the middle-end/bytecode contract boundary (`kagari-bytecode` ~30.1k prod
LOC, ~41k incl. tests; `kagari-exec` ~26.3k LOC) back to a lean, JVM `.class`-grade
portable executable container while preserving 100% zero-trust safety on external
`.kbc` files:

1. **Zero-optimization verifier:** remove ~2.7k prod LOC of SROA/range-loop
   recovery (`verify/{groups,frame,iteration}`) and move ~4.3k prod LOC of JIT
   lifting (`bytecode/src/native/`) out of `kagari-bytecode`.
2. **Proof-carrying `FrameMap` (`O(N)` linear verification):** replace iterative
   fixed-point dataflow in `verify/flow.rs` and `verify/liveness.rs` with compact
   compiler-emitted bitsets checked in a single linear pass.
3. **Three-section `.kbc` (Exec / Reload / Debug) inside the existing `Directory`:**
   stop decoding reload contracts and debug manifests on ordinary runs, and
   eliminate repeated Core module validation across bundled `std-*` images.
4. **Tiered verification & precompiled Core/Std interfaces:** eliminate redundant
   startup decode/fingerprint/verify of compiled-in platform images in
   [`bundled/installation/compact.rs`](../../../crates/kagari-runtime/src/native/bundled/installation/compact.rs)
   and stop re-typechecking 52 bundled `.kgr` files on every cold compile.

**Non-goals:** Do not weaken untrusted `.kbc` memory/type safety, remove
source-free execution, or encode machine registers or backend caches in `.kbc`.

## Key decisions and invariants

### 1. Proof-carrying `FrameMap` (linear `O(N)` verification)

Unlike JVM `.class` files (where untyped local slots require full type vectors in
`StackMapTable`), Kagari's `CompactFunction` already fixes static per-slot types
in `refs: [Slot]` and `scalars: [Slot]`. A block entry or `Await` safepoint
therefore needs only a **compact bitset**, not a type table:

```text
FrameMap {
    blocks: [(block_pc: u32, init_bitmap: [u64; ceil(locals / 64)])],
    awaits: [(await_pc: u32, live_refs:   [u64; ceil(refs / 64)])],
}
```

- **Footprint & debugger split:** for any function with `<= 64` locals, each
  basic-block entry costs **8 bytes** (one `u64`). `FrameMap.awaits` carries
  execution `live_refs` in the `Exec` section; optional debugger-only
  `watched_refs` (currently computed by `Demand::Debug(&Watches)` in
  [`verify/liveness.rs`](../../../crates/kagari-bytecode/src/verify/liveness.rs))
  live in the `Debug` section and are skipped unless a debugger attaches.
- **Zero-trust linear verification:** [`verify/flow.rs`](../../../crates/kagari-bytecode/src/verify/flow.rs)
  and [`verify/liveness.rs`](../../../crates/kagari-bytecode/src/verify/liveness.rs)
  make one linear pass per body tracking `cur_init`: check `(cur_init & bit) != 0`
  on reads, set bits on writes, and assert `(cur_init & target.init_bitmap) ==
  target.init_bitmap` on every branch/jump edge. A forged or corrupt `FrameMap`
  fails immediately without running multi-pass `VecDeque` fixed-point iteration.

### 2. Evict optimizations and JIT lifting from `kagari-bytecode` and `kagari-exec`

Today [`verify.rs`](../../../crates/kagari-bytecode/src/verify.rs) runs ~2.7k
prod LOC of optimization passes during verification and `kagari-bytecode` owns
~4.3k prod LOC of JIT SSA lifting:

- **Delete from verifier:** [`verify/groups/`](../../../crates/kagari-bytecode/src/verify/groups/analysis.rs)
  (1,609 prod LOC interprocedural unboxing), [`verify/frame.rs`](../../../crates/kagari-bytecode/src/verify/frame.rs)
  (473 LOC shadow `body.values` layout) and [`verify/iteration.rs`](../../../crates/kagari-bytecode/src/verify/iteration.rs)
  (592 prod LOC `Range` loop reverse-engineering). Built-in integer `Range` loops
  lower in MIR; multi-word unboxing belongs to JIT `Escape + SROA`
  ([compiler optimization](compiler-optimization.md)).
- **Relocate JIT IR:** move `kagari-bytecode/src/native/` (4,291 prod LOC) and
  [`kagari-exec/src/jit.rs`](../../../crates/kagari-exec/src/jit.rs) (1,865 LOC)
  into `kagari-codegen`. Delete dead postcard `*Record::decode` wrappers in
  `kagari-exec` that exist only to feed `blake3` hashes.

### 3. Physical three-section `.kbc` layout and deduplicated platform headers

Today actual bytecode words are a tiny fraction of `.kbc` size while `SourceManifest`,
`RetainedEvidence` and duplicated Core contracts dominate bytes and load time in
[`wire/archive.rs`](../../../crates/kagari-bytecode/src/wire/archive.rs) and
[`wire/decode.rs`](../../../crates/kagari-bytecode/src/wire/decode.rs).

Partition records inside the existing F1-F5 `Directory`
([`wire/archive.rs`](../../../crates/kagari-bytecode/src/wire/archive.rs)) into
three independently decoded sections (avoiding a second container format):

| Section | Contents | When decoded |
| --- | --- | --- |
| **1. Exec (hot)** | Base platform reference (indexed, not duplicated 7x), interned TypeTable, layouts, VTables, Native imports, function `words` + `FrameMap` | Always on load (with optional lazy per-function verify on cold entries) |
| **2. Reload** | Stable canonical symbol keys, public path exports, persistent `static` recipes | Only when constructing a reloadable installation or admitting a patch |
| **3. Debug** | `SourceManifest`, PC -> span map, local variable names | Lazy only on panic backtrace, `kg inspect` or debugger attach |

Drop unconditional load-time canonical re-encoding checks and eager whole-graph
`blake3` fingerprinting; compute fingerprints lazily only for caching, patch
predecessors or diagnostics.

### 4. Three-tier trust policy & precompiled Core/Std interfaces

Mirror JVM's bootstrap/user verification split without relaxing external safety:

| Input tier | Policy | Concrete win |
| --- | --- | --- |
| **Tier 0 · Compiled-in platform images (`core`, `alloc`, `std-*`)** | Verified once at Rust build/CI time and embedded as pre-validated immutable tables; skip startup `executable_fingerprint`, text `ImageMap::parse` and repeated `verify_foundation` checks in [`bundled/installation/compact.rs`](../../../crates/kagari-runtime/src/native/bundled/installation/compact.rs). | Eliminates ~347 ms startup decode/verify overhead on `kg build` and `kg run`. |
| **Tier 1 · In-process compiler output** | Verify MIR once post-opt, emit Compact; in Release skip redundant third full decode/verify (retain round-trip verification in `debug_assertions`, tests and fuzzers). | Removes triple cold verification and cuts cold build latency/peak RSS. |
| **Tier 2 · External `.kbc` / `.kapp` / binary patches** | Full zero-trust single-pass `O(N)` `FrameMap` verification (eager on patches, optional per-function lazy admission on batch CLI runs). | Preserves 100% source-free sandbox safety at single-digit ms load latency. |

**Precompiled Core/Std compiler interface:** bundle a compact pre-checked binary
declaration/interface summary for `library/core` and `library/std` (used by Sema
instead of lexing, parsing and re-typechecking all 52 `.kgr` files on every cold
compilation), eliminating the 51 ms (`Core`) -> 382 ms (`Full`) cold-check tax.

## Remaining steps and acceptance

| Phase | Scope | Acceptance gate |
| --- | --- | --- |
| **B1 · Three-section wire & lazy fingerprints** | Split `.kbc` into Exec/Reload/Debug; deduplicate shared Core base references across bundled images; compute `blake3` fingerprints lazily; remove load-time re-encode checks. | Bundled image size and `Full` load latency drop sharply; `kg inspect`, reload and backtraces still decode Reload/Debug on demand. |
| **B2 · `FrameMap` linear verifier & Tier 0/1 policy** | Emit `FrameMap` bitsets in [`compact_emit.rs`](../../../crates/kagari-compiler/src/bytecode/compact_emit.rs); switch `verify/flow.rs` + `verify/liveness.rs` to single-pass `O(N)` check; pre-validate compiled-in platform images. | 1,000+ mutated `.kbc` fuzz cases reject all invalid `FrameMap`s with 0 crashes; `kg build` no-op and `kg run file.kbc` startup drop by >5x. |
| **B3 · Precompiled Core/Std Sema summary** | Emit and load a pre-checked Core/Alloc/Std declaration summary for Sema/LSP. | Cold `Full` typecheck matches `Core` startup overhead; identical diagnostics and generic instantiation results against fresh `.kgr` oracle. |
| **B4 · Verifier & `kagari-exec` slimming** | Complete relocation of `bytecode/src/native/` + `exec/jit.rs` and retirement of `verify/{groups,frame,iteration}` (coordinated with [compiler optimization](compiler-optimization.md) P1/P4); delete dead postcard `*Record::decode` wrappers. | `kagari-bytecode` shrinks by ~7k prod LOC (~9k incl. tests); all source-free, patch and VM/JIT parity suites pass. |
