# Standard Library & Core `String` Expansion Plan (`SL01`–`SL04`)

**Status:** Queued; not started. Activation follows
[Native collections final acceptance](implementation-roadmap.md#native-collections-final-acceptance).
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
     transcendental `FloatMath` functions specify domain/special-value/width
     and accuracy bounds, not cross-platform bit-for-bit equality.)*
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

**Already present (11 methods + core protocols):**
`len`, `is_empty`, `contains`, `starts_with`, `ends_with`, `find`, `slice`,
`replace`, `trim`, `trim_start`, `trim_end`, plus `Default`, `PartialEq`, `Eq`,
`PartialOrd`, `Ord`, `Hash`, `Display`, `Debug`.

**Additions owned by `SL01`:**

| Group | Target API | Contract & Safety Notes |
| :--- | :--- | :--- |
| **Search & stripping** | `rfind(self, pattern: String) -> Option<u64>`<br>`strip_prefix(self, prefix: String) -> Option<String>`<br>`strip_suffix(self, suffix: String) -> Option<String>`<br>`split_once(self, sep: String) -> Option<(String, String)>`<br>`rsplit_once(self, sep: String) -> Option<(String, String)>` | Byte offsets match `find`; empty patterns follow existing UTF-8 boundary rules. |
| **Safe slicing & inspection** | `get_slice(self, start: u64, end: u64) -> Option<String>`<br>`is_char_boundary(self, index: u64) -> bool`<br>`char_count(self) -> u64` | `get_slice` returns `None` instead of trapping on invalid bounds or mid-codepoint offsets; `char_count` counts Unicode scalar values distinct from byte `len()`. |
| **Case & transforms** | `to_lowercase(self) -> String`, `to_uppercase(self) -> String`<br>`to_ascii_lowercase(self) -> String`, `to_ascii_uppercase(self) -> String`<br>`repeat(self, count: u64) -> String`<br>`replacen(self, from: String, to: String, count: u64) -> String` | Enforces `MAX_STRING_BYTES`, heap byte limit, and chunked cancellation polling; overflow on `len * count` traps cleanly. |
| **Core lazy iterators (new contract; no duplicate legacy `split -> List<String>` wrapper)** | `chars(self) -> Chars` (`Iterator<Item = char>`)<br>`char_indices(self) -> CharIndices` (`Iterator<Item = (u64, char)>`)<br>`bytes(self) -> Bytes` (`Iterator<Item = u8>`)<br>`lines(self) -> Lines` (`Iterator<Item = String>`)<br>`split(self, sep: String) -> Split` (`Iterator<Item = String>`)<br>`split_whitespace(self) -> SplitWhitespace` (`Iterator<Item = String>`) | Explicitly specify `split` item sequences for leading/trailing/adjacent separators, empty string, and empty separator; migrate legacy `split` fixtures while preserving valid empty-field & Unicode-boundary assertions. All allocating cursors **advance position only after successfully publishing the current item** so cancellation or quota failure never swallows an item. |
| **Construction & `StringBuilder`** | `String::from_char(ch: char) -> String`<br>`String::from_utf8(bytes: [u8]) -> Result<String, Utf8Error>`<br>`StringBuilder` (`new`, `with_capacity`, `push_str`, `push_char`, `len`, `is_empty`, `clear`, `to_string`) | `StringBuilder` requires a **compact accounted byte buffer** (not 1 `u64` per UTF-8 byte in `ScalarBuffer`); select/define the bounded byte storage path inside `SL01` and test temporary peak bytes when materializing the final `String`. |

Migrate the [legacy eager split fixture](../crates/kagari/tests/fixtures/language/string_methods/ordinary/split_is_eager_preserves_empty_fields_and_constructs_a_rooted_list.kgr)
to the lazy API while preserving empty-field, Unicode and encounter-order assertions.

**Bundled-image synchronization rule (`SL01`):**
Because `installation/compact.rs` (`verify_foundation`) verifies exact equality
between the embedded Core pair and the Core contracts inside `standard.kbc`,
adding Core `String` declarations **must regenerate and verify BOTH the Core
pair (`core.kbc`/`core.map`) AND the Std pair (`standard.kbc`/`standard.map`)
in `SL01`**, testing both core-only and Core+Std installation.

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

**New container owned by `SL02`:**
- **`VecDeque<T>` & `DequeIter<T>`:** `new`, `with_capacity`, `len`,
  `is_empty`, `push_front`, `push_back`, `pop_front`, `pop_back`, `front`,
  `back`, `get`, `clear`, `iter`, `FromIterator`, `Iterable`, `PartialEq`,
  `Eq`, `Debug`, `Default`.
  - Built directly on `NativeData` head/len metadata + Runtime-owned
    `ScalarBuffer` / `EdgeBuffer` lanes.
  - **Mandatory contracts:** Reference `pop_front`/`pop_back` must clear the
    vacated `EdgeBuffer` slot so removed objects are not retained by GC;
    wrap-around resize must preserve logical element order.

---

### 2.3 Math & Deterministic Random (`library/std/std/math.kgr`, `std::random`) — `SL02`

**Already present:**
- [library/core/core/num.kgr](../library/core/core/num.kgr): `abs`, `ceil`,
  `clamp`, `floor`, `fract`, `from_bits`, `to_bits`, `is_finite`,
  `is_infinite`, `is_nan`, `max`, `min`, `round`, `sqrt`, `trunc`,
  `rotate_left`, `rotate_right`, and `checked_*`/`overflowing_*`/
  `saturating_*`/`wrapping_*` for add/sub/mul/div/rem.
- [library/std/std/math.kgr](../library/std/std/math.kgr): `FloatMath`
  (`f32`/`f64`) with `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2`,
  `exp`, `ln`, `powf`, `powi`.

