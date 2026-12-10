# Standard Library & Core `String` Expansion Plan (`SL01`–`SL04`)

**Status:** `SL01` and `SL02` implemented and locally verified. `SL03`–`SL04c`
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

### 2.4 JSON (`library/std/std/json.kgr`) — `SL03` (Bounded DOM + Explicit Traits First)

**Design constraint (zero-privilege Stdlib):**
Direct streaming typed JSON reading `CodeLease::aggregates` and raw GC slots is
**explicitly excluded from v1**. Existing `SerdeDto` requires host-preinstalled
exact schemas, and "all fields `pub`" does not establish complete construction
authority for nested types, readonly fields, or publication timing. If a
zero-DOM typed JSON path is ever justified by real workloads later, it must be
designed separately around checked compiler/runtime contracts without exposing
raw GC slots or JSON special cases in Runtime.

**First-version `SL03` scope (100% zero-privilege):**

1. **Dynamic DOM (`JsonValue`):**
   ```text
   pub enum JsonValue {
       Null,
       Bool(bool),
       Int(i64),
       Uint(u64), // Or explicitly document Int(i64)-only + JsonError::NumberRange for > i64::MAX; NEVER silently degrade u64 to f64
       Float(f64),
       String(String),
       Array(Vec<JsonValue>),
       Object(HashMap<String, JsonValue>),
   }
   ```
2. **Bounded Parse & Stringify API:**
   - `parse(text: String) -> Result<JsonValue, JsonError>`
   - `parse_with_limits(text: String, max_depth: u64, max_bytes: u64) -> Result<JsonValue, JsonError>`
   - `stringify(value: JsonValue) -> Result<String, JsonError>`
   - `stringify_pretty(value: JsonValue, indent: u64) -> Result<String, JsonError>`
   - Helpers: `is_null`, `as_bool`, `as_i64`, `as_u64`, `as_f64`, `as_str`,
     `as_array`, `as_object`, `get(key)`, `get_index(i)`.
3. **Explicit `SL03` Semantic Contracts (Specified Upfront):**
   - **Duplicate keys:** Explicitly specify policy (e.g., last-wins vs. reject;
     recommend deterministic last-wins in `parse`, optional strict mode if
     needed).
   - **Output key ordering:** Specify whether object key output order is
     unspecified or deterministically sorted (do not rely on hash seed order in
     tests).
   - **Shared DAG vs. true cycle:** A shared `Vec`/`HashMap` referenced twice
     as sibling branches in a JSON tree is a valid **DAG** (serialized twice,
     subject to output byte limit), **not** a cycle; only an active-ancestor
     back-edge during traversal returns `Err(JsonError::Cycle)`.
   - **Resource limits & errors:** `JsonError` carries byte offset/line/column
     and kind (`Syntax`, `NumberRange`, `NonFiniteNumber`, `DepthLimit`,
     `SizeLimit`, `Cycle`). Engine cancellation propagates as Runtime
     `Fault::Cancelled` (never promised as a catchable `JsonError::Cancelled`).
4. **Explicit Conversion Traits (`ToJson` / `FromJson`):**
   ```text
   pub trait ToJson {
       fn to_json(self) -> JsonValue;
   }

   pub trait FromJson {
       fn from_json(value: JsonValue) -> Result<Self, JsonError>;
   }
   ```
   Cleanly supports custom struct/enum JSON mapping in pure Kagari today and
   remains compatible with future language-level `#[derive(...)]`.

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
| **SL03** | **`std::json` (Bounded `JsonValue` + `ToJson`/`FromJson`)** | `library/std/std/json.kgr`, `crates/kagari-stdlib` | Zero-privilege implementation (no raw GC slots or Runtime JSON hooks); `u64` precision (`Uint(u64)` or `NumberRange`, never silent `f64`), duplicate-key & output-order tests, shared-DAG (valid) vs. true-cycle (`JsonError::Cycle`), `NaN`/`Inf`, depth/byte limits, `Fault::Cancelled` precedence over `Result::Err`, and `ToJson`/`FromJson` round-trip tests. |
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
