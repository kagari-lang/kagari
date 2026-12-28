# Feedback: first diagnostic, clean root or saved workspace?

[Evidence index](../performance-baseline.md) · [Stdio workload](../../benchmarks/frontend.md) · [Fresh CLI delivery](edits.md)

All measurements stop at a protocol or analysis boundary. Record document
version, URI, root identity, expected type and range, not just the first
notification. A document clear does not imply a clean root, and a clean
root does not imply successful emission or publication.

## Resident edit exit measurements

Split [1M input](scale.md#input-and-controls), Windows x64 i9-12900K,
24 logical CPUs, 64 GiB, Rust 1.100.1 MSVC, warm OS caches, default
release jobs, lint, debounce and worker allowance, one client at a time.
Phase A exit before `a306ee6fd`'s declaration comparison. Traced stdio,
100 error/repair pairs per process. Alternate bool and i32 errors in the
private game or shared rules helper; insert three lines on alternating
pairs and vary the valid i64 on repair. Require increasing revision,
correct E0229, one then zero root errors. Median / nearest-rank P95 /
max ms; sum both root waits per pair. The initial clean requests took
23.70/23.74 s including 12 s setup. Peak 3.32 GiB each.

| Edited file | First E0229 | Failing game root | Clean game root | Pair |
| --- | ---: | ---: | ---: | ---: |
| Game | 0.80 / 0.90 / 1.90 | 1.17 / 1.32 / 2.18 | 0.59 / 0.95 / 1.79 | 1.74 / 2.09 / 3.42 |
| Shared rules | 4.70 / 5.30 / 6.40 | 8.97 / 9.95 / 11.09 | 6.83 / 7.51 / 8.41 | 15.84 / 17.38 / 18.55 |

### Resident map reuse

Earlier `c86a5af1f` vs `90f15f31f`, same 100 pairs, defaults, no cache
flush or pinning. “Both open” opens game before rules. P95 ms, peak GiB.

| Build | Edited | First E0229 | Root with error | Clean game root | Paired cycle | Peak |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Baseline | Game | 45.20 | 45.49 | 45.18 | 90.90 | 3.31 |
| Shared maps | Game | 13.20 | 13.62 | 11.23 | 22.77 | 3.32 |
| Baseline | Rules | 14.90 | 114.57 | 89.95 | 208.01 | 3.81 |
| Shared maps | Rules | 5.30 | 9.98 | 7.98 | 17.84 | 3.75 |
| Both open | Rules | 7.80 | 8.94 | 5.17 | 13.89 | 3.68 |

The identical game binary also gave 1.60 / 2.16 / 1.47 / 3.27 ms on a
second untraced run. Do not delete the slower process. On cold import
preparation the snapshot/import/validation total rose 319.14 → 332.05 ms;
reverse readers can help edits and still add cold work.

### Wide modules and save overlap

`a953d563d` vs projection and width changes. For 30 traced bursts on 36
files enqueue eight changes in one write; vary saves as below. Time to
first matching E0229, wait for final save before repairing. Require a clean
repaired version and successful next error after cancelling another save.

| Saves per burst | A median / P95 (ms) | B median / P95 (ms) |
| ---: | ---: | ---: |
| 0 | 0.60 / 0.83 | 0.52 / 0.73 |
| 1 | 23.77 / 25.75 | 9.05 / 14.46 |
| 8 | 23.44 / 26.18 | 8.68 / 12.58 |

**Wide verdict control.** Add 2,048 constant-returning functions to the
game root. Warm document diagnostics and the clean root. Set the helper
result to `true`, `1i32`, `false`, `2i32`, `true`, `3i32`, `19i64` in
order, prepending three newlines on changes three and five. Repeat the
seven changes ten times in one process, with
observation enabled only during edits. Compare the build with outline
reuse and closed waiter rechecking against the exit build. For each
query order separately run before, after, after, before. Each row
pools 140 edits for timings, with counts per 70-edit process.
Times include source update and view replacement through the verdict.

| Query order | Before median / P95 ms | After median / P95 ms | Before / after actual body checks |
| --- | ---: | ---: | ---: |
| Open diagnostics, lint, root | 8.99 / 10.20 | 9.56 / 10.33 | 6 / 6 |
| Root alone after warmup | 10.71 / 11.87 | 8.98 / 9.92 | 143,500 / 6 |

Every run visited 70 root members. The exit build rebound 143,494
cached bodies per process in either order. Before the fix, a streaming
root request switched off the entire memo, even for the edited file.
The root-only path therefore exercised a different cache boundary. Savings
in actual body checks do not imply corresponding changes in latency.

## Declaration dependency measurements

`a306ee6fd` vs B, same release host, warm OS caches. Direct Sema,
not stdio. Elapsed ms.

**Direct Sema.** Link a release probe against the same compiler libraries.
Create one package without a root module, a provider and a client that
imports N additional modules anonymously, each with one trivial function.
For width, put N spare functions in the client instead. Seed a clean
snapshot and root (one expected missing bound for the impl case).
Alternate provider texts using a projected single-file replacement.
Time `snapshot_edit` through `check_root`, verifying revision and error
count. For the last two rows seed a checked program first and end at
`check_update`. Enable `KAGARI_OBSERVE` after setup. Use process order
A, B, B, A with 50 edits per process (25 for glob), pooling each version.

| Workload | A median / P95 | B median / P95 | Observed work across B samples |
| --- | ---: | ---: | --- |
| Public signature, N = 128 | 2.55 / 2.98 | 0.066 / 0.104 | 200 root visits, 100 binding readers |
| Public signature, N = 1,024 | 25.82 / 28.87 | 0.203 / 0.257 | 200 root visits, 100 binding readers |
| Public signature, width 2,048 | 6.84 / 7.84 | 2.43 / 3.57 | 4,108 body checks, 200,992 memory rebinds |
| Impl addition and removal, N = 1,024 | 26.39 / 30.06 | 11.42 / 14.08 | 100 invalidated readers, 102,400 reused modules |
| Constant chain, N = 1,024 | 20.09 / 24.08 | 20.07 / 22.63 | 102,600 module visits joining users, 6,500 reader edges |
| Glob export, N = 1,024 | 22.23 / 24.31 | 24.21 / 28.30 | 50 HIR reader visits, 26,676 header visits |

- Change `pub fn pick() -> i32 { 1 }` to a bool function returning true
  and back. Two client i32 functions call it. Require two then zero
  errors. At N = 1,024 A visited 102,600 root members and checked
  102,700 bodies. B checked 12 bodies and rebound 288 from memory
  across two processes. Both contract states recur. B computed no
  workspace keys during these edits. Projecting the rootless prefix
  still scales with its siblings. A cold streaming root does not seed
  every spare function in a wide client.
- Add then remove `impl Mark for Foo {}` in the trait and type owner.
  A client passes Foo to a generic function requiring Mark. Require
  zero then one error. Root visits fell from 102,600 to 200. The
  workspace declaration pass, coherence and candidate comparison
  remain in the measured interval.
- Change the first of 64 local constants in a chain feeding a public
  constant and one qualified client read. Require 66 changed owners
  on every update, advancing the baseline. The chain is local. Using
  an imported qualified constant inside another initializer was rejected
  with InvalidValueTarget and InvalidConstInitializer. No cross-package
  chain timing is inferred. The measured path still admits the full program.

For glob add an unrelated public function then restore, always comparing
with the original. Each addition selected all 1,026 headers. The slower
glob row and nearly unchanged chain prevent a blanket incremental claim.

## Stdio scale controls

### Mac LSP05

The [stdio scale runner](../../benchmarks/frontend.md#lsp-synthetic-multi-package-workspace-over-stdio)
generated separate 500-file and 1,500-file workspaces. Each has twelve packages,
200 authored lines per file, cross-module imports, a package dependency,
documented declarations and trait implementations. The documents total
1,605,916 and 4,817,916 UTF-8 bytes. The edited leaf projects its package and
its provider. The other packages participate in discovery, the lexical index
and the save-triggered workspace check.

Apple M1 Max (8 performance and 2 efficiency cores, 32 GiB), macOS 26.6.2
(25G83), aarch64 rustc 1.100.0 (`0ef1bc386`), workspace release profile, default
features and Cargo parallelism. The release analyzer SHA-256 was
`91376ca6e6b7b18642ea5d48e4944c77d1b44d1d590a211dfb33a18e7ccf524b`.
The Python 3.14 client used real stdio framing, trace to a file, a zero diagnostic
debounce and one workspace-check worker. Each workspace started in a fresh
server after the generator had written its files to disk. Compilation and input
generation are outside the measurements. The filesystem cache was left in its
normal state. The edit, cross-file and token cohorts each have 20 samples
per operation after two warmups. Reported p95s use nearest rank. Startup, first
open and the save-triggered check were single observations. At 100k / 300k
lines, first current-version parse diagnostic P95 was 362.431 / 957.219 ms,
compute 163.174 / 552.935 ms. Full save across twelve contexts took
3,924.380 / 11,640.726 ms. Do not subtract percentiles as stage times.

### Windows LSP06

Matched runs on an Intel Core i9-12900K (16 cores, 24 logical CPUs, 63.746 GiB)
with Windows 11 Pro 10.0.26300 x64, Rust 1.100.1 (LLVM 23.1.5), and Python
3.13.16. Both ran the default-feature Cargo release binaries built with
default parallelism. The baseline is `98c7ad1ce` (binary SHA-256
`26dddc9803fa235464fb610c228d6126d7c60ffca3f040b2fd80e359e8faa812`).
The candidate is that revision with the LSP06 working-tree changes (binary
SHA-256
`620f8aae5cf8c842c8b4ef4ca4a0f904f076bee1b368def8f8163c0ac13e394b`).
The candidate build took 39.12 s with a warm dependency cache. The baseline
build time was unrecorded. Each run started a fresh analyzer, completed the
cold workspace and index checks, then took 20 navigation samples per method
after two warmups. The 12 packages used 200 authored lines per file, zero
diagnostic debounce and one workspace-check thread. The timed runs had no
Cargo or editor work in parallel. See the [stdio recipe](../../benchmarks/frontend.md#lsp-synthetic-multi-package-workspace-over-stdio).

Edit-to-reply and publication latency in milliseconds at p95. Peak working
set covers the complete analyzer process.

| Operation | 200 before → after | 500 before → after | 1,500 before → after |
| --- | ---: | ---: | ---: |
| Text ingestion | 0.048 → 0.048 | 0.060 → 0.065 | 0.120 → 0.132 |
| Completion | 100.657 → 8.398 | 222.531 → 10.636 | 1,040.535 → 25.169 |
| Hover | 90.216 → 8.074 | 199.717 → 10.671 | 677.370 → 24.518 |
| Definition | 93.054 → 8.161 | 208.589 → 10.849 | 662.547 → 19.023 |
| Signature help | 88.375 → 8.819 | 213.723 → 12.005 | 832.033 → 27.533 |
| Diagnostic compute after edit | 29.659 → 3.081 | 50.754 → 3.629 | 250.946 → 6.101 |
| Edit to current-version diagnostics | 102.803 → 8.496 | 224.673 → 10.678 | 1,022.508 → 25.176 |
| Warm Markdown resolve | 0.220 → 0.126 | 0.287 → 0.120 | 0.243 → 0.256 |
| Cancel-to-response | 0.264 → 0.159 | 0.134 → 0.117 | 0.132 → 0.293 |
| Peak working set (MiB) | 173.504 → 126.332 | 248.055 → 177.031 | 509.234 → 339.422 |

A quiet repeat with image `81bcb65e01a5` at 300k gave 24.799 ms P95 to
current diagnostics and 337.008 MiB peak. All 80 body edits missed their
own source only. Separate shared-file controls used two alias bindings,
not one check of the disk file.

### Interactive editing and shared diagnostics

Source `54dc73cdb`, Windows 10 19045 x64, i7-10700F (16 logical
processors), rustc 1.100.1 MSVC. Warm release rebuild, Fat LTO,
default jobs and features. Use a fresh server per session,
one check thread, zero debounce, OS cache uncontrolled.

The 12-package workload had 1,500 files, 300,000 lines and 4,817,916
UTF-8 bytes. Workspace acquisition took 1,362 ms including 1,167 ms of
discovery and 168 ms of lexical indexing. First open subsequently took
486 ms to publication, including 23 ms of diagnostic computation.
Peak working set was 409 MiB. After two warmups per method, the runner
took 20 samples per method. It deleted `length` from `items.length` for
completion and alternated two valid fields for the other three queries.
The earlier `aa502537e` run used the cold input count for unchanged files
skipped by Sema. The current runner reports projections and accesses
separately. Both runs checked the actual answers.

| p95 in ms | Before | Current | Current server time including wait |
| --- | ---: | ---: | ---: |
| Edit to completion | 21.68 | 19.40 | 19.17 |
| Edit to hover | 1.88 | 1.13 | 0.87 |
| Edit to definition | 1.54 | 0.97 | 0.82 |
| Edit to signature help | 1.45 | 1.01 | 0.83 |
| Edit to E0031 | 21.63 | 19.47 | |
| Confirmed repair, upper bound | | 26.85 | |

**Fresh inputs still cost time.** A save and 12-context workspace check
took 1,061 ms. Of 20 overlapping hover requests, the first took 249 ms,
including a 233 ms root discovery. The other 19 took at most 0.32 ms.
Opening the provider for the resolve setup also overlapped a 232 ms
discovery and its first completion took 271 ms on the server. Subsequent
documentation resolve took 0.13 ms p95. Keep these refresh costs separate
from the warm edit distribution.

### Private and shared files

Use the [shared rules fixture](../../crates/kagari-analyzer/tests/fixtures/lsp/context-shared-rules.kgr)
as `../rules.kgr` for a package with the [missing backend](../../crates/kagari-analyzer/tests/fixtures/lsp/context-rules-backend-missing.kgr).
Then share it with a second root binding the same alias to the
[healthy backend](../../crates/kagari-analyzer/tests/fixtures/lsp/context-rules-backend-healthy.kgr).
Reverse the workspace folder order for a third session. Put
`pub fn answer() -> i32 { 4 }` in the adjacent `witness.kgr`.
Start clean and alternate restoring and removing `backend::verify();`.
Send definition on `answer` with each change and check its exact target.
Keep the first four edits as warmups, then 20 broken and 20 clean edits
per session. Verify both owner completions in the trace before advancing
a shared document.

| Broken edit, p95 ms | Max preparation queue | All views ready | Max open check | Definition on wire | First error on wire | Clean edit to empty on wire |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Single owner | 0.04 | 3.10 | 8.89 | 12.36 | 12.31 | 11.12 |
| Healthy owner first | 2.47 | 6.37 | 7.57 | 17.76 | 17.80 | 19.01 |
| Missing backend first | 2.59 | 5.60 | 7.47 | 17.58 | 10.39 | 17.77 |

### Formatter

The formatter comparison used the same Windows 11 system and Rust 1.100.1
toolchain as the LSP runs above. The baseline was `98c7ad1ce`, SHA-256
`f5f759c9453ced48ef8d7cf0f685cc7c9b2f6aa0ec54260f8358e25ff051703f`. The candidate
included the FMT01 working-tree changes, SHA-256
`a15f49d54753882783a73ddb83863dd93c15c5b4470880ec7a8cd1994fc4f2cd`. Warm-cache
release builds took 12.04 s and 6.64 s with Cargo's default parallelism and
features. Formatter invocations ran serially with width 100, four-space indent,
newline preservation and no concurrent builds or editor tests.

The harness alternated three baseline and three candidate processes. Each case
used three warmups followed by eleven timing blocks of eight invocations.
The p95 below is the median of the three process p95s of those block means.
The counting allocator ran separately for one invocation of each route and
recorded allocation and reallocation requests and their requested sizes.
Generated inputs include nested calls of depths 8–28, calls of 32 or 256
positional arguments, 64 arguments with line comments, a chain of 56 method
calls, and 512 functions each with two bindings and a return expression.
The real sources were [DeltaBlue](../../benchmarks/suites/awfy/macro/deltablue.kgr)
and [Core operators](../../library/core/core/ops.kgr). Each process required exact
second-pass equality. Paired output lengths matched across all cases.

| Workload | Changed p95 ms before → after | Unchanged p95 ms before → after |
| --- | ---: | ---: |
| Nested calls, depth 8 | 0.118 → 0.042 | 0.114 → 0.022 |
| Nested calls, depth 28 | 0.696 → 0.106 | 0.731 → 0.078 |
| 256 arguments | 1.161 → 0.386 | 1.148 → 0.237 |
| 64 line suffixes | 0.433 → 0.173 | 0.466 → 0.081 |
| 56 method calls | 4.492 → 0.302 | 4.213 → 0.141 |
| 512 functions | 42.867 → 16.851 | 44.051 → 10.470 |
| DeltaBlue | 8.247 → 1.736 | 8.816 → 1.789 |
| Core operators | 3.879 → 1.017 | 3.999 → 1.000 |

The 512-function changed route fell from 814,846 to 262,817 allocation
requests. Unchanged output still required 144,978. Check idempotence, not
only output length. These process-block P95s are not keystroke latency.