**Additions owned by `SL02`:**

| Group | Target API | Contract & Precision Notes |
| :--- | :--- | :--- |
| **Constants (`f32` & `f64`)** | `PI`, `TAU`, `E`, `FRAC_PI_2`, `FRAC_PI_4`, `SQRT_2`, `LN_2`, `LN_10` | Module constants (`std::math::f64::PI`, `std::math::f32::PI`, etc.); zero runtime cost. |
| **Extended `FloatMath` (`f32` & `f64`)** | `log2`, `log10`, `log(base)`, `exp2`, `exp_m1`, `ln_1p`, `cbrt`, `hypot(other)`<br>`sinh`, `cosh`, `tanh`, `asinh`, `acosh`, `atanh`<br>`signum`, `to_radians`, `to_degrees`, `lerp(target, t)` | Matching-width semantics (no implicit `f32 -> f64` widening). Because methods delegate to host Rust float ops, promise domain, special-value (NaN/Inf/signed-zero), width, and documented accuracy bounds—**not** cross-platform bit-identical transcendental outputs. |
| **Integer helpers (single owner)** | `gcd`, `lcm` (in **`std::math`**); `checked_pow`, `wrapping_pow`, `saturating_pow` (in **`core::num`** alongside `checked_add`/`mul`, or all in `std::math`—pick **one** owner and never duplicate parallel entries across Core and Std). | Exact checked overflow semantics. |
| **Deterministic PRNG (`std::random`)** | `Rng::from_seed(seed: u64)` with `next_u64`, `next_f64`, `range_i64(min, max)`, `next_bool`; `shuffle(rng, vec)` written as a plain Kagari library algorithm over `Rng` + public `Vec` ops (no Rust-side generic container access needed). | Reproducibility is promised **only** for the pinned algorithm (`SplitMix64` seed expansion + `Xoshiro256++`), exact `next_f64` bit extraction, exact integer range endpoints, and unbiased rejection sampling, validated by golden output vectors. No implicit global entropy source. |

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
| **SL01** | **Core `String` Expansion & `StringBuilder`** | `library/core/alloc/string.kgr`, `crates/kagari-runtime/src/native/bundled/string/`, `crates/kagari-core-image`, `crates/kagari-stdlib` | Regenerate and verify **BOTH Core pair (`core.kbc`/`core.map`) AND Std pair (`standard.kbc`/`standard.map`)**; test core-only AND Core+Std installation; UTF-8 boundary, `char_indices`, `split` edge cases (empty/adjacent/leading/trailing/empty sep), cursor non-advancement on cancel/OOM, compact byte-buffered `StringBuilder` peak accounting, migrate the deferred eager `split` fixture, and `scripts/check_features.py --core-only --boundaries-only`. |
| **SL02** | **`VecDeque<T>`, `std::math` & `std::random`** | `library/std/std/collections.kgr`, `library/std/std/math.kgr`, `library/std/std/random.kgr`, `crates/kagari-stdlib` | `VecDeque` wrap-around resize + popped ref-slot clearing (GC release proof) + Miri; `FloatMath` domain/special-value/accuracy tests; single-owner integer helpers; deterministic `Rng` golden sequence & unbiased range tests; library-level `shuffle`; regenerate `standard.kbc`/`standard.map`. |
| **SL03** | **`std::json` (Bounded `JsonValue` + `ToJson`/`FromJson`)** | `library/std/std/json.kgr`, `crates/kagari-stdlib` | Zero-privilege implementation (no raw GC slots or Runtime JSON hooks); `u64` precision (`Uint(u64)` or `NumberRange`, never silent `f64`), duplicate-key & output-order tests, shared-DAG (valid) vs. true-cycle (`JsonError::Cycle`), `NaN`/`Inf`, depth/byte limits, `Fault::Cancelled` precedence over `Result::Err`, and `ToJson`/`FromJson` round-trip tests. |
| **SL04a** | **Pure Lexical `std::path`** | `library/std/std/path.kgr`, `crates/kagari-stdlib` | Unix/Windows/Wasm lexical syntax tests; zero host permissions; Wasm build check. |
| **SL04b** | **Per-Capability `std::io` Streams** | `library/std/std/io.kgr`, `crates/kagari-stdlib`, `crates/kagari-runtime` (`installation/compact.rs`, public `bind_host_text`) | Independent `stdout`/`stderr`/`stdin` installation units; enabling `stdout` does not grant `stdin`; missing-capability source vs. source-free parity. |
| **SL04c** | **Host-Mounted Confined `std::fs` (Read-Only Wave 1 → Write Wave 2)** | `library/std/std/fs.kgr`, `crates/kagari-stdlib`, `crates/kagari-cli` | Handle-anchored confinement tests (`..`, absolute paths, symlinks), byte caps, partial-write & between-chunk cancellation behavior, default-deny verification across default `Engine`, CLI, and Wasm; regenerate `standard.kbc`/`standard.map`. |

---

## 4. Local Quality Gate (Every Phase)

At every `SL01`–`SL04c` checkpoint:
- Focused tests on affected crates (`kagari-runtime`, `kagari-stdlib`, `kagari`,
  `kagari-cli`, plus `kagari-web` artifact-only check on `SL01`/`SL04a`–`SL04c`);
- Bundled image consistency check (**Core + Std pairs** on `SL01`; Std pair on
  `SL02`–`SL04c`);
- Targeted Miri for any `unsafe` or new traced/buffer code;
- Standard local gates:
  ```text
  uv run --locked scripts/check_structure.py
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
  git diff --check
  ```
- Full workspace test matrix remains CI scope.
