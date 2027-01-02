# Standard library expansion plan

The [roadmap](../implementation-roadmap.md#implementation-order) schedules the work.
Use the [API inventory](../standard-library-inventory.md) to distinguish installed
operations from drafts. This plan owns proposed service boundaries, delivery
checks and unresolved library experiments, not a second language specification.

## Everyday APIs before roadmap step 04

The everyday APIs (`64e855c21`) and [application foundations](stdlib/essentials.md)
(`220326c25`) are implemented. The earlier SL01–03 work is covered by these contracts:

| Owner | Installed behavior |
| --- | --- |
| Core and Alloc | [Carriers](../spec/builtins.md#branch-selection-and-conversion), [text and cursors](../spec/builtins.md#explicit-string-traversal), [character methods](../spec/builtins.md#character-scalar), [iteration](../spec/builtins.md#iteration-protocols) and [numeric operations](../spec/builtins.md#numeric-scalar-methods) do not require Std. |
| Optional Std | [Collections](../spec/collection-access.md#concrete-std-surface), [extended math](../spec/value-semantics.md#other-extended-math), [seeded random](../spec/builtins.md#deterministic-random-streams) and [JSON](../spec/json.md) require their selected groups, not OS grants. |

### Remaining API decisions

Keep [conversions, fixtures and Host usability](stdlib/essentials.md#follow-ups-outside-the-gate)
separate from [collection drafts](../standard-library-inventory.md#5-collection-interfaces).
Capacity and conditional Eq already exist. Content Hash, set algebra,
general list `dedup`/`reverse`/`retain` and `Vec.distinct` remain open.
[Concrete Vec and HashMap methods](../spec/collection-access.md#concrete-std-surface)
do not add requirements to the shared interfaces.

**Compiler follow-up.** During image generation a separate constrained
`impl<T: Default> Option<T>` and corresponding Result impl beside the
unconstrained blocks produced `InvalidInstance`. A method-level bound
works and describes the actual requirement. Under compiler correctness,
reproduce the separate blocks against the same image inputs, compare the
method-bound control and locate the first invalid instance before assigning
blame to a pass. Preserve substituted associated outputs such as `T::Err` in
`String::parse<T>` and exact concrete call checks. The working spelling does
not close the general multiple-impl investigation.

## Application standard library

The target is a script author who can process files, run timed jobs, serve
requests and store data with a stock CLI. The Rust application can replace
or omit each external service. Preserve [host ownership](../project_goal.md#ownership-and-state)
for resources and concurrency. No new language privilege, backend-specific
opcode, general permission matrix or application-wide module count is needed.

The remaining application chapters are **proposals** unless marked implemented.

### Review guide

| Decision | Proposed default | What would change the design |
| --- | --- | --- |
| How does a script get a resource? | Explicitly select the service and retrieve a named handle. CLI ships working providers. Rust can supply narrower ones. | Revisit the number of steps if a stock CLI job needs host code. Never infer a grant from a dependency. |
| How does a service wait? | Synchronous streams for local batch work. A cold Future for remote or scheduled work. | Add an async file adapter if a server workload needs it. Never hide blocking IO on the actor driver. |
| How does data cross formats? | Prove typed Script conversion with JSON and a second format before retiring any JSON trait. | Keep row or format-specific operations where a shared representation would lose data or require a second full tree. |
| What ships by default? | [Embedded builds opt in by library. The official kg binary includes every shipped application feature for its target.](#cargo-features-and-distribution) | A small dependency-free helper can share its existing owner. Show its cost in that owner's binary. |

### Where code and authority live

| Layer | Responsibility | Distribution and dependency rule |
| --- | --- | --- |
| Core and Alloc | Language protocols, values, strings, arrays, failure primitives, synchronous cursors and cold Future contracts | Always present. No Std collection dependency. |
| Portable Std | Collections, parsing, dates, path operations, data formats and algorithms | Optional groups of authored modules. Use Script by default and closed Native operations for platform-independent kernels. Selecting a decoder never installs a file or socket. |
| Installed services | Streams, mounted directories, clocks, entropy, logs, HTTP, SQL and process launch | Rust owns each endpoint and its policy. A group may provide types without a live service. Install effectful declarations and bindings only for selected operations. |
| Official packages | HTTP server, external drivers, richer formats and tooling | Ordinary dependencies and installed providers. Consume stable lower-level contracts. Prove an independent consumer before promoting a package into Std. |

A group is a distribution choice. A handle identifies an actual resource
such as the read-only mount named `input`. A request carries operation data.
Only the owner of a live resource can decide whether that request is allowed.
Do not give a script a root OS path, process-global connection, raw pointer
or a write-capable object through a read-only API.

```mermaid
flowchart TD
    A["Authored modules and provider signatures"] --> B["Source session and editor exports"]
    A --> C["Offline producer and verifier"]
    C --> D["Core and selected group images with exact binding maps"]
    E["CLI or Rust host selects groups and grants"] --> B
    E --> F["Sealed Engine installation"]
    D --> F
    B --> G["Compiled application"]
    G --> H["Verified application and linked imports"]
    I["Source-free KBC or KAPP"] --> H
    F --> H
    H --> J["Actor runs Script or invokes an installed binding"]
    J --> K["Rust service owns OS resources and pending work"]
    K -->|"owned result on the actor driver"| J
```

### Cargo features and distribution

**Decision for new work.** Default application libraries to off in Rust
embeddings. Publish a ready-to-run `kg` with every supported application
library enabled for its target. Keep three decisions separate. Cargo chooses
what ships in the binary. The Engine chooses what a script can import.
The host or CLI invoker supplies actual resources. An installed but unused
HTTP client still costs bytes, so delaying its initialization alone cannot
meet the embedding goal.

**Current baseline.** The [SDK](../../crates/kagari/Cargo.toml) defaults to
`source` and `native`. Neither activates Std. The [provider](../../crates/kagari-stdlib/Cargo.toml)
and [authored sources](../../library/std/Cargo.toml) also default to no groups.
Use `default-features = false` for a source-free host. The six-group
`stdlib` profile includes JSON and its dependencies. Log, Time, Bytes and Digest are
[independent groups](../spec/embedding-api.md#build-features-and-installation).

#### Rules for library owners

* Only small helpers written in Script or using Rust's own standard library
  with no extra dependency, native linkage, sizeable data or external service
  may share an existing owner without a new feature. Examples include
  `Option.is_some`, integer operations and collection methods. A method on
  Vec stays under `std-collections`. Keep independently useful libraries
  selectable even when Rust provides their primitives, including filesystem
  and process access. Avoid a switch per method.
* Give each independent library a public `std-<name>` feature in the SDK.
  The owning provider gates third-party dependencies with `optional = true`
  and `dep:…`, disables unneeded dependency defaults and forwards only
  required features. Keep platform dependencies target-specific. Reuse the
  [image table](../../crates/kagari-image-data/src/lib.rs) and weak source
  forwarding such as `kagari-std-source?/json`. An excluded group contributes
  no declarations, prelude entries, image, map, bindings or private driver
  dependencies to that build. An artifact-only host stays source-free.
* A prerequisite is allowed when a public type or implementation needs it.
  Keep conveniences that combine two libraries with the joint selection.
  Adding HTTP support must leave JSON optional and adding JSON must leave
  HTTP optional. A dependency already used by CLI tooling still needs a
  gated edge from the provider. Keep optional build scripts and native
  link directives with the selected driver.
* Official Script packages retain normal package imports. Gate their Rust
  adapters separately. A pure package needs no Cargo switch when its absence
  already excludes all its code and data. Do not add empty crates or flags
  for unimplemented modules.

#### Build selections

The six SDK groups and logging have [installation contracts](../spec/embedding-api.md#build-features-and-installation).
`std-json` and the output-only `std-io` already exist. Other additions below
are design targets. Each name denotes a separate choice.
Add a feature with its first implementation.

| Area | Proposed selection | Boundary to demonstrate |
| --- | --- | --- |
| [Foundations](stdlib/essentials.md) | Core/Alloc including interpolation, `std-collections` and optional `std-log` | A log sink needs no logging framework, clock or filesystem. |
| [Files and tools](stdlib/io.md) | `std-path`, `std-io`, `std-fs`, `std-temp`, `std-env`, `std-args`, `std-watch`, `std-process` | A directory needs paths and stream types. Paths alone need no files. Temp uses files. Files alone need no watcher, process or terminal grant. |
| [Time](stdlib/time.md) | `std-time`, `std-datetime`, `std-tzdb`, `std-timer`, `std-channel` | Offset dates need neither a zone database nor a scheduler. Keep existing Future operations independent of timers. |
| [Data](stdlib/data.md) | `std-codec`, `std-json`, `std-csv`, `std-toml`, `std-ini`, `std-bytes`, `std-regex` | Shared conversion has no concrete format dependency. Keep small binary and text encodings with bytes when dependency-free. In-memory decoding requires no filesystem. |
| [Services](stdlib/services.md) | `std-url`, `std-uuid`, `std-entropy`, `std-http`, `std-sql`, `std-sqlite` | URL parsing needs no client. UUID parsing needs no entropy. SQLite selects SQL. SQL alone selects no driver. |
| [Network](stdlib/services.md#networks-and-drivers) | `std-net`, `std-tls`, `std-websocket` and individual server and driver adapters | Keep sockets usable without TLS. Expose HTTPS when the transport supports it. Separate PostgreSQL, MySQL and Redis. |
| [Utilities](stdlib/packages.md) | `std-compress`, `std-zstd`, `std-archive`, `std-digest`, `std-decimal`, `std-statistics`, `std-unicode`, `std-diff` | Keep large tables, codecs and drivers out of simple string, number and collection operations. |

#### Migration and official binary

Direct consumers explicitly request the groups they use. The SDK's
`stdlib` and the provider's `full` select the original six groups.
[Selection](../../crates/kagari-stdlib/src/selection.rs) uses one boolean per
compiled group. A compile-time pass computes dependency closures in
topological order, including shared prerequisites such as Collections
for Random and JSON. A group can depend on several earlier groups.
The ordinal is local to the build.

[Engine construction](../../crates/kagari/src/engine/builder.rs) unions
explicit choices. `with_stdlib()` preserves earlier selections. Inventory
and image tooling see all compiled groups. Loading an artifact checks
the installed bindings. Explicit services such as logging require their
own provider even when Cargo enabled the code through another dependency.

The [CLI](../../crates/kagari-cli/Cargo.toml) includes the six groups and
adds Time, Bytes, Digest and a stderr log sink under `full-stdlib`. Extend that aggregate with each
delivered group and the official adapters for the release target.

```text
cargo build --locked --release -p kagari-cli --bin kg --features full-stdlib
```

The CLI defaults to JIT. AOT and instrumentation are separate switches. Keep optional
integrations in extensions that import both groups. For example, an
HTTP base image must be identical with or without a JSON adapter.
Keep future services subject to invoker grants. Packaging still needs a
clean-target check for OS prerequisites and companion files.

#### Distribution acceptance

[The independent consumer check](../../scripts/check_features.py)
(`--std-modules-only`) covers math, logging and the six-group profile.
Build each consumer separately. [Cargo feature unification](https://doc.rust-lang.org/cargo/reference/resolver.html#features)
under the workspace's resolver 3 combines normal dependency requests in
a shared build. Another library can enable an optional dependency despite
a direct opt-out. Use [Cargo feature tracing](https://doc.rust-lang.org/cargo/reference/features.html#inspecting-resolved-features)
to identify that edge. A lockfile or a workspace-wide build cannot establish
what a standalone host ships.

* Compare the default SDK, a source-free Core host, a single group and a
  representative combination with shared prerequisites. Check normal and
  build dependencies, including dependency features, and the exact embedded
  `.kbc` and `.map` sets. Exclude unwanted native libraries and data files.
  Test missing imports at source and artifact boundaries and keep a working
  stripped execution. Exercise the changed edges locally and broader
  combinations in CI.
* Compare matched Release executables before and after each addition using
  the same host, target, toolchain, profile, linking and stripping settings.
  Report executable bytes, required companion files, embedded group bytes
  and the delta for the minimal host and the opted-in host separately.
  Investigate unexpected growth in unselected builds, including shared
  feature changes. Do not infer savings from dependency counts alone.
* Check the official binary against the delivered inventory, including each
  new group and a representative command with grants. Run the same command
  without grants to verify denial. Keep full CLI size separate from SDK cost.

#### Local foundation measurements

Historical foundation build (`220326c25`), not a current size estimate.
Windows 11 Pro 26300 x86-64 MSVC, i9-12900K, Rust and Cargo 1.100.1,
Release defaults, warm dependency cache and Cargo default parallelism.
Build a standalone host against `kagari` without default features.
Read a stripped Core-only application, install the indicated providers
and call `alert(i32, i32) -> bool` for 10,000 pairs `(i % 100, 75)`.
Check each result against `i % 100 >= 75`. Each executable passed.
Only the full host adds a stderr sink. Sizes exclude the input application,
PDBs and OS libraries. Group bytes sum the additional checked-in `.kbc`
and `.map` pairs. They are included in the executable.

| SDK features and installation | Executable bytes | Delta from Core | Additional group bytes |
| --- | ---: | ---: | ---: |
| Core and Alloc only | 5,424,640 | 0 | 0 |
| `std-math`, Math | 5,851,648 | 427,008 | 31,099 |
| `stdlib`, six groups | 6,142,464 | 717,824 | 181,516 |
| `stdlib,std-log`, six groups and sink | 6,247,424 | 822,784 | 206,119 |

Core and Alloc include 98,476 bytes of image and map. The earlier
`64e855c21` minimal host measured 5,368,832 bytes on the same workload.
The 55,808-byte increase includes Core formatting and failures. Comparing
the last two rows isolates 104,960 bytes for logging including the sink.
A separate `full-stdlib` CLI measured without JIT was 23,186,944 bytes.
The CLI now enables JIT by default; that build needs `--no-default-features`.
A message with `{amount:#06x}`, `{pi:.2}` and `{name:-^8}` produced the
same stderr event from source and a Release KAPP. These measurements
cover file size and execution correctness only. Step 04 measures build
time and memory independently.

**Insertion cost.** On the same host and toolchain a temporary
`verification` test used the existing fuzz differential compiler and
`InvocationWork` in an optimized Cargo test build with a warm dependency
cache. Link Core and Collections to Cranelift, seed `HashMap<i32,i32>`
at key 0, replace that value in a loop, then read the final value. Compare
a discarded return with assigning the previous value via `unwrap()` and
including it in the checksum. Both actual-native runs at 16, 64 and 256
replacements measured 23, 71 and 263 allocations respectively, totaling
848, 2,384 and 8,528 bytes with no collection. The observed version added
one helper per replacement. The common slope is 32 bytes per replacement.
The counter does not identify the allocating instruction. Inspect row and
enum representation in the value-layout work before optimizing either.
Keep the single lookup and preserve allocation failure before mutation.

### Standard library reference

Use the [rustdoc writing guide](https://doc.rust-lang.org/rustdoc/how-to-write-documentation.html)
and the Rust 1.100.1 [Option](https://doc.rust-lang.org/std/option/enum.Option.html)
and [HashMap](https://doc.rust-lang.org/std/collections/struct.HashMap.html)
references as editorial models. Start with the choice a caller is making.
For example, a stock lookup should distinguish `Some(0)` from `None`. Show
the returned value, explain when a fallback runs, and link to the alternative
for callers who need an error. Describe Kagari's live aliases, cursor progress,
host installation and trap behavior using Kagari's contracts.

- The authored `.kgr` module owns the overview, imports and operation choices.
  Declaration comments own the result, observable effects and failure cases.
  Include `# Errors` for recoverable failures and `# Panics` for relevant trap
  conditions. Document order, callback invocation, shared state, invalidation
  and cost where they affect the choice. Prefer a small independent `fn main`
  with an assertion that distinguishes two plausible outcomes.
- The [guide](../../site/src/content/docs/library/overview.mdx) owns navigation,
  decisions across APIs and end-to-end recipes. The [excerpt component](../../site/README.md#standard-library-examples)
  reads the declaration, notes and code during the static build. Keep one
  copy of each method example. The guide covers selected methods and links
  to the source for the wider API, including multiline declarations.
- The [documentation test](../../crates/kagari-stdlib/src/tests/documentation.rs)
  type-checks independent `kgr` and `kagari` blocks from analyzer documentation
  across Core, Alloc, selected Std modules and output. Run
  `cargo test --locked -p kagari-stdlib --features full,log,source --lib -- standard_documentation_examples`.
  Include imports even when a previous section already showed them.

Keep execution examples separate from the semantic check. For example, with
five items available, requesting three should succeed and requesting six
should report `need 6, have 5` at the caller. Extend the guide with remaining
numeric and math operations. Recheck the previously observed `kg fmt --check`
differences in `buffer.kgr`, `array.kgr`, `num.kgr` and `random.kgr` at their
owners before any formatting pass.

### Installation and ownership

1. Put authored declarations and Script logic under the [library](../../library/).
   Sema resolves imports, bounds and selected calls once. The editor uses
   the same exported declarations. Apply the [feature rules](#rules-for-library-owners)
   before adding a module to an existing group.
2. Follow [unified registration](../architecture.md#unified-library-registration).
   The offline producer emits verified group products and exact selector
   maps. [Std installation](../../crates/kagari-stdlib/src/portable.rs)
   supplies the selected groups and their dependencies. Native operations use
   [closed bindings](../native-registration.md#closed-declarations-and-typed-calls)
   or ordinary installed Host packages. Keep effects out of provider metadata,
   compiler caches, KBC, KAPP and AOT data.
3. The [Engine builder](../../crates/kagari/src/engine/builder.rs) freezes
   declarations, implementations and authorized handles before linking.
   Source builds diagnose missing imports. Independent bytecode checks imports
   at link time. No provider means no entry through that route. A valid
   operation on a revoked handle can still fail at call time. Do not
   repeat source analysis or substitute an eager platform default.
4. Preserve current selection. Today `with_stdlib()` includes six groups,
   including output with a default stdout sink. Split stream selectors
   before adding input or stderr. Do not let that convenience selection
   silently add new effects. Source-only tools may see declarations without
   live services. Adding an installed but unused provider must not add
   an application import or an eager connection.

### Running an application

The following CLI is proposed. A project can declare required service
names and types. Only the invoker can bind a name to a resource. A project
file cannot grant itself a service.

```text
kg run --read input=./incoming --write output=./reports -- import.kgr
kg run --read input=./incoming --sqlite ledger=./state/ledger.db -- import.kapp
```

| Environment | Default and selectable behavior |
| --- | --- |
| Embedded SDK | Core/Alloc plus selected modules. An engine builder receives owned providers for named mounts, clients, clocks or pools. Keep configuration in Rust. |
| Official CLI | Ship the [full application build](#migration-and-official-binary) so a user needs no Rust code. Keep existing output behavior. Require explicit input, mount, network, database and process grants. Separate script arguments from CLI options. |
| Browser | Keep portable modules and explicit browser sinks. No native filesystem, process or listener. A browser fetch adapter must advertise its actual semantics. |
| Test | Replace services with an in-memory directory, captured output, fake clock and scripted transport through the same checked interfaces. No implicit production credentials. |

### Calls, cancellation and reload

```mermaid
stateDiagram-v2
    [*] --> Cold
    Cold --> Released: dropped before first drive
    Cold --> Pending: first drive after admission
    Pending --> Delivered: owned completion wins
    Pending --> Retiring: cancellation or actor teardown
    Delivered --> Released: actor consumes completion
    Retiring --> Released: provider settles and frees resources
    Released --> [*]
```

* A pure call returns a value or a typed domain error. Synchronous IO is
  explicit and can block its caller. Use [cold Native waits](../spec/embedding-api.md#registering-asynchronous-native-functions)
  for network, timers, database and long-running services. A Native call
  snapshots owned arguments before returning the Future; first drive starts
  the producer once. Rejected admission does not consume the cold input.
  A Script wrapper that defers taking a snapshot must specify what mutations
  are visible before it calls Native. No Script heap borrow crosses an await.
  Workers deliver owned completions, never run Script.
* Keep task cancellation, a service deadline and an operation failure distinct.
  Engine cancellation follows the [execution contract](../spec/execution.md).
  A local deadline can return a typed timeout. Settle the waiter once, drop
  late results and request producer cleanup. An in-flight OS operation may
  finish later. Do not promise to undo earlier external effects.
* The service owns resource state. A shared handle observes open, closing and
  closed states across aliases. One close retires it, repeated close is safe,
  and new operations see Closed. Explicit flush, close or commit reports
  errors. A scope exit on trap or cancellation requests cleanup. Actor
  retirement releases remaining service leases. GC never decides a commit.
* Preserve [live call selection](../spec/module-activation.md#live-installations-and-call-selection).
  A created Future retains its selected body or provider, including before first drive. Later
  ordinary calls select current bodies. A provider must retain old resources
  for admitted work or surface an explicit revocation. Incompatible changes
  require a fresh installation. Never retarget an old handle by slot number.
* Keep explicit host limits at resource owners. Bound outstanding requests,
  buffered bytes, expanded archive data and pending connections independently
  where the operation can exhaust them. Prefer streaming and backpressure.
  Avoid general per-program limits and double charging shared buffers.

### Application acceptance

Use these end-to-end cases in the [roadmap](../implementation-roadmap.md#application-delivery-and-scale-measurements).
Each row links its API chapter. A passing example alone does not prove failure handling.

| Case | Observable result | Failure or lifecycle witness |
| --- | --- | --- |
| [Event rules](stdlib/essentials.md) | A list and interface perform the same edits and emit one captured record. | Failed assertion identifies the caller. No log sink grants file access. |
| [Directory report](stdlib/io.md) | Walk two subdirectories, filter filenames and replace a report from streamed lines. | Reject escape via an intermediate link. Interrupted staging leaves the old report. |
| [Daily reset](stdlib/time.md) | Cross midnight with a fake civil clock and measure cooldown on monotonic time. | Cancel a pending timer during reload and release it exactly once. |
| [Configuration reload](stdlib/data.md) | Decode typed data, validate and publish one immutable replacement. | Malformed or cyclic input leaves the old generation usable. |
| [Import and sync](stdlib/services.md) | Insert CSV rows in SQLite and query them. Fetch JSON from a loopback server using an explicitly installed client. | Roll back a bad row. Exercise a timeout and a redirected request outside the grant. Never imply a transaction across HTTP and SQL. |
| [Game service](stdlib/services.md#networks-and-drivers) | Route two connections through bounded streams. Change one business handler while the first waits. | Observe pinned and fresh calls, disconnect, backpressure and driver cleanup. |
| [Export and reuse](stdlib/packages.md) | Produce a bounded archive and read it from another package. | Reject expanded-size overflow, unsafe entry names and a missing optional provider. |

At each checkpoint choose owner tests for ordinary, boundary and interrupted
operations. Compare selected source and stripped executions. Sample actual
native entry and VM parity for new executable paths. Exercise denied grants
and reload for effectful surfaces. Check unused-group size and idle state
when installation changes. Check affected image/map pairs and independent
consumers, including artifact-only Wasm for SL04. Run targeted Miri for new
unsafe or traced storage code and the [implementation gates](../../AGENTS.md#verification-and-tooling).
The full platform and backend matrix belongs in CI.
Move each accepted contract into its spec with implementation and retire its
draft. Leave unimplemented proposals marked as such.

### Reference mechanisms

[Python 3.15 pathlib](https://docs.python.org/3.15/library/pathlib.html)
separates lexical paths from filesystem calls.
[WASI filesystem 0.2.2](https://github.com/WebAssembly/wasi-filesystem/blob/v0.2.2/wit/types.wit)
anchors resolution at a directory descriptor. Kagari uses named mounts and
keeps platform syntax separate from permission checks.
[Python 3.15 tasks](https://docs.python.org/3.15/library/asyncio-task.html)
illustrate structured cancellation. Kagari keeps its single-driver actor,
cold Futures and host-owned producers.
[Serde 1.x](https://serde.rs/data-model.html) separates type conversion from
format implementations. Script schemas must remain available without Rust
reflection. [Python 3.15 SQLite](https://docs.python.org/3.15/library/sqlite3.html)
provides the local database use case. Kagari requires an explicit service,
typed parameters and an asynchronous transaction lifetime.

## Files and tools: SL04

The three parts have independent acceptance. The [IO chapter](stdlib/io.md)
owns proposed signatures. Keep [installation](#installation-and-ownership)
and grants separate, including in the CLI.

### `SL04a` — Pure Lexical Path (`std::path`)

Implement [lexical paths](stdlib/io.md#paths) without IO. Cover platform
roots, drive-relative children, dot segments and portable patterns on
Unix, Windows and Wasm. No lexical check grants access.

### `SL04b` — Independent Stream Capabilities (`std::io`)

The [current provider](../../crates/kagari-stdlib/src/portable.rs) selects
one output group. Separate stream installation before exposing
[stdin and stderr](stdlib/io.md#byte-streams-and-terminals). Provide
structured IoError variants for NotFound, PermissionDenied, InvalidData,
UnexpectedEof, Closed, WriteZero, LimitExceeded and Other. Keep engine
cancellation separate.

### `SL04c` — Host-Mounted Directory-Confined Filesystem (`std::fs`)

First deliver [mounted reads](stdlib/io.md#mounted-files), then independent
write grants. Require handle-anchored confinement during actual operations,
including rename and staging. Default embedded and CLI installations have
no mounts. Browser builds expose no native filesystem. Test partial writes,
blocked operations, cancellation between chunks and explicit close.

## Script collections and closed Native bindings

SC00–SC06 replaced the Native container model (`da7289c12`). The [current
storage boundary](../architecture/runtime.md#library-owned-collections) puts
Vec, VecDeque, HashMap, HashSet and their cursors in Script over typed
buffers and guards. Script owns algorithms, revisions, probing and callback
order subject to the [collection contract](../spec/collection-access.md). Runtime
owns checked storage, rooting, tracing and accounting. Ordinary [Native
bindings](../spec/standard-declarations.md#closed-provider-declarations) are
closed at declaration, not merely after specialization. Neither the historical
NC API nor an experimental direct operand path is a provider extension point.
Rebuild old images, caches and dependent code; a source re-export does not
preserve a replaced layout's identity or migrate a live object.

Keep [SC acceptance](../implementation-roadmap.md#script-collections-and-concrete-native-bindings)
separate from earlier Native measurements. The local SC sample included
independent Core/Std consumers, actual JIT routes, closed vs open declarations,
external Script storage, collision and growth failures, Host retention, callback
cleanup, reload and parked cursors. Collection and JSON samples included both
cancellation settings. Isolated storage Miri is not integrated Miri or full
AOT, backend and platform coverage. Do not infer CI acceptance.

### Collection execution work

Use the [SC06 paired study](../performance/collections.md#script-collections)
for the original inputs, distributions and setup. Its Windows interpreter
comparison against `88e7a6dff` found regressions, **not** a speedup. These
are Script/baseline paired medians, not current performance. Keep the
following controls when repeating the work:

- Growing Vec took 3.637× and fresh Map 3.859× as long. Reserved Vec still
  took 3.593×; hit-only Map took 3.759× with no sweeps. Separate Script frame
  and call costs from fixed-array and Buffer access. Profile actual backend
  entries and helpers independently. Do not assume growth, GC or JIT explains
  the gap. Keep source-free execution, trap order and cancellation checks.
- Prebuild 256 keys with separate ID and hash fields. Cycle through distinct
  equal keys for hits and offset IDs by 256 for misses. Give each group of
  eight the same hash, `8 * group` or `16 * group` for adjacent or separated
  groups. The linear-probe miss ratio reached 7.846× for adjacent groups;
  triangular probing measured 1.404× there and 0.984× for separated groups.
  Both performed 1,024 hashes and 8,192 comparisons. Preserve key identity,
  completed callback effects, guard release and current calls across reload.
  These counts are controls, not mandated collision order.
- Compare overwrite allocation with reuse and post-GC retention. The study
  saw 32,000 temporary managed bytes per 1,000 replacements, not 32,000
  retained bytes. Check the [later insertion control](#local-foundation-measurements)
  independently. Preserve retention checks and failure before commit.
- Combined images grew 53.05%. Separate retained code, specializations and
  metadata from stripped bytes, preparation and verify/link time. An earlier
  SL01 pair (`07a8ef331` → `654dd0999`) added 54 bodies from nine defaults
  on six cursors but only 1,576 Compact words overall. Recheck default-member
  materialization against current demand; do not infer load time from size.

Keep the following diagnostics separate from whole-call timings:

- For GC, use two instrumented Release runs per revision, three warmups and
  128 invocations. Count natural sweeps and sample charged bytes after each
  call (including unswept garbage), then force one idle collection to measure
  retention. Overwrite rose from 0 to 21 sweeps but retained the same bytes
  as hits on each revision. In an isolated capacity test, root 64 distinct
  16-byte Strings only through the first 64 slots. Growing capacity from 64
  to 1,048,576 raised forced collection time from 0.160 to 743.763 µs. This
  measures capacity scanning, not typical pause time.
- For access, run preallocated sequential `i32` loops (12 × 16,384) on CPU 10
  in both process orders, two warmups and eleven measured rounds per order.
  Verify checksums and write readback. Pooled medians in ns per iteration:
  empty 18.90, fixed read/write 22.08/24.07, Buffer 39.87/49.36. Buffer used
  argument moves and `CallNative`; these are not isolated memory costs.

### JSON attribution protocol

SC06 measured a 4.905× parse ratio and **73.5 → 1,189.7 µs** for stringify
(16.146× paired). Separate stringify probes counted 1 → 9,196 frames per
call and 2 → 69 natural collections in 128 calls. Ordinary concatenation
did not show a comparable regression. These are aggregate observations,
not the cost of `StringBuilder`. Neither the [discarded parser probe](../performance/collections.md#json-faster-but-semantically-different)
nor the [Serde replacement](../performance/collections.md#default-serde-codec-replacement)
measured this split. The latter improved two formatting workloads while
increasing peak allocation requests; those runs predate Host byte ceilings.

1. Re-establish the current baseline. Since `013d336b2`, the [builder](../../library/core/alloc/string.kgr)
   already uses `copy_prefix`, `write_text` and `write_char` before publishing
   length. Replay the identical append stream without DOM traversal. Separate
   reserved appends, forced growth and `to_string` snapshots. Vary short
   headers and long ASCII and multibyte bodies. Measure `from_utf8` and
   `repeat` separately, including late invalid and incomplete input for decoding.
2. Time [DOM traversal](../../library/std/std/json.kgr), active-path checks and
   tape assembly separately from [reconstruction and encoding](../../crates/kagari-stdlib/src/json/write.rs)
   of an already built tape. Rerun the complete 64-key nested 2,979-byte
   Unicode input with the original byte oracle. Independently count calls,
   copied bytes, allocations and GC outside timing. Separate managed heap
   charges from temporary Rust storage. Retain the [JSON conversion gate](stdlib/data.md#shared-conversion-model).
3. Check a shared child versus a cycle, escaping, pretty printing and exact
   [input/output limits](../spec/json.md#limits-and-errors) on one stripped
   product under uncapped, input-only and output-only installations. Check
   alias mutation after snapshot, UTF-8 error offsets, quota failure and
   retry. Root inputs through allocation; reacquire byte views after a
   safepoint. No mutable alias backs immutable text. Preserve [cancellation](../spec/execution.md#opt-in-execution-cancellation)
   without promising polling per byte or catchable engine cancellation.

### Historical Native and Lua controls

These experiments predate SC. Use their revisions for attribution, not
as current commands, compatibility requirements or a second implementation
queue. The [benchmark guide](../../benchmarks/README.md) owns current runners.

**Method.** Windows 11 Pro 26300, i9-12900K, Rust/Cargo 1.100.0 x64 MSVC,
locked workspace Release, default build parallelism and warm caches.
The pilot enabled SDK source, Std, JIT and AOT build/load but timed the
interpreter with automatic cancellation off. Build each revision once.
Use [native_pilot](../../benchmarks/examples/native_pilot/main.rs) for 256-item
stable sort and the JSON document above; use the matched [arrays](../../benchmarks/suites/matched/arrays.lua)
and [maps](../../benchmarks/suites/matched/maps.kgr) workloads with vendored
PUC Lua 5.4.9. Export, decode, verify, link and bind outside timing. Check
results, order and bytes separately. Alternate first revision over seven
fresh process pairs; reverse Lua engine order on pairs 3, 4 and 7. Use
three warmups and eleven samples, medians of process medians, and median
within-pair ratios. Include noisy pairs. Later controlled runs pinned CPU 2;
unchanged Lua varied up to 1.96× without pinning. Compare only within a driver.

For Map, insert 1,000 keys `17*i+1` with values `i % 97`, read and replace
with value plus one, then read and sum (47,995). Time prefilled hits (46,995),
adjacent misses (`17*i+2`), overwrites and fresh builds independently. Recheck
length and contents. Change stride and compare actual collision distributions;
these loops cannot be added to estimate the whole call. Keep instrumented
counts, samples and wall-clock runs separate.

| Historical comparison | Decision-relevant observation, µs unless noted |
| --- | --- |
| `97353144a` → `e9c2e80c9`, pilot | JSON stringify fell from 959.6 to 104.3, but arrays slowed in six of seven pairs. The later registration migration to `15d8fb28c` still took 8.355× Lua for arrays and 25.961× for maps across two seven-pair series. No stable setup or Host advantage. |
| `15d8fb28c` → `d93f69a0f`, CPU 2 | Arrays 601.3 → 371.8 and maps 1,827.1 → 1,276.9. Nine alternating typed pairs regressed on both length controls; separate 20,000-iteration loops including sum and cast confirmed Vec 57.3 → 62.8 ns and Map 51.1 → 56.2 ns. |
| `d93f69a0f` → `bc5f75928` | Length improved, but 1,000 Vec gets rose 101.9 → 107.4 (slower in 8/9 pairs), stringify 82.8 → 84.5 (5/7). The subscript control did not predict optional reads. A separate borrowed-view substitution improved get and stringify but also changed register allocation and stack use. |
| `bc5f75928` → `aa4dc83cd` | Shorter checked probes and scalar callbacks reduced the stock Map loop 1,211.1 → 821.8 (7/7), still 11.41× Lua. Vec subscript 37.6 → 39.8, fixed read 19.9 → 21.7 per 1,000; isolated Map length 31.8 → 33.1 ns (9/9 slower). Do not price an opcode from different binary layouts. |
| `aa4dc83cd` → `16cdfc100` → `a36acfd2d` | Exact shared field reads lost 64 allocations over 64 reads, not a Map result. In 12 process comparisons of generic preparation, Map took 858.85 baseline, 813.45 with prepared kinds and 817.25 with local identities too. No independent Map gain from the latter. |

At `aa4dc83cd` three 10-second `StackWalk64` windows with 0.28–0.62 ms jitter
produced 15,698 samples. Attribute each once to its most specific identified
region; retain unresolved leaves with their caller. Search setup and projection
accounted for 19.2%, interpreter and non-Native effects 18.3%, commit and growth
15.3%, bucket scan 9.6%. Use the unsampled time for throughput. These shares
exclude neither layout effects nor sampling bias and do not describe Script Std.

Two isolated `a36acfd2d` controls bound what can be inferred:

- Rotate five blocks over 12 processes, alternating order. A disposable scalar
  Map took 237.20 with an argument window and 206.70 with direct operands
  versus 802.60 Std and 63.00 Lua. Both omitted general callbacks, tracing,
  accounting, admission and reload. Neither that difference nor Rust Index/BTree
  timings justify an opcode or imply an installed ordered collection.
- Across 12 paired processes with five rotated blocks, replacing the tagged
  hasher with aHash 0.8.15 reduced full managed times by 6.23% for i32,
  3.47%/5.49% for short/long Strings and 4.66% for tuples. This is not the
  2.27× compiled compact-table control. Preserve seed and hash selection for
  live tables. Mixed source/decoded publication rejected unchanged `KPAIR`
  with `InitializerChange` even on stock; matching Release pass settings
  passed both directions. Check pipeline parity separately from key stability.

**Script prototype, `88e7a6dff` plus [script_collections](../../benchmarks/examples/script_collections/main.rs).**
Use ten fresh CPU-2 processes, reversing case and backend order alternately,
a fresh actor per route and a separate frame probe. For 1,000 Vec entries
(`i % 97`, update `3*x+1`, sum 141,985), hand expansion beat reserved methods
but with growth took 1.0628× Native Std in the VM. A preallocated hashed Map
took 0.8505× Std reuse, growing took 1.0704× fresh Std. Masked stride 17 had
no initial collisions; stride 8 narrowed its advantage. The JIT-enabled Std
Map mixed 4,000 interpreted and 3,001 JIT frames. These prototypes omit general
keys, deletion and cursor guarantees. They neither establish native parity
nor replace the SC06 controls.
