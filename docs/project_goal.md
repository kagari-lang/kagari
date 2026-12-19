# Kagari Project Goal

Kagari is a statically typed, GC-backed, hot-reload-first scripting language for
Rust-hosted applications. Game-server business logic is the motivating domain:
skills, combat formulas, quests, activities, protocol handlers and live rule changes.
The same typed host boundary also supports tools and simulations.

Rust owns infrastructure such as IO, scheduling, persistence and concurrency.
Kagari expresses domain models and behavior with Rust-inspired syntax and
Kotlin-like shared-object ergonomics. Complexity needs a concrete product use;
resembling Rust does not require its ownership/lifetime model.

## Product priorities

1. Correct static typing and explicit observable execution/failure semantics.
2. Safe, practical embedding and clear host/script ownership.
3. Hot reload that preserves live state and selected computation bodies, isolates
   failed publication and makes new ordinary calls use current implementations.
4. Recoverable analysis, diagnostics, navigation and interpreter-first debugging.
5. [Large project scalability](architecture.md#large-project-scalability),
   maintainable boundaries and measured performance across actual workloads.

An application should be able to grow through ordinary modules, generic
use and additional business rules without splitting deployments to evade
arbitrary compiler or loader totals. A small live fix should cost work
proportional to the affected code and its dependencies. The
[scale plan](native-execution-architecture-design.md#large-project-acceptance)
defines how to demonstrate these goals.

Generics and nominal traits are ordinary modeling tools, not optional advanced
features. Structs, enums, matching, closures, associated outputs and interface
values follow [traits](spec/traits.md) and [syntax](spec/syntax.md). Those detailed
specifications own supported features; this overview is not a second type-system
checklist. A trait name is an interface value type without script-visible `dyn`.

## Ownership and state

Applications may keep authoritative domain state in Rust, Kagari or both. Script
objects belong to the per-isolate precise tracing GC. Rust host state/resources
remain host-owned and are accessed through installed typed interfaces, opaque
handles and checked paths. Script values do not retain unrestricted Rust borrows.
The GC does not scan Rust object graphs; retained script values use explicit roots.

One script heap has one exclusive driver at a time. Independent isolates may run on
different host threads; shared mutable heap access and script threading are outside
the current model. Host services own resource lifecycle, synchronization and IO.

Runtime is Send and not Sync: hosts can move its ownership between workers outside
active synchronous scopes while retaining exclusive execution. Typed host values,
objects and prepared calls retain their script dependencies automatically through
checked runtime-owned roots. The [runtime ownership and host object design](runtime-ownership-and-host-api-design.md)
defines these boundaries. Thread transfer does not enable concurrent script heap access.

`val` prevents slot rebinding, `var` permits writes and `const` denotes a checked
compile-time value. Readonly collection views are shallow; aliases may mutate the
same referent. Typed host mutation validates receiver/member/index contracts and
borrow scope while retaining once-only evaluation and completed effects.

## Reload and executable boundaries

Hot reload repairs logic in a long-lived installation. Replace implementations,
append compatible definitions and preserve installed contracts and live state.
Reuse unchanged code. Aim to make preparation, delivery and retirement costs
follow actual changes and affected dependencies. The host owns deployment of
structural changes and any application data migration.

[Current publication](architecture/runtime/reload.md) still prepares whole
successors and leases whole code images. The [incremental reload plan](simplified-hot-reload-design.md)
separates installed facts, shared dispatch and the lifetime of selected code.
The [roadmap](implementation-roadmap.md#runtime-execution-model-review) owns
remaining slot, Native adapter and native expansion work.

Compile and validate candidates before atomic publication at the host/Actor
top-level scheduling boundary, with no active synchronous execution, callback or
reentry scope; parked executions and suspended tasks may remain. Ordinary calls
select the current implementation, including calls from old resumed bodies. Retain matching code and
metadata for existing Future/closure/frame state, not an immutable old dependency
selection for every subsequent call. Frozen contracts and checked installation/type
identity remain mandatory; business-state coordination belongs to the host.

[Loading/activation](spec/module-activation.md) defines the implemented contract.
Live `InstalledProgram`/`Module` handles identify an installation; exact `ExecutableModule`
owners retain selected code. Named function values and typed `Function` bindings
follow current implementations without retaining obsolete executable leases.
Persistent static states and original initializer recipes are preserved. Existing
direct initializer expressions and checked bindings remain fixed, ignoring trivia;
ordinary called helpers may change and select current implementations. Hash/Eq bodies
also support normal hot updates: users own stable key semantics, with no automatic
rehash or pinned old protocol execution. Frozen declaration/type/layout contracts,
independent executable validation, retained demands and engine memory/GC/borrow
safety remain mandatory; no transitive or global `Unknown` body freeze applies.
Publication never resets or implicitly migrates state.

Verified MIR supplies interpreter/native lowering facts. Serialized programs are
bounded and validated before execution, without a source frontend. Backends share
language semantics and runtime safety boundaries; wider JIT support must be proven
through actual native execution. Interpreter fallback is selected before entry.

## Host integration and tooling

Installation determines available APIs. Visibility, writeability, scoped borrows,
roots and generation checks remain mandatory. Scripts are primarily trusted;
cooperative cancellation and stack protection do not promise hard preemption,
process isolation or generic CPU/memory quotas. Hosts own admission and deadlines.

Compile-time metadata can support registrations, routing, schemas and editor data.
Ordinary game logic uses typed calls/fields rather than reflective string lookup.
Explicit reflection is limited by declared metadata and access adapters.
Tooling reports errors on incomplete source and preserves useful source/debug
origins without making source analysis a runtime dependency. Source preparation
retains immutable compilation inputs for bounded, atomic source updates; exact
source snapshots remain diagnostic data, not executable leases or call authority.
Artifact source retention is opt-in and does not reconstruct compilation context.
See the [source update and inspection API](spec/embedding-api.md#source-updates).

## Scope boundaries

The current direction does not include script-visible Rust lifetimes/borrow
checking, raw references, Send/Sync, concurrent script execution, higher-kinded
types, unrestricted specialization/overlapping impls, monkey-patching or direct
host IO that bypasses installed services. Async functions, closures and cold blocks,
structured two-input `join`/`try_join`, and typed Runtime calls/objects are implemented.
Borrowed `Call` drives its invocation without a separate pump; submitted `PendingCall`
receives results while the host drives Runtime separately. Managed Tasks can continue
under that external driver after a handler returns. See the
[embedding contract](spec/embedding-api.md#typed-async-calls-scheduling-and-native-waits).
Package distribution and broader async composition remain separate work. The
update scope is compatible code publication, not a state snapshot, migration or
Actor state-replacement framework; ordinary Serde value conversion remains available.
[Public-path binding](spec/embedding-api.md#installed-programs-and-public-paths)
is module-relative; generic declaration discovery for source updates still requires
separate executable evidence for typed calls, never runtime specialization.

## Document authority

- [Architecture](architecture.md): crate/data ownership and execution boundaries.
- [Specifications](README.md#language-and-execution-specifications): language,
  failure, host, artifact, debugger and backend behavior.
- [Roadmap](implementation-roadmap.md): pending scope, sequencing and open decisions.
- [Grammar](kagari.ebnf) and [syntax audit](syntax-coverage.md): syntax and parser coverage.
- [Measurements](performance-baseline.md): reproducible observations and their limits.
- [AGENTS.md](../AGENTS.md): engineering, structure, verification and commit rules.

The project is unpublished and in early development. Replace obsolete internal
models directly, keep required validation, and add compatibility commitments only
for an actual release/consumer or an explicit user requirement.
