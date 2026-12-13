# ModuleIdentity and PackageId Compact Representation

Status: implemented from baseline `da562ee3a`; CI and the test failures below
remain open. The [module-loading specification](spec/module-loading.md#module-identity-and-package-roots)
owns the path limits; [architecture](architecture.md#definition-identity-ownership)
owns the current distinction between declaration names, membership and file-local references.
The table-specific design below describes the original migration, not the current in-memory identity model.
The current owner is `kagari-base`. This historical plan retains the crate names,
commands and wire-compatibility contract used to replace the original
`String`/`Vec<String>` representations of `PackageId` and `ModuleIdentity`.

## 1. Purpose and Scope

`ModuleIdentity` is a context-free, portable logical module identifier used
simultaneously as:

1. A public boundary value (source files, package preludes, native
   registrations, runtime `Module` handles, diagnostics, errors).
2. A deterministic map/set key (`BTreeMap`/`BTreeSet`/`HashMap`/`HashSet`)
   outside a single `DefinitionTable` scope.
3. A serialized wire record (`bincode` in artifacts/portable identity tables,
   and self-describing `serde` formats such as JSON/TOML).

This change replaces the internal storage and encapsulates the fields of
`PackageId` and `ModuleIdentity` so that cloning, key storage, equality checks,
hashing and prefix queries are lightweight without introducing global interning
or changing the serialized wire format.

### In scope

- Replace `PackageId(pub String)` with an encapsulated `Arc<str>` handle.
- Replace `ModuleIdentity { pub package, pub path: Vec<String> }` with an
  encapsulated `Arc<ModuleIdentityData>` holding a shared `PackageId`, a single
  contiguous UTF-8 path buffer (`Box<str>`), inline segment end offsets
  (`SmallVec<[u16; 4]>`), and a process-local precomputed `u64` hash.
- Preserve exact segment-wise `Ord`, exact `Display` formatting, exact
  `validate_source`/`within_path_limit` separation, and byte-identical `serde`
  wire encoding (including `MAX_IDENTITY_PATH_SEGMENTS` preflight decoding
  limits).
- Remove double `Arc<ModuleIdentity>` wrapping inside `DefinitionTable` and
  generalize `DefinitionTable::lookup_module_path` to borrowed segment
  iterators.
- Unbox `ArtifactValidationError::ModuleIdentityMismatch` now that
  `ModuleIdentity` is 8 bytes.
- Migrate all workspace callers, tests, examples, libraries, benchmarks and
  inline doc examples from direct field access/mutation to the encapsulated
  API.

### Explicit deferrals (out of scope)

- Migrating context-owning maps (such as `ExportTable.namespaces` in
  [exports.rs](https://github.com/kagari-lang/kagari/blob/da562ee3a/crates/kagari-contract/src/exports.rs), `NativeCatalog`, or
  compiler `interface_tables`) from `ModuleIdentity` keys to `ModuleHandle`
  keys. That remains a separate ownership refactor.
- Changing `DefinitionPath` storage layout beyond updating its `self.module`
  accesses.
- Process-global interning (`ArcIntern`/`ustr`/global weak tables): explicitly
  rejected because Kagari targets isolated multi-runtime host embedding and
  requires deterministic segment-wise `Ord` (which pointer ordering cannot
  supply).

## 2. Baseline Behavior and Diagnosis

In [identity.rs](https://github.com/kagari-lang/kagari/blob/da562ee3a/crates/kagari-common/src/identity.rs), the types at the baseline
were:

```rust
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PackageId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ModuleIdentity {
    pub package: PackageId,
    #[serde(deserialize_with = "module_path")]
    pub path: Vec<String>,
}
```

Concrete defects in this layout:

1. **Fragmented allocations and deep clones**: `ModuleIdentity` for
   `pkg::a::b` requires 4 heap allocations (`PackageId` + `Vec` + 2 `String`s)
   and occupies 48 bytes on the stack. Every `.clone()` deep-copies all
   allocations. `ArtifactValidationError::ModuleIdentityMismatch` in
   [artifact.rs](../crates/kagari-bytecode/src/artifact.rs) had to wrap both
   fields in `Box<ModuleIdentity>` to keep error enum size down.
2. **Double wrapping in `DefinitionTable`**:
   [the former table](https://github.com/kagari-lang/kagari/blob/da562ee3a/crates/kagari-common/src/identity/table.rs) stores
   `Vec<Arc<ModuleIdentity>>` and `HashMap<Arc<ModuleIdentity>, u32>`, adding
   an extra `Arc` indirection on top of the inner heap allocations.
3. **Exposed mutable fields**: `pub package` and `pub path` lock in the
   `Vec<String>` representation. Across production code, in-place mutation of
   `path` is almost exclusively child-module derivation (`path.push(...)`),
   while visibility ([visibility.rs](../crates/kagari-types/src/visibility.rs))
   and lint policy ([policy.rs](../crates/kagari-lint/src/policy.rs)) only need
   package equality and path-prefix checks.
4. **Pointer chasing on `Eq`/`Hash`/`Ord` and allocation on `Display`**:
   Comparing or hashing chases multiple pointers per segment, and `Display`
   allocates a temporary `String` via `self.path.join("::")`.

## 3. Target Data Representation

Add `smallvec.workspace = true` to
[the baseline manifest](https://github.com/kagari-lang/kagari/blob/da562ee3a/crates/kagari-common/Cargo.toml)
(`smallvec` is already a workspace dependency used by 6 other crates). Do not
enable `serde/rc`.

### 3.1 `PackageId`

```rust
#[derive(Clone, Eq)]
pub struct PackageId(Arc<str>);
```

- **Size**: 16 bytes on 64-bit (`Option<PackageId>` is also 16 bytes via niche
  optimization).
- **`Clone`**: O(1) atomic reference-count increment.
- **`PartialEq`**: `Arc::ptr_eq(&self.0, &other.0) || *self.0 == *other.0`.
- **`Ord` / `PartialOrd`**: `Arc::ptr_eq` fast path returning
  `Ordering::Equal`, otherwise `self.0.cmp(&other.0)`.
- **`Hash`**: MUST hash `self.as_str()` (i.e. `self.0.hash(state)`), NOT the
  pointer, so `Borrow<str>` is strictly sound.
- **Standard traits**:
  - `Borrow<str>` (enables zero-allocation `BTreeMap<PackageId, V>::get(&str)`
    and `HashMap<PackageId, V>::get(&str)` lookups).
  - `AsRef<str>`, `Display` (`f.write_str(&self.0)`), `Debug`
    (`f.debug_tuple("PackageId").field(&self.as_str()).finish()`).
  - `PartialEq<str>` and `PartialEq<&str>` for ergonomic checks such as
    `module.package() == "kagari-core"`.
  - `From<&str>`, `From<String>`, `From<Box<str>>`, `From<Arc<str>>`,
    `From<Cow<'_, str>>`.
- **Inherent methods**:
  - `pub fn new(name: impl Into<Arc<str>>) -> Self`
  - `pub fn as_str(&self) -> &str`
  - `pub fn is_empty(&self) -> bool`

### 3.2 `ModuleIdentity`

```rust
#[derive(Clone)]
pub struct ModuleIdentity(Arc<ModuleIdentityData>);

struct ModuleIdentityData {
    /// Process-local precomputed hash (SipHash-1-3 via process-wide RandomState).
    /// Used only for O(1) in-memory Hash/Eq fast rejection; never serialized or
    /// used for Ord or persistent fingerprints.
    hash: u64,
    package: PackageId,
    /// Contiguous UTF-8 bytes of all path segments concatenated without
    /// separators. Empty `Box<str>` performs zero heap allocation.
    path_text: Box<str>,
    /// Cumulative end byte offset in `path_text` for each segment.
    /// Inline for depth <= 4; spills only for deeper module paths.
    segment_ends: SmallVec<[u16; 4]>,
}
```

#### Why `package: PackageId` stays a field instead of being flattened into `path_text`

Over 160 production call sites borrow `&PackageId` directly (for example
`PackageEnvironment::scope(&PackageId)`, `SourceDatabase::include_owner`,
`DefinitionTable::lookup_module_path`, `BTreeMap<PackageId, PackageScope>`).
Keeping `package: PackageId` (`Arc<str>`) inside `ModuleIdentityData`:

- Allows `module.package() -> &PackageId` with zero allocation and O(1)
  `module.package().clone()`.
- Shares a single `PackageId` allocation across all submodules of a package
  (and across `.child()` / `.parent()` / `.prefix()` derivations).
- Still gives 0 extra allocations for `path_text` and `segment_ends` on root
  modules (`path = []`), and only 1 contiguous `Box<str>` allocation for all
  segments combined on depth `1..=4` modules.

#### Why path segments are packed with `segment_ends` instead of joined with `"::"`

Joining into a single `"::"`-delimited string breaks segment-wise `Ord`:
segment-wise `["a", "z"] < ["a0"]` (because `"a" < "a0"`), whereas comparing
joined strings gives `"a0" < "a::z"` because `'0'` (48) < `':'` (58). In
addition, `PackageId` is an opaque string that may contain `"::"` or arbitrary
characters. Packing raw segment bytes with explicit `segment_ends` preserves
exact segment boundaries and segment-wise `Ord` without escaping.

#### Structural invariants of `ModuleIdentityData`

Maintained by a single private constructor
`ModuleIdentity::from_parts(package: PackageId, path_text: Box<str>, segment_ends: SmallVec<[u16; 4]>) -> Self`:

1. If `segment_ends.is_empty()`, then `path_text.is_empty()`.
2. Offsets are nondecreasing. For a nonempty path, `usize::from(segment_ends[n - 1]) == path_text.len()`.
3. Every offset in `segment_ends` is a UTF-8 char boundary in `path_text`
   (guaranteed because `path_text` is built by pushing `&str` segments).
4. `MAX_IDENTITY_PATH_BYTES` is `u16::MAX as usize` (65,535). Count only the
   combined UTF-8 bytes of the path segments: `pkg::foo::bar` uses six bytes;
   neither the package nor the displayed `::` separators count. Before copying
   each segment, check `segment.len() <= MAX_IDENTITY_PATH_BYTES - text.len()`.
   Only then append it and record the checked end offset. Reject overflow rather
   than truncating or panicking.
5. `hash` is computed once in `from_parts` using a process-wide
   `OnceLock<std::hash::RandomState>`:
   ```rust
   fn hash_state() -> &'static RandomState {
       static STATE: OnceLock<RandomState> = OnceLock::new();
       STATE.get_or_init(RandomState::new)
   }

   fn compute_hash(package: &PackageId, path_text: &str, segment_ends: &[u16]) -> u64 {
       let mut hasher = hash_state().build_hasher();
       package.as_str().hash(&mut hasher);
       segment_ends.hash(&mut hasher);
       path_text.hash(&mut hasher);
       hasher.finish()
   }
   ```
   Using `RandomState` (SipHash-1-3) preserves HashDoS resistance for untrusted
   source/artifact inputs without extra dependencies, while remaining strictly
   deterministic within a process. Hashing `(package, segment_ends, path_text)`
   distinguishes the input boundaries of `["ab", "c"]` and `["a", "bc"]` before
   hashing. The resulting `u64` can collide; equality still compares the contents.

#### Size and operation properties

- `size_of::<ModuleIdentity>() == 8` (on 64-bit).
- `size_of::<Option<ModuleIdentity>>() == 8` (niche-enabled).
- `Clone`: O(1) atomic refcount increment.
- `Hash`: `state.write_u64(self.0.hash)` — O(1).
- `PartialEq`:
  ```rust
  Arc::ptr_eq(&self.0, &other.0)
      || (self.0.hash == other.0.hash
          && self.0.package == other.0.package
          && self.0.segment_ends == other.0.segment_ends
          && self.0.path_text == other.0.path_text)
  ```
  Mathematically equivalent to segment-wise equality because identical
  `segment_ends` and identical concatenated `path_text` uniquely determine
  every segment span.
- `Ord` / `PartialOrd`:
  ```rust
  if Arc::ptr_eq(&self.0, &other.0) {
      return Ordering::Equal;
  }
  self.0
      .package
      .cmp(&other.0.package)
      .then_with(|| self.segments().cmp(other.segments()))
  ```
  Strictly preserves segment-wise lexicographical ordering.
- `Display`: writes `package`, then `"::"`, then each segment separated by
  `"::"` directly into the `fmt::Formatter` with zero allocation. Matches the
  existing output verbatim (including `"{package}::"` when `path` is empty).
- `Debug`: uses `debug_struct("ModuleIdentity")` with fields `"package"` and
  `"path"` (as a debug list of segment `&str`s), hiding internal fields.

## 4. Public API Surface

### Constructors

Construction MUST remain infallible with respect to `validate_source()` and
`MAX_IDENTITY_PATH_SEGMENTS`. Existing callers and tests intentionally construct
unvalidated or over-limit `ModuleIdentity` values in memory to verify rejection
at source-binding, HIR, `DefinitionTable`, and artifact-limit boundaries
(for example `canonical_tests.rs`, `kagari-hir/src/lib.rs`, and
`kagari-source/src/source.rs`). The byte limit is a representation constraint,
not a source-validation rule: `new`, `child`, and `join` return
`ModuleIdentityError::PathByteLimit` if the combined path does not fit.
Source and host input boundaries must propagate that error. Roots have no path
bytes, and taking a prefix of an existing identity cannot exceed the limit.

```rust
impl ModuleIdentity {
    /// Construct a module identity from a package ID and path segments.
    pub fn new<S: AsRef<str>>(
        package: impl Into<PackageId>,
        path: impl IntoIterator<Item = S>,
    ) -> Result<Self, ModuleIdentityError>;

    /// Construct a package-root module identity (`path` is empty).
    /// Avoids type inference ambiguity with empty arrays/iterators.
    pub fn root(package: impl Into<PackageId>) -> Self;

    /// Standalone source root derived from a hex-encoded source name.
    pub fn single_file(source_name: impl Into<String>) -> Self;
}
```

### Inspection and Iteration

```rust
/// Borrowed double-ended exact-size iterator over module path segments.
#[derive(Clone, Debug)]
pub struct ModuleSegments<'a> {
    text: &'a str,
    ends: &'a [u16],
    front: usize,
    back: usize,
}
// Implements Iterator<Item = &'a str>, DoubleEndedIterator, ExactSizeIterator, FusedIterator.

impl ModuleIdentity {
    pub fn package(&self) -> &PackageId;
    pub fn path_len(&self) -> usize;
    pub fn is_root(&self) -> bool;
    pub fn segments(&self) -> ModuleSegments<'_>;
    pub fn segment(&self, index: usize) -> Option<&str>;
    pub fn last_segment(&self) -> Option<&str>;
    pub fn path_eq<S: AsRef<str>>(&self, expected: &[S]) -> bool;
    pub fn validate_source(&self) -> Result<(), ModuleIdentityError>;
    pub fn within_path_limit(&self) -> bool;
}
```

### Immutable Navigation and Prefix Queries

```rust
impl ModuleIdentity {
    /// Return a child module under the same shared `PackageId`.
    pub fn child(&self, segment: &str) -> Result<Self, ModuleIdentityError>;

    /// Return a descendant module appending all `segments` under the same `PackageId`.
    pub fn join<S: AsRef<str>>(&self, segments: impl IntoIterator<Item = S>) -> Result<Self, ModuleIdentityError>;

    /// Return the lexical parent module, or `None` for a package root.
    pub fn parent(&self) -> Option<Self>;

    /// Return the prefix containing the first `len` segments, or `None` if `len > self.path_len()`.
    pub fn prefix(&self, len: usize) -> Option<Self>;

    /// Whether `self`'s first `self_prefix_len` path segments start with
    /// `other`'s first `other_prefix_len` path segments (ignoring package).
    /// Returns `false` if `self_prefix_len > self.path_len()` or
    /// `other_prefix_len > other.path_len()`.
    pub fn path_prefix_starts_with(
        &self,
        self_prefix_len: usize,
        other: &ModuleIdentity,
        other_prefix_len: usize,
    ) -> bool;

    /// Whether `self`'s full path starts with `other`'s full path (ignoring package).
    pub fn path_starts_with(&self, other: &ModuleIdentity) -> bool;

    /// Whether `self` belongs to the same package and is `ancestor` or a descendant of it.
    pub fn is_within(&self, ancestor: &ModuleIdentity) -> bool;
}
```

#### Prefix comparison fast path

For `path_prefix_starts_with(self_prefix_len, other, other_prefix_len)`:

1. Bounds check: `self_prefix_len <= self.path_len()` and
   `other_prefix_len <= other.path_len()` and `other_prefix_len <= self_prefix_len`.
2. If `other_prefix_len == 0`, return `true`.
3. Compare `&self.0.segment_ends[..other_prefix_len] == &other.0.segment_ends[..other_prefix_len]`.
4. Let `prefix_bytes = other.0.segment_ends[other_prefix_len - 1] as usize`.
5. Compare `&self.0.path_text.as_bytes()[..prefix_bytes] == &other.0.path_text.as_bytes()[..prefix_bytes]`.

This replaces slice slicing in
[visibility.rs](../crates/kagari-types/src/visibility.rs) (`Visibility::allows`
and `Visibility::allows_reexport`) and
[policy.rs](../crates/kagari-lint/src/policy.rs) with zero allocations and a
single contiguous byte comparison.

## 5. Serde and Wire Compatibility Contract

Existing `bincode` artifacts, portable definition tables
([the table codec](https://github.com/kagari-lang/kagari/blob/da562ee3a/crates/kagari-common/src/identity/table/wire.rs)), and any
JSON/TOML consumers MUST observe the same wire format and segment-count preflight
as before. Offsets are not serialized. The new decoder additionally rejects paths
whose combined segment text exceeds 65,535 UTF-8 bytes; previously such paths
could decode if they met the segment-count limit.

### `PackageId` codec

- `Serialize`: `serializer.serialize_newtype_struct("PackageId", self.as_str())`.
- `Deserialize`: `deserializer.deserialize_newtype_struct("PackageId", ...)`
  forwarding to a string visitor that allocates `Arc<str>` directly in
  `visit_str` (1 allocation instead of `String` + copy).

### `ModuleIdentity` codec

- `Serialize`: `serializer.serialize_struct("ModuleIdentity", 2)` emitting:
  - `"package"`: `self.package()`
  - `"path"`: a private zero-allocation sequence wrapper calling
    `serializer.collect_seq(self.segments())`.
- `Deserialize`: use a private `#[derive(Deserialize)]` wire helper so serde
  automatically supports BOTH `visit_seq` (required by `bincode`) and
  `visit_map` (required by JSON/TOML):

```rust
#[derive(Deserialize)]
#[serde(rename = "ModuleIdentity")]
struct WireModuleIdentity {
    package: PackageId,
    #[serde(deserialize_with = "deserialize_packed_path")]
    path: PackedPath,
}
```

- `deserialize_packed_path` MUST replicate `bounded_vec`'s preflight check in
  [decode_limits.rs](https://github.com/kagari-lang/kagari/blob/da562ee3a/crates/kagari-common/src/decode_limits.rs):
  1. Check `sequence.size_hint().is_some_and(|count| count > MAX_IDENTITY_PATH_SEGMENTS)`
     BEFORE decoding any element, returning
     `DecodeError::custom("module identity path segment count limit exceeded")`.
  2. For each incoming segment, enforce the segment-count limit first. Apply
     the same pre-append byte check as construction, mapping byte overflow to
     `DecodeError::custom("module identity path byte length limit exceeded")`.
     Append accepted text to one `String` and record its end in `SmallVec<[u16; 4]>`.
  3. Avoid allocating an intermediate `Vec<String>`.
  4. Convert `(package, text.into_boxed_str(), ends)` through
     `ModuleIdentity::from_parts`.

Note: `bounded_vec` in `decode_limits.rs` remains used by `DefinitionPath` and
`PortableDefinitionTable` and should not be removed.

## 6. `DefinitionTable` and Structural Rules

### `DefinitionTable` updates

- [Historical table](https://github.com/kagari-lang/kagari/blob/50e284f22/crates/kagari-common/src/identity/table.rs):
  - Change `TableData::modules` from `Vec<Arc<ModuleIdentity>>` to
    `Vec<ModuleIdentity>`.
  - Change `TableData::module_indices` from `HashMap<Arc<ModuleIdentity>, u32>`
    to `HashMap<ModuleIdentity, u32>`.
  - In `intern_root_record`, store `module.clone()` directly (no `Arc::new`).
- [Historical module helpers](https://github.com/kagari-lang/kagari/blob/50e284f22/crates/kagari-common/src/identity/table/module.rs):
  - Generalize `lookup_module_path` to:
    ```rust
    pub fn lookup_module_path<S: AsRef<str>>(
        &self,
        package: &PackageId,
        path: impl IntoIterator<Item = S>,
    ) -> Option<ModuleHandle>
    ```
  - When an exact identity is already available, `lookup_module` reuses
    `lookup_root` rather than walking the component index.
  - Update `module_parent` to call
    `self.lookup_module_path(identity.package(), identity.segments().take(length))`.
  - Update `intern_module` to build intermediate prefixes with
    `module.prefix(len)` (already within the byte limit) and pass `module` directly on
    the final segment so the caller's existing `Arc` is retained rather than
    reallocated.

### Repository structure rules to observe

Per [AGENTS.md](../AGENTS.md) and
[structure-exceptions.toml](../scripts/structure-exceptions.toml):

- Do **not** add any `pub use` re-exports in `kagari-common` (re-export
  whitelist is empty for `kagari-common`). Keep `PackageId`, `ModuleIdentity`,
  and `ModuleSegments` directly defined in `crates/kagari-common/src/identity.rs`.
- Keep `crates/kagari-common/src/identity.rs` under the 1200 effective LOC
  limit. If adding comprehensive unit tests pushes the file high, place unit
  tests in a private child module `crates/kagari-common/src/identity/tests.rs`
  (never `mod.rs`).
- Separate adjacent definitions with a blank line before attached comments or
  attributes; avoid production glob imports and deep `super::super::` paths.

## 7. Phased Execution Plan

Execute phases in order. Keep each phase focused and free of unrelated
refactors.

### Phase MI01: Core representation and `DefinitionTable` cleanup (`kagari-common`)

1. Add `smallvec.workspace = true` to `crates/kagari-common/Cargo.toml`.
2. Rewrite `PackageId` and `ModuleIdentity` in
   `crates/kagari-common/src/identity.rs` per Sections 3–5, adding
   `ModuleSegments<'a>`.
3. Update `crates/kagari-common/src/identity/table.rs` and
   `crates/kagari-common/src/identity/table/module.rs` per Section 6.
4. Add unit tests in `kagari-common` covering:
   - On 64-bit targets, layout sizes: `size_of::<ModuleIdentity>() == 8`,
     `size_of::<Option<ModuleIdentity>>() == 8`,
     `size_of::<PackageId>() == 16`,
     `size_of::<Option<PackageId>>() == 16`.
   - `Ord` segment boundary cases: `["a", "z"] < ["a0"]`, `["a"] < ["a", "b"]`,
     empty segments, and `PackageId` containing `"::"`.
   - `Eq` and `Hash` consistency across all construction paths (`new`, `root`,
     `child`, `join`, `parent`, `prefix`, `bincode` round-trip); `["ab", "c"]`
     and `["a", "bc"]` must remain independently retrievable map keys.
   - `PackageId: Borrow<str>` map lookups (`BTreeMap` and `HashMap`).
   - `Display` formatting (root `"pkg::"` and nested `"pkg::a::b"`), `Debug`
     formatting, `segments()` forward/reverse (`DoubleEndedIterator`) and
     `ExactSizeIterator`, `segment(i)`, `last_segment()`, `path_eq`.
   - `path_prefix_starts_with`, `path_starts_with`, `is_within` edge cases
     (root prefixes, out-of-bounds lengths, same-text-different-boundaries such
     as `["a", "bc"]` vs `["ab", "c"]`, differing packages).
   - `bincode` wire compatibility: exact serialized bytes match a reference
     `(String, Vec<String>)` struct; preflight `u64::MAX` count check still
     fails before decoding segments with `"module identity path segment count
     limit exceeded"` (retain and strengthen existing test).
   - Exercise the inclusive byte boundary through construction, extension and wire
     decode. With a first segment of 65,533 ASCII bytes, a two-byte UTF-8 segment
     fits exactly; a three-byte segment must yield the byte-limit error. For the
     rejected decode case, encode the segments using the reference wire struct.
   - Short invalid or over-count paths remain constructible. `within_path_limit()`
     checks only segment count; `validate_source()` reports the existing errors.
5. Run `cargo test -p kagari-common`.

### Phase MI02: Core analysis, contract, bytecode and compiler crates

Migrate callers from struct literals/direct fields to the new API:

- `kagari-types`:
  - [visibility.rs](../crates/kagari-types/src/visibility.rs): replace
    `scope(&ModuleIdentity) -> &[String]` with `scope_len(&ModuleIdentity) -> usize`
    and `path_prefix_starts_with`.
  - [requirements.rs](../crates/kagari-types/src/language/requirements.rs): use
    `module.package() == "kagari-core" && module.path_eq(&["str"])` etc.
  - Remaining files and tests in `kagari-types`.
- `kagari-source`:
  - `source.rs` (`child` instead of `path.push`), `package.rs`,
    `library_source.rs`, `source_database.rs`, `declaration_tree/*`.
- `kagari-contract`:
  - [foundation.rs](https://github.com/kagari-lang/kagari/blob/da562ee3a/crates/kagari-contract/src/native_import/foundation.rs):
    match `definition.module().path_len() == 1` with `definition.module().segment(0)`
    (or `segments().next()`).
  - `native_import.rs`, `layout.rs`, `exports.rs`, and tests.
- `kagari-bytecode`:
  - Unbox `ArtifactValidationError::ModuleIdentityMismatch { expected: ModuleIdentity, found: ModuleIdentity }`
    in [artifact.rs](../crates/kagari-bytecode/src/artifact.rs) and update its
    construction/pattern sites.
  - [presentation.rs](../crates/kagari-bytecode/src/disassembly/presentation.rs)
    and `selection.rs`: iterate `module.segments()` and `module.package().as_str()`.
  - Update `artifact/canonical_tests.rs` (construct oversized paths via
    `ModuleIdentity::new(pkg, std::iter::repeat_n("part", MAX_IDENTITY_PATH_SEGMENTS + 1)).unwrap()`).
- `kagari-hir`, `kagari-compiler`, `kagari-lint` (including
  `finding.module.is_within(module)` in
  [policy.rs](../crates/kagari-lint/src/policy.rs) and `identity.child(&child.name)`
  in `attributes.rs`).

Verify with scoped `cargo check` across these crates.

### Phase MI03: Runtime, stdlib, SDK, tooling, examples, libraries and benchmarks

Migrate remaining workspace members:

- `kagari-runtime` (module, native, host, metadata, examples, tests).
- `kagari-stdlib` (`namespaces.rs`, `portable.rs`, `authored_standard.rs`, tests).
- `kagari-analyzer`, `kagari-cli`.
- `kagari` (`src/`, `examples/`, `tests/`).
- `library/core`, `library/std`.
- `benchmarks/` (`kagari-bench`).
- Update doc snippets in [native-registration.md](native-registration.md) and
  any rustdoc examples in `crates/` that construct `ModuleIdentity { ... }` or
  `PackageId(...)` directly so doc tests and documentation remain accurate.

### Phase MI04: Structural Review and Local Validation

1. Review changed Rust imports, blank-line separation, effective LOC, and
   ensure no `pub use` re-exports or unnecessary allocations were introduced.
2. Run mandatory local acceptance gates from [AGENTS.md](../AGENTS.md):
   ```text
   uv run --locked scripts/check_structure.py
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   git diff --check
   ```
3. Run focused affected tests (full workspace matrix remains CI-only per
   `AGENTS.md`):
   - `cargo test -p kagari-common`
   - `cargo test -p kagari-types visibility`
   - `cargo test -p kagari-types language`
   - `cargo test -p kagari-source`
   - `cargo test -p kagari-contract`
   - `cargo test -p kagari-bytecode identity`
   - `cargo test -p kagari-bytecode canonical`
   - `cargo test -p kagari-bytecode disassembly`
   - `cargo test -p kagari-lint`
   - `cargo test -p kagari-hir identity`
   - `cargo test -p kagari-hir prelude`
   - `cargo test -p kagari-runtime module::`
   - `cargo test --doc -p kagari-common`
   - Add JSON round-trip coverage (if not tested in `kagari-common`, verify
     through an existing `serde_json`-enabled crate or `dev-dependencies` only
     if needed; otherwise `bincode` + a minimal manual map-deserializer unit
     test in `kagari-common` verifies both `visit_seq` and `visit_map` without
     adding a new `dev-dependency`).
4. Report exact commands run, pass/fail outcomes, and note that full-workspace
   `cargo test --workspace --no-fail-fast` remains pending CI.

### Local outcome and remaining acceptance

MI01–MI03 are implemented. Exact identity lookups reuse the table's key index;
component-based lookups still walk the lexical edges. Interning only materializes
missing prefixes. The ownership model uses Rust's [shared, immutable `Arc` storage](https://doc.rust-lang.org/std/sync/struct.Arc.html),
not a process-global name registry; ordering and equality remain value-based.
No end-to-end memory or throughput improvement was measured.

Local structure, workspace formatting, all-target workspace Clippy and diff checks
passed. `cargo test --offline -p kagari-common` passed (31 unit tests, one doctest),
including binary wire bytes, map-form JSON, and inclusive UTF-8 boundaries.
Selected source/package, HIR, visibility, CLI, bytecode/disassembly, compiler,
analyzer and SDK tests passed. Runtime samples passed for oversized host registration
and public paths retained across identity import. Full workspace tests and feature /
backend / platform matrices remain for CI.

Review follow-up: the strict HIR snapshot still rejects an unrepresentable
inline child; the diagnostics-only query reports the child's name range and
continues checking other files. Package discovery reports the provider's origin
and the offending name span, not the relative lookup key. Only recognized lint
policies need a child identity. The wire readers accept Serde's newtype sequence
wrapper and valid UTF-8 byte visits, without accepting malformed UTF-8 or raising
the path limit. Focused checks passed for LSP diagnostic publication, HIR, the
13 identity tests, 6 lint policy cases and 10 package discovery cases. Workspace
Clippy, formatting, structure and diff checks passed after these fixes.

Three tests remain red in earlier broader package runs; none was disabled or rerun
as part of the review follow-up:

- `cargo test -p kagari-types trait_members_require_the_retained_scope_and_exact_parent`
  fails the orphan rule; an older test binary also fails the same case.
- `cargo test -p kagari-contract unused_trait_headers_must_be_coherent_across_the_linked_inventory`
  fails the linked trait coherence assertion, also reproduced in a pre-migration binary.
- `cargo test -p kagari-lint ordinary_rules::case_2_async_block_capture` fails during
  import checking before lint runs: the fixture imports `core::future::Future`
  without supplying core. The immediate baseline had the same setup, but the
  failure was not reproduced against that exact revision.

## 8. Migration Cheat Sheet for Mechanical Call-Site Replacements

| Old Pattern | New Pattern |
| --- | --- |
| `PackageId("foo".into())` / `PackageId(s)` | `PackageId::new("foo")` / `PackageId::from(s)` |
| `pkg.0` / `&pkg.0` | `pkg.as_str()` |
| `ModuleIdentity { package: p, path: vec![] }` | `ModuleIdentity::root(p)` |
| `ModuleIdentity { package: p, path: vec!["a".into(), "b".into()] }` | `ModuleIdentity::new(p, ["a", "b"])?` |
| `module.package` | `module.package()` |
| `module.path.len()` | `module.path_len()` |
| `module.path.is_empty()` | `module.is_root()` |
| `module.path.iter()` | `module.segments()` |
| `module.path.push(seg)` | `module = module.child(&seg)?` |
| `module.package == other.package && module.path.starts_with(&other.path)` | `module.is_within(&other)` |
| `module.package.0 == "kagari-core" && module.path == ["str"]` | `module.package() == "kagari-core" && module.path_eq(&["str"])` |
| `ModuleIdentityMismatch { expected: Box::new(a), found: Box::new(b) }` | `ModuleIdentityMismatch { expected: a, found: b }` |
