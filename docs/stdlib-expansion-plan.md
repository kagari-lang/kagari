# Standard Library & Core `String` Expansion Plan (`SL01`–`SL04`)

**Status:** `SL01`–`SL03` implemented and locally verified. `SL04a`–`SL04c`
are queued; full workspace and platform CI are pending. The preceding
[Native collections acceptance](implementation-roadmap.md#native-collections-final-acceptance)
is independent.
**Implementation prerequisites:** The installed [Std collections](spec/collection-access.md#concrete-std-surface)
and the [public open-generic Native boundary](architecture/runtime.md#open-generic-native-storage)
are already in place. This queue neither expands collection acceptance nor
requires deferred collection APIs.

---

## 1. Architectural Boundaries & Ownership Rules

All additions preserve Kagari's core architectural invariants:

1. **Core never depends on Std:** All built-in `String` operations that do not
   require `std::collections` belong in `library/core/alloc/string.kgr`.
   Traversal and splitting methods (`chars`, `char_indices`, `bytes`, `lines`,
   `split`, `split_whitespace`) return **Core lazy `Iterator`s** implementing
   `core::iter::Iterator`—avoiding intermediate allocations and letting callers
   `.collect()` into `Vec` (or any custom `FromIterator`) without reversing the
   `core <- std` dependency direction.
2. **Zero-privilege Stdlib:** Every Std container, math, JSON, path, and IO
   provider uses the public registration and checked Native APIs, with **no**
   private `kagari-runtime` backdoors or direct raw GC slot access.
3. **Explicit host capability authorization (no implicit OS authority):**
   - Pure computation (`core`, `std::collections`, `std::math`, `std::random`
     with explicit seed, `std::json`, `std::path`) requires zero host system
     permissions and runs in embedded runtimes and Wasm. *(Note: host-delegated
     transcendental `FloatMath` functions specify domains, special values and
     widths, not a universal accuracy bound or cross-platform bit equality.)*
   - Effectful IO (`std::io` streams and `std::fs`) is **never** silently
     granted to sandboxed engines or implied by opening a project/running a
     script; each capability is installed explicitly and independently.
4. **Cancellation ownership:** Runtime `Fault::Cancelled` takes precedence over
   provider return values at the Native boundary. Engine cancellation is
   **never** promised as a catchable script `Result::Err` variant (such as
   `JsonError::Cancelled`).
5. **Bounded resources:** Variable-length text, JSON, container, and IO
   operations enforce `CancellationToken` polling, depth/size limits, and
   `GcHeap` byte caps prior to committing allocations.

---

## 2. Capability Inventory & Design Contracts

### 2.1 Core Built-In `String` (`library/core/alloc/string.kgr`) — `SL01`

**Complete locally.** The [text and traversal contracts](spec/builtins.md#explicit-string-traversal)
and [authored API](../library/core/alloc/string.kgr) own String behavior.
Runtime stages each cursor pull's result and finishes cancellation and quota
checks before committing the rooted cursor's position. StringBuilder uses the
existing packed U8 lane and charges peak old/new capacity and buffer/output
storage. Long patterns in `find`, `rfind`, `replacen` and `split` use charged
KMP scratch; the older `contains` and `replace` host scratch paths were not
migrated. No generic deferred-effects framework or Std dependency was added.

The [Core-only fixture](../crates/kagari/tests/fixtures/language/string_methods/ordinary/core-string-expansion.kgr)
retains the prior split assertions without reviving `List` or `distinct`, and
exercises the new text/UTF-8 and builder APIs. Existing source fixture consumers
that retain public Core Script bodies now link the verified Core providers;
missing-provider and wrong-owner checks remain negative witnesses.

Local Windows x64 acceptance passed: targeted Runtime tests (including failure
before cursor commit and alias retry), Core image and Std collection regressions,
CLI source/artifact checks, independently linked `--core-only` and `--standard-only`
consumers, `--boundaries-only`, the Wasm artifact-only check, and the four quality
gates. Both image/map pairs were regenerated Core first, then Std, and checked
with `generate_standard_image --check`. Seven strict-provenance Miri cases covered
packed lane append/snapshot, scratch accounting, and the cursor commit boundary.
The full workspace test suite and cross-platform execution remain CI-only.

**Image footprint follow-up.** Relative to `07a8ef331`, regenerated stripped
Core/Std `.kbc` grew from 381,845/581,369 to 704,253/905,857 bytes.
`kg inspect --list-functions` reports 9→79 and 15→85 bodies, respectively;
54 new bodies are the nine default `Iterator` members specialized for each of
six cursor types. Both images add 1,576 Compact words (6,304 raw bytes), so
most growth is executable metadata rather than instruction words. No load-time
or throughput delta was measured. Track default-member materialization as a
separate follow-up; do not remove or hide the checked traversal APIs to reduce
file size.

---

### 2.2 Containers (`library/std/std/collections.kgr`) — `SL02`

The [collection spec](spec/collection-access.md#concrete-std-surface) and
[authored declarations](../library/std/std/collections.kgr) define the installed
surface. Additional capacity methods, set algebra and `get_or_insert_with`
need an explicit scope decision; they are not implied by the `SL02` deque.

**Deferred Std collection work (not gates for `SL02`):**

- Concrete container content `Eq`/`Hash`, distinct from key membership and
  existing `PartialEq`. The [content fixture](../crates/kagari/tests/fixtures/language/collection_interfaces/ordinary/concrete_content_protocols_and_interface_helpers.kgr)
  retains those expectations; Sema separately distinguishes `PartialEq`
  recovery from known missing `Eq` and `Hash` implementations.
- Legacy list algorithms: the [custom-list fixture](../crates/kagari/tests/fixtures/language/list_algorithms/ordinary/custom_container_reuses_native_defaults_with_linear_read_traversal.kgr)
  needs generic `dedup`, `reverse` and `retain`; the
  [concrete fixture](../crates/kagari/tests/fixtures/language/list_algorithms/ordinary/vec_algorithms_preserve_copies_aliases_and_order.kgr)
  needs `Vec::reverse` and `Vec::distinct`. Keep those expectations separate
  from the implemented static sorting extensions.

**Implemented:** [`Vec::swap` and `VecDeque<T>`](spec/collection-access.md#concrete-std-surface).
`Vec::swap` uses `GenericCtx::swap_structural` to validate and commit the exchange
with its revision update; the nonstructural swap used by sort is unchanged.
The [Runtime ring lane](../crates/kagari-runtime/src/heap/storage/native/lanes/ring.rs)
owns the physical head and length, traces the two live intervals and stages
old-plus-new storage before growing. This avoids giving Std a second layout
model while a prefix lane still traces `[0..len)`. Std owns the deque API,
revision-checked cursor and trait implementations. Removal commits before
publication of the `Option`, like `Vec::pop`.

---

### 2.3 Math & Deterministic Random (`library/std/std/math.kgr`, `std::random`) — `SL02`

**Implemented:** [Core powers and Std math](spec/builtins.md#numeric-scalar-methods)
and [deterministic random streams](spec/builtins.md#deterministic-random-streams).
Core owns all eight integer power widths; Std owns `gcd` and `lcm` as
`(i64, i64) -> u64`, extended `FloatMath` on both widths and separate constant
modules. `gcd`/`lcm` magnitude and multiplication failures surface as
`HostCallFailure`. `log` and `lerp` follow the
[width-specific value contract](spec/value-semantics.md#other-extended-math).

The RNG keeps four words in an edge-free fixed payload. Its checked storage
schema requires at least one lane, so it registers a Unit lane and leaves it
empty. Both signed ranges and the authored Kagari shuffle use the same
unsigned rejection sampler; shuffle never narrows a `Vec` index to `i64`.
Draws commit independently of swaps and no ambient entropy is installed.

---

### 2.4 JSON — `SL03`

**Implemented:** [JSON with optional host byte ceilings and explicit conversion traits](spec/json.md).
The [authored module](../library/std/std/json.kgr) retains the ordinary Kagari
DOM and conversion traits. The [Std Native adapters](../crates/kagari-stdlib/src/json.rs)
use default `serde_json` parsing and formatting; Kagari does not define a second
set of JSON numeric, duplicate-key, escape or location rules. Std imposes no
JSON byte limits by default; hosts can set independent ceilings per Std
installation through `portable::InstallationOptions::json` (see the [host
example](spec/json.md#limits-and-errors)). The adapters poll cancellation,
distinguish ancestor cycles from shared children, and publish results through
checked roots. The temporary Rust `Value` does not survive the call.

No Runtime JSON hook, unsafe storage or Host capability is needed. Direct typed
streaming via raw GC slots and compiler-derived mappings are outside this phase. `SerdeDto` requires host-installed exact schemas; public
fields alone do not grant construction authority for nested types, readonly
fields or publication. Any future typed fast path needs a separate checked
contract and workload evidence.

---

### 2.5 Path, Streams & Filesystem — `SL04a` / `SL04b` / `SL04c` (Split & Independently Authorized)

Do **not** bundle Path, Streams, and Filesystem under one installation switch
or one checkpoint:

#### `SL04a` — Pure Lexical Path (`std::path`)
- API: `join`, `file_name`, `extension`, `parent`, `with_extension`,
  `normalize`.
- **Contract:** Pure lexical manipulation with **zero system permissions**
  (available everywhere, including Wasm). Explicitly specify separator/root
  syntax on Unix, Windows, and Wasm. `normalize` is strictly lexical—it is
  **not** a permission check and grants no filesystem authority.

#### `SL04b` — Independent Stream Capabilities (`std::io`)
- **Installation model redesign required first:** Today `OutputBindings` binds
  only `print`/`println`, and
  [installation/compact.rs:25,61](../crates/kagari-runtime/src/native/bundled/installation/compact.rs#L25-L62)
  installs or omits the entire `std::io` module (`omit_output: bool`). Making
  `bind_host_text` public does **not** separate `stdout`, `stderr`, `stdin`,
  and `flush`.
- **Contract:** Define independent capability installation units (`stdout`
  [`print`, `println`, `flush`], `stderr` [`eprint`, `eprintln`, `flush_err`],
  `stdin` [`read_line`]) with structured `IoError` (`NotFound`,
  `PermissionDenied`, `InvalidData`, `UnexpectedEof`, `Other(String)`—engine
  cancellation stays `Fault::Cancelled`). Enabling `stdout` must **never**
  grant `stdin`; verify missing-capability rejection behaves identically in
  source and source-free runs.

#### `SL04c` — Host-Mounted Directory-Confined Filesystem (`std::fs`)
- **Authorization lifecycle first, narrow API first:**
  - **Wave 1 (Read-only subset):** Host explicitly mounts a directory
    capability (OS directory handle / WASI preopened-dir semantics) with
    `read_to_string`, `read_bytes`, `exists`, `is_file`, `is_dir`, `list_dir`.
  - **Wave 2 (Write & mutation):** `write_string`, `write_bytes`,
    `create_dir_all`, `remove_file`, `remove_dir_all`, `rename` (and optional
    streaming `File` handle with `RetiredNative` FD teardown).
- **Mandatory security & platform contracts:**
  - Confinement must be enforced on the actual OS file operation (directory-FD
    / handle-anchored resolution—**never** string concatenation or TOCTOU
    `canonicalize`-then-use).
  - Explicitly document platform support (Unix/Windows vs. Wasm), partial-write
    behavior on cancellation/error, and the honest concurrency limit: chunked
    polling checks cancellation **between** chunks and does **not** claim to
    interrupt an already-entered blocking OS syscall.
  - **Explicit grant matrix:**
    - Default `Engine::core()` / default embedded `Engine`: **zero `std::fs`**;
    - Wasm (`kagari-web`): **zero `std::fs`**;
    - CLI / host apps: **zero `std::fs` by default**—running a script or
      opening a project directory does **not** automatically grant filesystem
      access to the project directory; access requires explicit host/CLI
      directory-capability opt-in.

---

## 3. Phased Execution Plan (`SL01`–`SL04c`)

| Phase | Scope | Primary Owners | Key Verification Gates |
| :---: | :--- | :--- | :--- |
| **SL01** | **Core `String` expansion and `StringBuilder` — locally complete** | `library/core/alloc/string.kgr`, `crates/kagari-runtime/src/native/bundled/string/`, Core and Std image owners | Verified Core and Std pairs, independent source-free String execution, cursor failure and retry, and builder quota peaks. |
| **SL02** | **Ring-lane `VecDeque<T>`, `Vec::swap`, integer powers, `std::math` and `std::random` — locally complete** | Runtime owns ring storage; Core owns integer powers; Std owns collections, math and random policies | See the focused acceptance evidence below. |
| **SL03** | **`std::json`: DOM, host-configurable byte ceilings and explicit conversion traits — locally complete** | `library/std/std/json.kgr`, `crates/kagari-stdlib` | See the focused acceptance evidence below. |
| **SL04a** | **Pure Lexical `std::path`** | `library/std/std/path.kgr`, `crates/kagari-stdlib` | Unix/Windows/Wasm lexical syntax tests; zero host permissions; Wasm build check. |
| **SL04b** | **Per-Capability `std::io` Streams** | `library/std/std/io.kgr`, `crates/kagari-stdlib`, `crates/kagari-runtime` (`installation/compact.rs`, public `bind_host_text`) | Independent `stdout`/`stderr`/`stdin` installation units; enabling `stdout` does not grant `stdin`; missing-capability source vs. source-free parity. |
| **SL04c** | **Host-Mounted Confined `std::fs` (Read-Only Wave 1 → Write Wave 2)** | `library/std/std/fs.kgr`, `crates/kagari-stdlib`, `crates/kagari-cli` | Handle-anchored confinement tests (`..`, absolute paths, symlinks), byte caps, partial-write & between-chunk cancellation behavior, default-deny verification across default `Engine`, CLI, and Wasm; regenerate `standard.kbc`/`standard.map`. |

---

### SL02 local acceptance

- Runtime: 16 selected native-lane tests, plus five strict-provenance Miri
  cases. The wrapped-reference witness checks growth across both live runs,
  peak-quota and interrupted staging rollback, and collection of edges removed
  from both ends. The checked Native pop test proves the removal survives a
  subsequent `Option` allocation failure.
- Std: 41 selected numeric, RNG and collection tests. The bounded-drive
  shuffle regression cancels after the first swap and observes `[0, 1, 2, 4, 3]`
  and the second seed-zero word, proving that the completed swap and the first
  draw remain committed.
- Regenerated Core before Std; `generate_standard_image -- --check` matched
  both `.kbc`/`.map` pairs. The separate `check_features.py --core-only`,
  `--standard-only` and `--boundaries-only` modes passed. Core's consumer runs
  powers without a frontend or Std. Std's consumer runs deque order, trait and
  cursor paths, RNG draws and shuffle, an arithmetic sample and swap bounds,
  retaining the existing checked-bindings tests.
- Artifact-only Wasm compilation, CLI source/artifact execution, Kagari fixture
  formatting and the four local quality gates passed. Browser execution, the
  full workspace matrix and performance measurements were not run.

### Original SL03 local acceptance (`92841ce44`)

- Six selected Std execution tests passed, including strict syntax and locations,
  integer/float round trips, Unicode escapes and decoded duplicates, deterministic
  formatting, DAG/cycle discrimination, exact output limit and cancellation inside
  a running parse. The standalone `check_features.py --standard-only` consumer
  passed, including a handwritten `ToJson` / `FromJson` round trip at `u64::MAX`
  exported by the default Release pipeline, with absent and mistyped value checks.
- The combined Std client initially exhausted the 1,000,000-record budget during
  optimized MIR evidence refresh. A bounded opaque `Bytes` operand went through
  the generic vector codec, charging one record per byte on top of the byte
  budget. The Exec wire codec now charges one operand record and its full wire
  length, without changing the wire format or removing the per-payload length
  cap. The same combined client passes after this change. Thirty Exec update,
  six compiler update-record and nineteen bytecode evidence tests passed.
- `generate_standard_image -- --check` matched both bundled pairs; only the Std
  pair changed. Compared with `46e61f1dc`, `standard.kbc` grew from 975,831 to
  1,973,489 bytes. `kg inspect --list-functions` reported 85 to 188 bodies and
  1,993 to 7,568 Compact words. Artifact growth is not a measurement of startup
  time, resident memory or JSON throughput.
- Dependency boundary checks, artifact-only Wasm compilation, fixture formatting
  and the four local quality gates passed. The CLI produced identical sorted JSON
  containing `u64::MAX` and negative zero from source and from a `.kbc` after
  deleting its source. No new unsafe or traced-storage code warranted Miri. Full
  workspace and platform execution remain CI scope.

The [post-SL03 Native parse probe](performance-baseline.md#sl03-native-json-parse-probe-windows-x64)
found substantial speedups even including conversion to the Kagari DOM, but it
was not retained. The user subsequently selected default `serde_json` semantics
instead of the original independent Kagari JSON policies. The new adapters
replace the authored codecs, not the DOM. No fallback parser or private Serde
number marker is used.

The [default Serde replacement measurements](performance-baseline.md#sl03-default-serde-codec-replacement-windows-x64)
show a 6.71×/4.48× paired gain on integer-array/mixed-record parsing and
2.46×/3.56× on formatting. Formatting those two inputs increased peak allocation
requests. Std image size fell from 1,973,489 to 1,259,356 bytes; this is not a
startup or executable-size claim. The Std pair was regenerated from LF sources;
the older image's two CRLF math anchors did not match a clean checkout.

The projected arrays/maps mutate through statically selected Unit-returning
bindings to avoid returning and rescanning each growing prefix in Host-enabled
actors. Ancestor checks use script fields rather than returning a growing path
through Native calls. Runtime retention checks still apply to values crossing
Native boundaries. Temporary Serde values are not charged to the Actor's managed
heap. Optional byte ceilings are not exact Rust allocation budgets. The Serde
performance measurements above predate host-configurable ceilings.

Eight selected Std tests passed, including Host-enabled JSON integration,
managed quota failure and reuse, and deterministic reader/writer cancellation.
The two adapter cancellation cases also passed strict-provenance Miri. The
independent `--standard-only` consumer, dependency boundaries, artifact-only
Wasm compilation and image consistency passed. CLI source and source-free
execution produced identical output with `u64::MAX` and negative zero. Fixture
formatting and the four local quality gates passed; full workspace and platform
execution remain CI scope.

The host-ceiling follow-up linked one stripped `.kbc` under three independent
installations (uncapped, input-only, output-only). The regression checks both
codec directions above the former 1 MiB default, inclusive boundaries, script
input limits that cannot raise host ceilings, and the output bytes added by
shared occurrences, escaping, and pretty printing. All five selected JSON and
two portable-installation tests passed. The two reader/writer tests passed under
strict-provenance Miri. The regenerated Std pair passed its consistency check;
`--standard-only`, `--boundaries-only`, artifact-only Wasm compilation, the CLI
Std I/O source/artifact regression, fixture formatting, and all four local
quality gates passed. The full workspace tests and platform execution matrix
remain CI scope.

## Native provider pilot

**Scope on 2026-12-12.** This is the bounded follow-up to the
[post-IP19 review](runtime-architecture-review.md#8-native-runtime-and-std-after-ip19).
It covers math, the Vec comparator and JSON. SL04 sequencing is unchanged.

- A single [inventory](../crates/kagari-stdlib/src/source.rs) collects each
  module's operations and storage for image construction and portable use.
  The source package still owns declarations, documentation and script
  policy. Std no longer needs its own `authored-source` feature. Physical
  co-location would change the build boundary and is deferred. Existing
  core numeric operations use the same inferred scalar bindings as math.
- `gcd(i, 2520)` decodes the exact scalar arguments and encodes the checked
  result through the ordinary typed adapter. The Rust function is captured
  once at registration. There is no per-call argument boxing. Scoped
  providers use a plain function pointer or installation-owned configuration.
  The [provider guide](native-registration.md#registering-operations-in-a-bundled-module)
  shows each route.
- `v.sort_by(cmp)` and its trait entry share a stable Rust merge sort.
  The original comparator returns `Ordering` directly. The scoped callback
  holds the linked signature and rooted callable. Named calls still select
  current code and closures keep their captured body. The default and key
  comparators keep their script semantics. A guard returning plain Rust data
  no longer reserves a promoted root. Scalar callbacks need no result root.
- Four JSON entry points now bind directly. The parser builds the same
  ordinary GC objects from the call-local Serde tree using checked Vec and
  map operations. String Hash and PartialEq still use selected witnesses.
  The writer visits dense entries without collecting keys or looking values
  up again. Scoped child roots and active-path identity checks allow shared
  subtrees and reject cycles. Serde staging and output buffering remain.
  Per-installation limits, cancellation, quota failures and Err traces use
  their existing owners. No JSON or Ordering opcode was introduced.
- The first implementation resolved a Rust nominal carrier into a full script
  type on every variant request. A separate allocation probe showed 11 Rust
  allocations per sort and 1,999 per parse, up from 6 and 1,912. Linking now
  admits only exact signature carriers and requested nested types reachable
  through their checked layouts. A call-local plan maps Rust carrier identities
  to the linked script type and layout. This removes repeated type construction
  while preventing an unrelated import from granting access. See
  [scoped values](architecture/runtime.md#scoped-native-values).

The [review's source comparison](runtime-architecture-review.md#87-draft-provider-api-for-a-standard-library-module)
documents Lua 5.4.9 module registration and comparator calls and PyO3 0.23.5
function adapters. The [scope review](runtime-architecture-review.md#84-recommended-simplifications-in-order)
uses OpenJDK 21 build 35 local-frame return promotion. Kagari additionally
authenticates typed imports, checks actor-local roots and keeps selected
bodies alive across reload. No foreign VM handle or dynamic dispatch model
was adopted.

### Pilot measurements

The [harness](../benchmarks/lua-comparison/examples/native_pilot/main.rs)
compiles and exports the [same source](../benchmarks/lua-comparison/workloads/native_pilot.kgr)
on both builds. It verifies a source-free artifact, links it, binds handles
and checks sums, stable element order and exact round-trip text outside the
timed calls. The sort input is 256 ascending i32 values keyed modulo 17.
JSON uses a canonical 2,979-byte document with 64 keys, nested objects,
arrays and Unicode. Parsing stores the DOM and writing uses that stored DOM.
Scalar batches each run 16,384 calls from a script loop.

Compare `97353144a` with the harness overlaid against the working tree.
Use Windows 11 Pro 26300, i9-12900K (24 logical CPUs), Rust and Cargo 1.100.0,
x86_64 MSVC, default Cargo parallelism and reused build caches. Both drivers
link the same Rust source at `-C opt-level=3` against their own Cargo Release
libraries. The benchmark enables SDK source, stdlib, jit, aot-build and
aot-load. Execution is single-threaded in the interpreter, with JIT and
automatic cancellation off. Build and run the equivalent targets with

```text
cargo build --release --locked -p kagari-lua-benchmark --example native_pilot --bin kagari-lua-benchmark
target/release/examples/native_pilot
target/release/kagari-lua-benchmark --interpreter-only --source-forms
target/release/kagari-lua-benchmark --interpreter-only --workload=arrays
target/release/kagari-lua-benchmark --interpreter-only --workload=maps
```

Run seven fresh process pairs per command, alternating baseline-first and
candidate-first. For the Lua controls use `--reverse` on pairs 3, 4 and 7.
Each execution time is a median of seven process medians, with three warmups
and eleven samples per process. Speed ratios are the median and range of the
seven paired baseline/candidate times. Setup is measured once per process.
The five pilot cases compare Kagari revisions. Only the three controls use
vendored PUC Lua 5.4.9 via mlua.

| Workload | Baseline µs | Pilot µs | Paired speed ratio [min, max] | Faster pairs |
| --- | ---: | ---: | ---: | ---: |
| gcd batch | 1,154.7 | 1,151.9 | 1.000 [0.852, 1.019] | 4/7 |
| f64 lerp batch | 814.2 | 802.1 | 1.015 [0.745, 1.054] | 4/7 |
| Vec.sort_by | 597.0 | 405.9 | 1.491 [0.956, 1.548] | 6/7 |
| JSON parse | 635.9 | 309.3 | 2.045 [1.350, 2.180] | 7/7 |
| JSON stringify | 959.6 | 104.3 | 9.233 [7.148, 9.644] | 7/7 |
| forms_host_callback | 169.3 | 167.8 | 1.006 [0.990, 1.079] | 5/7 |
| arrays | 1,113.8 | 1,146.6 | 0.996 [0.948, 1.004] | 1/7 |
| maps | 2,731.4 | 2,641.6 | 1.024 [1.005, 1.049] | 7/7 |

Pilot pair five slowed across workloads and remains in the sample. Installation,
compilation and export together took 368.40 → 340.88 ms. Decode, verification
and linking together took 60.23 → 56.37 ms. Each improved in six pairs.
These timings include changes in reachable script code and metadata. They
do not isolate compiler or linker performance.

For the three controls, candidate-group Lua medians were 166.7, 77.4 and
72.9 µs. Paired Kagari/Lua times were 1.013× [0.975, 1.107] for the shared
Rust callback, 14.639× [14.320, 15.043] for arrays and 36.199× [34.093, 37.598]
for maps. The scalar inference change has no clear throughput effect.
The arrays control was slightly slower in six pairs. Its repeated Vec
operations still use the existing argument, ownership and lane checks.
Maps still perform hash, probe and access work per operation. Focus the next
investigation on shared carrier and storage access in the
[open review](runtime-architecture-review.md#84-recommended-simplifications-in-order).
These controls provide no direct Lua JSON or comparator comparison.

Separate probes exported the harness artifact and inspected it with
`kg inspect`. The two math loops kept `CallNative`. The sort and JSON callers
changed from `CallDirect` into script wrappers to `CallNative`. Counting
comparisons with a script static in a separate run gave 1,592 calls per sort
on both builds. The new reference result uses one scoped root per comparison,
retired with that comparison. The old Bool wrapper needed a second script
call. For allocation diagnostics, wrap Rust's system allocator and count
`alloc`, `alloc_zeroed` and `realloc` only around each operation. The warmed
medians per batch or call were zero on both scalar paths, 6 → 3 for sorting,
1,912 → 1,910 for parsing and 744 → 409 for writing. These are Rust allocator
requests, excluding managed objects allocated within existing GC pages.
Parsing still constructs the full DOM. The largest gain came from eliminating
writer accessor callbacks, key snapshots and repeated map lookup together.

### Pilot validation

The stripped artifact tests cover inferred scalar calls, nested access
rejection, wrong payloads, exact applications and direct Native member calls
without a script frame. A missing UTF-8 provider had masked the member
failure. Direct calls now take the invocation lease when no script frame
exists. The synthetic reentry fixture also needed initializer evidence for
its two statics and nested closure before verification would reach the VM.
No verifier checks were removed.

Transient build failures included an omitted `Err` import during image
generation and short-lived parameter or traversal borrows. Restoring the
import, binding the parameter slice as a constant and tying the collection
to its traversal scope resolved them. The facade whitelist matches the
formatted public declaration. The Std image and map were regenerated
without changing format or ABI identifiers.

Local checks passed for the runtime source-free Option and callback contracts,
the external provider and scalar cases in `core_calls`, the SDK member
regression, Std math, sort, hash, JSON, documentation and portable installation.
Cancellation-enabled runs sampled the sort and JSON contracts, including
bounded reader and writer cancellation. Four focused reentry, reference
callback, scope and structural edit tests also passed strict-provenance Miri
(2026-11-25 nightly targeting x86_64 Linux). This sampled root handling and
did not run the full Serde or compiler pipeline under Miri.

Std image consistency, the feature boundary check, formatting of the four
changed Kagari sources, structure checks, workspace formatting, all-target
workspace Clippy with warnings denied and diff checks passed. The full
workspace tests and platform/backend matrix remain CI scope.

## Native API and storage follow-up

**Implementation complete.** The [joint review](runtime-architecture-review.md#9-native-api-and-collection-storage-after-the-pilot)
uses `e9c2e80c9` as the comparison point. The SL04 feature queue is independent.

1. **Registration and admission.** Bundled selectors and external
   `HostPackage::bind_native` use one sealed conversion for scalar functions,
   `typed::<N>()` and scoped adapters. Open declarations and concrete imports
   have distinct checks. Host policies, receiver loans and VM operations
   retain separate authorization.
2. **Linking and invocation.** Immutable image-local descriptors and prepared
   argument coordinates replace per-value storage ownership and prefix scans.
   Direct and selected calls share dispatch. Snapshot entry reuses admission,
   and callbacks adopt their already populated reference root. Single-field
   enum reads avoid a payload snapshot. String cursor progress belongs to
   the outer invocation. See the [runtime contract](architecture/runtime.md#scoped-native-values).
3. **Bound storage.** Vec, deque, maps, sets, String providers, random and
   external examples use scoped owner handles. Prefix and ring operations
   enforce their respective shape and element checks. A short edit loan
   publishes prevalidated dense row and index changes. JSON traverses one
   rooted pair per entry and reads each container length once.
4. **Migration.** Removed the generic provider trait, separate lane IDs,
   old binders and split Core and Std inventory builders. The
   [current SDK guide](native-registration.md) replaces builder examples.
   Existing images reproduce byte-for-byte. No ABI identifiers changed.

### Registration evidence

- The open validator skipped bare binders. It now compares every carrier
  before substitution. Linking independently rechecks each application.
  The same declaration accepts the correct binder with equal and different
  substitutions and rejects its swapped schema at installation. The two
  optional pair encodings now share one ordered schema and layout.
- The source-free layout test originally linked an explicit request for a
  private record. Discovery consumed the request before checking visibility.
  Each requested layout must now be present in that call's prepared plans.
  Field carriers use the signature type traversal before array and callback
  access preparation. The same fixture reads a `[u16]` carried only in an
  enum payload while the private record travels opaquely.
- Local selection covered 12 Runtime unit tests for registration, source-free
  layouts, callbacks, typed applications, loans and UTF-8 cursors. Five
  Runtime `core_calls` cases covered external providers, publication, scalar
  calls and cleanup. Eight Std tests covered math, Vec sorting, hash collisions
  and mixed pairs, JSON and the portable map. One SDK `artifact_features`
  test covered inherent members. Core and Std image checks, fixture formatting,
  structure, formatting, workspace Clippy and diff checks passed. An initial
  Cargo filter named two modules as targets. Both ran under `core_calls`.
  Full workspace tests and backend matrices remain with CI. No root or loan
  kernel changed.

### Registration measurements

Compared the pilot at `e9c2e80c9` with this checkpoint using the
[pilot driver, machine, toolchain, features and build procedure](#pilot-measurements).
Run just `target/release/examples/native_pilot` for each build. Use two
series of seven fresh process pairs alternating order, starting with the
pilot in the first series and the candidate in the second. Retain all
samples. The second pair of the first series had unusually high candidate
times across all five execution cases, prompting the repeat. No cause was
isolated. Columns show medians of process medians in µs, then the median
and range of paired pilot/candidate ratios. Setup observations include
installation with compilation and export, then verification with linking.

| Workload | First pilot → candidate | First ratio [min, max] | Repeat pilot → candidate | Repeat ratio [min, max] |
| --- | ---: | ---: | ---: | ---: |
| Install, compile and export | 396143.8 → 393064.9 | 1.015 [0.839, 1.468] | 342626.0 → 344056.6 | 0.991 [0.977, 1.007] |
| Verify and link | 62535.0 → 59737.4 | 0.990 [0.845, 1.330] | 55864.5 → 56189.8 | 0.992 [0.931, 1.040] |
| gcd batch | 1171.4 → 1164.8 | 0.990 [0.723, 1.025] | 1147.7 → 1148.1 | 0.993 [0.983, 1.009] |
| f64 lerp batch | 832.5 → 818.9 | 1.021 [0.629, 1.037] | 799.5 → 791.1 | 1.003 [0.974, 1.033] |
| Vec.sort_by | 416.0 → 412.5 | 1.007 [0.621, 1.035] | 398.2 → 399.7 | 0.995 [0.970, 1.006] |
| JSON parse | 331.2 → 328.3 | 0.996 [0.514, 1.105] | 308.2 → 315.4 | 0.985 [0.923, 1.046] |
| JSON stringify | 110.7 → 106.6 | 1.021 [0.583, 1.082] | 105.8 → 103.8 | 1.031 [0.965, 1.054] |

The checkpoint changes registration and linking. Every range crosses
parity. These observations establish no stable overall execution gain or
regression. The collection controls and Host reference follow below.

### Final collection controls

Instrument temporary source copies of `e9c2e80c9` and the migrated tree.
Use the [pilot build](#pilot-measurements) and run
`kagari-lua-benchmark --check --interpreter-only --workload=arrays` and
`--workload=maps` separately. Count entries only around one `run_entry`.
Sum `GcHeap::read_lane_native` and `edit_lane_native` as visits.
Count argument zero captures by scope ID, treating captures after the first
within that scope as repeats. No instrumented time enters the comparisons.

| One interpreter entry | Arrays before → after | Maps before → after |
| --- | ---: | ---: |
| Read visits | 14000 → 4000 | 22272 → 19866 |
| Edit visits | 4000 → 4012 | 7397 → 4009 |
| Total visits | 18000 → 8012 | 29669 → 23875 |
| Argument zero captures | 8000 → 8000 | 6000 → 4000 |
| Repeated captures | 0 → 0 | 2000 → 0 |
| Individual lane selections → owner bindings | 8000 → 8000 | 24000 → 4000 |

Array append retried on full capacity 12 times. Count guard entries and
growth separately. Neither changed. Arrays entered zero guards and maps
entered 4000. Each of `lane_target_bytes` and `resize_lane_targets` ran
12 times for arrays and nine for maps. Checksums matched Lua and both
Kagari versions at 286670 and 47995 respectively. The separate Host-enabled
opaque-array test checks retention rejection and error order for full and
out-of-bounds writes. No Host traversal cost is inferred from the integer
controls.

### Final Native measurements

Before the last change, two seven-pair interpreter runs measured median
pilot/candidate ratios of 0.979 and 0.976 for sorting. Each comparison
acquired the same Vec twice. The pair read used for a map row now accepts
two independent coordinates on one owner. Sorting and deduplication use
one loan to read both elements, protect any references and release the
loan before the callback. This removes a repeated operation without
pinning a heap view across script execution. Timing alone cannot isolate
its contribution.

Compare `e9c2e80c9` with the final migration using the
[pilot machine, toolchain, features, build and commands](#pilot-measurements).
Use two complete seven-pair series, alternating process order and starting
the second series with the candidate. No instrumentation, concurrent builds
or Miri runs during measurement. Keep all 14 pairs, including noisy samples.
Each execution is the median of 11 samples after three warmups per process.
Setup is sampled once per process. Columns show medians across processes
and medians with full ranges of within-pair time ratios. A pilot/candidate
ratio above one favors the migration. Only the controls run Lua, paired
with the candidate in the same process.

| Workload | Pilot µs | Candidate µs | Pilot/candidate [min, max] | Faster pairs | Candidate/Lua [min, max] |
| --- | ---: | ---: | ---: | ---: | ---: |
| Install, compile and export | 443,088.3 | 449,057.4 | 0.981 [0.826, 1.407] | 6/14 | — |
| Verify and link | 70,084.0 | 72,849.5 | 0.991 [0.888, 1.123] | 7/14 | — |
| gcd batch | 1,348.8 | 1,256.0 | 1.065 [0.921, 1.203] | 11/14 | — |
| f64 lerp batch | 992.4 | 900.5 | 1.193 [0.842, 1.422] | 13/14 | — |
| Vec.sort_by | 470.8 | 470.4 | 1.175 [0.874, 1.294] | 10/14 | — |
| JSON parse | 404.1 | 349.8 | 1.255 [0.845, 1.600] | 10/14 | — |
| JSON stringify | 128.4 | 112.0 | 1.282 [0.891, 1.594] | 11/14 | — |
| forms_host_callback | 197.8 | 177.0 | 1.212 [0.717, 1.646] | 8/14 | 0.937 [0.741, 1.069] |
| arrays | 1,418.1 | 691.5 | 1.906 [1.203, 2.853] | 14/14 | 8.355 [5.262, 9.970] |
| maps | 3,329.6 | 2,316.8 | 1.468 [0.909, 2.405] | 13/14 | 25.961 [22.973, 33.338] |

Arrays and maps improved most consistently and still trail Lua. Guard
counts and growth did not fall. Further attribution needs a separate
breakdown of VM calls, checked result construction and hash probes.
The callback control calls a shared scalar Rust function. It exercises
neither Host state nor loans. Its two series disagree (1.284 and 0.948),
so the sample establishes no stable advantage. Setup also varied. For
sorting, 10 pairs favored the migration but the two absolute medians
were nearly equal. The median of paired ratios need not equal the ratio
of medians. Avoid extrapolating a fixed speedup from these runs.

### Final validation

Runtime samples exercise mixed banks across reload, malformed unused
scalars, GC aliases, exact selected requirements, cursor delivery, UTF-8,
wrapped reference rings, staged failures, deque pop before an allocation
fault and Host containment. The cancellation-enabled sample also reconnects
an old storage tag after a publication gap. The external `core_calls`
selection covers independent same-type lanes and ordered storage publication.
Std samples cover JSON quotas and aliases, math, Vec sorting, hash probes,
mixed row roots, read guards, cursor invalidation and reload. SDK samples
cover direct members and real JIT callback unwind, retained closures and
cancellation.

Seven Runtime tests passed under Miri 0.1.0 (`6c709eb428`), using
`cargo +nightly miri test --locked -p kagari-runtime --target x86_64-unknown-linux-gnu --lib`
with `MIRIFLAGS=-Zmiri-strict-provenance`. The selection covers dense row
validation, staged growth across collection, root promotion and reuse,
callback references, Host retention rejection, ring commit on failure and
reentry after a trap. The additional source-backed
`scoped_callback_return_survives_gc_and_can_feed_a_scalar_callback`
passed normally. Miri isolation rejected the compiler's working directory
query. The retry with isolation disabled was stopped after eight minutes
in the compiler. This case has no Miri verdict.

Reading a reference and the final rebuilt u32 slot in one loan first
failed the exact scalar check in the Runtime test and Miri. The test
fixture assigned lane tokens by position without registering builtins.
The fixture now uses the linker's type interner, including for repeated
lane types. The mixed read checks both values. A failed second read also
checks that the first field retains no new root. Both runs passed on retry.

The swapped-receiver SDK test initially expected a link failure. Swapping
the real Vec and HashSet selectors now fails earlier during installation.
The test checks the metadata conflict and exact mismatch diagnostic and
still links the unmodified map. Core and Std image comparison, the
`--boundaries-only`, `--native-enums-only` and `--standard-only` modes of
`scripts/check_features.py` passed. No shipped artifact regeneration was
necessary. The local structure, formatting, workspace Clippy and diff
checks passed after removing redundant copies of scoped values and
correcting a module import. Full workspace tests, exhaustive backend and platform
matrices remain CI work.

### Mechanisms and limits

- Wasmtime 32.0.0 [wraps a typed host function](https://github.com/bytecodealliance/wasmtime/blob/v32.0.0/crates/wasmtime/src/runtime/func.rs#L808-L819)
  and [calls a typed handle](https://github.com/bytecodealliance/wasmtime/blob/v32.0.0/crates/wasmtime/src/runtime/func/typed.rs#L90-L101)
  with the current store and GC checks. Kagari keeps separately authorized
  declarations, split argument banks and reload-aware provider selection.
- [OpenJDK 21 build 35](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/prims/jni.cpp#L609-L624)
  protects a returned object while retiring a local handle frame. Kagari
  can use the already reserved parent root. Scalar results need no such slot.
- [hashbrown 0.15.5](https://github.com/rust-lang/hashbrown/blob/v0.15.5/src/map.rs#L1735-L1761)
  uses one lookup to select replacement or insertion under exclusive access.
  Kagari has script callbacks, aliases and separate index lanes. Only the
  short-lived probe result transfers. No borrowed bucket survives a callback.

## 4. Local Quality Gate (Every Phase)

At every `SL01`–`SL04c` checkpoint:
- Focused tests on affected crates (`kagari-runtime`, `kagari-stdlib`, `kagari`,
  `kagari-cli`, plus `kagari-web` artifact-only check on `SL01`/`SL04a`–`SL04c`);
- Bundled image consistency check (**Core + Std pairs** on `SL01` and `SL02`; Std pair on
  `SL03`–`SL04c`);
- Targeted Miri for any `unsafe` or new traced/buffer code;
- Standard local gates:
  ```text
  uv run --locked scripts/check_structure.py
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
  git diff --check
  ```
- Full workspace test matrix remains CI scope.
