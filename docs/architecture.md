# Kagari Architecture

Kagari compiles statically checked scripts for a Rust host. The compiler decides
which concrete code to emit. The host decides which services to install. Each
actor owns its mutable state, even when many actors share the same code.

## Compilation Pipeline

```text
documents + scopes -> syntax -> HIR -> Sema -> checked program
checked program -> specialization -> verified MIR -> Compact
independent producer or editor --------------------> Compact
.kbc + companions or .kapp -> decode and relocate -> Compact

Compact -> independent verification -> verified program
verified program + installed providers -> linked program -> VM or JIT
verified program -> offline AOT -> trusted image for separate admission
```

Source compilation emits Compact from verified MIR. Native code generation
starts from a projection of **verified Compact**, not source or compiler MIR.
Both engines preserve [evaluation and failure order](spec/execution.md#common-executable-contract):
evaluate operands once from left to right, commit writes at their specified
points and keep completed effects on failure. `Result` and `Option` are values,
not execution faults.

| Follow a question | Detailed owner |
| --- | --- |
| Which declaration does a call name? | [Syntax](architecture/syntax.md), [HIR and Sema walkthrough](architecture/hir-flow.md), [query and ID guide](architecture/hir.md) |
| Which instances must the compiler emit? | [Compiler](architecture/compiler.md) and [Compact verification](#compact-verification-boundary) |
| Where does a value live across a call? | [Runtime](architecture/runtime.md), [instruction walkthrough](architecture/runtime-reading-guide.md), [call path](architecture/runtime/calls.md) |
| Which implementation runs after an edit? | [Publication](architecture/runtime/reload.md) and [native execution](architecture/native.md) |
| What can a tool see or run? | [Source reflection](architecture/compile-time-reflection.md), [script testing](architecture/script-testing.md), [observation](spec/debugger.md) |

The [specifications](README.md) define behavior. The [roadmap](implementation-roadmap.md)
tracks open work; [measurements](performance-baseline.md) describe particular
workloads, not execution guarantees.

## Workspace Shape

### Crate responsibility target

The shared crates separate names, language meaning and execution. For example,
Sema can check the type of `Player.health` without a Rust object. Linking
requires the declared field and its access policy. Reading it also requires a
live receiver and an authorized loan on the calling actor.

| Owner | Responsibility |
| --- | --- |
| `kagari-base` | Identifiers, spans, declaration names, cancellation and common decoding mechanisms. No type or execution policy. |
| `kagari-types` | Immutable type expressions, semantic declaration headers, binders, substitution, language roles and numeric rules. Depends on Base, not Exec. |
| `kagari-exec` | Executable declarations, access, layouts, call and storage contracts, selected witnesses and shared verification machinery. Its `abi` module defines physical carriers, entry and helper conventions. |
| `kagari-package`, `kagari-source` | Resolve and capture packages; retain documents, revisions, scopes, literal decoding and diagnostic coordinates. |
| `kagari-syntax`, `kagari-hir`, `kagari-sema` | Recoverable syntax, structural lowering and namespaces, then resolution, inference and checked facts. No dependency on Exec or Runtime. |
| `kagari-compiler`, `kagari-mir` | Admit checked inputs, specialize and lower, verify and transform typed control flow, emit Compact. |
| `kagari-bytecode` | Editable executable records, wire formats, relocation, independent verification, inspection and native projection. |
| `kagari-codegen`, `kagari-codegen-cranelift`, `kagari-codegen-llvm` | Build a working graph from the projection, lower physical operations and produce Cranelift JIT/AOT or LLVM AOT target code. |
| `kagari-codegen-wasm` | Lower [Compact projections](architecture/native.md#wasm-scalar-lowering) to Core Wasm. The test-only `kagari-wasm-oracle` package compares execution with the VM. |
| `kagari-wasm-pack` | Project a verified package for memory32 and publish a [static bundle](spec/aot.md#portable-wasm-bundles) offline. |
| `kagari-wasm-aot` | Check the trusted manifest pin and both modules before creating the compiler-free Wasmtime Store. |
| `kagari-wasm-runtime` | Supply the compiler-free memory32 actor and fixed-frame helper exports for a Wasm Store. |
| `kagari-runtime` | Link verified products, publish updates, drive the VM and tasks, trace actor state and enforce Native and Host access. |
| `kagari-dap` | Frame DAP messages and map wire IDs to one Runtime debugger endpoint. Embedders select the actor and authorize source snapshots. |
| `kagari-image-data`, `kagari-core-image`, `kagari-stdlib` | Supply immutable bundled platform bytes, Core/Alloc image evidence and optional Std providers without coupling consumers to a compiler. |
| `kagari`, `kagari-derive` | SDK composition (provider selection, source sessions, preparation, linking, actor defaults, coordinated updates) and procedural macros for typed Host/record bindings. |
| `kagari-analyzer`, `kagari-format`, `kagari-lint`, `kagari-reflect` | Source tooling: LSP analysis and editing, syntax-only formatting, semantic linting and compile-time source reflection. |
| `kagari-cli`, `kagari-web` | Adapt these owners to command-line (`kg`) and browser/WASM inputs, execution and output. |
| `kagari-capi` | Adapt only the public SDK to the [C11 ABI](spec/embedding-api.md#synchronous-c11-embedding). Own foreign handle lifetimes, runtime admission, panic containment and actor-local root tables. |

A semantic and an executable function declaration share `FnSignatureCore`.
Only the latter carries implementation and receiver policy. A structural
[`Ty`](../crates/kagari-types/src/ty.rs) can describe a generic template;
recovery types cannot cross the checked handoff. Substitution preserves binder
scope but proves neither membership nor access. Conversely, a physical slot
cannot identify a nominal type, distinguish all applications or authorize a call.

[Bytecode](../crates/kagari-bytecode/Cargo.toml) and [Runtime](../crates/kagari-runtime/Cargo.toml)
have no production dependency on compiler MIR, source analysis or codegen.
The [backend interface](../crates/kagari-codegen/Cargo.toml) depends on shared
contracts, not Runtime or the frontend. The [SDK feature selection](spec/embedding-api.md#build-features-and-installation)
can therefore omit source compilation, load bytecode or select a backend
without changing the executable language.

### Simpler ownership and resource limits

Reuse a checked fact while its inputs and assumptions hold. When a transformation
changes them, recheck its output and affected consumers. For example, the verifier
can share instruction starts with the debug-map checker. It cannot decide whether
a Host proxy will still be live when an instruction runs. That check belongs at use.

Keep separate failures for malformed input, unavailable resources, cancellation,
missing authority and incompatible publication. A declined optional optimization
can leave a checked operation in place. Missing required evidence or failure to
allocate required state must stop the operation, not weaken it.

### Large project scalability

Bound the operation that can exhaust a resource. Many independent applications
are different from recursive specialization of one declaration. A short type
reference can expand into a large tree; a narrow call operand need only address
its actual relocated target. Check expansion, arithmetic, allocation and narrowing
where they occur, including after linking and when adding to an installation.
Release per-body scratch independently of retained results. See [Compact limits](spec/bytecode/encoding.md#limits-and-invalidation).

Package splits, worker counts and benchmark sizes are not validity criteria.
The [scale comparison](implementation-roadmap.md#large-project-roadmap) separates
single-package, split-source and explicit library builds. Running one large VM
product does not establish end-to-end build, deployment or live-update capacity.

## Definition identity ownership

Consider `rules::Point` in two applications. The spelling may use different
package aliases. Even if both resolve to the same declaration, neither a field
slot from one product nor an object from one actor can be used in the other.

| Question | Identity and owner |
| --- | --- |
| Which package? | A [family](spec/packages.md#package-identity) identifies name and acquisition origin. A selection fixes the dependency input. An alias is local to its importer. |
| Which module? | `ModuleIdentity` is an opaque package ID and ordered path segments. The package root has an empty path. A name does not create module prefixes or establish reachability. |
| Which declaration? | [`DefinitionId`](../crates/kagari-base/src/identity/definition.rs) extends a module root by kind, name and occurrence. Equal independently built chains denote equal names, not evidence that a declaration exists. |
| Where in source? | A HIR reference needs its exact source unit, revision, lowering, catalog and local owner. A structural fingerprint cannot relocate a span or index a new arena. |
| Which executable? | A concrete application identifies a target. Table ordinals and word PCs locate it only in their owning graph and body. A public path is a checked route to a declaration. |
| Which live object or call? | Linking establishes installation lineage. Actors adopt revisions. A frame retains a selected body; a heap handle also needs its actor and allocation generation. |

[`ModuleIdentity`](../crates/kagari-base/src/identity.rs) clones share immutable
`Arc` storage. Concatenated UTF-8 text and `u16` segment ends preserve boundaries:
`ab::c` differs from `a::bc`. Equality and order use the package and segment
values, not allocation addresses or the cached process-local hash. Construction
and extension admit at most **65,535 UTF-8 bytes** of segment text, excluding the
package and separators. The **64-segment** check belongs to source validation,
declaration-name construction and the [Serde codec](../crates/kagari-base/src/identity/codec.rs),
not the module constructor. Serde writes the package and a sequence of strings;
decoding checks UTF-8 and rebuilds the packed path. See the [boundary tests](../crates/kagari-base/src/identity/tests.rs).

### Executable identity

For source compilation, [`ConcreteFunctionIdentity`](../crates/kagari-exec/src/exec_types.rs)
distinguishes an authored declaration with ordered arguments from a generated
entry. An initializer identifies its static and is not an ordinary call target.
A generated entry's module root says where code is placed, not who authored it.

- Closures and async blocks identify the exact enclosing instance and non-trivia
  site. A resume body identifies its factory. An async block is already a Future
  body. A callable adapter also distinguishes receiver and applied interface.
  Thus the same site in `run<i32>` and `run<bool>` can require different code.
- A relocated local function retains its authored identity and its own arguments,
  not the enclosing default method's arguments. Relocation creates no declaration
  in the receiving module.
- An authored table belongs to its implementation. Generated bridges distinguish
  placement and receiver/view or tuple protocol and arity. Applications add
  ordered arguments; a wrapper identifies the exact member. Generated bridges
  cannot introduce candidates into source implementation search.

Independent [Compact keys](spec/bytecode/records.md#3-concrete-types) use resolved
owners, symbols and concrete arguments. They need no source site or history of
specialization. Verification checks actual body roles, creation edges and access.
A compiler key, a matching signature and a stable installed slot answer different
questions; none by itself grants authority.

### Canonical keys and stored records

[Canonical projections](../crates/kagari-exec/src/canonical.rs) are write-only
comparison or digest inputs. The producer orders fields and collections. Lengths
are little-endian `u64` (UTF-8 bytes for strings), variant indices `u32`, flags
and option tags `u8`. Scalar bits matter. This is not a file decoder.

- Compiler records using the [definition dictionary](../crates/kagari-base/src/identity/wire.rs)
  resolve file-local references to shared names. The dictionary declares nothing.
  Bind both members of a library pair even when their interface digest is unchanged.
- Postcard records such as private checked bodies and [KHST contracts](../crates/kagari/src/module/contract.rs)
  require exact consumption. The transfer digest checks bytes; the registration
  fingerprint describes checked declarations, not callbacks or authority.
- [Compact encoding](spec/bytecode/encoding.md) has its own grammar, local pools
  and relocations. The [artifact](../crates/kagari-bytecode/src/artifact.rs)
  fingerprints the resolved executable, excluding diagnostics, publication data
  and the envelope. Only a successful computation is cached for that immutable
  graph; cancellation or failure permits retry. Delivery bounds, attachment
  checks and the [patch predecessor](spec/bytecode/patches.md#predecessor-identity)
  remain independent.
- Exec defines the address-free [native manifest](../crates/kagari-exec/src/native_bundle.rs).
  The [KGAO codec](../crates/kagari-bytecode/src/native/bundle.rs) checks framing,
  ordered body rows and correspondence to verified functions. Deployment also
  checks build, target, Runtime and helper ABIs, cancellation and update modes,
  bytecode and image digests. Matching bytes do not make native code trusted.

## Source package inputs

`kagari-package` resolves a workspace and captures one complete `ProgramInputs`
closure per selected root. Lock publication is explicit. An engine captures its
source root at construction; sessions do not follow later working-directory
changes. Virtual identities need no filesystem. [Discovery](spec/module-loading.md#source-discovery-and-imports)
reads current inputs under the approved root. A clean parse with identical bytes
and options can supply an outline, but not a previous filesystem decision:
adding `child/mod.kgr` can make an unchanged `mod child;` ambiguous.

The source layer assembles project, bundled and selected provider documents into
one `SourceSnapshot` with one `PackageEnvironment`. Publishing a batch checks
ownership and collisions before replacing the old inputs. Reusing a document's
revision also requires the same logical owner, diagnostic origin and bytes.
Inline modules share a physical parse and line index, not their HIR arenas.
A failed refresh cannot supply a new compilation baseline. Execution never
acquires packages. See [package inputs](spec/packages.md#build-inputs-and-updates).

Disk replay retains the acquisition options and initial family location.
Captured replay reads the closure from checked provenance. Both route file
edits from physical module paths to the current snapshot's module bindings.
For example, after a multi-file edit allocates fresh file IDs, the next
replacement still resolves against the current snapshot. Display origins
remain available for diagnostics and origin-sensitive reuse.

The SDK builds editor bindings from the same prepared package environment.
The declaration profile commits the host-key projection, importer scopes,
Std selection and declaration bytes together. The analyzer resolves manifest
host keys at projection time so a profile-only refresh also updates imports.

### Source namespaces and import ownership

HIR's `NamespaceCatalog` maps exact source units to logical modules and owns
shared scope and import results. Lookup checks visibility at each component.
Aliases and re-exports preserve the canonical target and separate navigation
sites. An available dependency alias does not itself activate implementations.
Participation follows resolved references and module edges; uncalled bodies in
participating packages still require checking. The [handoff walkthrough](architecture/hir-flow.md)
separates discovery, namespace resolution, signature and body checking.

A constant belongs to its declaring module. Sema checks that owner's prerequisites,
including cycles, and projects a valid typed value to importers by declaration,
not by re-evaluating alias syntax. Changing `CODE` from `7` to `9` changes the
new consumer's answer even when its import is unchanged. A retained view still
answers `7` at its own source site. [Import reuse](architecture/hir.md#reusing-import-decisions-after-an-edit)
and [semantic reuse](architecture/hir.md#cross-view-reuse) have different inputs.

### Checked packages across roots

One immutable acquisition can supply several programs. The SDK [batch](../crates/kagari/src/engine/source/driver/incremental.rs)
counts outstanding uses of shared packages. A successful check can detach
[supplier facts](../crates/kagari-sema/src/db/supplier.rs) for later roots.
Failed requests and exact hits release their claims too. The last consumer
releases the batch's references; each root keeps its own catalog, checks
visibility and overlap, and closes its own concrete demands.

External [library units](spec/artifacts.md#checked-library-admission) are compiler
inputs, not executable companions. Read `.kmeta` and `.kimpl` together, check their
pairing, physical membership and grammar, and recheck the semantic projection
against current dependencies and providers. An admitted dependency or Host schema
must belong to this closure. A partial projection cannot certify the application.
One root can demand `pick<i32>` and another `pick<f64>` from the same supplier.

`PackageBuildSet` compares complete closures and reports affected and removed
roots. The host associates roots with installations and advances each baseline
after successful publication. There is no cross-program atomic reload or
implicit unload of a removed root.

### Local compiler sessions

[CLI reuse](spec/toolchain-tools.md#exact-build-reuse) and the opt-in [SDK package cache](spec/embedding-api.md#package-compilation-cache)
start with current discovery. Keep the store private to trusted local writers:
records can contain complete compressed source. Checksums detect damage but
do not authenticate writers. Missing or corrupt optional records permit
recomputation; unsafe paths and invalid ownership are errors.

The semantic input key includes package selections, aliases, text, module
membership, parser, constant and diagnostic settings, compiler contract and
callback-free provider declarations. Rust callback captures are not compiler
inputs. Physical origins can affect emitted locations even when they do not
change typing, so a delivery needs a stronger comparison.

| Reused result | Required evidence | What a hit cannot supply |
| --- | --- | --- |
| Resident query | Matching view or a permitted detached fact rebound to the current catalog and source maps. | Another view's local IDs, diagnostics eligibility or publication rights. |
| Checked function | Compiler and provider domain, definition, structural body and validated query answers or a wider workspace comparison. | A complete module verdict, executable application or retained MIR. |
| Clean root verdict | Matching environment, exact documents, ordered membership and participation. | Typed bodies, exports, executable bytes or an installation. |
| Delivery | Current selection, aliases, inputs, tooling origins, target, compiler, options and the exact root and ordered companion bytes. | A verification seal from another process, linked callbacks or a live update base. |

[Body replay](../crates/kagari-sema/src/typeck/check/body_memo.rs) prefers
resident results. For supported clean bodies it checks observed reads in first-read
order, including absence and complete candidate sets. An added constructor can
change a pattern binding even if the name is never read. The current resolver
must still choose accessible callees. A mismatch or missing fact means recheck;
trait and constant dependencies can require the wider key. Rebind all sites in
the current lowering before use.

The [session store](../crates/kagari-sema/src/db/persistence.rs) accepts up to two
prior generations per scope. Retention selects a bounded prefix in digest order,
not worker completion order. Skipping capture or evicting an entry cannot skip a
required check. CLI histories can follow packages across roots and output kinds;
the root owns the delivery. Writers compare the predecessor under the store lock.
CLI builds commit the delivery before refreshing histories. The SDK replaces its
package delivery and histories together. Neither a failed check nor a stale writer
can supersede a newer successful generation.

A change confined to ordinary function blocks in one package can allow checking
that dependency closure. Preserve its own aliases and preludes. A declaration or
participation change requires the original root. [Reusing executable bodies](../crates/kagari-compiler/src/source/reuse.rs)
additionally requires proof on **both** versions of every changed block that
demand cannot change. Reopen and verify the previous delivery first. The
[offline rewrite](../crates/kagari-bytecode/src/verify/rebuild.rs) fixes the
directory and incoming contracts, rebuilds affected pools in emission order,
relocates origins and rechecks all affected bodies. A new target, changed
instruction width or inconclusive proof requires normal assembly or a fresh build.

On an SDK cache hit the **source request**, not the artifact, retains startup
inputs and provider evidence. The first edit can recover checked state outside
the publication lock, even if the cache disappears. Install it only for that same
capture. [Disk polling](spec/embedding-api.md#source-updates) compares against
the last successful disk capture, not subsequent in-memory edits. Only a winning
package publication can refresh the restart delivery. Skip that reuse when
staging or realigned anonymous implementations can give the live revision
different identities from a fresh build. See the [incremental model](plans/incremental-compilation.md#what-ships-and-what-remains-a-target).

## From checked source to Compact

A recoverable `ProjectView` can answer tool queries on incomplete source.
Compilation requires a `CheckedProgram` for the error-free reachable closure.
[Compiler admission](architecture/hir.md#checked-handoff-and-registered-inputs)
matches its owners and references to the actual provider and update evidence.
Lowering consumes checked selections; it does not repeat inference.

### Program-owned instance scheduling

One [scheduler](../crates/kagari-compiler/src/source/program/scheduler.rs) owns
module planners for the compilation. It deduplicates concrete requests and follows
uses in completed bodies, constructions, nested witnesses and Native adapters.
A consumer's copy of a table cannot discharge a supplier's obligation. Parallel
work publishes in deterministic order. A recursive growth guard follows the active
declaration after deduplication, not unrelated applications.

Freeze body identities, lexical associations, layouts and initializer commitments
before optimization. A pass may remove an operation but cannot erase an obligation
of a retained caller or reopen discovery. Only normally completing paths supply
join values; divergence can remove later operand demands. See [demand and freeze](architecture/compiler.md#demand-and-freeze)
and [worker boundaries](plans/incremental-compilation.md#parallel-execution).

### Bounded flow, debug availability and MIR deletion

[MIR edges](architecture/compiler.md#ssa-edges-and-observable-effects) carry
simultaneous arguments by successor ordinal, even for two branches to the same
block. Logical temporaries are not physical slots. Deletion compacts instructions,
scopes and origins together. Verify the original graph before transforming it and
reverify changed bodies. Cancellation discards unpublished work.

Compact uses the emitted words and final PCs. Validate instruction structure
even in unreachable regions. Compute initialized inputs and staged call windows
to a fixed point over reachable paths, including loops without exits. A failed
write cannot initialize a slot. Execution liveness and optional lexical visibility
are separate: [watches](spec/debugger.md#variable-inspection) can add retention
at an await, never replace required roots. Release source builds omit local
watches but preserve fault and call origins. Retaining text cannot restore them.

## Compact verification boundary

**Compact is an independent executable language.** Accept a program that meets
its contract regardless of producer, source expressibility or behavior before
editing. The final operations define what it does. Specify record, instruction,
encoding and rejection changes in the [bytecode specification](spec/bytecode.md)
first. For each rejection identify the [rule](spec/bytecode.md#verification-requirements),
the affected record or PC, the concrete safety invariant and its consumer.

| Boundary | What must be established |
| --- | --- |
| Source | Sema owns inference, coherence, trait selection, associated-type reduction and source legality. Lower these decisions to concrete contracts. No downstream replay of source predicates or compiler history. |
| File and graph | Bound framing, decompression, dictionary expansion and relocation. Resolve actual suppliers. A decoded or edited graph is not verified. |
| Executable | Check the complete initial graph: owners, access, layouts, roles, exact operands, banks, control flow, calls, returns and suspension. Derive flow, root requirements and continuations from the final program. |
| Installation and execution | Authorize actual providers, storage and helpers. Establish safety statically or keep the dynamic check: bounds, tags, liveness, loans, generations, resources and cancellation still matter. |
| Publication | Check compatibility with the exact installed base and retained commitments. A valid fresh program can be an invalid successor. |
| Tools and distribution | Check requested diagnostics, reflection, attachments and provenance separately. None grants execution rights or authenticates a publisher. |

For example, an instrumenter can insert a counter or redirect a call. Verify
its new operands, branch targets, access, signature and roots. Resolve interface
slots in the **edited** graph. Relocate affected optional locations or discard
them. Do not require equivalence to the old call. A defined trap is a legal
outcome; verification proves neither termination nor business correctness.

The [verifier](../crates/kagari-bytecode/src/verify.rs) supplies immutable
`VerifiedCompactProgram` facts to linking and projection. Extracting editable
records does not preserve the proof. Never trust a producer-supplied root map,
unchecked hint, machine address, physical register assignment or permission to
omit a check. Apply the same rules to [independent writers and rewrites](spec/bytecode/conformance.md).

For fresh CLI exports, the verified product owns encoding through binding of
its one-shot private record. Validate delivery kind, root ownership, ordered
suppliers, representation bounds and diagnostic preservation before binding
the actual bytes. Never accept caller bytes on this path. A round trip checks
the entire resolved graph, including floating-point bits and optional records;
a different graph requires full verification and cannot seed the record.
Independent inputs, including prior-process hits, always require full verification. [Patch verification](spec/bytecode/patches.md#incremental-verification)
checks changes and affected dependencies against an already admitted base.

Always validate section framing. With valid framing, [optional content](spec/bytecode/encoding.md#optional-sections)
can be unusable without invalidating execution. Discard invalid evidence as the
section requires. A missing or unusable reload contract leaves an execution-only
product; refuse it if patchability was required. Source text cannot repair that
contract. [Retained source](spec/artifacts.md#retained-source-packages) must match
the document table and executable. It supplies diagnostic text, not a compilation
context or permission to read files. Cancellation aborts verification.

## Modular delivery

Source checking sees the configured libraries. Executable demand determines
which owners, layouts and instances must ship. Even a type used only in an
exported signature can require its definition. The compiler closes demand before
partitioning records by package; loading never specializes missing code.

- A root `.kbc` uses the exact companions from that build. A companion alone is
  not a program. This route supports custom installed services.
- A `.kapp` contains all business packages and an entry. It accepts no extra
  companions or custom services. Both forms still need their declared platform.
- A [patch](spec/bytecode/patches.md) resolves against one installed directory,
  not a filesystem search or another initial-load archive.

[`kagari-image-data`](../crates/kagari-image-data/src/lib.rs) makes selected
immutable platform bytes available without Runtime or a compiler. [Platform approval](../crates/kagari-bytecode/src/wire/archive/approval.rs)
compares record bytes **and resolved dependencies**, including cycles. Changing
a constant behind an unchanged operand can disqualify a caller. A writer can
supply it locally; a reader cannot accept an unapproved platform reference.
Available bytes do not install services. See [artifact contracts](spec/artifacts.md).

### Offline bytecode inspection

[`kg inspect`](spec/toolchain-tools.md#kbc-disassembly) uses Bytecode's
[disassembler](../crates/kagari-bytecode/src/disassembly.rs) without an engine
or callbacks. It verifies the complete graph before selecting one function.
An `@` index belongs to that graph; PCs count words within a body. The CLI owns
I/O and reporting. This is neither a raw malformed-file viewer nor a decompiler.

## Language contracts and native implementations

[Core and Alloc](../library/core/) own the foundation declarations and Script
bodies. [Std](../library/std/) supplies optional modules, collections and prelude.
A re-export retains the original declaration. A **Native declaration** names a
Rust implementation; **native code generation** compiles executable Script code.
Neither mechanism implies the other.

### Unified library registration

Source sessions see authored documents and callback-free provider contracts.
Editor exports supply text, not implementations. [Bundled images](spec/standard-declarations.md#core-image-and-bindings)
pair verified code with exact selector maps. `kagari-core-image` supplies Core
and Alloc evidence. Runtime binds their adapters. `kagari-stdlib` supplies
selected Std bindings. The [offline bootstrap](../crates/kagari/src/engine/bundled_image/compact.rs)
imports the selected owners and emits an empty `main`. Concrete Script
iterator bodies follow ordinary application demand. Source anchors,
image correspondence and installation are independently checked.

Application [registration](native-registration.md) also separates declaration
from authority. `HostPackage` seals Rust callbacks, storage, schemas and fields.
Ordinary Native providers must be [closed at definition](spec/standard-declarations.md#closed-provider-declarations),
not merely called once with concrete types. Generic Script can call a closed
helper. Reserved foundation operations require their own exact evidence.

[Linking](../crates/kagari-runtime/src/code/native.rs) matches importer, applied
identity, ordered callable dependencies, result, storage, effects and access.
Prepared adapters belong to that installation. They do not select overloads by
live Rust type or authorize a second application. Arguments, result carriers,
roots and loans still require validation at the call boundary.

### Core trait inventory

The [foundation inventory](spec/builtins.md#foundation-trait-inventory) defines
language roles. Sema checks canonical declarations and signatures, not spellings.
[Derived implementations](spec/traits.md#derived-implementations) participate in
ordinary selection. In a derived comparison, read each pair just before its
callback: comparing the first field can mutate the second through an alias.
Neither a primitive operation nor a generated bridge may bypass the selection.

### Numeric scalar library ownership

`kagari-types` owns numeric meaning. Lowering preserves the checked width and
[overflow policy](spec/value-semantics.md#explicit-integer-arithmetic). `core::num`
owns scalar methods; optional `std::math::FloatMath` adds extended math. Runtime
binds exact carriers and [executes scalar operations](architecture/runtime/scalar-execution.md),
not method names. A `char` is not an integer carrier. Narrow lengths or indices
to host storage positions only after checking the range.

### Library identities and representation boundaries

Arrays have fixed length and are fully initialized when exposed. Alloc's
`Buffer<T>` can have vacancies. Runtime checks storage, bounds, tracing,
barriers and guard cleanup. Script owns logical membership, growth, cursor
revisions and hash policy. A cursor follows its collection, not a pointer into a
replaced backing. Readonly views are shallow. [Stored key protocols](spec/collection-access.md#stored-key-protocols-across-reload)
use current callbacks; publication does not rehash existing tables.

For [indexed writes](spec/value-semantics.md#protocol-subscripts), Sema selects
the matching getter and setter contracts. Lowering evaluates the root, keys and
right-hand side once in the specified order. A whole replacement skips the final
getter. No borrowed slot address survives a callback in the right-hand side.

### Value struct layout and execution

A [value struct](spec/value-semantics.md#value-struct-snapshots) is a shallow
snapshot, not a shared object with readonly fields. Replacing `marker.position`
changes what aliases of `marker` read, not an earlier position snapshot. Nested
references still point to the same objects. Sema checks containment; Compact
checks the final nominal applications and immutable field graph.

Exec separates [storage](../crates/kagari-exec/src/layout/storage/product.rs)
from [transport](../crates/kagari-exec/src/layout/transport.rs). An array element
can be inline even when a call uses a managed carrier. Compatible small products
can travel as word groups. Neither representation grants identity or removes
tracing, materialization at escape, or the checked commit of a replacement.

### Range construction and iteration

`lo()..=hi()` evaluates endpoints in order and constructs an ordinary Core
value struct. [HIR](architecture/hir.md#range-expression-facts) retains the form;
Sema selects the nominal type and fields. `RangeFull` has no dummy argument.
For a `for` loop, Sema records the selected protocol and item type. After
concrete substitution, [MIR lowering](../crates/kagari-compiler/src/source/lower/expr/control/ranges.rs)
checks the final iterable type and matching item against the
[integer traversal rule](spec/builtins.md#range-values-and-bounds).
It evaluates the complete iterable once, then reads the checked `start` and
`end` fields. A scalar block parameter carries the current value. The loop
pattern gets a fresh binding on each visit, so captures keep their own items
and the counter needs no debugger name. Both fallthrough and `continue` reach
the step outside that binding's scope. An inclusive step tests equality
before adding one, so an included maximum has no successor computation.

An erased receiver or an explicit cursor uses the ordinary protocol.
Compact checks [final operands](spec/bytecode/instructions.md#ranges) and
[Runtime](architecture/runtime.md#integer-range-execution) executes the
resulting control flow.

### Interface dispatch

Sema selects a [compatible applied interface](spec/traits.md#interface-compatibility-rules)
as a whole, including inherited members and associated outputs. A method-local
generic keeps the trait static-only. Construction needs the exact receiver and
view even for a methodless trait. Lowering specializes selected witnesses and
parent applications. An inventory entry alone proves no conversion.

[Compact dispatch](spec/bytecode.md#interface-dispatch) checks accessible views,
receiver, ordered slots, ancestor edges, targets and adapters. An upcast preserves
the underlying receiver. At execution a box supplies the checked application;
the instruction selects a view and slot. Even a [known method](../crates/kagari-runtime/src/code/interfaces.rs)
requires the proved site and application. The slot selects current code, not a
frozen address. No runtime implementation search or inference is involved.

## Embedding API

An immutable [Engine](spec/embedding-api.md) shares sealed providers and actor
defaults. Independent `SourceSession`s own source environments. Linking creates
one SDK `Program` whose clones share publication history. A source-backed
program can retain edit inputs. A binary installation needs none.
`actor()` follows compatible publications. `fixed_actor()` pins the image
current at creation. Each actor starts with its own state.

Binding follows the verified [public namespace](spec/embedding-api.md#installed-programs-and-public-paths)
one component at a time. A discoverable generic declaration need not have a
callable application. `bind` and `bind_async` require the actual target and
compatible carriers. Neither falls back to a private name or the separate entry
used by `run_entry` and `start_entry`. Typed bindings can serve sibling actors
of the same installation. Rooted objects and Host capabilities cannot.

### Host data interaction models

Choose by lifetime and where a write takes effect. The [registration API](spec/embedding-api.md#ownership-models)
distinguishes Value, Native and Host. Shared is an immutable Native ownership
pattern. Root and Borrow describe access, not new declaration kinds.

| Model | Owner and observable effect |
| --- | --- |
| **Value** | The recipient owns converted scalars, text, records or collections. Editing a copy leaves the source unchanged; explicit root fields still refer to their original objects. |
| **[Actor data](spec/embedding-api.md#actor-data)** | A live Runtime owns Rust state outside the GC. Synchronous callbacks borrow it by type. Compatible updates preserve it. |
| **Native** | The actor manages a [registered Rust payload](spec/host-interop.md#native-payload-accounting). Trace retained edges. An exclusive edit changes the same object for all aliases. |
| **Shared** | A [Rust snapshot](spec/embedding-api.md#rust-snapshot-ownership) can share immutable storage across actors. A projected child retains its owner. Changes require a new snapshot. |
| **Host** | A [checked proxy](spec/host-interop.md#external-host-access-and-scope) accesses external Rust state. A scoped capability expires on exit; a durable one remains revocable even when rooted. |
| **Root** | A lease keeps an actor-local value alive across calls and GC. It neither freezes the value nor transfers ownership or access rights. |
| **Borrow** | A synchronous view of text, a payload or a [fixed numeric array](spec/embedding-api.md#fixed-numeric-array-loans) ends before collection, reentry or suspension. Shared readers may coexist; a writer requires exclusivity. |

The conversion layer carries the derived `RecordKind` through registration,
binding and decoding. An ordinary and a value struct share the same
definition kind. The exact admitted layout distinguishes them. For Product
arrays the decoder captures all logical scalar words before invoking a
visitor, then materializes one managed child at a time. Empty products
still have one visit per element.

The inferred synchronous Host adapter groups validated handles by store
slot, splits the slot slice at distinct entries and guards each reservation.
Shared requests reuse one read projection. A scoped payload is projected
at most once. Managed argument views borrow a separate heap window, and
the closure cannot reenter while either window is live.

For scalar snapshot fields the linker resolves a payload tag from the
current installation. The VM checks that tag and Rust type before running
a typed selector on the live receiver. Only direct scalar and unit results
can bypass call handoff. Reentry errors and adapted results keep the
ordinary return path.

Immutable `HostBindings` indexes verified SDK registrations by Rust `TypeId`
within the installation. Compatible revisions share that index. Explicit
low-level schemas can reuse a payload type and do not populate it. The actor
store, not a rooted proxy or a completed Future, owns revocable authority.
SDK result conversion rechecks the live capability on each read.

Synchronous `func` injection borrows the cancellation token and actor data
from independent execution fields, not argument banks. Host reservations
and array alias checks precede the actor-data downcast. Native receiver
methods stage owned arguments before resolving the rooted payload again;
the exclusive heap window exposes only the edge-free payload and checked
string views. Both paths release loans before converting results.

Collection views erase the storage layout. The [custom source wrappers](spec/embedding-api.md#custom-snapshot-collections)
select the existing list, map or set adapter by associated types. Nested
projections register the outer view before its element views. The SDK
deduplicates each concrete view carrier within its module. Only the
Runtime supplies the projection and payload implementations. Each selected
child retains the original allocation independently.
See the [projection measurements](performance/host-interop.md) for the
scalar path and the decision to keep one list representation.

A renderer can keep an array rooted between ticks and borrow its pixels while
Script is stopped. To keep the old frame while Script draws the next, take an
owned copy. Persistent [exchange channels](spec/host-interop.md#bulk-exchange-scope)
belong to host code. Detached completions cannot extend a borrow.

[Host field writes](spec/host-interop.md#host-field-reads-and-writes) prepare an
owned action, check cancellation as applicable and revalidate the receiver before
committing under unique access. Commit cannot reenter or fail. A failed preparation
releases reservations; earlier effects survive. Reflection and generated bindings
use the same declared rights and cannot expose unrestricted Rust references.

## Runtime Model

Each [Runtime](architecture/runtime.md) is one actor with one exclusive driver.
It is `Send`, not `Sync`: move it between workers outside active calls, loans
and borrowed views. It owns its adopted code view, static cells, heap, roots,
Host capabilities and pending work. A cross-thread wake or root release does
not authorize another thread to run Script or touch the heap.

The nonmoving [collector](spec/runtime.md#gc-heap) traces active and parked
frames, staged inputs, intermediate results, statics, managed payload edges and
explicit roots. Rust object graphs are not scanned. Publish required roots and
end conflicting loans before managed allocation or backing growth. Calls, loops,
returns and reference copies do not themselves trigger GC. Adoption separately
checks accumulated literal backing. Live text can outlast its defining code.

### User-facing resource settings

[`RuntimeLimits`](../crates/kagari-runtime/src/vm.rs) bounds committed VM stack
storage (`max_stack_bytes`, default 8 MiB) and managed heap storage
(`max_heap_bytes`, default `usize::MAX`). Live and fixed actors inherit
engine defaults unless created with explicit limits. Reentry shares execution
storage. [Machine stack and reentry checks](spec/security.md#execution-control),
Host conversion limits and source settings are separate. These are not RSS,
wall-clock or instruction limits.

Automatic [execution cancellation](spec/execution.md#opt-in-execution-cancellation)
is a default-off Cargo feature shared through Exec. When enabled, Script calls
and taken backward transfers cooperate; Native loops that can run indefinitely
must cooperate too. A blocked callback cannot be preempted. Explicit tokens,
queued and waiting retirement, and terminal arbitration have their own checks.
Observed termination stays sticky across reentry. Cleanup releases the admitted
frame suffix, loans and roots without undoing completed effects.

### Owned interpreter activation

Calling an async function evaluates its arguments and creates a cold Future.
The first await or successful admission claims it once. `create_future` does
not queue it; `scope.spawn` accepts the evaluated Future, not a factory.
Rejection leaves a cold input unclaimed. `submit` combines creation and admission;
`start_entry` queues the entry itself. Admission does not run the queued body.
See [scope ownership](spec/embedding-api.md#host-task-scopes).

The [driver](spec/execution.md#owned-interpreter-driving) drains ready work in
FIFO order. Calls, loops and ready awaits do not yield. Only an unfinished await
parks a running chain. [Capture](../crates/kagari-runtime/src/vm/parking.rs)
protects the pending operand, live locals and exact code leases and rechecks
reachable mutable state. No synchronous loan or prepared write can cross the
wait. A wake requests attention; the owning driver initializes the destination
once on success and continues without replaying the await. Synchronous reentry
protects the outer frames and cannot suspend.

### Baseline Cranelift native execution

[Cranelift JIT](spec/jit.md) and [offline AOT](spec/aot.md) share the verified
projection. Codegen reconstructs definitions and joins from reusable slots.
JIT can use current installation facts; offline code cannot embed process-local
addresses. Cranelift produces reloadable AOT and LLVM a static subset. Both
require separate trusted deployment and admission. See [native execution](architecture/native.md).

Runtime checks eligibility, bindings, capacity and machine headroom before entry.
An optional miss keeps the original evaluated arguments and call PC. A required
entry cannot silently fall back. Stop the active segment and publish live roots
before exposure; renew borrowed addresses after transfer. Never restart a body
after effects. Unobserved JIT drives can use eligible synchronous entries.
Observed drives and AOT scheduling use the interpreter. No native stack survives
suspension.

## Live installations and publication

A live actor adopts one committed revision at outer entry or drive.
Synchronous reentry keeps that selection. A fixed actor keeps the image
captured at creation. Publication need not wait for every actor to be idle.

- Ordinary calls, including named handles, recursive calls, interface slots and
  calls from Rust callbacks, select the current implementation of the checked
  declaration and application in the adopted view.
- Created closures and Futures, admitted frames and queued invocations retain
  their exact body, provider and type environment. A [selection](../crates/kagari-runtime/src/code/selection.rs)
  keeps required lexical children available. A v1 Future resumed under v2 still
  runs its v1 body, but its ordinary `price()` calls v2. Type and layout evidence
  can have a different lifetime from the call itself.

### Scope of compatible updates

[Activation](spec/module-activation.md#incremental-publication-contract) fixes
infrastructure, package graph, entry, arithmetic policy and provider authority.
Replace ordinary Script bodies in stable slots or append compatible definitions
inside existing modules. Preserve public paths, private applications, layouts,
access, relationships, associated outputs and static commitments. An omitted
binding survives. A new application of a fixed generic is distinct from replacing
its definition. Incompatible changes need a new installation, not heap migration.

### Incremental hot reload

The SDK pins the committed source capture and Runtime base before preparing an
edit. The compiler seeds affected applications from installed demands, including
ones no longer called by new source. An independent patch instead supplies the
portable predecessor; the host supplies writable owners. The [watch producer](spec/toolchain-tools.md#watching-a-package)
keeps its own checked baseline and directory, not a live actor or Rust callbacks.

Prepare, verify and link outside the commit lock. Share unchanged directories
and check changed dependencies, including native assumptions. At [commit](architecture/runtime/reload.md)
recheck the exact live base and cancellation. Publish the complete successor
and coordinate the replay change without running Script, initializers or Host
callbacks. A source commit advances checked replay state; an independent patch
clears it, even if source is attached. Two drafts can share a predecessor; only
one can win. A stale or failed draft leaves the winning code and replay state
intact. A [background JIT result](architecture/runtime.md#background-compilation-and-activation-snapshots)
must still match its selected definitions before publication. An actor can reuse
its native entry index and bindings only for the matching installation view and
worker generation.

### Persistent module state

A static has an immutable contract, a per-generation binding and an actor-local
cell. Module and function-local statics share this model. Adoption reserves new
cells before changing the actor's view. Existing ready values and failures persist.
An unread cell keeps its introducing initializer recipe; its ordinary calls still
select current helpers. Neither import nor inspection initializes it.

First access enters the recipe through ordinary frame admission. Protect the
result until checked publication. Recursive failure cannot be swallowed to
publish success. Resume only the access, not earlier index or right-hand-side
effects. See [static activation](spec/module-activation.md#lazy-static-activation)
and [failure semantics](spec/failure-semantics.md#static-initialization-failures).

### Temporary scripts on an actor

Current linking does **not** attach an independent program to an existing
actor. The [public-contract proposal](spec/bytecode.md#references-to-an-installed-program)
would need an explicit target installation, checked public applications, separate
statics and publication histories, and retention for escaped work. It differs
from the [transient script proposal](plans/proposals/transient-scripts.md). Neither is a
privileged execution mode or a way to roll back completed writes.

## Source tools

[Formatting](architecture/syntax.md#formatting) uses syntax, not dependency
checking. `kagari-lint` can request eligible facts from a partially erroneous
view. Lint configuration does not change compiler inputs. [Compile-time reflection](architecture/compile-time-reflection.md)
can inspect private declarations and request signatures; generated files still
undergo ordinary checking. [Runtime access](spec/reflection.md#access-control)
requires declared metadata, a valid actor root and the actual member rights.

[`kg test` and the SDK](architecture/script-testing.md) share Sema's inventory
for a Test root with Normal dependencies. Listing stops after checking. Preparation
adds ordinary adapters in the defining modules, verifies and links the complete
root and binds its cases. No caller chooses arbitrary private IDs. Each invocation
gets a fresh actor, not fresh external services. A trap cannot roll back Rust
side effects. The suite is not an export or reload baseline.

### Language server foundation

`kagari-analyzer` builds [editor indexes](architecture/hir.md#editor-query-views-and-indexes)
on demand over immutable views. The LSP main loop owns physical inputs, overlays,
context versions and publication. A shared file can have different bindings in
two roots. Workers return observations, not live file IDs. Reject stale results
against the owning context, request and document revision. A diagnostic clear
is not proof of a clean project. See the [editing and replay guide](architecture/lsp.md).

### Debugger and Tooling

[`Runtime::drive_observed`](../crates/kagari-runtime/src/api/runtime/debug.rs)
exposes borrowed pre-instruction points. A step match does not stop execution.
Between drives, `parked_location` and `watch_parked` inspect a real suspended
chain in its selected image, not the latest source. This observer is independent
of [interactive control](spec/debugger.md#actor-control). An opt-in actor lends
its controller to each execution. One specialized interpreter loop separates
ordinary dispatch from instrumented dispatch before native selection. Stops
retain the original thread and frame banks; the transport exchanges bounded,
owned messages with the actor, never VM or Host storage. The [adapter](../crates/kagari-dap/src/lib.rs)
keeps protocol state and wire IDs outside Runtime.

`interpret::<false>` has no debugger checks in the opcode loop. Listening
selects `interpret::<true>` for the whole activation tree, including private
branches and Host reentry, without changing shared native dispatch. A separate
activation stack travels with suspended tasks; the 24-byte `CallFrame` has no
debugger state. Cancellation wakes the stop's condition variable directly.
The actor validates stop-local paths and commits edits under the control lock;
allocating or calling an authorized Host getter happens outside that lock.
[Parked inspection](../crates/kagari-runtime/src/vm/inspect/threads.rs) polls
through the active execution and reacquires saved storage after collection.

The [SDK catalog](../crates/kagari/src/program/debug.rs) joins exact body IDs
and word PCs to validated source spans. Publication stores text, not code.
Only adoption updates the active paths. A selected retained body can register
its own locations without replacing them. Weak unit liveness controls retirement
of anchors; bounded text history can outlive executable storage. The actor
binds logical rules for the selected body while preserving hit counts. See
[debugger measurements](performance/debugger.md) for dispatch and stop costs.

### Browser hosting

[`kagari-web`](../crates/kagari-web/README.md) runs the compiler and interpreter
on WebAssembly. Its default `source`
feature accepts virtual sources. The artifact-only build needs no frontend.
A Worker owns the actor and rooted conversions. Messages carry bounded data,
not heap handles. A busy Worker cannot process its own cancellation message.
Playground Stop/Reset replaces the Worker without guaranteeing cleanup, rollback
or delivery of queued output.

The opt-in [browser producer](../crates/kagari-web/src/wasm.rs) compiles
verified supplied bodies before their seals are consumed. A publication
shares immutable modules and weak code-unit leases. Each actor owns a
[separate dispatch table](../crates/kagari-web/src/dispatch.js) with a
free list indexed independently of Rust's indirect table. The key is
the defining image and local body. An added ordinary body at local 2 in
a patch therefore cannot take an older closure's slot 2. Staging exposes
an entire set of rows in one synchronous operation. Runtime selects only
adopted definitions. A fresh fork links the active directory of its initial
revision, excluding slots retained only by other actors. Dead rows are
cleared before reuse at turn boundaries.
