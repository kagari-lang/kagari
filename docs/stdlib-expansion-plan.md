# Standard library expansion plan

**Current scope.** The [everyday API pass](#everyday-apis-before-roadmap-step-04)
and the [application foundations](stdlib/essentials.md#before-04) are implemented.
The [project schedule](implementation-roadmap.md#implementation-order) places
the implemented [editor integration](lsp-architecture-design.md#58-built-in-standard-library-sources--optional-host-declaration-export) before measurement. Everything in the [application design](#application-standard-library)
and linked draft chapters is a proposal unless explicitly marked shipped.
SL01–03 are implemented. SL04a–c are the existing design references for
[files and tools](stdlib/io.md).

The [NC checkpoint](implementation-roadmap.md#native-collections-final-acceptance),
original SL acceptance samples and Native experiments below describe earlier
revisions. Their measurements and test outcomes do not establish SC acceptance.

---

## Everyday APIs before roadmap step 04

Keep these additions in the pre-measurement revision. The [inventory](standard-library-inventory.md)
owns the method list and the [review](ecosystem-and-quality-architecture-review.md#53-standard-library-core--std-inconsistencies--gaps)
records the original usability issues.

For example, `text.parse::<i32>().map(|n| n * 2).unwrap_or(0)` yields 42
for `"21"` and 0 for `"bad"`. A script that needs the reason can use
`map_err` and propagate the error instead. No implicit stack capture,
new trap or change to `?` is required.

| Scope | Implementation and boundary |
| --- | --- |
| Core and Alloc | [Carrier methods](spec/builtins.md#branch-selection-and-conversion), String addition, typed parsing and [character methods](spec/builtins.md#character-scalar). Use Script matches and the existing builder. Bind scalar operations in the Core character module. Remove the separate private UTF-8 width adapter. |
| Traversal | [IteratorExt](spec/builtins.md#iteration-protocols) owns lazy prefixes, flattening, search, reductions and fallible consumers. Map followed by flatten shares the same implementation as flat_map. Retain one inner cursor and one best key per corresponding operation. |
| Std | [Concrete collections](spec/collection-access.md#concrete-std-surface) own Default, Eq and capacity. Vec constructs directly into its buffer. All capacity changes preserve live cursors. Rebuild maps and sets from cached hashes in dense order without reentering key code. |
| Compilation | The signature for `String::parse<T>` contains `T::Err`. MIR formerly compared that template directly with the chosen concrete error. Check inherent and free Script signatures with the same substitution and projection rules after binding the owner parameters. Keep exact concrete call checks. For incomplete annotations such as `Vec<Missing>`, report an impossible outer Hash bound while deferring element-dependent Eq. Diagnostic recovery never authorizes execution. |

Reference mechanisms were checked in the installed Rust 1.100.1 source
(`20ddd0171`), specifically [Option](https://doc.rust-lang.org/src/core/option.rs.html),
[Result](https://doc.rust-lang.org/src/core/result.rs.html),
[iterator consumers](https://doc.rust-lang.org/src/core/iter/traits/iterator.rs.html)
and [deque storage](https://doc.rust-lang.org/src/alloc/collections/vec_deque/mod.rs.html).
Reuse branch-local invocation, first-item reduction and checked length plus
additional space. Kagari uses shared GC objects, resumable aliased cursors,
u64 counts and guarded writes. Preserve both occupied ring segments during
growth. Both extrema keep the first tie. Fallible consumers currently use Result.

**Local evidence.** Stripped VM and Cranelift execution passed the carrier,
string, iteration and collection families, including a user-defined parser
with a String error, predicate and key call counts, resumed cursors, a
wrapped partial deque and hash reserve after deletion. Additional samples
covered generic associated types, list algorithms, collection interfaces
and fixed-library replacement. The standalone Std consumer passed without
the frontend. The bundled image check, language registration, formatting,
structure and workspace Clippy passed locally. Full workspace tests and
exhaustive backend and platform coverage remain CI work. No performance or
large-project measurement is inferred from these functional checks.

### Remaining API decisions

The [API index](standard-library-inventory.md#application-api-index) links
the proposals by module. The [foundation migration](stdlib/essentials.md)
now owns collection results, assertions, formatting, logging and conversions.
Keep SDK diagnostics and background reload guidance with the
[embedding review](ecosystem-and-quality-architecture-review.md#54-field-validation-real-world-embedding--syntax-friction).
The [collection literal design](collection-literals-plan.md) retains its
own language decision and unit-returning append and put operations.

**Compiler follow-up.** During image generation a separate constrained
`impl<T: Default> Option<T>` and corresponding Result impl beside the
unconstrained blocks produced `InvalidInstance`. A method-level bound
works and describes the actual requirement. Isolate the general multiple-impl
case under compiler correctness before attributing it to any one pass.

## Application standard library

The target is a script author who can process files, run timed jobs, serve
requests and store data with a stock CLI. The Rust application can replace
or omit each external service. Preserve [host ownership](project_goal.md#ownership-and-state)
for resources and concurrency. No new language privilege, backend-specific
opcode, general permission matrix or application-wide module count is needed.

### Review guide

| Decision | Proposed default | What would change the design |
| --- | --- | --- |
| What must land before measurement? | [Feature selection](#migration-and-official-binary), then [four foundation changes](stdlib/essentials.md#before-04) including the breaking collection migration. | An unresolved correctness issue goes to its owner. Do not estimate the gain from a different revision. |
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

**Current baseline.** The [SDK](../crates/kagari/Cargo.toml) defaults to
`source` and `native`. Neither activates Std. The [provider](../crates/kagari-stdlib/Cargo.toml)
and [authored sources](../library/std/Cargo.toml) also default to no groups.
Use `default-features = false` for a source-free host. The six-group
`stdlib` profile includes JSON and its dependencies. `std-log` is independent.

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
  [image table](../crates/kagari-image-data/src/lib.rs) and weak source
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

The six SDK groups and logging have [installation contracts](spec/embedding-api.md#build-features-and-installation).
Later names below are design targets. Each name denotes a separate choice.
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
[Selection](../crates/kagari-stdlib/src/selection.rs) uses one boolean per
compiled group. A compile-time pass computes dependency closures in
topological order, including shared prerequisites such as Collections
for Random and JSON. A group can depend on several earlier groups.
The ordinal is local to the build. Exercise a ninth group when it exists.

[Engine construction](../crates/kagari/src/engine/builder.rs) unions
explicit choices. `with_stdlib()` preserves earlier selections. Inventory
and image tooling see all compiled groups. Loading an artifact checks
the installed bindings. Explicit services such as logging require their
own provider even when Cargo enabled the code through another dependency.

The [CLI](../crates/kagari-cli/Cargo.toml) includes the six groups and
selects a stderr sink under `full-stdlib`. Extend that aggregate with each
delivered group and the official adapters for the release target.

```text
cargo build --locked --release -p kagari-cli --bin kg --features full-stdlib
```

JIT, AOT and instrumentation are separate switches. Keep optional
integrations in extensions that import both groups. For example, an
HTTP base image must be identical with or without a JSON adapter.
Keep future services subject to invoker grants. Packaging still needs a
clean-target check for OS prerequisites and companion files.

#### Distribution acceptance

[The independent consumer check](../scripts/check_features.py)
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
The separate `full-stdlib` CLI without JIT was 23,186,944 bytes.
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

**Local validation scope.** Independent consumers ran stripped Core and
standard artifacts. The math-only, log-only and six-group hosts checked
their dependency graphs and the exact image and map contents. The SDK
tests covered overlapping selections, missing providers at compile and
link time, missing sinks at installation, filtered and rejected events,
ordered typed fields, trap origins, committed effects and actor reuse.
A Release CLI sample mutated a Vec through its concrete and MutableList
views and emitted one `items=002` event.

Focused syntax, Sema, collection, alias, failure and interpolation tests
passed, including stripped execution and the user-defined `mod core`
shadowing case. The formatted cold branch passed the one-seed JIT cliff
check (42 pairs, 520 runs, 12 taken checks). The CD benchmark verified its
small cases. The image comparison, dependency boundaries, language input
registration, structure, formatting, workspace Clippy, editor syntax and
generated grammar checks passed locally. Full workspace tests, exhaustive
backend and platform combinations, editor host checks and the optional
Zed WASM build remain outside this sample.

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
- The [guide](../site/src/content/docs/library/overview.mdx) owns navigation,
  decisions across APIs and end-to-end recipes. The [excerpt component](../site/README.md#standard-library-examples)
  reads the declaration, notes and code during the static build. Keep one
  copy of each method example. The guide covers selected methods and links
  to the source for the wider API, including multiline declarations.
- The [documentation test](../crates/kagari-stdlib/src/tests/documentation.rs)
  type-checks independent `kgr` and `kagari` blocks from analyzer documentation
  across Core, Alloc, selected Std modules and output. Run
  `cargo test --locked -p kagari-stdlib --features full,log,source --lib -- standard_documentation_examples`.
  Include imports even when a previous section already showed them.

Local reference checks ran all 225 library blocks containing `fn main`
independently with the full-stdlib CLI. The [assertion guide](../site/src/content/docs/library/overview.mdx#assertions)
also ran in release script mode on the VM and eager JIT. With a limit of
five, a request for three succeeds and six reports `need 6, have 5` at
the same call site. The SDK failure fixture uses successive digits to
distinguish operand evaluation, comparison and callback invocation. It
also exercises a failing callback and reuse of the actor after cleanup.
This execution sample complements the persistent semantic test. The site
build and 27-route check cover links, examples and highlighting. The five
library pages expose 100 selected declarations. Full workspace, platform and
backend matrices remain in CI. The existing `kg fmt --check` differences in
`buffer.kgr`, `array.kgr`, `num.kgr` and `random.kgr` reproduce on the sources
before the documentation edit. Leave their unrelated body layout for a
formatting pass. Future module work should extend the same guide and examples,
including remaining per-type numeric and math operations.

### Installation and ownership

1. Put authored declarations and Script logic under the [library](../library/).
   Sema resolves imports, bounds and selected calls once. The editor uses
   the same exported declarations. Apply the [feature rules](#rules-for-library-owners)
   before adding a module to an existing group.
2. Follow [unified registration](architecture.md#unified-library-registration).
   The offline producer emits verified group products and exact selector
   maps. [Std installation](../crates/kagari-stdlib/src/portable.rs)
   supplies the selected groups and their dependencies. Native operations use
   [closed bindings](native-registration.md#closed-declarations-and-typed-calls)
   or ordinary installed Host packages. Keep effects out of provider metadata,
   compiler caches, KBC, KAPP and AOT data.
3. The [Engine builder](../crates/kagari/src/engine/builder.rs) freezes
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
    Cold --> Pending: await or schedule once
    Pending --> Delivered: owned completion wins
    Pending --> Retiring: cancellation or actor teardown
    Delivered --> Released: actor consumes completion
    Retiring --> Released: provider settles and frees resources
    Released --> [*]
```

* A pure call returns a value or a typed domain error. Synchronous IO is
  explicit and can block its caller. Use [cold Native waits](spec/embedding-api.md#registering-asynchronous-native-functions)
  for network, timers, database and long-running services. On first drive
  copy mutable inputs or capture owned immutable inputs. Borrow no Script
  heap data across an await. Workers deliver owned completions, never run Script.
* Keep task cancellation, a service deadline and an operation failure distinct.
  Engine cancellation follows the [execution contract](spec/execution.md).
  A local deadline can return a typed timeout. Settle the waiter once, drop
  late results and request producer cleanup. An in-flight OS operation may
  finish later. Do not promise to undo earlier external effects.
* The service owns resource state. A shared handle observes open, closing and
  closed states across aliases. One close retires it, repeated close is safe,
  and new operations see Closed. Explicit flush, close or commit reports
  errors. A scope exit on trap or cancellation requests cleanup. Actor
  retirement releases remaining service leases. GC never decides a commit.
* Preserve [live call selection](spec/module-activation.md#live-installations-and-call-selection).
  A suspended invocation retains its selected body and provider. Later
  ordinary calls select current bodies. A provider must retain old resources
  for admitted work or surface an explicit revocation. Incompatible changes
  require a fresh installation. Never retarget an old handle by slot number.
* Keep explicit host limits at resource owners. Bound outstanding requests,
  buffered bytes, expanded archive data and pending connections independently
  where the operation can exhaust them. Prefer streaming and backpressure.
  Avoid general per-program limits and double charging shared buffers.

### Application acceptance

Use these end-to-end cases in the [roadmap](implementation-roadmap.md#application-delivery-and-scale-measurements).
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
when installation changes. Run the full platform and backend matrix in CI.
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

## 1. Architectural Boundaries & Ownership Rules

All additions preserve Kagari's core architectural invariants:

1. **Core never depends on Std:** All built-in `String` operations that do not
   require `std::collections` belong in `library/core/alloc/string.kgr`.
   Traversal and splitting methods (`chars`, `char_indices`, `bytes`, `lines`,
   `split`, `split_whitespace`) return **Core lazy `Iterator`s** implementing
   `core::iter::Iterator`—avoiding intermediate allocations and letting callers
   `.collect()` into `Vec` (or any custom `FromIterator`) without reversing the
   `core <- std` dependency direction.
2. **Zero-privilege Stdlib:** Script code uses the same safe storage operations
   as user libraries. Rust providers use public registration and checked APIs,
   with **no** private `kagari-runtime` backdoors or direct raw GC slot access.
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
5. **Bounded resources:** Enforce applicable depth, size and managed heap limits
   independently of [execution cancellation](spec/execution.md#opt-in-execution-cancellation).
   Keep cancellation paths for unbounded retries and Host waits. Do not split
   finite text, JSON or storage operations just to poll a token.

---

## 2. Capability Inventory & Design Contracts

### 2.1 Core Built-In `String` (`library/core/alloc/string.kgr`) — `SL01`

**Implemented.** The [text and traversal contracts](spec/builtins.md#explicit-string-traversal)
and [authored API](../library/core/alloc/string.kgr) own String behavior.
Script cursors retain their source and advance their position after preparing
the next result. `StringBuilder` owns a private `[u8]` and logical length.
Closed helpers handle text and UTF-8 operations without exposing a generic
storage layout. No Std dependency is required.

**Original SL01 evidence (before SC).** The [Core-only fixture](../crates/kagari/tests/fixtures/language/string_methods/ordinary/core-string-expansion.kgr)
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

### 2.2 Containers (`std::collections`) — `SL02`

The [collection spec](spec/collection-access.md#concrete-std-surface) and
[public exports](../library/std/std/collections.kgr) define the installed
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
Script checks both indices before `Vec::swap` exchanges different slots and
updates the revision. Equal valid indices do nothing. `VecDeque` owns its
head, length, circular addressing and cursor revision. Growth copies live
runs in logical order into a new `Buffer<T>`. Removal releases the vacated
slot and commits before constructing `Some(item)`. The Runtime supplies
checked storage operations, not a deque layout.

---

### 2.3 Math & Deterministic Random (`library/std/std/math.kgr`, `std::random`) — `SL02`

**Implemented:** [Core powers and Std math](spec/builtins.md#numeric-scalar-methods)
and [deterministic random streams](spec/builtins.md#deterministic-random-streams).
Core owns all eight integer power widths; Std owns `gcd` and `lcm` as
`(i64, i64) -> u64`, extended `FloatMath` on both widths and separate constant
modules. `gcd`/`lcm` magnitude and multiplication failures surface as
`HostCallFailure`. `log` and `lerp` follow the
[width-specific value contract](spec/value-semantics.md#other-extended-math).

[`Rng`](../library/std/std/random.kgr) stores four private `u64` words in a
shared Script struct. Signed ranges and shuffle use the same Script rejection
sampler. Only accepted draws publish state; a later swap failure does not undo
a draw. The [closed Rust helper](../crates/kagari-stdlib/src/random.rs) computes
`range_span`. No ambient entropy is installed.

---

### 2.4 JSON — `SL03`

**Implemented:** [JSON with optional host byte ceilings and explicit conversion traits](spec/json.md).
The [authored module](../library/std/std/json.kgr) builds and traverses the DOM
through ordinary collections, checks active-path cycles and owns conversion
traits. [Closed Rust helpers](../crates/kagari-stdlib/src/json.rs) exchange a
private text tape with Script and use `serde_json` for syntax and formatting.
A temporary Rust `Value` does not survive the call. Std imposes no byte ceilings
by default; hosts can configure independent limits through
`portable::InstallationOptions::json` (see [limits and errors](spec/json.md#limits-and-errors)).
Finite codecs have no per-chunk cancellation guarantee.

No Runtime JSON hook, unsafe storage or Host capability is needed. Direct typed
streaming via raw GC slots and compiler-derived mappings are outside this phase. `SerdeDto` requires host-installed exact schemas; public
fields alone do not grant construction authority for nested types, readonly
fields or publication. Any future typed fast path needs a separate checked
contract and workload evidence.

---

### 2.5 Path, Streams & Filesystem — `SL04a` / `SL04b` / `SL04c` (Split & Independently Authorized)

Each part has its own acceptance. Use [Files and tools](stdlib/io.md)
for the proposed public surface and the [installation model](#installation-and-ownership)
for the authority boundary.

#### `SL04a` — Pure Lexical Path (`std::path`)

Implement [lexical paths](stdlib/io.md#paths) without IO. Cover platform
roots, drive-relative children, dot segments and portable patterns on
Unix, Windows and Wasm. No lexical check grants access.

#### `SL04b` — Independent Stream Capabilities (`std::io`)

The [current provider](../crates/kagari-stdlib/src/portable.rs) selects
one output group. Separate stream installation before exposing
[stdin and stderr](stdlib/io.md#byte-streams-and-terminals). Provide
structured IoError variants for NotFound, PermissionDenied, InvalidData,
UnexpectedEof, Closed, WriteZero, LimitExceeded and Other. Keep engine
cancellation separate.

#### `SL04c` — Host-Mounted Directory-Confined Filesystem (`std::fs`)

First deliver [mounted reads](stdlib/io.md#mounted-files), then independent
write grants. Require handle-anchored confinement during actual operations,
including rename and staging. Default embedded and CLI installations have
no mounts. Browser builds expose no native filesystem. Test partial writes,
blocked operations, cancellation between chunks and explicit close.

---

## 3. Phased Execution Plan (`SL01`–`SL04c`)

These references retain the original checklists. The [combined order](implementation-roadmap.md#implementation-order)
places the three remaining parts under Files and tools after 06.

| Phase | Scope | Primary Owners | Key Verification Gates |
| :---: | :--- | :--- | :--- |
| **SL01** | **Core `String` expansion and `StringBuilder` — implemented** | `library/core/alloc/string.kgr`, `crates/kagari-runtime/src/native/bundled/string/`, Core and Std image owners | Verified Core and Std pairs, independent source-free String execution, cursor failure and retry, and builder quota peaks. |
| **SL02** | **Script `VecDeque<T>`, `Vec::swap`, integer powers, `std::math` and `std::random` — implemented** | Runtime backs typed buffers; Core owns integer powers; Std owns collections, math and random policies | See the focused acceptance evidence below. |
| **SL03** | **`std::json`: DOM, host-configurable byte ceilings and explicit conversion traits — implemented** | `library/std/std/json.kgr`, `crates/kagari-stdlib` | See the focused acceptance evidence below. |
| **SL04a** | **Pure Lexical `std::path`** | `library/std/std/path.kgr`, `crates/kagari-stdlib` | Unix/Windows/Wasm lexical syntax tests; zero host permissions; Wasm build check. |
| **SL04b** | **Per-Capability `std::io` Streams** | `library/std/std/io.kgr`, `crates/kagari-stdlib`, `crates/kagari-runtime` (stream selection and bindings) | Independent `stdout`/`stderr`/`stdin` installation units; enabling `stdout` does not grant `stdin`; missing-capability source vs. source-free parity. |
| **SL04c** | **Host-Mounted Confined `std::fs` (Read-Only Wave 1 → Write Wave 2)** | `library/std/std/fs.kgr`, `crates/kagari-stdlib`, `crates/kagari-cli` | Handle-anchored confinement tests (`..`, absolute paths, symlinks), byte caps, partial-write & between-chunk cancellation behavior, default-deny verification across default `Engine`, CLI, and Wasm; refresh affected image/map pairs. |

---

### SL02 local acceptance

**Historical SL02 samples, before the Script migration.**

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

**Historical experiments.** This pilot and the subsequent Native API, storage
and performance studies document the former open-provider implementation.
Their examples are not registration instructions. Use the [current SDK guide](native-registration.md)
for new providers. Keep the original comparisons separate from the Script
prototypes and from acceptance of the implemented migration.

**Scope on 2026-12-12.** This is the bounded follow-up to the
[post-IP19 review](runtime-architecture-review.md#8-native-runtime-and-std-after-ip19).
It covers math, the Vec comparator and JSON. See the [current schedule](implementation-roadmap.md#implementation-order) for delivery order.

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
  describes the closed routes that remain.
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

The [harness](../benchmarks/examples/native_pilot/main.rs)
compiles and exports the [same source](../benchmarks/suites/matched/native_pilot.kgr)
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
automatic cancellation off. For the paired protocol, build once per image and
run the saved workers directly so the caller controls process order and `--reverse`:

```text
cargo build --release --locked -p kagari-bench --example native_pilot --bin kagari-bench
target/release/examples/native_pilot
target/release/kagari-bench --interpreter-only --source-forms
target/release/kagari-bench --interpreter-only --workload=arrays
target/release/kagari-bench --interpreter-only --workload=maps
```

For a single pilot run use `uv run python scripts/bench.py run stdlib --group native_pilot`.
For the comparison, run seven fresh process pairs per command, alternating baseline-first and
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

**Historical Native checkpoint, superseded by SC.** The [joint review](runtime-architecture-review.md#9-native-api-and-collection-storage-after-the-pilot)
uses `e9c2e80c9` as the comparison point. The pilot does not schedule library delivery.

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
`kagari-bench --check --interpreter-only --workload=arrays` and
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

### Collection execution controls

The [execution review](runtime-architecture-review.md#10-collection-execution-costs-after-the-native-migration)
examines the completed migration at `15d8fb28c`. These controls predate the
[implementation](#collection-execution-work). Use the [pilot machine and build](#pilot-measurements)
with the same Release libraries, cache, Cargo parallelism and features.
A temporary driver followed the [pilot](../benchmarks/examples/native_pilot/main.rs)
using a single verified and linked module, typed `(i32,) -> i32` handles
and mlua closures. Time only single-threaded interpreter calls. Use nine
fresh processes, three warmups and eleven samples per case, reversing
case and engine order between rounds and alternating the starting engine
between processes. Check each result after timing. Report medians of
process medians and within-process ratios. Binding and setup differ from
the original entry harness. These are same-build controls, independent of
the earlier before/after timings.

Start from the two benchmark `run(n)` functions. For sequences add a
variant with `reserve(n as u64)` after construction. For fixed arrays use
`val values: [i32] = [0; 2000]` and replace push by assignment to the
current index. Use the same subscript expression for all four accesses
in each variant. Pass 2000 for sequences and 1000 for maps. Lua uses the
original closures. Count instructions separately through a main wrapper
as in the [profiler](../benchmarks/src/profile.rs).

| Sequence or table | Dispatches | Median µs | Time / Lua [min, max] |
| --- | ---: | ---: | ---: |
| Lua sequence | 42,012 | 74.8 | 1 |
| Fixed, `i` | 28,016 | 82.2 | 1.099 [1.037, 1.136] |
| Fixed, `i as i64` | 36,016 | 153.9 | 2.076 [1.938, 2.115] |
| Fixed, `i as u64` | 44,016 | 193.0 | 2.576 [2.456, 2.662] |
| Vec | 54,015 | 590.8 | 8.048 [7.662, 8.523] |
| Lua map | 24,012 | 72.0 | 1 |
| HashMap including nested helpers | 66,016 | 1,818.2 | 25.374 [24.808, 25.681] |

Reserved Vec took 593.4 µs. The paired ordinary/reserved ratio was 0.995
[0.968, 1.046]. Fixed length changes allocation, growth and checks, so it
cannot substitute for the Vec benchmark. The i64 control adds 8,000
conversions with the same aggregate opcodes. The u64 case retains 8,000
conversions but changes their target and adds 8,000 outgoing moves for
the selected read calls. The difference cannot be assigned solely to
dispatch. The signed-index result also shows that fewer interpreter
dispatches need not mean a shorter execution time.

For the isolated read control, prefill a fixed array, Vec and map with
`i % 97` for i from 0 through 999 before timing. Load the static receiver
once. Sum 1000 hits in an i32 while loop, using `17*i+1` for map keys and
the original match with a −1 fallback for get. Check 46995. For contains,
sum one on a hit and zero otherwise. Use the original keys for hits and
`17*i+2` for misses. Check 1000 and 0. The table reports µs per pass.

| Read route | Median µs |
| --- | ---: |
| Lua sequence / map | 9.0 / 15.4 |
| Fixed i32 / converted i64 / converted u64 | 11.1 / 20.2 / 30.4 |
| Vec index / get with match, converted u64 | 78.0 / 112.3 |
| Map contains miss / hit / get with match | 245.6 / 404.2 / 475.8 |

The hit path includes equality and key access. The miss path visits a
different set of buckets. Even contains on hits costs most of the time
of get. Neither difference isolates one function.

**Boundary samples.** In a separate instrumented Release copy, repeat
the original `--check --interpreter-only` entry with one timer site enabled
per block. Warm up three times. Sample every 131st occurrence over 131
entries per block and assert every checksum. The period is coprime to
each event count, covering each ordinal once. Alternate block order over
seven processes per workload. Record wall time and an adjacent empty
`Instant::now().elapsed()` pair. The estimates below are medians of the
sample sums minus those empty pairs in µs per entry. Intervals are
inclusive, overlap and have timer, code layout and branch overhead.

| Interval | Vec | Map |
| --- | ---: | ---: |
| Instrumented entry with timers off | 628 | 1,917 |
| invoke_native | 463 | 1,785 |
| Provider body inside invoke_generic | 294 | 1,736 |
| invoke_selected for Hash / PartialEq | — | 413 / 232 |
| reenter_scoped inside those callbacks | — | 481 |
| materialize_option | — | 28 |

For example, selected Hash calls ranged from 403 to 525 µs and equality
from 210 to 300 µs. Option timing is particularly uncertain (74 µs raw
median against 49 µs of empty timers). It excludes payload extraction and
subsequent GC. The callback evidence and independent storage counts justify
investigating both mechanisms. Neither is a predicted speedup.

PUC Lua 5.4.9 [integer lookup](https://www.lua.org/source/5.4/lvm.h.html#luaV_fastgeti)
keeps the common slot access inside the VM and defers table misses to
[table code](https://www.lua.org/source/5.4/ltable.c.html#luaH_getint).
Kagari has replaceable providers and exact generic types. OpenJDK 21 build
35 [identifies eligible operations](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/classfile/vmIntrinsics.cpp#L676-L709)
by holder, method, signature and flags. A Kagari proof also needs the
selected implementation and its lifetime. The baseline investigation
introduced no shortcut. Local validation covered the two entry oracles, opcode counts,
storage model, control checksums, links and diff. No CI matrix was run
for this documentation-only review.

### Collection execution work

The [review](runtime-architecture-review.md#104-recommended-order) uses
`15d8fb28c` as the baseline. Like Lua's direct integer access, builtin
subscripts use the VM's storage operations. The provider and protocol
cases require stronger proof, closer to HotSpot's intrinsic recognition
[above](#collection-execution-controls). Kagari can also run verified
source-free code and retain earlier bodies across reload.

1. For `a: [i32]`, `a[i as u64]` now emits a conversion and a checked
   `ArrayGetScalar`. The [checker](../crates/kagari-sema/src/typeck/body/operators.rs)
   assigns [builtin semantics](spec/collection-access.md) before protocol
   selection. This changes newly compiled code. Such reads no longer
   import a replaceable Index implementation or poll at Native entry and
   exit. Loop polls remain. Existing call instructions still invoke their
   providers. Explicit methods, user keys, unresolved elements and `[!]`
   retain their resolution. No ABI or image version change.
2. For `v: Vec<i32>`, the same syntax still calls the installed method. Std
   [declares](native-registration.md) a prefix read or replacement. Link
   proves the exact element, receiver shape and schema. Only non-unit
   scalars borrow the live argument window through one non-collecting
   access. The same heap operations check guards and bounds. References
   and unit retain the scoped route. Growth cannot borrow this window.
3. Std owns bucket selection and chain traversal. A checked scan lends
   the owner once, selects one candidate and ends the loan before equality.
   The candidate remains rooted and the guard stays active. Unequal keys
   with identical hashes resume at the next link under a new loan.
4. The [closed protocol proof](https://github.com/kagari-lang/kagari/blob/d93f69a0fbf0f711ded54f3a5c08ec40fc13f097/crates/kagari-runtime/src/code/protocol.rs)
   checks the generated identity, receiver, signature, operands and exact
   return of a scalar HashValue or EqI32. The proof lives on that immutable
   linked body. Only exact selected calls in an unobserved interpreter use it.
   Preserve entry checks, stack capacity, fault locations, cancellation
   and hash semantics. User code, JIT and observed execution retain normal
   invocation. In a separate seven-pair i32 protocol experiment, maps went
   from 1,945.6 to 1,565.4 µs, paired 1.248× [0.917, 1.897], faster in six.
   Do not multiply this diagnostic ratio by the combined results.

**Count checks.** Repeat [the separate counting pass](runtime-architecture-review.md#101-count-the-same-work)
and count direct evaluations at scoped reentry as well as nested drives.
For the fixed-array control use the same main wrapper and opcode observer.

| Per entry | Before | After |
| --- | ---: | ---: |
| Fixed u64 dispatches | 44,016 | 36,016 |
| Vec dispatches / Native calls | 54,015 / 8,001 | 54,015 / 8,001 |
| Vec scoped calls / temporary roots published | 8,001 / 8,001 | 2,001 / 2,001 |
| Vec scalar prefix calls / storage visits | 0 / 8,012 | 6,000 / 8,012 |
| Map dispatches including nested drives | 66,016 | 52,016 |
| Map selected calls / nested drives | 7,000 / 7,000 | 7,000 / 0 |
| Map read / edit loans | 19,866 / 4,009 | 6,000 / 4,009 |
| Map probe guards / Some results | 4,000 / 2,000 | 4,000 / 2,000 |

Fixed u64 retains 8,000 conversions and now has 4,000 reads and 4,000
writes by aggregate opcode. Vec still stages 18,000 collection arguments
and performs 6,000 conversions. Its constructor and 2,000 pushes use scopes.
Map matches the predicted 4,000 scans + 2,000 value reads + 4,009 edits.
The 4,000 hashes and 3,000 comparisons still execute. No full-hash collision
requires a second scan here. Neither counted workload collected.

**Execution.** Repeat the [pilot commands and sampling](#pilot-measurements)
against `15d8fb28c` with uninstrumented Release binaries. The first
unrestricted run gave 595.4 → 365.6 µs for arrays and 1,839.4 → 1,291.1 µs
for maps, paired 1.629× and 1.427×, faster in all seven pairs. A separate
nine-pair control saw even the unchanged Lua map vary up to 1.96× between
builds. Repeating the Native pilot with the starting order reversed also
gave wide ranges (JSON parse 0.591–1.299×).

For the tables below pin only the measurement process trees to logical
CPU 2 (Windows affinity mask 4) on the same i9-12900K. Keep the default
build parallelism and warmed caches. Times are µs per entry unless marked
otherwise. Speed is the median of paired before/after ratios. The Lua column
uses candidate/Lua within each process. The Lua time itself can change
across linked binaries (67.5 vs 76.7 µs for arrays), so use paired Kagari
times for the speedup. All output checks passed.

| Original workload, seven pairs | Before | After | Speed [min, max] | After / Lua |
| --- | ---: | ---: | ---: | ---: |
| arrays (Vec) | 601.3 | 371.8 | 1.595 [1.577, 1.651] | 4.830 |
| maps (HashMap) | 1,827.1 | 1,276.9 | 1.428 [1.423, 1.452] | 17.604 |
| forms_byte_state | 770.2 | 688.5 | 1.118 [1.104, 1.190] | 5.098 |
| forms_host_callback | 125.6 | 127.6 | 0.999 [0.983, 1.393] | 0.759 |
| math_gcd | 1,093.0 | 1,093.3 | 1.000 [0.993, 1.037] | — |
| math_lerp | 680.4 | 684.5 | 1.001 [0.974, 1.071] | — |
| vec_sort_by | 356.8 | 355.1 | 1.016 [0.977, 1.095] | — |
| json_parse | 249.1 | 256.8 | 0.988 [0.913, 1.086] | — |
| json_stringify | 82.9 | 80.3 | 1.036 [1.004, 1.117] | — |

The first three won all seven pairs. Separately, Native pilot compile took
373.7 → 364.5 ms and verify/link 59.0 → 62.3 ms. Paired ranges 0.950–1.071×
and 0.815–1.032× both cross parity. No setup or general Native gain is claimed.

Repeat the [controls](#collection-execution-controls) in nine pairs with
alternating build order. Reverse the starting engine on pairs 3, 4, 7 and 8.

| Control | Before | After | Speed [min, max] |
| --- | ---: | ---: | ---: |
| Fixed i32 | 82.0 | 74.3 | 1.096 [1.060, 1.118] |
| Fixed converted i64 | 154.6 | 144.1 | 1.077 [1.048, 1.145] |
| Fixed converted u64 | 196.6 | 145.8 | 1.356 [1.293, 1.397] |
| Fixed u64 subscript, 1,000 reads | 31.0 | 20.5 | 1.515 [1.464, 1.558] |
| Vec subscript, 1,000 reads | 76.9 | 39.1 | 1.962 [1.870, 2.245] |
| Vec get with match | 112.0 | 102.7 | 1.093 [1.047, 1.130] |
| Map contains miss | 245.0 | 197.2 | 1.240 [1.225, 1.251] |
| Map contains hit | 407.7 | 248.9 | 1.636 [1.535, 1.660] |
| Map get with match | 476.6 | 303.2 | 1.563 [1.520, 1.606] |
| Vec length, 1,000 reads | 55.8 | 62.7 | 0.889 [0.844, 0.911] |
| Map length, 1,000 reads | 50.3 | 56.1 | 0.899 [0.886, 0.905] |

The fixed u64/i64 ratio is now 1.015 [0.981, 1.040]. The i32 and i64
controls improved despite unchanged lowering, so a timing difference alone
cannot price an opcode. Fixed u64/i32 is 1.955, Vec/fixed u64 is 2.530
and ordinary/reserved Vec is 1.007. Map get/contains on hits is 1.217.
The probe and invocation cost survives even without a returned Option.

**Remaining costs.** The length controls load the prefilled static
receiver once, then add `values.len() as i32` on every iteration. Both
regressed in all nine pairs. In a separate driver with only these two
loops at 20,000 iterations (sum 20,000,000), alternating order, nine pairs
on CPU 2, Vec rose from 57.3 to 62.8 ns per iteration and Map from 51.1
to 56.2 ns. These include the loop and conversion. Both still use a plain
adapter, scoped receiver and `cx.len`. Neither performs indexing, a probe
or a protocol callback. Isolate shared Native dispatch, scope setup and
code layout before changing the API. The extra cost is reproducible here
but its attribution is open. Do not add collection-specific length aliases.

For the main workloads, compare Vec's 54,015 and Map's 52,016 dispatches
with Lua's 42,012 and 24,012. The 1.29× and 2.17× instruction ratios alone
cannot explain the time ratios. Prioritize measuring the remaining cost
inside each of 4,001 scoped Map calls, including 7,000 selections with
argument checks, physical storage admission, guard and value publication.
Keep authorization with Runtime and chain policy with Std. Separate these
from the 10,000 outer argument moves and two match paths. For Vec measure
the 2,000 scoped pushes separately from argument staging and casts. Keep
growth checks and real allocation polls. No general loop, cast or Option
rewrite is included.

**Local verification.** Scoped semantic and SDK fixtures covered explicit
and custom Index methods, builtin integer reads, empty Never arrays, bounds,
trap order and stripped artifacts. Runtime and Std covered exact scalar
domains, guard failure and release, reference roots, collisions, callback
order, reload, cancellation, quota, cursor validity, JSON and sorting.
The protocol test changes a verified operand despite a matching helper label
and checks stack and reentry limits. Six focused lane tests ran under
strict-provenance Miri. The initial JIT source-form failure expected an
obsolete Native read in `byte_state`. The test now requires aggregate read
and write, still checks Native staging on `native_call`, and passes its
independent checksum and JIT entry checks. Host reentry and retained closure
samples passed. Core/Std image comparison, standard artifact and dependency
boundary checks, fixture formatting, structure, workspace formatting, Clippy
and diff checks passed. No carried build errors. JIT timings, workspace
tests and exhaustive platform or feature matrices were not run.

### Native provider boundary review

The [baseline review](runtime-architecture-review.md#11-native-provider-boundaries-at-d93f69a0f)
identified two separate costs, preparing a full scope for a short access
and repeatedly checking a field descriptor. Std and external providers
now share one safe [borrowed API](native-registration.md#registering-operations-in-a-bundled-module).
Keep one installation path and no public raw frame.

**Mechanisms consulted.** Wasmtime 36.0.2 [implements Func::new on top
of new_unchecked](https://github.com/bytecodealliance/wasmtime/blob/v36.0.2/crates/wasmtime/src/runtime/func.rs#L363-L417)
and assigns raw carrier correctness to the caller. Its typed wrapper can
outperform that dynamic route. Kagari can share an internal call contract
without exporting split banks that may move on reentry. Java 21
[JNI critical array access](https://docs.oracle.com/en/java/javase/21/docs/specs/jni/functions.html#getprimitivearraycritical-releaseprimitivearraycritical)
bounds the lifetime and permitted work during a native borrow. Kagari can
lend a scoped read view without promising pinning or copying. V8 12.4.254.21
[fast API fallback](https://github.com/v8/v8/blob/12.4.254.21/include/v8-fast-api-calls.h#L31-L49)
requires care to avoid duplicate effects. Kagari selects at link or before
effects and never repeats a callback after a partial commit.

**1. Short operations.** The former `GenericAdapter::borrowed` replaced both indexed
constructors. A callback can read or replace an element, inspect length
and decode or return exact scalars. For `v[i] = x` the provider decides
what an absent index means and which argument supplies the value. Link
proves the prefix, unit metadata and exact substituted type. Runtime
checks every input and every live access. A reference write still tests
bounds before Host retention. Reference and unit element transfers use
the same callback with scoped storage. The external ordered tree reads
length at field one. Neither Std nor that provider receives a raw slot.

**2. Registration and execution.** The VM dispatches the linked invoker
once. Link selects exact scalar leaves only for scalar results. Builtin
operations install directly. The final Option allocator owns the quota
poll and allocation for both generic and builtin calls. Rooting a tuple,
retaining an alias and committing a cursor remain with their callers.
Host access, Task validation and selected callback admission stay separate.

**3. Probe and storage.** A hash probe already holds a temporary scope
and a guard. The first candidate now lives in that scope. A failed
full-hash comparison starts a child scope for the next scan. No loan
crosses equality. The first candidate remains rooted until the probe
ends, with only one extra candidate live at a time. Paired reads and
scans share checked field access. Capacity growth and rebuild use
one resize target representation with peak admission before commit.

Repeat the [collection controls](#collection-execution-controls) in a
separate instrumented Release build. Count at function entry during the
call, excluding population. Each row covers 1,000 probes and shows counts
per probe. The first three use the i32 keys `17*i+1` and misses `17*i+2`.
For collisions use two record keys numbered 0 and 1 in insertion order,
a hash returning 7 and equality by number. Query 0, 1 and 2 respectively.
Require sums of 1,000 or 0 for contains and 46,995 for matched get.

| Operation | Guard | arg | carrier | Scans | Scope IDs | Scoped writes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Contains hit | 1 | 2 | 10 | 1 | 2 | 1 |
| Contains miss | 1 | 2 | 6 | 1 | 2 | 1 |
| Get hit | 1 | 2 | 11 | 1 | 2 | 1 |
| Same hash, first hit | 1 | 2 | 10 | 1 | 2 | 3 |
| Same hash, second hit | 1 | 2 | 15 | 2 | 3 | 4 |
| Same hash, neither | 1 | 2 | 16 | 3 | 4 | 4 |

The final miss scans once more to find the end of the chain. On the
original `maps` input, scope identities fell from 12,001 to 8,001 and
child scopes from 8,000 to 4,000. Scoped writes stayed at 4,001. The
4,000 probes still account for 4,000 guards, 7,000 direct protocol
entries and 46,001 carrier accesses across the workload. `arrays`
has 6,000 borrowed calls, 2,001 scopes and 2,001 scoped writes.
Checksums match Lua at 47,995 and 286,670 respectively.

**4. Execution and access experiment.** Compare with `d93f69a0f` using the
[pilot commands, features and sampling](#pilot-measurements) and the same
Windows 11 Pro i9-12900K, Rust/Cargo 1.100.0 MSVC, warm Release caches and
default build parallelism. Pin the measurement process tree to CPU 2.
Use the interpreter with automatic cancellation off, three warmups and
eleven samples per process. Alternate build order over seven fresh pairs
for the original workloads and nine for the typed controls. Reverse the
starting engine on pairs 3, 4, 7 and 8 where applicable. Times are medians
of process medians. Ratios are medians of paired before/after timings.

An initial general callback increased `arrays` from 370.9 to 415.5 µs in
seven pairs. It interpreted prepared types on every call and returned a
full scoped value. An invocation-bound carrier alone still cost 403.8
versus 368.0 µs. Preparing exact packed scalar kinds at link narrowed the
gap to 391.4 versus 376.7 µs. Keeping the field in the linked plan and
making short checks available for inlining across crates gave 367.0
versus 376.6 µs. In this build, Vec get cost 106.8 versus 99.1 µs per
1,000 calls. JSON writing also regressed in two orders (paired ratios
0.967 and 0.950). Both use checked field reads. The final version
constructs a scan view only for scans. A single read consumes the
checked loan directly. These build-to-build differences include code
layout changes and cannot isolate individual instructions.

**Trusted field test.** In a disposable copy of the preceding build,
select two Vec callbacks at registration in one Release executable.
Both require a live single-field descriptor, preserve the tag, guard,
exact argument checks and script index bounds, and keep scoped access
for references. The trusted callback uses unchecked descriptor zero
instead of checking field position, prefix and kind on each read and
replacement. Its caller must prove the installed Vec layout and fixed
position. Apply the same seven-pair procedure and verify checksums.
Only Vec index and set differ. The Map workload is an unchanged control.

| Workload | Safe µs | Trusted µs | Paired safe/trusted [min, max] | Trusted faster |
| --- | ---: | ---: | ---: | ---: |
| arrays | 380.5 | 379.9 | 1.013 [0.962, 1.047] | 5/7 |
| maps | 1,227.0 | 1,219.6 | 1.006 [0.984, 1.045] | 4/7 |

Neither comparison establishes a consistent benefit. The earlier
[length experiment](runtime-architecture-review.md#114-isolated-length-experiment)
showed a small extra saving on a tight loop. That does not justify an
additional public safety contract. Keep the checked projection and
revisit only for an operation with a demonstrated workload gain.

**Final paired results.** Times are µs per invocation. The Lua column
uses the within-process ratio of candidate to Lua 5.4 elapsed time.

| Original, seven pairs | Before | After | Paired speed [min, max] | Faster | After / Lua |
| --- | ---: | ---: | ---: | ---: | ---: |
| arrays | 384.5 | 376.2 | 1.027 [0.982, 1.063] | 6/7 | 5.03 |
| maps | 1,314.6 | 1,249.6 | 1.054 [1.003, 1.070] | 7/7 | 15.924 |
| forms_byte_state | 689.6 | 616.0 | 1.119 [1.071, 1.127] | 7/7 | 4.727 |
| forms_host_callback | 127.8 | 127.8 | 0.999 [0.979, 1.036] | 3/7 | 0.768 |
| math_gcd | 1,096.0 | 1,076.9 | 1.014 [1.000, 1.055] | 6/7 | — |
| math_lerp | 695.2 | 674.0 | 1.027 [1.010, 1.047] | 7/7 | — |
| vec_sort_by | 359.4 | 364.8 | 0.991 [0.959, 1.052] | 3/7 | — |
| json_parse | 265.0 | 263.3 | 1.018 [0.956, 1.101] | 4/7 | — |
| json_stringify | 82.8 | 84.5 | 0.960 [0.932, 1.042] | 2/7 | — |

Native pilot compilation took 369.9 → 382.8 ms and verify/link took
61.3 → 62.0 ms, separately from execution. Paired ranges 0.939–1.034
and 0.794–1.071 cross parity. No setup speedup is established.

Read and length controls below perform 1,000 operations. Full loops
repeat the original sizes with prebound typed calls.

| Typed control, nine pairs | Before | After | Paired speed [min, max] | Faster |
| --- | ---: | ---: | ---: | ---: |
| Vec length | 63.2 | 30.1 | 2.103 [1.812, 2.179] | 9/9 |
| Map length | 56.2 | 31.1 | 1.813 [1.775, 2.060] | 9/9 |
| Vec subscript | 38.7 | 37.5 | 1.029 [1.011, 1.064] | 9/9 |
| Vec get with match | 101.9 | 107.4 | 0.949 [0.846, 1.022] | 1/9 |
| Map contains hit | 255.4 | 235.5 | 1.082 [1.046, 1.148] | 9/9 |
| Map contains miss | 200.7 | 183.1 | 1.097 [1.045, 1.119] | 9/9 |
| Map get with match | 315.8 | 299.0 | 1.050 [0.994, 1.083] | 8/9 |
| Fixed u64 subscript | 20.9 | 19.9 | 1.045 [1.020, 1.070] | 9/9 |
| Fixed u64 full loop | 145.1 | 143.6 | 1.021 [0.978, 1.122] | 5/9 |
| Vec full loop | 368.2 | 366.7 | 1.009 [0.958, 1.060] | 6/9 |
| Map full loop | 1,299.6 | 1,235.7 | 1.056 [0.982, 1.102] | 8/9 |

A separate 20,000-iteration length control including the sum and cast
gave 64.2 → 33.9 ns per iteration for Vec and 57.7 → 33.1 for Map.
The original arrays comparison crosses parity. The Map improvement
persisted across all seven pairs, but even the faster implementation
takes about sixteen times the Lua time for that workload. A faster
length call cannot explain either workload since their hot loops do
not call length.

**Remaining performance work.** Removing the extra scan view did not
eliminate the Vec get and JSON writer regressions. The subscript result
does not predict get cost. Get still creates a scope, binds storage and
materializes an Option. JSON writing reads rooted fields and stages an
owned serde_json tree before encoding, without that return Option.
The [machine-code follow-up](#native-field-reads-in-release-machine-code)
isolates a cost shared by both paths. For Map, the remaining 46,001
carrier accesses and 7,000 protocol entries are measurable targets.
Counts alone cannot attribute the Lua gap to either mechanism.
Keep link, guard and cancellation checks in all comparisons.

**Local validation.** Passed 25 cancellation-enabled Runtime tests,
three external provider cases, 22 Std cases and three actual JIT tests.
The final field-read adjustment repeated the affected Runtime, external,
Std and Miri sets. JIT, the standard image check and dependency boundary
checks used the preceding build. The selection covers scalar admission
including unused invalid inputs, prefix shape and exact type mismatch,
unit element transfer from source and stripped bytecode, alias conflicts,
reference retention, reentry, cursor publication, quota rollback,
reload, cancellation, math, sort and JSON. Six Runtime cases also passed
Miri with strict provenance on x86_64-unknown-linux-gnu, covering loans,
admission, staged rebuild, Host retention and tuple rooting.
Structure, Rust formatting, workspace all-target Clippy with warnings
denied, fixture formatting, local document links and diff checks passed.
Full workspace tests and exhaustive feature and platform coverage remain
CI work.

### Native field reads in Release machine code

**Question.** Can the scoped read explain part of the Vec get and JSON
writer regressions above? The two paths share a closure in
[`GenericCtx::lookup_fields`](https://github.com/kagari-lang/kagari/blob/bc5f7592868884d15355cb61aac2ffc9cbb4fc23/crates/kagari-runtime/src/vm/native/generic/lanes.rs).
Vec subscript and Map contains do not use that closure. They serve as
controls. The comparison uses `d93f69a0f` and the borrowed implementation
measured above, before any production change to address this finding.

**Sampling.** Use the [pilot environment](#pilot-measurements), Release
libraries from each build, CPU 2, the same interpreter features and the
typed controls above. Link an opt-level 3 x64 MSVC driver with a linker
map (`-C link-arg=/MAP:<path>`). Compile, verify, link, populate and bind
before sampling. Select a single workload per process. Use the same
1,000-element controls, the full Map loop, or the pilot's already parsed
2,979-byte JSON document. Warm ten calls. Repeat in batches of eight
for 3.2 seconds, checking each result including the JSON bytes. Adapt
the [Windows sampler](../benchmarks/tools/windows.py) to the
driver's ready/done window, with a requested 0.28–0.62 ms jittered sleep.
Collect main-thread instruction pointers without timing claims. Across
two builds and nine cases there were 66,429 samples and zero sampling
errors. Results include loop and oracle work. The original single-call
timings above exclude setup and oracle work.

Check symbol and unwind ranges, including private functions with the
[Release COFF method](performance-baseline.md). Match nonrelocation
bytes of the function section to the loaded image at its unwind start
or the exact link-map start for a leaf. Section tails may extend past
the primary unwind interval. Reject ambiguous or preceding names.
Read `llvm-objdump -d --x86-asm-syntax=intel` over those intervals.
The table reports exclusive PC shares of **all** samples in each run.
Unresolved and external PCs stay in the denominator. Inlining can shift
work between rows. These are neither cycle counts nor removable costs.

| Workload and physical function | Before | Borrowed |
| --- | ---: | ---: |
| Vec get, main interpreter loop | 22.7% | 23.6% |
| Vec get, call_linked_native | 9.5% | 9.6% |
| Vec get, single-field heap read | 4.7% | 7.6% |
| Vec get, final Option allocator | 2.6% | 2.3% |
| JSON write, single and paired heap reads | 2.3% | 7.7% |
| JSON write, outside executable | 16.8% | 16.4% |
| Map contains hit, invoke_callback | 10.9% | 11.3% |
| Map contains miss, invoke_callback | 7.0% | 7.4% |
| Full Map, invoke_callback | 7.8% | 7.2% |
| Full Map, Scope::new | 2.9% | 2.0% |

The previous single-field body calls `LaneViews::kind` and
`LaneViews::lookup` separately. The current binary inlines the prefix
checks. Some work therefore moved into the sampled function. For
example, the old out-of-line lookup alone received 1.2% on Vec get.
Do not subtract the two percentages and attribute the difference to a copy.

**Disassembly.** The same single-field bodies were also found uniquely
in the original typed benchmark and Native pilot executables. The COFF
comparison matched 440/464 and 604/636 bytes respectively, excluding
only relocation fields. For two fields the matches were 586/626 and
879/927. In the new single-field function the prefix path validates the
descriptor, moves three 16-byte chunks of the view onto a second stack
area, loads the field index again and repeats the position and prefix
checks. In the sampled driver these are the following selected operations
at offsets from the beginning of that function.

```text
+0x120  cmp     rdx, r9                  field index against descriptor count
+0x12a  imul    rax, rdx, 0x58           descriptor stride
+0x133  cmp     byte ptr [rcx], 0        prefix shape
+0x15a  movdqu  xmm0, [rsi]              first of three loads
+0x166  movaps  [rsp + 0x60], xmm2       first of three stores
+0x1af  cmp     r8, [rsp + 0x50]         field position again
+0x1b6  imul    rcx, r8, 0x58
+0x1c1  cmp     byte ptr [rcx], 0        prefix shape again
```

The subsequent script element bounds check is distinct and required.
The 48-byte move copies a view, never the element buffer. Separately,
`Scope::new` in both builds contains a retrying `lock cmpxchg` even with
relaxed ordering. The old `Table::find` calls it before the first scan.
The new first scan goes directly through `scan_prefix` in the probe
scope. The previous count reduction removes 4,000 executions of the
scope ID update on the full input. No contention was measured.

**Controlled experiment.** A first separately linked reference variant
also moved an unchanged Vec subscript by 7%, enough to confound a small
difference. Compare three versions in **one** disposable executable.
At `lookup_fields` select one of three non-inlined functions via the same
function pointer table and a relaxed index load. Select outside each
batch. Keep the same linked operations, value checks, guard, element
bounds, publication and Option materialization. Use valid collection
inputs only. No unsafe provider API is involved.

- A passes `LaneViews` by value from the shared validation loop to the
  lookup closure, as in the current code.
- B changes that closure argument to `&LaneViews` and calls it with
  `read(&views)`. Validation order is unchanged.
- C uses the earlier single loop from `d93f69a0f` inside the current
  checked loan. It validates and reads each field consecutively. This
  is an experimental control because error ordering on invalid paired
  fields can differ. It is not a proposed replacement.

| Single prefix field, x64 | A | B | C |
| --- | ---: | ---: | ---: |
| Primary unwind interval, bytes | 636 | 590 | 584 |
| Stack adjustment excluding pushes, bytes | 168 | 112 | 112 |
| 48-byte view copy | yes | no | no |
| Descriptor stride calculations on a hit | 2 | 2 | 1 |

With sampling off, use 18 blocks in a single process per workload.
Cycle ABC, BCA, CAB, CBA, BAC, ACB three times. Each arm runs three
warmup batches then eleven measured batches of 128 invocations, checking
each answer. Repeat the two affected workloads in fresh processes with
workload order reversed. Report medians of block medians in µs per
invocation, plus paired ratios and wins. Keep all outliers. These are
within-driver comparisons, including checks and repeated-call heap
effects. Do not compare absolute times to the single-call pilot.

| Workload | A | B | C | A/B | B faster | B/C |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Vec get and match, 1,000 reads | 112.82 | 106.80 | 107.16 | 1.058 | 33/36 | 1.000 |
| JSON stringify | 81.12 | 77.92 | 77.83 | 1.038 | 35/36 | 1.003 |
| Vec subscript, 1,000 reads | 38.55 | 38.55 | 38.73 | 1.005 | 10/18 | 1.005 |
| Map contains, 1,000 hits | 257.60 | 259.78 | 264.17 | 0.994 | 8/18 | 0.987 |

For A/B the two runs gave 1.076 and 1.050 for Vec get, 1.037 and
1.038 for JSON. C beat B in only 18/36 and 19/36 blocks respectively.
Passing the view by reference is the best-supported change to try in
production. It avoids the observed copy while preserving the shared
validation boundary. The experiment also changes register allocation
and stack use. It cannot price a single instruction, establish that this
explains the entire regression or predict the final linked binary's time.

**Next verification.** Let the heap loan own the view and let the field
consumer borrow it. If applied to the shared helper, check `LaneScan`
lifetimes and scan callbacks as well as plain field reads. Recheck
unwind ranges and disassembly in the final build, repeat the original
controls and run scoped alias, GC, paired-read and Miri tests. Keep Map
protocol entry as a separate question. Its callback body is sampled
even on misses. Scope ID traffic alone cannot explain the Map gap.

### Map costs against Lua at bc5f75928

**Decision.** First move the existing scalar protocol proof up to callback
argument preparation. Then test a short, checked multi-field read for the
same proven case. Keep table policy in Std. The largest demonstrated
savings come from changing how often one probe crosses the runtime
boundary. Changing the collision strategy has weaker evidence. This is
an analysis of interpreter costs. All variants below ran in disposable
builds and none changes the production contract.

#### Matched inputs and timings

Use [maps.kgr](../benchmarks/suites/matched/maps.kgr) and
[maps.lua](../benchmarks/suites/matched/maps.lua) with n = 1,000.
Insert `i * 17 + 1` with value `i % 97`, then get and replace with value
plus one, then read and sum. Each language returns 47,995. Split out
independent loops on a prefilled table for reads (46,995), contains
(1,000 hits), misses (`i * 17 + 2`, zero hits) and overwrites with the
original values. Build publishes a fresh table. Recheck the sum after
build and overwrite. The arithmetic control sums the keys. These loops
have different result and setup work and cannot be added together.

Use `cargo build --release --locked -p kagari-bench --bin kagari-bench`
and the [pilot configuration](#pilot-measurements) on Windows 11 Pro
26300, i9-12900K, 24 logical CPUs, Rust/Cargo 1.100.0 x64 MSVC, warm
build caches and default Cargo parallelism. Link a typed opt-level 3
driver against the Release libraries. Pin one timing thread to CPU 2.
Run the interpreter with automatic cancellation off and no JIT execution.
Use vendored Lua 5.4.9 via mlua 0.12.2. Prepare scripts, verify, link and
bind before timing, check each result outside the clock. Rotate cases and
alternate engines across nine blocks in one process, three warmups then
eleven timed calls per case per block. Report medians of block medians
in µs and median paired ratios. The separate LuaJIT x64 MSVC control
(`luajit-src 210.7.4+c6ffc14`, `-joff`, verify `jit.status()` is false)
uses the same loops with QueryPerformanceCounter and separate processes.
Its host boundary differs.

| Workload | Kagari | Lua 5.4.9 | K/Lua | LuaJIT interpreter |
| --- | ---: | ---: | ---: | ---: |
| Full, 4,000 operations | 1179.3 | 62.3 | 18.93× | 75.3 |
| Get, match and sum | 290.8 | 13.2 | 22.05× | 15.8 |
| Contains hit | 227.4 | 12.3 | 18.46× | 15.7 |
| Contains miss | 180.3 | 13.3 | 13.58× | 15.1 |
| Build | 328.6 | 32.8 | 10.02× | 34.0 |
| Overwrite | 258.2 | 11.5 | 22.45× | 16.5 |
| Arithmetic | 15.8 | 6.7 | 2.36× | 4.7 |

A fresh process repeated the full ratio at 19.16×. The earlier
[seven process pairs](#native-provider-boundary-review) gave 15.924×.
Linkage, driver and warm state differ. Use within-driver comparisons.
A miss here needs neither equality nor a result object. Overwrite needs
no growth. Both remain expensive, which rules out either allocation
of `Some` or rehashing as a sufficient explanation.

**Key distribution.** Change only the multiplier for the full and read
loops. Reconstruct Lua integer chains after insertion and verify lookups
against `luaH_getint`. Count hash nodes visited by 1,000 successful reads.

| Stride | Lua array hits | First node hits | Nodes visited | Max chain visited | Full K / Lua µs | Read K / Lua µs |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1,000 | 0 | 0 | 0 | 1183.7 / 38.5 | 290.7 / 10.8 |
| 3 | 1 | 341 | 1,974 | 3 | 1183.0 / 64.4 | 288.8 / 13.5 |
| 17 | 1 | 999 | 999 | 1 | 1179.3 / 62.3 | 290.8 / 13.2 |
| 31 | 1 | 33 | 15,624 | 31 | 1211.0 / 149.1 | 293.2 / 37.5 |

With 1,024 hash slots Lua uses modulus 1,023 for these positive integers.
17 is coprime to 1,023 and 31 divides it. The original favors Lua but
even the deliberate long-chain case leaves an 8.1× full gap. This
distribution effect depends on the table size, runtime and keys.

#### From one lookup to machine code

For `values.get(key)` with a present i32 key, the
[Lua 5.4.9 VM](https://www.lua.org/source/5.4/lvm.c.html) dispatches
GETTABLE and calls [luaH_getint](https://www.lua.org/source/5.4/ltable.c.html#luaH_getint).
This leaf checks the array, computes the integer bucket and checks a
24-byte node. In the matched MSVC image its first-node hit includes
`idiv` at +0x5d, address calculation at +0x73/+0x77 and tag/key checks
at +0x80/+0x86. About 29 static x64 instructions run in the leaf and
about 83 including dispatch and GETTABLE, or 89 for existing SETTABLE.
Exclude key arithmetic and the caller loop. These are path counts, not
retired instructions. Match 162/166 and 12,736/13,568 bytes respectively
for the leaf and `luaV_execute` after excluding relocations using the
[COFF method](performance-baseline.md). LuaJIT c6ffc14 likewise separates
[VM array access](https://github.com/LuaJIT/LuaJIT/blob/c6ffc14/src/vm_x64.dasc#L3872-L3912)
and [table lookup](https://github.com/LuaJIT/LuaJIT/blob/c6ffc14/src/lj_tab.c#L378-L422).

Kagari enters generic Native, admits the receiver and invokes Hash.
[Std](https://github.com/kagari-lang/kagari/blob/bc5f7592868884d15355cb61aac2ffc9cbb4fc23/crates/kagari-stdlib/src/collections/hash/table.rs) scans cached
hashes and copies out the matching candidate. Equality runs after the
loan ends. A hit reads the value and builds `Some` for the caller.
Two costs survive even for compiler-proven i32 operations.

1. The [verifier](https://github.com/kagari-lang/kagari/blob/bc5f7592868884d15355cb61aac2ffc9cbb4fc23/crates/kagari-runtime/src/code/protocol.rs) recognizes
   an exact closed scalar operation followed by return. Today
   [callback preparation](https://github.com/kagari-lang/kagari/blob/bc5f7592868884d15355cb61aac2ffc9cbb4fc23/crates/kagari-runtime/src/vm/native/generic/callbacks.rs)
   checks carriers, stages both banks and sets up return handling before
   [reentry](../crates/kagari-runtime/src/vm/reentry.rs) consumes the proof.
   These small banks fit inline. The 7,000 entries below cause zero nested
   interpreter drives. The cost is still paid to enter and leave each one.
2. In the Release scan, typed u32/i64 loads call `check_prefix`, then
   calculate the field descriptor again (stride 0x58) and check shape,
   bounds and kind in [lane access](https://github.com/kagari-lang/kagari/blob/bc5f7592868884d15355cb61aac2ffc9cbb4fc23/crates/kagari-runtime/src/vm/native/generic/lanes.rs).
   One logical lookup crosses multiple scopes and loans. A cached bucket
   hash alone cannot eliminate this work.

Count separately from timing. Lua's count hook at interval one sees
24,012 instructions including three wrapper instructions, 2,000 GETTABLE
and 2,000 SETTABLE. Kagari dispatches 52,016 bytecodes including 4,000
outgoing reference moves and 6,001 scalar moves. The 2.17× dispatch ratio
ignores the work behind 4,001 Native entries including construction.
The full run has 4,000 Hash and 3,000 Eq entries, 4,000 guards, 8,001
scopes, 46,001 carrier accesses, 14,001 overlapping `checked_value`
calls, 6,000 read loans, 4,009 edit accesses including admission and
commit, and 2,000 materialized `Some` results. No GC ran in this count.

Replaying the [i32 hash](../crates/kagari-runtime/src/vm/hashing.rs)
and Std bucket calculation gives 2,048 buckets, 768 occupied and no
distinct equal full hashes among the hit and miss keys. Growth rebuilds
1,530 rows. One hit pass inspects 1,286 cached hashes, one miss pass 467.
The full workload visits 3,999 heads, 4,433 hashes, 1,433 next links and
3,000 candidate keys excluding rebuilds.

With the [same PC sampling window](#native-field-reads-in-release-machine-code),
Lua spends 1,379/3,774 samples in `luaH_getint` for the full workload,
1,489/3,760 for reads and 2,835/3,755 for stride 31 reads. The earlier
Kagari full run has 10.2% in interpreter drive and 7.2% in
`invoke_callback`, with the latter at 11.3% for contains hits and 7.4%
for misses. Exclusive shares omit callees and code inlined elsewhere.
Use controlled substitutions to estimate the scope of changes.

#### Isolated substitutions and next work

Use three arms in one Release executable, all six orders three times,
fresh prefill per arm, rotating cases, same warmup and timing protocol.
A uses the current path. B passes one or two scalars on the stack
directly to `reenter_scoped` for the actual selected bodies, keeping call
and stack admission, guards, table and result handling. Q keeps B writes.
For reads Q validates arguments, receiver and layouts, runs the selected
Hash and reads the table fields under one checked loan without generic
callback scopes. Only copied scalars survive the loan. The selected Eq
still runs after release. Get still builds and checks a real Option.

| Workload, µs | A | B | Q | Paired A/Q |
| --- | ---: | ---: | ---: | ---: |
| Full | 1213.9 | 987.8 | 803.1 | 1.51× |
| Get, match and sum | 292.3 | 231.8 | 131.4 | 2.23× |
| Contains hit | 228.6 | 169.8 | 95.5 | 2.40× |
| Contains miss | 179.6 | 141.0 | 76.0 | 2.37× |
| Build | 339.5 | 300.5 | 296.8 | — |
| Overwrite | 265.3 | 205.9 | 206.2 | — |

B won 17/18 full blocks. Q won all 18 against A for full and get,
including noisy blocks. At strides 1, 3 and 31, paired full A/Q ranged
from 1.49× to 1.52×. Q combines several changes. It copies a tentative
value before Eq and assumes valid payloads, exact pure scalar witnesses,
no distinct full-hash collisions and successful callbacks. It cannot
establish production trap order, alias safety or recovery. Do not ship it.

A separate exploratory run rotating and reversing ten arms over 20
blocks measured 1,200.7 µs full and 294.3 µs get for the ordinary path,
985.1 and 232.9 with B. Even combining a short read, bypassed protocol
admission, simplified writes and identity hashing gave 537.3 and 79.1.
That changes semantics and distribution. It gives no safe speedup target
or bound on future designs.

**Storage control.** In native Rust opt-level 3 on the same CPU use nine
fresh processes, three warmups, eleven samples of 64 calls each, checked
sums and `black_box`. For 1,000 reads on the prefilled keys, safe dense
slices reproducing the head/next/cached hash scan take 14.16 µs.
[hashbrown 0.17.1](https://github.com/rust-lang/hashbrown/blob/v0.17.1/src/raw.rs#L2007-L2045)
takes 11.81 µs with the same slice of one tagged i32 part and
`DefaultHasher`. Hashing alone takes 10.94 µs. Raw i32 with the same
hasher takes 4.94 µs in hashbrown. Neither table pays VM, GC or provider
costs. These controls cannot price a production table swap. A short
hashbrown tag match would still need full-hash validation before any
observable Eq. [OpenJDK 17.0.7 HashMap](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/java.base/share/classes/java/util/HashMap.java#L565-L585)
checks cached hashes first. Its identity shortcut and tree ordering do
not establish Kagari callback semantics.

**Implementation priorities.**

1. Let the image own the existing proof and Runtime consume it before
   generic staging for an eligible selected body. Keep ordinary reload
   selection, retained targets, observation checks, cancellation, stack
   limits and [sticky callback failures](spec/value-semantics.md#callback-failure-boundary).
   Fall back before effects. Never skip a user Hash or Eq based on key
   type alone.
2. Let Runtime prepare checked field access once per short loan. Keep
   bucket selection, collision order and results in Std. Preserve owner,
   layout, generation, prefix and bounds checks. No references cross
   reentry. Admit Eq only when due, preserve value access and trap order,
   and retain the general path for observable callbacks. Verify collisions,
   aliases, GC, stack exhaustion, cancellation, reload and scoped borrows
   including Miri before repeating the matched runs and disassembly.
3. Measure writes and Option materialization again. Preserve early edit
   admission, growth and commit order under the
   [collection contract](spec/collection-access.md). Keep get and insert
   independently observable. Defer table replacement, hash changes and
   compiler work on nonescaping results until the remaining costs justify
   them. No evidence here warrants an unchecked provider API or a Map
   opcode in the interpreter.

#### P0 and P1 implementation

P0 consumes the active image's exact scalar proof before generic argument
staging. Only selected, eligible script bodies use the fixed scalar
arguments. Named, observed and native routes retain general reentry.
P1 adds [guarded prefix search](architecture/runtime.md) to the generic
provider interface. Std supplies the two selected callback positions,
candidate traversal and projected fields. There is no VM notion of a
bucket or a Map. For `get(7)` on i32 keys, Runtime verifies both operations
and the query before invoking either. It executes Hash, scans, admits Eq
for each candidate in order and only then reads a matching value. A
single checked heap loan excludes mutation throughout. Stack admission
may grow Scratch independently. The unchanged rooted receiver holds
references until publication. General callbacks instead run under a
probe guard with the heap loan released. This preserves observable effects
without repeating a callback on fallback. The field reader also borrows
its checked view. Hashing, storage layout, edit admission, commit and
Option representation are unchanged.

**Production comparison.** Use the matched interpreter driver and machine
above. Compare frozen `bc5f75928`, the intermediate P0 build and the final
P0 + P1 build in all six process orders. Each fresh process alternates
Kagari and Lua over nine blocks with three warmups and eleven timed calls.
Take medians over samples, then blocks, then processes. Ratios pair the
old and final Kagari processes in each order. All six pairs improved on
each Map case. The intermediate binary predates the split of stack
admission from heap access. Its timings illustrate the stages and cannot
price individual instructions.

| Workload, µs | Before | P0 | P0 + P1 | Before / final | Lua with final |
| --- | ---: | ---: | ---: | ---: | ---: |
| Full | 1190.8 | 1051.8 | 830.0 | 1.44× | 70.0 |
| Get, match and sum | 292.8 | 254.6 | 185.5 | 1.57× | 15.7 |
| Contains hit | 232.3 | 191.4 | 132.8 | 1.74× | 14.8 |
| Contains miss | 180.4 | 160.1 | 117.9 | 1.53× | 14.8 |
| Build | 328.9 | 307.8 | 265.5 | 1.24× | 35.3 |
| Overwrite | 259.7 | 220.0 | 170.0 | 1.53× | 12.8 |
| Arithmetic | 16.0 | 16.0 | 16.1 | 0.99× | 8.6 |

Lua itself moved from 63.45 to 69.95 µs for full and from 13.15 to
15.7 µs for reads across linked drivers. The final paired full ratio
is 11.85× against its own Lua, or roughly 13.1× using the original
Lua median. Compare Kagari times directly to measure improvement.

With strides 1, 3 and 31 the full paired speedups were 1.45×, 1.45×
and 1.44× respectively. The same distribution sensitivity remains on
the Lua side.

**Original benchmark and controls.** Repeat the
[seven-pair pilot](#native-provider-boundary-review) on the frozen and
final binaries with `--interpreter-only --workload=maps`. The stock
workload fell from 1,211.1 to 821.8 µs (1.468× paired, range 1.440–1.507,
7/7 faster). Lua medians were 75.1 and 72.7 µs. The within-binary
Kagari/Lua ratios were 16.17× and 11.41×. The separate stock arrays
control took 369.5 and 361.5 µs. In the Native pilot, JSON stringify
fell from 80.3 to 77.6 µs (7/7), parse from 243.6 to 236.2 µs (6/7)
and Vec sort from 349.6 to 339.9 µs (7/7). Source compilation took
342 and 343 ms and verification/linking 57 ms in both. These comparisons
do not isolate the effect of the borrowed view.

The nine-pair mixed collection controls showed weaker results outside
search. Vec optional get took 106.7 and 101.1 µs (7/9 faster), but Vec
subscript rose from 37.6 to 39.8 µs and array read from 19.9 to 21.7 µs.
Map length rose from 30.9 to 32.9 µs per 1,000 calls. A separate
20,000-call length loop summing 1,000 each time confirmed 31.8 to
33.1 ns per Map call (9/9 slower). Vec length was mixed at 32.1 and
33.1 ns (4/9 faster). These paths bypass predicate search. The compiled
length adapters shared the same 474 bytes outside seven address operands
in a 502-byte body in both length binaries. The Map and Vec copies
cannot be distinguished by those bytes alone. Check dispatch, callees
and code layout before attributing the regression to any one change.

**Machine code and limits.** In the final MSVC driver, match linker map
starts with `llvm-objdump -d --x86-asm-syntax=intel`. The one-output
specialization of `search_prefix` calls the borrowed path at +0x3b7.
The guarded fallback still has a separate `Scope::new` at +0x563.
The borrowed read calls `ScalarEntry::call` for preparation, then the
candidate scan calls it for equality. The scalar entrance checks depth,
calls `remaining_stack` at +0x39 and `Scratch::reserve` at +0x162.
It retains a comparison and `sete` for Eq. The separate `invoke_selected`
branches to the general callback or the scalar entrance, with no
`invoke_callback` on the proven route. These offsets describe this
binary only.

The earlier 131.4 µs experimental read depended on weaker preconditions,
an earlier projection and a shorter outer Native path. Production retains
generic invocation, scoped receiver binding, checked projection after
equality, root publication and real Option allocation. The [follow-up profile](#where-the-remaining-map-time-goes)
separates these costs as far as the compiled call stacks permit.

**Local validation.** With cancellation enabled, 15 Runtime unit tests
covered admission, different verified operands, reentry, GC, storage and
guard cleanup. Ten Std hash tests covered source-free execution, collision
order, failures, quotas, aliases and reload. Two external provider tests
and three actual JIT tests covered publication, callbacks and cancellation.
Seven strict-provenance Miri tests on `x86_64-unknown-linux-gnu` sampled
scoped values, rebuild, guards and projection. Strengthened the existing
rebuild case to reject a candidate with no output row before accepting a
valid reference, and fail an invalid second field without publishing roots.
Miri exercises the loan and projection, not the complete benchmark.
Structure, formatting, workspace all-target Clippy with warnings denied,
document links and diff checks passed. The full workspace tests and
exhaustive feature and platform matrices remain CI work.

#### Where the remaining Map time goes

**Attribution.** Use the same unmodified Release executable, machine,
features, single CPU and warm cache as the [stock comparison](#p0-and-p1-implementation).
Run the saved worker with `kagari-bench --interpreter-only --profile=maps`. The profile
window excludes compilation, linking and opcode observation. Adapt the
[Windows sampler](../benchmarks/tools/windows.py) to unwind the
benchmark thread with DbgHelp `StackWalk64` at each sample. Use the same
0.28–0.62 ms jitter, independent seeds and three 10-second windows after
three warmups. Match the current PC and caller return addresses minus
one to PE unwind ranges, verified symbols and matching Release COFF
sections as [above](#native-field-reads-in-release-machine-code).

There were 15,698 stack samples (5,331, 5,117 and 5,250) with no sampling
errors. Assign each sample once to its most specific identified region.
Keep unresolved leaves with their identified callers (5.4% of leaves
unresolved). Scale the shares by the separate unsampled 821.8 µs median.
Stack walking pauses the thread. The sampled run's elapsed time is
unsuitable for throughput. An independent PC-only pass of 11,867 samples
gave 15.4% exclusive in the interpreter loop and 5.5% in
`call_linked_native`, close to 14.8% and 5.8% with unwinding.

| Disjoint region | Share of Kagari | Approx. µs per full run |
| --- | ---: | ---: |
| Interpreter and effects outside Native | 18.3% | 150 |
| Native entry and exit excluding provider and materialization | 9.8% | 80 |
| Materializing and checking results including Option | 5.4% | 45 |
| Provider work outside search and commit, including edit admission | 10.9% | 90 |
| Search setup, checked loan, candidate handling and projection excluding protocols and scan | 19.2% | 158 |
| Scalar protocol calls including hash computation | 11.3% | 93 |
| Std bucket and chain scan including typed lane reads | 9.6% | 79 |
| Insertion and overwrite commit including growth | 15.3% | 126 |
| Other | 0.2% | 1 |

Numbers are rounded and describe Kagari time, not the difference from
Lua. Inlining and code layout limit attribution. The 81.5% under
`Execution::call_native` includes the provider and its callees. Only
9.8% remains there after separating provider work and result handling.
The 40.1% under [search](https://github.com/kagari-lang/kagari/blob/aa4dc83cde5951029b5d55e141168e7f349d8f4a/crates/kagari-runtime/src/vm/native/generic/lanes/search.rs)
splits into preparation and selection (19.2%), scalar protocols (11.3%)
and scan (9.6%). Within those regions, `scalar_search` took 2.8% of
all samples, `hashing::single` 4.6% and typed scalar reads under scan
6.0%. These measured operations still paid the historical call admission cost. Equality
including admission took 2.8%. The scalar leaf avoids nested execution.

Within commit, growth and rebuilding took 6.8% of all samples and indexed
row push 6.7%, including 3.7% checking row inputs. Early edit admission
took another 2.5% in the provider. A separate overwrite-only stack sample
(1,926 PCs) put just 5.6% in commit and 46.5% in search. Optimizing the
final store alone cannot address the main overwrite cost.

**Phase controls.** In a separately linked typed driver using the same
Release libraries, run the original three loops as separate functions
on one published table in order, then run the intact benchmark. Use
seven fresh processes with five alternating engine blocks, three warmups
and eleven timed calls per case. Take successive medians. Check the
1,000-element size after build and update and 47,995 after summation.
Extra size returns and the shared binding differ from locals in the
intact loop. This driver has its own Lua baseline.

| Phase, µs | Kagari | Lua 5.4.9 | Difference |
| --- | ---: | ---: | ---: |
| Insert 1,000 fresh keys | 267.8 | 33.8 | 234.0 |
| Read, increment and overwrite 1,000 values | 368.9 | 17.3 | 351.6 |
| Read and sum the updated values | 191.3 | 13.1 | 178.2 |
| Intact control | 833.8 | 64.0 | 769.8 |

The middle loop accounts for about 46% of the sum of the three phase
differences. One key calculation feeds two independent searches. Each
enters [generic Native](https://github.com/kagari-lang/kagari/blob/aa4dc83cde5951029b5d55e141168e7f349d8f4a/crates/kagari-runtime/src/vm/native/generic.rs),
binds storage, selects eligible operations, hashes and compares. The
first returns a real Option to the interpreter. The second checks write
access before probing and commits after the successful comparison.
Lua also looks up the key twice. Its integer table instructions operate
on VM values directly, with 999 of 1,000 keys at the first hash node.

Repeating the fill after `clear` at retained capacity cost 213.6 µs
against 267.8 µs fresh. The paired median difference of 54.2 µs agrees
in scale with the growth samples, though clearing and publication differ.
On a restored table (sum 46,995), contains took 136.2 µs, get with
`Some(_)` mapped to one took 172.5 µs and extracting and summing the
values took 191.3 µs. The paired differences of 35.7 and 20.2 µs include
projection, control flow and consumption. The Option allocator alone
accounts for about 2.3% of full samples. These controls are overlapping
comparisons, not additive savings.

**Next decision.** Measure how much query preparation the linked Native
call can own for the lifetime of the selected image, and how much
receiver and argument validation can be reused within one invocation.
Keep caller-specific observations, scopes, guards, bounds, admission and
mutation order dynamic. Measure growth and push separately from overwrites.
Neither the profile nor the phase controls justify reusing a probe across
ordinary calls or skipping a user protocol.

#### Lua table instructions and Native calls

The [stock Lua workload](../benchmarks/suites/matched/maps.lua)
uses an ordinary Lua 5.4.9 table without a metatable. The opcode trace
has 2,000 [GETTABLE and 2,000 SETTABLE](https://www.lua.org/source/5.4/lopcodes.h.html#OP_GETTABLE)
and no per-operation CALL. The [integer fast path](https://www.lua.org/source/5.4/lvm.h.html#luaV_fastgeti)
accesses the array or calls the VM's internal table helper. A helper
compiled from C does not imply a [Lua C function call](https://www.lua.org/source/5.4/ldo.c.html#precallC).
Kagari uses 4,001 Native calls including construction. The 11.41×
[stock result](#p0-and-p1-implementation) measures the cost of the
idiomatic programs. It cannot measure the relative price of their Native
interfaces.

**Same-driver controls.** Use the same post-P1 Release libraries and
[typed interpreter inputs](#matched-inputs-and-timings) as above. Run
six arms in one executable on CPU 2, with one Lua state per Lua arm.
Keep the loops, nil checks, keys and values identical. Bind callable
pairs to locals outside the loop. Replace every indexed read with
`get(values, key)` and every write with `put(values, key, value)`.
Discard the returned table. The controls use the following bindings.

- Lua base [rawget and rawset](https://www.lua.org/source/5.4/lbaselib.c.html#luaB_rawget)
  are registered C functions. Bypassing metamethods here preserves the
  behavior of these plain tables.
- Register Rust `lua_CFunction` callbacks with `create_c_function`. Check
  table and integer arguments, call `lua_geti` or `lua_seti` and return
  the value or table. These still use Lua's built-in storage.
- Register safe mlua 0.12.2 `create_function` callbacks using `Table`,
  i32 arguments, `get::<Option<i32>>` and `set`. Separately replace
  construction with `create_any_userdata` holding a Rust
  `std::collections::HashMap<i32, i32>` and use checked shared and
  mutable borrows per callback. The latter changes storage and hashing.
  Its backing allocations are outside Lua's managed storage accounting.

A separate call-hook pass counted zero C calls for direct indexing,
4,000 per table-wrapper run and 4,001 for userdata including construction.
Disable hooks for timing. Use 12 fresh processes, six rotating blocks
per process, reversing arm order on alternate processes and rotating
cases. Take successive medians of 11 timed calls after three warmups,
blocks and processes. Verify 47,995 for full, 46,995 for reads and
recheck contents after fill and overwrite. The first four arms share
Lua table semantics for these keys. All times are µs per invocation.

| Route | Full | Get and sum | Fresh fill | Overwrite | Paired Kagari / route, full |
| --- | ---: | ---: | ---: | ---: | ---: |
| Lua table instructions | 64.70 | 12.97 | 34.25 | 11.65 | 13.49× |
| Lua rawget / rawset | 142.27 | 33.10 | 51.42 | 33.65 | 6.14× |
| Lua checked C API functions | 144.75 | 33.12 | 53.45 | 33.15 | 6.02× |
| Lua safe mlua functions on table | 397.70 | 94.25 | 119.95 | 99.83 | 2.19× |
| Lua safe mlua functions on Rust userdata | 387.45 | 91.78 | 114.58 | 97.35 | 2.25× |
| Kagari Std HashMap | 872.85 | 192.82 | 281.25 | 189.53 | 1.00× |

A separate five-arm link without userdata gave 11.85×, 5.91×, 5.80×
and 2.02× respectively over ten processes. Keep ratios within a link.
Changing Lua's access path adds about 19–20 ns per operation for the
C API controls and 83 ns for the safe table binding in the six-arm run.
These differences include call preparation, conversions and API access.
The safe paths compare different rooting, error, quota, hash, result and
reload contracts. None of these ratios isolates an ABI cost. Track the
idiomatic and callback comparisons independently.

#### Native calls without container work

Use the same post-P1 [interpreter configuration](#matched-inputs-and-timings),
warm Release dependencies, CPU 2 and one opt-level 3 Rust driver. Use
the provider installation from [forms](../benchmarks/src/forms.rs)
and the [internal calls fixture](../crates/kagari-runtime/tests/internal_calls.rs)
for a checked, source-free program. Compare it with Lua 5.4.9 and mlua
0.12.2 in the same process. Compile, verify, bind and initialize once.
Keep the same three non-inlined Rust functions across routes, returning
`black_box(i)`, `i.wrapping_add(7)` with 7 passed as the second argument,
or the i32 field of an existing Point. Values fit in i32 throughout.

- For each invocation start at 20,000, decrement before use and sum the
  result once per iteration. Check 199,990,000, 200,130,000 and 140,000
  respectively outside timing. Pair each route with that interpreter
  summing `i`, `i + 7` or an already loaded 7. The Kagari field control
  reads the field once before the loop. Lua captures the value in advance.
- For Kagari use inferred function bindings, explicit `typed::<N>()`
  and [GenericAdapter](https://github.com/kagari-lang/kagari/blob/16cdfc100933d1943aa35e614ed289f7e947dad5/crates/kagari-runtime/tests/compact_facade/generic_native.rs)
  with type parameter T instantiated as i32. The generic scalar callbacks
  use `scalar_arg` and `scalar`. Compare a shared `NativeLoanFn` method on
  Point with `get<T>(Holder<T>)` using the same Point payload, one unused
  T lane, `arg`, `bind_storage`, `read` and `scalar`. Neither searches a table.
- Lua closures capture the function and object. Use `create_c_function`
  with integer and i32 range checks or `luaL_checkudata` on full userdata.
  For safe `create_function` use i32 arguments or `AnyUserData::borrow`.
  Type representation, failure, rooting and reload contracts differ.
- Pin 12 fresh processes in succession. Rotate 20 cases over five blocks,
  reversing order on alternate processes. Take each case's median of 11
  invocations after three warmups per block. Subtract its matched control
  within each block, then take medians over blocks and processes. Report
  ns per operation as **whole loop / paired increment**. Increments
  include script argument setup, conversions and changes to dispatch.

| Route | Identity | Add | Field read |
| --- | ---: | ---: | ---: |
| Kagari inline | 17.03 | 19.82 | 17.05 |
| Kagari inferred | 33.89 / 16.89 | 36.70 / 16.89 | — |
| Kagari NativeFn or shared NativeLoanFn | 33.92 / 16.88 | 36.76 / 16.79 | 129.94 / 112.71 |
| Kagari GenericAdapter | 42.85 / 25.80 | 51.14 / 31.25 | 55.46 / 38.44 |
| Lua inline | 4.28 | 6.95 | 6.94 |
| Lua checked C API | 19.65 / 15.36 | 25.80 / 18.85 | 43.60 / 36.61 |
| Lua safe mlua | 29.40 / 25.12 | 36.04 / 29.24 | 73.78 / 66.84 |

Repeat in a separate link with four identical expressions per iteration,
10,000 iterations, four times the corresponding checksums for that count,
and Lua capture loads hoisted into locals. Paired increments in ns for
identity, add and read were 20.20, 17.13 and 119.41 for typed Kagari,
32.27, 34.31 and 44.06 for generic Kagari, 13.15, 17.30 and 37.99 for
the C API and 24.69, 32.09 and 68.79 for safe mlua. Loop shape affects
small differences. Ordinary scalar bindings are competitive here. The
generic scalar cost is closer to safe mlua. These measurements cannot
predict a Map speedup or isolate the cost of an indirect machine call.

**Shared receiver anomaly.** In a separate instrumented build count Rust
global allocator calls, requested bytes, frees and Rust body entries
around a warmed invocation. All callback cases entered Rust 20,000 times.
The shared loan allocated and freed 20,000 times (800,000 bytes). Kagari
scalar and generic cases allocated zero times. The field control made
one allocation of 40 bytes. These counts exclude Lua's own allocator.

In a separate [stack sample](#where-the-remaining-map-time-goes) of the
original timed build, 76.6% of 1,840 shared read samples were under
`NativeCtx::borrow`. Of the total, 27.6% were under `GcHeap::root`,
14.3% under `Arc<Lease>::drop_slow` and 14.5% under
`ManagedStorage::application`. These are inclusive sample shares.
Release x64 disassembly of the Point borrow confirmed calls to root,
application and lease drop. The [loan thunk](../crates/kagari-runtime/src/native/binding.rs)
passes an already staged receiver to [borrow](../crates/kagari-runtime/src/vm/native.rs).
It constructs a typed root with a fresh [Arc lease](../crates/kagari-runtime/src/heap/roots.rs),
looks up the [registration](../crates/kagari-runtime/src/native/binding/storage.rs)
by declaration, then drops the root. The lease queues a release under
a mutex. The next insertion drains releases. The
[generic read](https://github.com/kagari-lang/kagari/blob/16cdfc100933d1943aa35e614ed289f7e947dad5/crates/kagari-runtime/src/vm/native/generic/lanes.rs)
uses a scoped slot and prepared storage.

#### Scoped exact payload loans

Implement the [scoped loan](architecture/runtime.md#exact-native-payload-loans)
for shared and mutable receivers and ordinary typed arguments. As in
the [earlier boundary review](#native-provider-boundary-review), keep
the critical section bounded by the Rust loan. The VM already protects
the outgoing argument bank through the call. It resolves the coordinate
after any nested work and keeps references inside the exclusive context
borrow. No public unsafe API, extra root, pinning scheme or new dispatch
kind is needed. Linking stores optional tags by original parameter
position only for plain typed calls with Native object arguments. Reload
prepares them with the image. Independently owned values and traced
edges keep their existing checks.

Strengthen the [source-free allocation test](../crates/kagari-runtime/tests/internal_calls.rs)
by comparing 64 reads against zero reads with the same single Point
construction. Before the change the extra cost was exactly 64 allocations
and 2,560 bytes. With the change all allocator counts match. In the
separate counter build above, 20,000 field callbacks on an existing
Point went from 20,000 allocations and frees to zero. In the Release
x64 disassembly of the Point borrow, the successful path loads the tag
and live slot, then checks the header and vtable. Calls to root creation,
registration lookup and lease destruction disappeared. An intermediate
eager error value still emitted a call to drop glue on success. Matching
the tag before constructing the error removed that call.

Repeat the [matched Native controls](#native-calls-without-container-work)
with fresh pairs of old and new executables, alternating process order
for each of 12 seeds per loop shape. Retain the same post-P1 baseline,
driver source, settings, checksums and statistical method. Report ns per
operation, with each ratio the median of paired process ratios.

| Shared field read | Before | After | Paired speedup |
| --- | ---: | ---: | ---: |
| One per iteration, whole loop | 129.06 | 35.14 | 3.67× |
| One per iteration, increment | 112.13 | 18.09 | 6.20× |
| Four per iteration, whole loop | 124.53 | 26.67 | 4.70× |
| Four per iteration, increment | 118.46 | 20.57 | 5.81× |

For one call per iteration the new shared increment ranged from 17.73
to 21.62 ns across processes. Typed identity changed from 16.57 to
16.54 ns, typed add from 16.62 to 16.52 ns and the generic read from
38.38 to 38.22 ns. In the new executable the checked C API field read
added 36.61 ns and the safe mlua read added 68.95 ns.

The C API checks a Lua userdata metatable. Kagari has already admitted
a typed receiver. This test establishes the cost of those specific paths.
It measures neither mutable throughput nor a Map speedup. Map uses
generic storage. See the [generic follow-up](#generic-native-argument-and-result-preparation)
for the separate Map comparison.

**Validation.** With cancellation enabled, 19 Runtime unit and three
integration cases covered linker admission, shared and mutable loans,
mixed-bank arguments after reentry, GC, reload, errors and cleanup.
Ten default-feature SDK artifact cases covered prepared Native members
and interface results. Four strict-provenance Miri tests on
`x86_64-unknown-linux-gnu` exercised the shared and mutable heap
projections, type and tag mismatch, traced access and alias guards.
Miri covered the pointer operations, not the full interpreter. Structure,
formatting, workspace all-target Clippy with warnings denied, local
document links and diff checks passed. The full workspace tests and
exhaustive matrices remain CI work.

#### Generic Native argument and result preparation

**Ownership.** The [linker](../crates/kagari-runtime/src/native/binding/storage.rs)
already classifies each type when interning its token. Preserve that
kind instead of discarding it and inferring the scalar domain from
`Ty` during each admission, capture and return. The
[prepared value](https://github.com/kagari-lang/kagari/blob/a36acfd2dbdfc59d83fe88c1bb88dc7208894f41/crates/kagari-runtime/src/native/generic.rs) derives
its bank from the kind. Nominal fields no longer carry another bank
and the borrowed adapter no longer reclassifies scalar types.
Keep the exact token, callback signature and linked aggregate layout.
The provider still selects the output dynamically. Check the scope,
token and live carrier and apply the linked direct, optional or paired
return shape before publication. The VM must still
validate every input word, including unused ones. For example, a Unit
input must be zero in the bank and becomes a Unit carrier, never an
arbitrary numeric zero.

Wasmtime 36.0.2 [typed calls](https://github.com/bytecodealliance/wasmtime/blob/v36.0.2/crates/wasmtime/src/runtime/func/typed.rs)
separate signature evidence from live argument marshalling. Kagari's
generic callback can request a different scalar or return a different
token at run time, so signature evidence alone cannot authorize those
operations. Rust's [scoped threads](https://doc.rust-lang.org/stable/src/std/thread/scoped.rs.html#16-33)
use lifetime invariance to prevent shortening a scope. Here an
[invocation and its children](https://github.com/kagari-lang/kagari/blob/3aeabfefb56fb88b61d80f6aa8f4ce03f5d7f543/docs/architecture/runtime.md#open-generic-native-storage)
also need a dynamic membership test for foreign, simultaneously live
values. Use the address of an exclusively supplied, borrowed byte per
scope and keep the invariant brand. Comparing references takes no
global atomic update. No identity survives the byte's lifetime and
promotion rebrands a checked value after protecting its reference.
This requires neither a new public entry point nor unsafe code.

**Measurement.** Repeat the [Native controls](#native-calls-without-container-work)
and the [Map inputs](#matched-inputs-and-timings) at stride 17 with
the same warm Release libraries rebuilt per change, Rust/Cargo 1.100.0
MSVC on Windows 11 Pro 26300, i9-12900K, default build parallelism,
one timing thread on CPU 2, interpreter only, automatic cancellation
off. Compare the scoped exact loan baseline, prepared kinds only and
the final implementation with local identities. Run all six process
orders twice, alternating workload order.
For Map use 1,000 entries, nine blocks alternating Kagari and Lua and
rotating cases, three warmups and eleven checked calls per case.
Preparation and verification are outside the clock. Report successive
medians over invocations, blocks and processes. The last column is the
median paired time reduction from baseline.

| Case | Baseline | Kinds only | Kinds and local scopes | Reduction |
| --- | ---: | ---: | ---: | ---: |
| Generic identity increment, ns | 25.71 | 23.38 | 21.16 | 17.3% |
| Generic add increment, ns | 28.79 | 24.57 | 22.92 | 20.5% |
| Generic field read increment, ns | 38.26 | 37.24 | 33.72 | 11.9% |
| Map full, µs | 858.85 | 813.45 | 817.25 | 4.9% |
| Map get and sum, µs | 193.60 | 176.30 | 181.85 | 6.1% |
| Map contains hit, µs | 143.75 | 133.55 | 138.10 | 3.8% |
| Map contains miss, µs | 124.90 | 118.10 | 120.35 | 3.6% |
| Map fresh fill, µs | 274.25 | 261.90 | 263.20 | 4.2% |
| Map overwrite, µs | 179.55 | 168.65 | 172.10 | 4.2% |
| Lua table full, µs | 63.05 | 69.55 | 68.30 | −8.2% |

The three full Native loops went from 42.76, 49.01 and 55.39 ns to
38.23, 42.90 and 50.75 ns per operation. The final Map workload beat
baseline in all 12 pairs, but kinds alone were slightly faster for Map.
Keep local identities for the generic call improvements and removal
of global coordination. Do not attribute an independent Map gain to
that step. The unchanged Lua control also moved across executable
layouts. The measurements cannot establish causality for small changes
or predict multithread scaling.

A separate 12-round control combined the direct and optional return
branches. The PE unwind range for `GenericCtx::materialize` grew from
1,095 to 2,294 bytes. The generic field read increment was 37.91 ns,
compared with 36.94 ns for kinds alone in that run. Drop the rewrite.
The rebuilt Native and Map drivers had byte-identical code sections
to the final column's measured executables.

**Evidence.** Inspect the Release MSVC linker map and `llvm-objdump -d`
for `Execution::call_linked_native` and `validate_arguments`. The baseline
performs a locked compare-exchange against `Scope::new::NEXT`. The final
binary has no such counter and admission loads the prepared kind directly.
A separate counting build still records 20,000 body entries and zero
Rust heap allocations for each generic microbenchmark.

**Local validation.** Strengthen the malformed outgoing Bool test with
a Unit argument. Reject a nonzero word and check the zero word returns
Unit before testing the unused Bool. Preserve the foreign-scope rejection
with a second live identity. With cancellation enabled, 21 Runtime unit,
two integration and 16 Std tests passed, covering scoped GC, reentry,
publication, Host retention, Map, Vec and JSON. The temporary-scope
compile-fail example and seven strict-provenance Miri cases on
`x86_64-unknown-linux-gnu` passed. After discarding the return rewrite,
16 affected Runtime and 16 Std cases passed again. Three targeted Miri
cases covered pair publication, scalar admission and a ring removal
followed by failed Option allocation. Structure, formatting, workspace
all-target Clippy with warnings denied, local links and diff checks
passed. Full workspace tests and exhaustive matrices remain CI work.

The remaining Map comparison still mixes script protocol callbacks,
storage, result construction and VM work. Evaluate built-in collection
operations separately with those guarantees explicit. No new bytecode
or Std-specific dispatch was introduced.

#### P2 collection builtins review

**Historical scope.** Measure the pre-SC Native paths and estimate the instruction cost
of using direct registers. The [eight-container experiment](#eight-collection-prototypes-and-the-lua-target)
and [storage design](#collection-storage-and-execution-boundaries)
determine priorities. Production dispatch and the
[collection contract](spec/collection-access.md) are unchanged.

**Why the distinction matters.** For `sum += v[i]`, a concrete array
with a `u64` index already has direct storage semantics. For
a nominal Vec, the checker selects `Index<u64>`. Both `v[i]` and
`v.index(i)` reach the installed provider. For `v.get(i)`, an invalid
index returns None and a valid index produces Some. The caller can keep
that value. Replacing all three cases by a raw load loses provider
selection, call cancellation points, bounds behavior or result ownership.

[Lua 5.4.9 GETTABLE](https://www.lua.org/source/5.4/lvm.c.html#luaV_execute)
uses VM-owned storage, an integer test and a slow path for unresolved
access. A [C function call](https://www.lua.org/source/5.4/ldo.c.html#precallC)
has separate stack and call setup. See the [matched Lua controls](#lua-table-instructions-and-native-calls).
[CPython 3.13.0](https://github.com/python/cpython/blob/v3.13.0/Python/bytecodes.c#L583-L635)
guards exact list and integer types and index range before direct access,
and delegates exact dictionary lookup to the dictionary implementation.
Kagari already has checked types but also has replaceable providers.
Only the actual installed operation can authorize specialization. A
module path, method spelling, signature or storage shape alone cannot.

**Same-binary controls.** Build with
`cargo build --release --locked -p kagari-bench --bin kagari-bench --message-format=json`.
Use the resulting warm libraries with a typed driver built by `rustc -C opt-level=3`
and MSVC `/MAP`, default benchmark features and Cargo parallelism,
Rust/Cargo 1.100.0, Windows 11 Pro 26300, i9-12900K. JIT and AOT build
support are linked on this host but unused. Run one thread on
logical CPU 2, interpreter only, automatic cancellation off. Compile,
export, decode, link and bind before timing. In each fresh VM fill a
1,000-element i32 array, Vec and Map once with `i % 97` and Map keys
`17 * i + 1`. Load the collection once per call. Sum 1,000 reads with
`i as u64` for lists or recompute the Map key per iteration. Check
46,995 for values, 1,000 for hit counts and 1,000,000 for length sums
outside timing. Use three warmups and eleven timed calls per case,
rotate cases across five blocks and alternate direction across twelve
fresh processes. Take successive medians. One µs per 1,000 reads is
one ns per iteration. Times include loop, arithmetic and consumption.

| Operation on hits | ns/iteration | Observed compact instructions/iteration |
| --- | ---: | ---: |
| Array subscript | 18.40 | 4 |
| Array explicit Index method | 29.45 | 6 |
| Vec subscript | 35.90 | 6 |
| Vec explicit Index method | 36.00 | 6 |
| Vec subscript wrapped in Some, match and sum | 46.45 | 13 |
| Vec get, match and sum | 94.75 | 13 |
| Map contains_key, count hits | 135.95 | 13 |
| Map get, count Some without payload extraction | 160.60 | 14 |
| Map get, match and sum | 176.75 | 15 |

Count separately with `drive_observed`. Prefill six rows and subtract
the three-iteration counts from the six-iteration counts, dividing by
three. Observation disables scalar protocol frame elision. These are
compact instructions reported by the observer, excluding Rust work.
All timings above are unobserved. The intact [Map workload](#matched-inputs-and-timings)
returned 47,995 in 799.8 µs. This driver has no new Lua arm. Compare
within this binary only.

- The array method replaces `ArrayGetScalar` with `MoveToOutRef`,
  `MoveToOutScalar` and `CallNative`. The paired median difference is
  10.90 ns including the changed access path. Vec subscript costs another
  6.60 ns over the array method. Vec method minus Vec subscript ranges
  from −1.10 to +0.80 ns across process medians. Array, Vec and Map
  length loops cost 29.50, 29.90 and 30.65 ns. This single build gives
  no historical attribution for length changes.
- The compiler keeps the local `Some(v[i])` control in scalar form.
  `get` instead uses `TestEnumVariant` and `GetEnumPayloadScalar`.
  The paired gap is 48.30 ns (47.10 to 50.50). It includes different
  adapter, publication and consumption work. The control cannot stand
  in for a real Option crossing a call or a miss.
- Map hit counting through `get` costs 24.95 ns more than `contains_key`,
  then extracting and summing adds 16.70 ns in a separate paired
  comparison. Even the boolean lookup costs 135.95 ns, including a key
  calculation whose separate sum loop takes 15.70 ns. The
  [earlier profile](#where-the-remaining-map-time-goes) attributed 9.8%
  to Native entry and exit and 40.1% to search including protocols and
  traversal. The inclusive Native time includes the table implementation.
  Neither these differences nor the earlier samples predict builtin gains.

**Release code check.** Resolve symbols with the linker map and inspect
`llvm-objdump -d`. In the [Vec](https://github.com/kagari-lang/kagari/blob/a36acfd2dbdfc59d83fe88c1bb88dc7208894f41/crates/kagari-stdlib/src/collections/vec.rs)
get closure, calls to `arg`, `storage`, `parameter` and `lookup_fields`
remain at offsets `+0x27`, `+0x63`, `+0x197` and `+0x210`.
The index closure contains a direct `read_lane_native` call at `+0xf7`
on its window path and a separate scoped lookup. `GenericCtx::materialize`
calls `materialize_option` at `+0x3a1`. The zero-field and one-field
[search](https://github.com/kagari-lang/kagari/blob/a36acfd2dbdfc59d83fe88c1bb88dc7208894f41/crates/kagari-runtime/src/vm/native/generic/lanes/search.rs)
specializations call `scalar_search` at `+0x10b` and `+0x101`. Each has
both guarded reentry and a short heap read. Offsets identify call sites
in this build. Mutually exclusive branches cannot be summed as executed
work.

**Direct operand candidate.** Keep the checked call in MIR and model
a different execution path in Compact. For `sum += v[i]` with an existing
u64 index and i32 element, the relevant part becomes the following
(schematic registers, excluding conversion and addition).

```text
# Current
MoveToOutRef     out.r0, r2
MoveToOutScalar  out.s0, s3
CallNative       out.r0, out.s0, s4, import#7

# Proposed
SeqIndex         r2, s3, s4, import#7
```

The instruction reads the caller's live registers, checks the receiver,
reads the initialized prefix with bounds checking and writes `s4`.
The import identifies the checked operation. It does not cause a call
to the provider on the builtin path. Keeping `CallNative` and changing
its invoker would leave both moves and the window handoff in place.

**Instruction budget.** At `a36acfd2d` use the same Release libraries,
observer and inputs as above. Run a zero-argument entry calling only
the intact workload with an integer count. For arrays and Vec, fill
2,000 values with `i % 97`, update each by `3 * v[i] + 1` and sum
286,670. For Map run the three loops returning 47,995. The entry itself
stages one scalar and calls the workload directly. Each Vec and Map
constructor accounts for one further Native call.

| Observed workload | Total | Collection argument moves (ref + scalar) | Native calls in loops | Projected total |
| --- | ---: | ---: | ---: | ---: |
| Array | 36,016 | 0 + 0 | 0 | 36,016 |
| Vec | 54,015 | 8,000 + 10,000 | 8,000 | 36,015 |
| Map | 52,016 | 4,000 + 6,000 | 4,000 | 42,016 |

The projection replaces each eligible move sequence and call with one
instruction and changes nothing else. Vec needs push, set and index to
cover these loops. Map needs get and insert. Constructors stay ordinary.
For Vec the instruction counts approach array counts, even though
growth and edits still cost more. Map still performs 4,000 independent
searches and 2,000 Option tests and extractions. A reduction of 33.3%
or 19.2% in observed instructions is not a wall-time estimate.
[Lua 5.4.9](https://www.lua.org/source/5.4/lopcodes.h.html#OP_GETTABLE)
also encodes table reads and writes with register operands, but has no
fluent insertion result, Kagari witnesses or typed Option allocation.

#### Eight collection prototypes and the Lua target

**Decision.** First measure a production checked storage operation
behind the existing call, then measure direct operands on that same
operation. The direct path is worth testing. It cannot account for most
of the Map gap. Defer assigning wire opcodes and moving the whole hash
implementation until the checked operation earns its cost. Use one
semantic implementation per operation for VM registers, existing Native
windows and compiled helpers. Avoid a separate VM instruction family for
each of the eight public types.

**Native control at `a36acfd2d`.** Repeat the [20,000-call comparison](#native-calls-without-container-work)
on unmodified Release libraries. Values are ns per iteration as whole
loop / increment over that engine's matching inline loop. Use paired
block differences and successive medians. The field is an already
constructed Point. The C binding checks a userdata metatable and the
typed Kagari binding uses an admitted receiver.

| Route | Identity | Add | Shared field |
| --- | ---: | ---: | ---: |
| Kagari typed | 33.67 / 16.54 | 36.17 / 16.16 | 35.40 / 18.25 |
| Kagari generic | 38.41 / 21.22 | 43.17 / 23.12 | 50.89 / 33.78 |
| Lua checked C API | 19.36 / 15.03 | 25.73 / 18.79 | 43.97 / 37.03 |
| Lua safe mlua | 30.05 / 25.61 | 36.92 / 29.98 | 74.91 / 67.96 |

Typed scalar call increments are competitive on these inputs. Even
identity takes 33.67 versus 19.36 ns including the loop. Generic storage
and Lua's builtin table instructions require their own comparisons.

**Interpreter experiment.** Build the same benchmark in an isolated
source copy with `indexmap 2.14.2` and `hashbrown 0.17.1` available to
Runtime. Use the [Release configuration and process protocol](#p2-collection-builtins-review)
above for each executable, with vendored Lua 5.4.9 via mlua 0.12.2.
Rust 1.100.0, Windows MSVC, i9-12900K, default Cargo parallelism,
one CPU 2 timing thread, warm code, no JIT, automatic cancellation off.
Compile and link once per process. Each call includes construction,
operations and consumption. Rotate 33 cases across five blocks in 12
processes, reversing on alternate processes. Take medians over 11 timed
calls after three warmups, blocks and processes. Normalize only within
the same executable.

- Use the Vec and Map loops above with [Lua arrays](../benchmarks/suites/matched/arrays.lua)
  and [Lua maps](../benchmarks/suites/matched/maps.lua). For
  Set insert 1,000 Map keys, then for each count a hit, add 2,000 on
  an unexpected adjacent hit and reinsert the original key. Expect
  1,000. For the queue push 1,000 values `i % 97`, then pop from the
  front and sum `value * (i % 31)`. Expect 704,866. Lua uses true-valued
  keys and an advancing head with nil stores respectively. It has no
  corresponding ordered-tree or stable insertion-order guarantee.
- Exercise the standard implementation and two experimental entrances
  inside the same Compact interpreter. Use only these verified scalar
  functions with one fresh container per call. The ordinary constructor
  supplies a receiver. In the experiment assert the same receiver and
  keep the i32 contents in separate Rust storage for the call. One
  entrance consumes the outgoing moves and restores the window at the
  call. The other reads sources from the move sequence directly, executes
  once and resumes after the call. Both use the same storage operation,
  linked result form, exit checks, VM Option allocation and script match.
  The direct entrance models a register instruction and still decodes
  the sequence. No new wire format was measured.
- This removes ordinary generic preparation and changes storage,
  ownership and protocol execution together. Rust scalar values need
  no tracing. The model omits managed capacity accounting, general
  guard and retention checks, user callbacks, storage admission and reload.
  Like the checksum, the single-receiver assertion is a benchmark check.
  It cannot authorize a production specialization. Rust backing storage
  is dropped on return. The ordinary controls use managed storage.

| Full loop, µs | Existing Std | Experimental window | Direct operands | Lua table |
| --- | ---: | ---: | ---: | ---: |
| Vec | 365.95 | 206.90 | 160.05 | 63.85 |
| VecDeque | 187.95 | 74.30 | 62.85 | 31.95 |
| HashMap, grouped index | 802.60 | 237.20 | 206.70 | 63.00 |
| HashSet, grouped index | 625.25 | 171.55 | 141.65 | 59.80 |

The grouped index uses `hashbrown::HashTable` keyed by the complete
Kagari scalar hash. A group holds that hash and first and last row.
A dense row holds key, value and a next link. The Set model uses a
dummy i32 value. Check the group hash before walking its collision chain
in insertion order. Rebuilding the index needs only stored hashes.
Independently force 128 distinct keys into one group, grow with 3,968
other hashes, check lookup, overwrite in reverse, miss and verify the
original chain order and 4,096 rows. Removal was not prototyped.

The paired window minus direct differences were 48.10, 11.30, 30.50
and 29.85 µs respectively. For Map the range across process medians
was 26.40–31.60 µs. This covers dispatch, operand access and window
retirement together. The much larger 565.85 µs paired difference from
Std to the window model combines several changes and omitted checks.
The direct Vec approached the built-in array (149.45 µs). Both still
exceeded Lua. In the Release linker map and `llvm-objdump -d`,
`drive_until_boundary` calls the same access routine at +0x1994 and
+0x211d, with `CallHandoff::restore` at +0x1947 on the window route.
The access routine calls the grouped search and `alloc_native_option`.

**Library controls.** In the same executable substitute actual Rust
containers for storage behind the direct operations. Rust hash
containers use `BuildHasherDefault<DefaultHasher>` with raw i32 keys.
The grouped path hashes the tagged Kagari value. Neither comparison
establishes compatibility with custom protocols.

| Direct i32 operations, µs | Map workload | Set workload |
| --- | ---: | ---: |
| Rust HashMap / HashSet | 185.35 | 121.70 |
| indexmap IndexMap / IndexSet | 188.70 | 123.60 |
| Rust BTreeMap / BTreeSet | 249.10 | 190.30 |

These are experiments using existing script loops. The four proposed
types have no new public API. Separately insert 30, 10, 20, 10, remove
10 and reinsert it. Both ordered hash containers yielded 30, 20, 10.
Both trees yielded 10, 20, 30. The timed keys ascend and do not
exercise ranges, arbitrary deletion or all ordering costs.

The [indexmap 2.14.2 implementation](https://github.com/indexmap-rs/indexmap/blob/2.14.2/src/inner.rs#L19-L35)
combines a hash index over positions with dense entries. Iteration order
does not establish [candidate comparison order](spec/value-semantics.md#hash-containers-and-user-obligations).
With a constant-zero hasher insert 1, 2, 3, shift-remove 1 and insert 4.
Iteration yielded 2, 3, 4. Lookup of 4 visited only 4 in both a logged
`Equivalent` comparison and [raw lookup](https://github.com/indexmap-rs/indexmap/blob/2.14.2/src/map/raw_entry_v1.rs#L206-L232).
Script equality could have failed on 2. A direct substitution would
change the result. Borrow the layout idea and use
[hashbrown 0.17.1](https://github.com/rust-lang/hashbrown/blob/v0.17.1/src/table.rs#L10-L40)
to find groups without invoking script inside a library borrow.

**Can storage alone close the gap?** In the 33-case build, replacing
the tagged hash with a multiplicative integer mix took 170.30 µs.
Representing the immediate Option as tag and scalar in the interpreter
while retaining both consuming instructions took 171.30 µs with the
original hash. Combining them took 134.45 µs. Even an input-specific
dense vector indexed by `key / 17` with this unboxed result took
121.50 µs versus 63.00 µs for Lua. These substitutions isolate costs
imperfectly. They change distribution, observable allocation failure or
the accepted key domain and are not proposed semantics. The remaining
cost includes arithmetic, conversions, branches, handling results, the
experimental dispatcher and repeated instruction decoding.

In a separate ten-case link run the same 1,000-key Map loops through
Rust functions compiled at opt-level 3 with checked key and sum
arithmetic. Use fresh storage, black-box the length and the overwrite
key, check 47,995 and inspect four hash calls in the compiled grouped
loop. With the same tagged hash Rust took 57.40 µs grouped and 52.25 µs
with inline hash/key/value entries. Lua took 63.80 µs, the interpreted
grouped model 212.10 µs and Std 833.25 µs in that link. The Rust loop
has no VM, GC, dynamic callback contract or materialized Option. It is
a feasibility control for storage. Neither Kagari JIT parity nor an
interpreter lower bound follows from these numbers.

**aHash control.** Repeat the compiled Map controls with
[aHash 0.8.15](https://github.com/tkaitchuck/aHash/blob/d5a83abaff2ec885d09fa6879f3ff55f123161e3/build.rs#L27-L41)
using default features and the same machine, Rust 1.100.0 MSVC, Release
profile, default build parallelism and CPU 2 pinning. Use the same
`hashbrown 0.17.1` tables with four independent hash calls per key,
including a separate overwrite hash. In one arm feed the single
`Part::I32` slice to `RandomState::build_hasher` exactly as in the
[current scalar hash](../crates/kagari-runtime/src/vm/hashing.rs).
In another use `RandomState::hash_one` on i32. Construct the state once
outside timing with four reproducible seed words varying by process.
Compare against both input shapes with DefaultHasher and the prior
integer multiplier. Check 47,995 on each complete invocation.

Run 12 paired processes alternating the default x64 target and
`-C target-feature=+aes`, rotating and reversing 16 cases across five
blocks. The initial 3 warmups and 11 samples produced variable table
timings (default tagged flat baseline 54.3–72.5 µs across processes).
Use 64 warmups and 41 timed invocations per block for steady state.
Take medians over invocations, blocks and processes. Hash-only batches
sum 32 passes over the 1,000 keys through non-inlined hash functions.
The figures are amortized throughput including loop work. Table timings
include fresh construction and drop. Compilation is outside timing.

| Default x64 build | Hash only, ns/key | Compact Map, µs | Grouped Map, µs |
| --- | ---: | ---: | ---: |
| DefaultHasher, tagged | 9.65 | 53.80 | 58.95 |
| aHash, tagged | 1.29 | 23.70 | 27.55 |
| DefaultHasher, i32 | 4.32 | 35.70 | 40.10 |
| aHash, i32 | 0.83 | 20.40 | 24.20 |
| Integer multiplier | 0.41 | 17.50 | 21.30 |

The tagged swap alone improved the compiled compact and grouped loops
by paired factors of 2.27 and 2.14. Changes in bucket distribution are
included. The Lua table took 69.80 µs in the default link. With AES,
tagged aHash took 1.86 ns/key and 25.85 µs compact, raw i32 took
1.13 ns/key and 22.35 µs compact. The linker map and `llvm-objdump -d`
show multiply and rotate instructions in the default hash functions and
`aesenc` and `aesdec` in the AES functions. Prefer testing the tagged
swap first. Keep the selected hash and seed stable for live tables
across reload, including comparisons with user protocols. Do not infer
string performance or a Kagari speedup from these Rust integer loops.

#### aHash in the managed Runtime

**Recommendation.** Prefer aHash with the existing tagged inputs for
a production trial. Measure the managed search path next. Changing the
hasher alone saved 3.47–6.23% on complete scripts here, substantially
less than the [compiled storage control](#eight-collection-prototypes-and-the-lua-target).
No public API, hash contract or production dependency changed.

**Method.** In an isolated copy of `a36acfd2d`, route both `single`
and structural tuple hashing in [Runtime](../crates/kagari-runtime/src/vm/hashing.rs)
through the same process choice. Compare DefaultHasher with aHash 0.8.15
(default features) in one binary. Initialize one `RandomState::new()`
per aHash process and build a fresh hasher from it for each operation.
Keep the slice count, type tags, flattened tuple order, strings and
scalar protocol calls. Leave the GC, guards, Std table, Option allocation,
checked callbacks and interpreter intact. The experimental selector and
one-time initialization are outside the proposed public interface.
The MSVC linker map and `llvm-objdump -d` confirm multiply and rotate
instructions on the aHash arm of `single` in the default x64 build.

Build `kagari-bench` with
`cargo build --release --offline -p kagari-bench --bin kagari-bench --message-format=json`
and link a typed opt-level 3 driver to the reported libraries. Use Rust
and Cargo 1.100.0 MSVC, Windows 11 Pro 26300, i9-12900K, default features
and build parallelism. Pin the single timing thread to CPU 2. Use the
interpreter with automatic cancellation off. Export, decode, link and
bind the source-free program before timing. Alternate process order
across 12 pairs. Rotate 13 cases over five blocks and reverse the order
on alternate pairs. After three warmups per case take medians over 11
calls, blocks and processes. Compute paired percentage time reductions
within blocks first. Use fresh tables for each full call and prefilled
tables for lookup. Check every return outside timing.

Use the [Map loop](../benchmarks/suites/matched/maps.kgr)
with 1,000 keys and also check final length. Keep `17 * i + 1` for i32.
Prepare separate insertion and query arrays before timing for the
other keys. Use `item-{i}` with decimal i, sixteen repetitions of
`abcdefgh` followed by decimal i, and `(17 * i + 1, "item-{i}")`.
Insert using the first array and update and read using the second.
Expect 47,995 from the full loop and 46,995 for 1,000 prefilled hits.

| Key | Full, default → aHash (µs) | Paired reduction | Prefilled reads (µs) | Paired reduction |
| --- | ---: | ---: | ---: | ---: |
| i32 | 843.15 → 787.65 | 6.23% | 188.05 → 172.80 | 7.98% |
| String, 6–8 bytes | 1,502.40 → 1,453.00 | 3.47% | 380.65 → 370.30 | 3.05% |
| String, 129–131 bytes | 1,590.05 → 1,496.05 | 5.49% | 403.50 → 382.80 | 5.25% |
| (i32, String) | 2,187.65 → 2,081.70 | 4.66% | 571.30 → 545.90 | 3.79% |

Each full case improved in all 12 process pairs. The arithmetic control
moved 0.31%. A script comparing two hashes for each of the 1,000 pairs
returned 1,000 in all cases. Those loops took 22.72–29.73% less time.
They include loads, comparison and loop work. Key distribution and
initial seed also affect table timings. No new Lua ratio follows from
this experiment.

**Correctness and limits.** Seven cancellation-enabled Std `hash_nc03`
tests passed with aHash, covering source-free calls, collisions, guards,
failure cleanup, growth quotas, cursors and reload. With the actor and
the prefilled tables retained, publish a revision function changing
11 to 12, then repeat the equal-key and value checks using existing
handles. Both algorithms passed same-route updates. Mixed source and
decoded updates initially rejected the unchanged tuple array initializer
`KPAIR` with `InitializerChange`, also on unmodified Runtime. The source
[lowering default](../crates/kagari-compiler/src/source/lower/instances.rs)
is None while [artifact export](../crates/kagari/src/engine/source/exports.rs)
uses the [Release pass default](../crates/kagari-mir/src/passes.rs).
Both directions passed on stock and aHash when using the same Release
settings. Keep this configuration sensitivity separate from key
stability. No initializer check was relaxed.

Before adoption, bind seed lifetime to all live tables and hash entry
points across publication, and verify supported targets including
Wasm, JIT and AOT. Do not switch hash policy for already populated
tables. The experiment covers ordinary Windows interpreter execution
and the focused tests above. It does not establish cross-platform or
multi-actor performance.

#### Collection storage and execution boundaries

**Superseded Native-first proposal.** The [SC migration](implementation-roadmap.md#script-collections-and-concrete-native-bindings)
replaces the ownership and implementation order below. Keep the operation
comparisons and failure cases as controls, not as an active provider roadmap.
Ordered hash and tree collections are outside the migration.

**Former proposal.** Std declares the types, public contracts,
protocol requirements and high-level algorithms. Runtime owns managed
storage, tracing, quotas, loans, safe reentry and the selected low-level
operations. Keep the dependency from Std to Runtime. Core, Sema and
the type system need no catalogue of container names. The eight types
are the target scope. The [ordered hash](standard-library-inventory.md#7-indexmap-and-indexset)
and [tree](standard-library-inventory.md#8-btreemap-and-btreeset)
surfaces remain drafts.

| Public types | Storage owner and order | Operation to prove first |
| --- | --- | --- |
| Vec | Existing contiguous prefix | Checked index and replace, then append and optional read |
| VecDeque | Existing ring with logical front | Push back and pop front across wrap and growth |
| HashMap, HashSet | Shared hash index and dense rows | Probe, overwrite and append with stable collision order |
| IndexMap, IndexSet | Same index with ordered rows | Replacement preserves position, ordinary removal shifts, reinsertion appends |
| BTreeMap, BTreeSet | Shared ordered nodes and live cursor | Fallible Ord search, then split and bounded traversal |

A Set omits the value lane. Do not duplicate lookup and mutation logic
for Map and Set. Keep sequence position, key lookup and ordered traversal
distinct. For example, `get_index(2)` and `get(2)` on an integer-keyed
IndexMap select by position and key respectively. Do not infer List
support from a ring's ability to load an offset.

**Storage choices.** Keep the existing [ring](https://github.com/kagari-lang/kagari/blob/a36acfd2dbdfc59d83fe88c1bb88dc7208894f41/crates/kagari-runtime/src/heap/storage/native/lanes/ring.rs)
and prefix tracing. For hash collections compare the current dense
[chain implementation](https://github.com/kagari-lang/kagari/blob/a36acfd2dbdfc59d83fe88c1bb88dc7208894f41/crates/kagari-stdlib/src/collections/hash/index.rs)
with a full-hash group index under identical managed accounting.
Keep key and value references in traced storage. Index metadata contains
only hashes and row positions. Reserve storage for both old and new
allocations before growth and keep long rebuilds cancellable. Check
these requirements against the allocation and resize hooks of the
chosen library before adopting it. Preserve cursor revisions and repair
all affected links on deletion, including moved rows. Retain just one
implementation after the comparison. Share it with equality, traversal,
[JSON insertion](../crates/kagari-stdlib/src/json/parse.rs) and
[dense serialization](../crates/kagari-stdlib/src/json/write.rs).

Rust's [BTreeMap](https://doc.rust-lang.org/std/collections/struct.BTreeMap.html)
uses Rust Ord. Its fixed scalar control does not solve script comparison.
For generic trees, store stable node and slot coordinates, root the
candidate, drop the loan and invoke the current comparator. Reacquire
through the guard and continue at the saved position. Stage fallible
comparison and allocation before committing node changes. Use one
descent and a revision-checked traversal path for ranges. Evaluate
existing libraries against these constraints before owning tree code.
Do not introduce a parallel scalar collection implementation solely
because of the i32 benchmark.

**One checked operation, multiple entrances.** A provider opts in
through its existing binding. Validate the exact import, types, access,
storage layout, result and protocol requirements at installation.
Specialization depends on that installed operation. A compatible custom
implementation or dynamic interface call must still invoke the selected
provider. Keep the ordinary SDK for unrelated Native code.

- First consume the live argument window directly, with common admission,
  cleanup and publication. Remove repeated scoped preparation for proven
  scalar operations. Use one checked lookup for index and optional get,
  preserving distinct bounds and result behavior. Retire the
  [borrowed callback API](https://github.com/kagari-lang/kagari/blob/a36acfd2dbdfc59d83fe88c1bb88dc7208894f41/crates/kagari-runtime/src/vm/native/generic/borrowed.rs)
  only once all its uses, including the external ordered provider and
  length projections, have replacements.
- When justified, emit direct register operands for a checked operation
  before [argument staging](../crates/kagari-compiler/src/bytecode/compact_emit/function/native.rs).
  Select by operation and result shape, such as sequence read or key
  probe. Bind physical storage once per admitted image. Do not scan
  instruction sequences at runtime as the experiment did. Keep the
  original import and [canonical evidence](../crates/kagari-bytecode/src/evidence/canonical.rs).
  Check slot banks, initialization, result including fluent receiver,
  liveness and fallback window size. Preserve evaluation order, debug
  spans, retained witnesses, compatible replacement and source-free
  rejection of malformed operands. No branch may replay effects.
- Share operation semantics with JIT/AOT through the existing Runtime
  boundary. Test generated loops carrying scalar operands in registers
  across iterations with checked arithmetic and explicit safepoints.
  Verify actual native entry and inspect generated code for spills,
  repeated setup and helper transitions. Record compile cost separately.
  Compare interpreted and compiled results independently with Lua.
  Decline unsupported native bodies before entry.

**Probe and commit.** For `m.get(k)` followed by `m.insert(k, v + 1)`
perform two searches. Validate the live receiver, guard and operand.
Hash once per search. Compare full hashes and use query-first equality
in insertion order. A read miss needs no append plan. Use a short loan
only for selected operations with the active exact scalar proof, still
respecting admission, observation, depth and cancellation. For general
callbacks root live inputs, permit nested reads, exclude same-table
edits and release all storage borrows before reentry. Preserve
[current key selection](spec/collection-access.md#stored-key-protocols-across-reload)
even for an older table. Never cache a heap pointer or callback body
across ordinary calls.

Check edit access before hashing. On overwrite preserve the original
key and cursor revision. On insertion use stored hashes for growth and
commit once. Keep completed effects on later failure, sticky callback
errors and exit cancellation precedence. Protect returned references
before allocating Some or None. Any scalar result optimization must
first account for allocation observability, quota errors and escape.
Neither weaker Hash/Eq semantics nor an unchecked host API is required
by this proposal.

**Former implementation order (superseded).**

1. Prove a checked Map search on existing storage and incoming windows.
   Sample hit, miss, collision, overwrite and growth separately. Use
   Vec indexing and ring access as controls. Compare the managed group
   index separately so a representation change cannot mask a call cost.
2. Compare direct operands against the same checked window operation.
   Test a narrow compiled loop and profile residual interpreter costs
   before expanding bytecode. Require repeatable intact-loop gains
   beyond run variation. Track memory, compilation and existing backend
   eligibility. A Lua parity claim requires equivalent complete scripts
   with real managed storage and unchanged guarantees.
3. Extend accepted mechanics to sets and ordered hash collections.
   Validate comparison order, removal, cursor invalidation and JSON.
   Develop ordered trees independently against Ord, mutation and range
   contracts. Benchmark comparable operations and workloads including
   random keys, strings, references, failures and user callbacks.
   Lua table timing alone cannot validate ordered containers.

At implementation checkpoints sample GC during callbacks, aliasing,
failed allocation, cleanup, observation, depth, cancellation, reload,
an alternate provider, source-free loading and actual native execution.
Run focused Miri on changed loans and the repository implementation
gates. The present work is experimental and documentation only.
Production code, deployed formats and public APIs are unchanged.
Full workspace tests and exhaustive backend matrices remain CI work.

#### Script collections on existing arrays

**P0/P1 experiment, 2026-12-13, not a storage cutover.** Can ordinary Kagari
methods over `[i32]` replace the Std Native path without an inliner, new
opcodes or a new allocator? [Reproduce](../benchmarks/README.md)
with the [script_collections example](../benchmarks/examples/script_collections/main.rs)
on `88e7a6dff` plus this example. Windows 11 build 26300, i9-12900K, Rust/Cargo
1.100.0 x64 MSVC, workspace Release, locked default benchmark features including
JIT, default parallelism, warm dependency cache. Final incremental build 2.90 s,
executable SHA-256 prefix `83ce1cee1bee`. Pin the parent process to logical CPU 2
(affinity mask 4), launch ten sequential fresh processes alternating normal and
`--reverse` Kagari case and backend order. Lua and Rust controls run last.
SDK initialization through VM link took 483–529 ms per process, additional JIT
setup, verification and link 90–117 ms, native text 100,520 bytes for the combined
image. Exclude setup and binding from execution. Each case/backend uses a fresh
actor, one untimed frame probe, three warmups and eleven unobserved calls.
All 77 rows in each process passed their checksums. Report medians of process
medians in µs. Ratios below use within-process pairs, not ratios of columns.

**P0 — [Vec](../benchmarks/examples/script_collections/vectors.kgr).**
Build 1,000 entries `i % 97`, update each to `3*x + 1` and sum (141,985).
Reserved includes allocation and Std `reserve`; growth starts with empty Std or
eight script slots doubled by a scalar copy loop. Optional changes only the last
read loop to `get` and match. Expanded keeps the struct, logical bounds checks,
capacity test and cold grow call. The plain array has no logical length or grow.

| Complete loop | VM | JIT | Script frames in JIT probe |
| --- | ---: | ---: | ---: |
| Std reserved / grow / optional | 158.00 / 160.30 / 213.25 | 351.35 / 356.00 / 443.90 | 1 / 1 / 1 |
| Array | 47.65 | 99.85 | 1 |
| Script methods reserved / grow / optional | 225.50 / 259.65 / 253.20 | 1062.20 / 1173.90 / 1140.70 | 4001 / 4008 / 4001 |
| Expanded reserved / grow | 136.80 / 170.85 | 469.30 / 593.55 | 1 / 8 |

Lua 5.4.9 [array loop](../benchmarks/suites/matched/arrays.lua):
37.05 µs. Reserved script methods took 1.4201× Std in the VM. Expansion took
0.6080× methods (10/10 faster) and 0.8684× Std (9/10; range 0.8531–1.0954).
With growth even expanded took 1.0628× Std (10/10 slower). The JIT ran every
script frame natively but expanded reserved still took 1.3417× Std JIT.
Hand expansion changes code and register allocation, not just call count.

**P1 — [Map](../benchmarks/examples/script_collections/maps.kgr).**
Insert 1,000 distinct `17*i+1` keys, read then separately overwrite with the
incremented value, and read again (47,995). Std starts empty; reuse times
`clear` on the prefilled table and retains capacity. Script uses 2,048 buckets
or doubles from 16 at half occupancy. Only the distinct fill stream uses `i`
as its row count. Linear probing reserves key zero. Chaining prepends dense
rows. Both use the low key bits unless marked `hash()`. Stride 17 has **no**
initial bucket collisions with the mask. Stride 8 forces up to four keys per
initial bucket for these script tables, not for Std. Expanded linear probing
also consumes results directly instead of transporting Option. It still searches
twice per update. The `hash()` control uses Kagari's actual i32 hash, compares
original keys and recomputes hashes on growth. This changes distribution and
execution eligibility as well as computation; it is not a hash-only timing.

| Complete loop | VM | JIT enabled | Interpreted / JIT frames |
| --- | ---: | ---: | ---: |
| Std fresh | 761.05 | 1684.15 | 4000 / 3001 |
| Std reuse | 703.80 | 1630.15 | 4000 / 3001 |
| Linear, masked | 381.70 | 1688.35 | 0 / 4002 |
| Linear, masked, grow | 533.85 | 2283.60 | 0 / 5032 |
| Chain, masked | 415.60 | 1699.95 | 0 / 4002 |
| Expanded, masked | 231.35 | 901.60 | 0 / 2 |
| Linear, `hash()` | 599.80 | 1062.50 | 4000 / 2 |
| Linear, `hash()`, grow | 815.20 | 1564.40 | 5016 / 16 |

Lua [table loop](../benchmarks/suites/matched/maps.lua): 69.95 µs.
Rust `HashMap` with `DefaultHasher` and raw i32 keys: 32.50 µs. The latter
compiles the entire loop outside Kagari, unlike the historical experimental
VM storage entrance above. It includes no VM, managed storage or script Hash.
The hashed preallocated VM control took 0.8505× Std reuse (0.8399–0.8676), but
hashed growth took 1.0704× fresh Std (1.0500–1.0911). Neither is an isolated
resize comparison: Std stores hashes, and reuse includes clearing. The cheaper
masked result cannot justify replacing Std. The script controls lack general
keys, deletion, user protocols, ordered comparisons and cursor guarantees.

| VM, µs | Full stride 8 | 1,000 hits | Hits stride 8 | 1,000 misses | 1,000 overwrites |
| --- | ---: | ---: | ---: | ---: | ---: |
| Std | 757.25 | 154.35 | 154.40 | 132.95 | 161.35 |
| Linear | 629.10 | 97.30 | 149.90 | 131.80 | 91.90 |
| Chain | 608.25 | 99.60 | 143.50 | 97.50 | 86.70 |
| Expanded | 460.40 | 54.85 | 106.10 | 92.00 | 65.35 |

Isolated loops prefill outside timing. Check initial sum 46,995; each adjacent
miss contributes −1. Overwrite repeats `i+1` and checks final sum 500,500 outside
timing. The masked hit advantage narrows sharply under clustering. Linear misses
were noisy (131.0–199.7 µs); do not claim parity from their median.

**Interpretation.** The measurements alone do not establish a speedup from
replacing Native storage. The [ownership decision](architecture/runtime.md#library-owned-collections)
prioritizes Script implementations and a smaller provider API independently of
JIT or call elimination. Even the array-only JIT took 2.0694× VM; expanded Map took
3.9216× VM. [Array and field projection](../crates/kagari-bytecode/src/native/jit.rs)
at that revision used the [Runtime effect callback, since revised](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs).
The measured backend lacked native projection for `HashValue`. JV02 adds
a Runtime hash callback, so repeat the mixed-entry counts before comparing. Native eligibility and
helper costs are separate, deferred questions. Keep the checked Native results
as a pre-migration control. This experiment made no production changes.
Local fixture checks, structure, formatting, workspace all-target
Clippy and diff checks passed. No AOT, full workspace tests or platform matrix.

## 4. Local Quality Gate (Every Phase)

At every application library implementation checkpoint:
- Focused tests on affected crates (`kagari-runtime`, `kagari-stdlib`, `kagari`,
  `kagari-cli`, plus `kagari-web` artifact-only check on `SL01`/`SL04a`–`SL04c`);
- Check affected Core and Std image/map pairs together with their consumers.
- Targeted Miri for any `unsafe` or new traced/buffer code;
- Standard local gates:
  ```text
  uv run --locked scripts/check_structure.py
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
  git diff --check
  ```
- Full workspace test matrix remains CI scope.
