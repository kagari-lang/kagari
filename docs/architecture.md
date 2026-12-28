# Kagari Architecture

This document describes current ownership and execution boundaries. Language
behavior is defined in [the specifications](README.md#language-and-execution-specifications).
[The roadmap](implementation-roadmap.md) owns pending work; proposals below are
explicitly marked and do not describe implemented behavior.

For source-level data structures and ID lookup, start with the
[HIR reading guide](architecture/hir.md).
The [Runtime architecture](architecture/runtime.md) maps the linked program
and actor-local values. Each actor owns one [nonmoving collector](gc-implementation-design.md#target-and-evidence)
that interleaves young collection with incremental marking and sweeping
of old objects. The [call walkthrough](architecture/runtime/calls.md)
and [publication](architecture/runtime/reload.md) show how exact admitted bodies
retain their code while ordinary calls select current implementations.

## Architectural Principles

- Kagari is a statically typed, GC-backed language for Rust-hosted applications.
- Recoverable syntax/HIR supports incomplete source and tooling. Only checked
  facts enter executable lowering; backends do not resolve syntax or traits.
- Verified MIR feeds Compact emission. Native entry compilation consumes an
  independently checked Compact projection.
- [Compact is an independent executable language](#compact-verification-boundary).
  Execution safety is the sole purpose of bytecode verification. Source
  semantics have one owner. This constraint applies to every new feature.
- Rust host state and the script heap have separate ownership and access rules.
  See the [seven Host data interaction models](#host-data-interaction-models).
- Ordinary calls select current implementations within a live installation;
  created closures/Futures and admitted frames/queues retain exact computation bodies.
  Shared program publication serializes an atomic metadata change. See
  [live installations and publication](#live-installations-and-publication).
- Left-to-right once-only evaluation, the script arithmetic policy, trap order, completed
  effects and cleanup are preserved across interpreter and native execution.
- Installed interfaces determine available APIs. There is no generic permission
  matrix or execution charging.
- [Opt-in execution cancellation](spec/execution.md#opt-in-execution-cancellation)
  targets runaway execution, not latency inside finite operations. Tokens,
  lifecycle retirement, VM-byte and Native-stack protection remain independent.
- Check [GC pressure](spec/execution.md#allocation-driven-collection) with
  complete roots before managed allocation or backing growth. Image adoption
  checks literal growth separately. Loop edges, calls, returns and copies
  of existing references do not trigger GC by themselves. Low-level
  allocation and root registration never collect.

## Simpler ownership and resource limits

**Design rule.** Each contract has one owner. A consumer should reference
the checked definition or derive the facts it needs from the current input.
Retain a second representation only for a specific consumer with a defined
lifetime. Keep independently editable inputs verifiable without compiler
history. Changing an input invalidates the decisions that depend on it.

For example, [decoding](../crates/kagari-bytecode/src/wire/decode.rs)
reads struct and enum operands as shared type handles. The
[catalog](../crates/kagari-bytecode/src/catalog/definitions.rs) checks operand
kinds and uniqueness. The [layout index](../crates/kagari-bytecode/src/catalog/graph.rs)
resolves each type to its checked definition. Unknown types, wrong kinds,
duplicate operands and unauthorized uses still fail.

| Boundary | Retained responsibility |
| --- | --- |
| Source and MIR | Check language rules and the actual IR consumed by each pass. Preserve concrete dependencies lost to optimization. Ordinary bodies need no parallel instruction transcript. |
| Compact | Verify the final program regardless of producer. Derive control flow, initialized slots, roots and call facts. Reuse those results for optional tools where valid. |
| Installation and publication | Check actual provider authority, linked capacity and publication compatibility. Share unchanged definitions. Retain selected code and static recipes for their actual lifetimes. |
| Resource owners | Check representation and allocation before growth. Bound recursion, expansion and algorithms whose cost can exceed the input size. Keep actor stack, heap, Native stack, Host conversion and cancellation at their existing owners. |

Do not impose one policy hierarchy across these domains. For example,
a short dictionary reference can expand into a large owned signature.
Account for the data that [decoding](../crates/kagari-bytecode/src/wire/io.rs)
actually expands. A declined optional optimization leaves a valid
execution path where permitted. Failure of a required check blocks the
operation. Performance targets guide measurement and never determine
executable validity.

The [implementation plan](native-execution-architecture-design.md#na05-resource-limits-and-large-programs)
covers other resource owners. [Patch verification](spec/bytecode/patches.md#incremental-verification)
uses the same operation-specific protections as initial admission.

## Large project scalability

An ordinary program can grow by
adding independent definitions. Its size alone should never exhaust a
fixed allowance shared by all unrelated functions. Apply hard bounds to
the field or operation that requires them. Check actual representation,
available storage and explicit Host limits before committing growth.
Keep the same rules for direct compilation, independent bytecode, linked
packages, applications and live additions.

For example, 50,000 functions averaging 40 Compact words occupy 2,000,000
words. [F7](spec/bytecode/encoding.md#limits-and-invalidation) imposes
no graph-wide word quota. Each function and its call targets must fit
their representations and pass execution, resource and binding checks.
Verify each body and release its scratch. Retain
only the facts required by later consumers. Changing the package split
must preserve the outcome for the same resolved graph and Host policy.

| Owner | Scalability rule |
| --- | --- |
| Source and compiler | Index definitions and deduplicate concrete instances. Bound recursive growth along an instantiation chain. Many independent applications remain valid. |
| MIR and verifier | Separate live scratch, retained results and work caused by expansion. Use bounded worklists and checked storage. Avoid reserving every function's worst case at once. |
| Codec and linker | Validate lengths against framing, remaining input and representable destinations. Bound decompression and reference expansion before materialization. Share definitions across packages. |
| Runtime and backends | Check actual slot and operand ranges before narrowing. Keep actor and Native protections. Isolate optional compilation failure to its affected work. Reuse stable slots for replacements. |

**Reusing validation results.** Identify the failure a check prevents,
which owner already established the fact and what could have invalidated
it. Reuse the result while the input, authority and relevant state remain
unchanged. Recheck only the facts affected by a transformation, an
independent input or a change to shared state.

For example, an instruction's position stays fixed while the verifier
checks control flow and debug ranges. Both consumers can share the
position map while enforcing their own rules. By contrast, two valid
updates can start from the same installation. Once one commits, the
other must fail the [base comparison](../crates/kagari-runtime/src/vm/publication.rs)
under the publication lock. Repeating bytecode verification could never
detect that change.

The [P2b-S scale plan](native-execution-architecture-design.md#large-project-acceptance)
owns cross-layer validation. Its [audit](native-execution-architecture-design.md#p2b-s-post-implementation-audit)
records single-body regressions, repairs and retained expansion bounds.
Scale measurements are acceptance evidence, never runtime quotas.

## Compact verification boundary

**Architectural rule, effective immediately.** Accept a well-formed program
that meets the Compact execution contract regardless of who produced it,
whether Kagari source could express it, or how it behaved before editing.
The final instructions and their executable contracts define the program.
Handwritten input, another compiler, an instrumenter and the Kagari compiler
all use the same verification path. No producer can grant itself trust.
The [Compact specification](spec/bytecode.md) owns the executable model,
ISA, validation and wire rules. Changes start there. The
[acceptance plan](native-execution-architecture-design.md#na05-c-p2b-v-compact-verification)
tracks implementation checks and measurement against the previous model.

A fresh export is reopened with its actual suppliers. After framing,
decoding and linking, exact equality to the immutable verified program
carries its proof across serialization. Compare the whole graph including
floating-point bits and optional metadata. If any field differs, verify
the linked program in full. This establishes executable validity, not
equivalence of two different graphs. Independent inputs, including hits
from a previous process, always undergo full verification. Source
attachments remain a separate opt-in.

A verified program can be exported without computing a canonical
executable fingerprint. The [artifact](../crates/kagari-bytecode/src/artifact.rs)
computes that key on demand for attachments, paired images and
inspection. It retains only a successful result for the immutable
program. Cancellation and representation failures leave the operation
retryable. Actual delivery encoding always checks its own bounds.
An executable fingerprint cannot replace any delivery check.

The archive writer appends records and keys to contiguous scratch
buffers, retaining ranges until the supplier decision. The directory
reader resolves each ordinal once. Platform approval reads the already
resolved directory entries by subject. Bounded ordinals and function
IDs index duplicate flags directly. Relocation lists use the same
first-use numbering on input and output. A repeated target is invalid
even when all of its indices are in range.

| Owner | Responsibility |
| --- | --- |
| Sema and the source compiler | Sema owns inference, trait search, coherence, associated type reduction and source legality. Specialization consumes these decisions and emits concrete operations, layouts, targets and relationships. |
| Compact verifier | Bound decoding and verification work. Check actual instructions, control flow, initialized slots, representations, memory and GC safety, call and return conventions, exception and suspension edges, and every fact relied on for safe execution. |
| Linker and installed Runtime | Resolve concrete imports and authorize Host, Native, storage and reflection access against the actual installation. Preserve isolation, handle ownership, scoped borrows, cancellation and resource limits. |
| Publication | Preserve the installation's published concrete contracts, public API, static recipes and retained demands. An executable safe to load afresh can be an incompatible update. |
| Tools and distribution | Own diagnostics, source correspondence, optional provenance and authenticity policy. These records confer no execution authority. |

**Forbidden downstream.** Do not rerun source inference, search for a trait
implementation, discharge source `where` clauses, reconstruct generic
inheritance or prove that a body matches a source expression in MIR
verification, Exec, bytecode loading, Runtime or a backend. Do not require
a replay of compiler decisions, an original call graph or a compiler-only
seal to edit a program. New language features must lower to concrete
contracts before crossing this boundary. Structural type operations may
be shared. Keep a single implementation of each language rule.

**Review rule.** For each proposed rejection, name the concrete VM invariant
that would fail, its consumer and a failing example. Put installation,
publication and optional tool requirements at their respective boundaries.
Delete a check that has no such consumer. Verify any safety-critical
assumption against the final program or enforce it dynamically. Discard
unsupported optimization hints and use the safe operation. Never let a
producer assert away a bounds check, a root, a poll or a Host access check.
An ordinary script trap is a defined execution outcome. Verification need
not establish termination, business correctness or equivalence to a source.

For example, an instrumenter may add a counter before an interface call
or redirect the call to a different accessible function. Check the edited
operands, branches, call contract and roots. Rebuild dependent facts from
the result. If the call still uses interface dispatch, resolve the declared
slot in the **edited** program. A successor also has to preserve that
installation's [dispatch relationships](spec/module-activation.md#compatible-declaration-changes).

## Value struct layout and execution

In the [Point example](../examples/syntax/value-struct.kgr), changing
`marker.position` is visible through another handle to the marker.
The earlier Point still has its original coordinates. Three decisions
implement these [snapshot rules](spec/value-semantics.md#value-struct-snapshots).

1. **Type and fields.** Syntax and HIR preserve the contextual modifier
   and its span. The declaration header participates in invalidation.
   Sema distinguishes `TyKind::ValueStruct` even for all-`val` shapes.
   It checks required containment through stored parameters and resolves
   methods and protocols. Lowering uses ordinary construction, projection,
   calls and stores. Independent Compact verification checks the final
   application and field graph, including agreement of the `0x18` type
   category across applications of a definition. Logical reference
   registers can carry snapshots.
2. **Storage.** Exec derives inhabited applications, field order and
   [storage recipes](../crates/kagari-exec/src/layout/storage/product.rs)
   from the installed shapes. Scalar products can be inline in an object
   field, array or Buffer. A nested recipe refers to its children. Shared
   references keep their reachability through the traced representation.
   Std Vec delegates storage and vacancy to its Buffer. Installation keeps
   the layout of existing instances stable across compatible edits.
3. **Transport.** The [group selection](../crates/kagari-exec/src/layout/transport.rs)
   can place a small scalar product in the same words as a tuple. VM and
   native frames transfer compatible groups directly. Wider values can use
   a managed carrier while their array elements stay inline. Native escape
   analysis can forward components from a checked load through reconstruction
   to a checked store. An observing call or an escaping snapshot can require
   materialization. Host access and dynamic erasure still use the declared
   boundary and rooted values.

A method receives the evaluated snapshot. In `points[i] = points[i].shifted(2)`
the setter commits only after successful evaluation. The compiler preserves
the target and index evaluation rules even if a callback replaces the
destination or changes its contents.

### Range construction and iteration

For `lo()..=hi()`, [HIR](architecture/hir.md#range-expression-facts) retains
both operands and Sema selects the [Core value declaration](spec/standard-declarations.md#range-declaration-bindings)
and its `start` and `end` fields. The checked input to lowering is the same
nominal application and field mapping as for an explicit literal. The six
forms matter for source binding and diagnostics, not for a second semantic
type family. MIR, executable identities, exports and dependency graphs use
ordinary value structs. `RangeFull` has no unit argument or spare storage
fields. A managed endpoint uses the same traced edges as any other field.

[Compact](spec/bytecode/instructions.md#ranges) carries the nominal
definition and arguments, `MakeStruct`, field
reads, enum construction and Script calls. Even a surviving type without a
constructor needs its definition, locally or through the verified installed
patch base. Source-free verification checks access and initialized, correctly
typed final field slots, not source evaluation history. For example, staging
`end` first is legal; swapping two same-typed inputs builds a different valid
value. A missing field or an attempted field write is not legal. Neither a
special import nor a loop hint is part of the contract.

Core owns the [bounds and cursor policy](spec/builtins.md#range-values-and-bounds).
`for` uses ordinary trait selection. Only after independent verification and
installation checks can a [private counted loop](architecture/runtime.md#private-integer-range-loops)
replace this work. Escaping values and cursors retain ordinary behavior;
inline storage and allocation elimination are not language guarantees.

This separation follows the distinction between [range expressions](https://doc.rust-lang.org/1.101.0/reference/expressions/range-expr.html),
[values](https://doc.rust-lang.org/1.101.0/src/core/range.rs.html) and
[iterators](https://doc.rust-lang.org/1.101.0/src/core/range/iter.rs.html)
in Rust 1.101.0. Kagari has one family, returns bounds by value and uses
shared mutable cursors. It does not copy Rust's borrowed bounds, legacy
inclusive exhaustion flag or unbounded iteration.

## Browser hosting

[`kagari-web`](../crates/kagari-web/README.md) compiles the existing compiler and
interpreter to `wasm32-unknown-unknown`; it is not a WASM code-generation backend.
Its default `source` feature enables virtual-source compilation, while an
independent no-default-features product loads validated `.kbc` or `.kapp` without frontend
or native/AOT dependencies. SDK `web` is an independent platform capability,
forwarding the browser measurement clock without changing deterministic script
inputs. The [Web manifest](../crates/kagari-web/Cargo.toml) leaves automatic
execution cancellation off by default for both products. Its opt-in feature
forwards to Runtime, Std and the SDK when present. Other dependencies can still
enable the [shared execution policy](spec/execution.md#opt-in-execution-cancellation).
Unsupported native loading reports an explicit capability error.

Script integer identities are fixed width on every host. Standard lengths,
indices and logical counters use `u64`; actual Rust storage positions remain
machine-sized and checked at memory/host boundaries. Resource ceilings may differ
between platforms, but narrowing never silently wraps. Language contracts remain
in [builtins](spec/builtins.md), not in a separate browser typechecker.

The adapter owns engine/session, prepared program, owned execution and rooted
result conversion. A [range result](#range-construction-and-iteration) uses
the opaque `value_struct` kind, including `RangeFull`; it exposes no heap handle.
A module Worker owns one adapter instance and task-based driving;
the main thread owns only bounded text/protocol data. The sole browser output
provider queues text in Rust and never invokes JS during a runtime borrow.
Cancellation/retirement at a responsive lifecycle boundary uses the SDK. Even with
execution cancellation enabled, messages on that same Worker cannot preempt an
infinite loop. Playground Stop/Reset terminate and replace the Worker, without
promising destructors, rollback or unsent-output delivery. Generation/sequence checks
and response credit prevent old replies or unbounded output from taking over a
new UI run. Waiting parks; no external async provider is installed.

The static [Playground](../site/README.md#playground-ownership-and-acceptance) loads
these assets only on demand. Its build consumes explicitly generated, verified
products and publishes the exact checked bytes, never compiling Rust during page
rendering. Source stays in the browser. Input/output limits are not hard heap or
compiler quotas. Worker protocol, feature matrix, unsupported capabilities and
measurement methodology belong in the adapter/site guides.

## Source tools

The [formatter/checker/linter contract](spec/toolchain-tools.md) defines command,
configuration and output behavior. Ownership follows the existing source pipeline:

| Owner | Responsibility |
| --- | --- |
| `kagari-package` | Workspace selection, recoverable module discovery and complete closure capture |
| `kagari-source` | Retained text/revisions and presentation-only diagnostic records |
| `kagari-syntax` / `kagari-format` | Lossless grammar; syntax-to-layout rules, comment attachment and width printing |
| `kagari-hir` | Structural lowering, source maps and module namespaces |
| `kagari-sema` | Declaration-first project views, demand-driven checking, lexical bindings and positive body eligibility |
| `kagari-reflect` | Optional [Rust queries for source generators](architecture/compile-time-reflection.md) over an existing project view |
| `kagari-lint` | Optional static rules, documented exemptions, levels and suppression validation |
| SDK source API | `SourceAnalysis` handoff under sealed native declarations; strict checked-program gate |
| `kagari-cli` | Arguments/config, input/output, terminal/JSON rendering and guarded file replacement |

Source operations report typed failures for literal decoding, source-name
normalization, database updates, package-environment validation and copied source
provenance. File reads retain the normalized path and underlying I/O error.
Cancellation stays distinct from malformed literals and failed capture validation.
Diagnostic codes and messages belong to the reporting boundary, not to internal
control flow.

`analyze_source` and `analyze_package` return a `SourceAnalysis` retaining a Sema
`ProjectView` and a root. The view eagerly prepares syntax, lowering, imports and
declarations. Its deeper queries are fallible: `check` checks the reachable closure
as needed and requires it to be error-free; lint can ask the same view for eligible
facts from a partially erroneous program. These consumers share completed work in
the view. Changing lint levels does not change analysis inputs. See the
[query and cache contract](architecture/hir.md#query-work-reuse-and-publication).
The SDK retains a checked program; source compilation admits its
complete dependency closure as `CheckedCompilation`, expands short-lived checked
bodies, plans instances and builds MIR. See the [HIR handoff](architecture/hir.md#checked-handoff-and-registered-inputs).
The SDK, HIR, Sema and runtime have no production dependency on the lint/format crates.

`ModuleDiscovery` and `ProjectDiscovery` retain acquisition diagnostics and
independent root outcomes. Their strict conversions refuse incomplete inputs;
recovery never constructs a partial `ProgramInputs` for compilation. Formatting
uses the declared-member policy of the existing workspace loader without resolving
dependencies. Check and lint use ordinary closure capture by default.
[Dual-mode checks](spec/toolchain-tools.md#checking-both-variants) resolve
once and retain separate root outcomes. Stable inputs share ordinary
dependencies and physical syntax. Each Test root has fresh query state.
Lock publication depends on complete acquisition of all requested variants.
See [HIR optional facts](architecture/hir.md#optional-source-tool-facts)
and [formatter architecture](architecture/syntax.md#formatting).

## Modular delivery

Source checking sees the configured platform. Executable demand determines
which platform owners, layouts and specializations enter the product.
For example, exporting scalar addition from a Full engine requires the same
graph as on Core. A Host type in an exported signature still needs its owner.
The compiler closes generic and interface demands before emission. Bytecode
partitions this checked graph into package-owned records and a root link
manifest. The [artifact contract](spec/artifacts.md) defines both delivery
kinds. A separate [image-data leaf](../crates/kagari-image-data/src/lib.rs)
makes immutable platform bytes available to the source-free linker without a
dependency on Runtime, Std adapters or the compiler. A Bytecode-only build
enables no platform features. Cargo features select available bytes. The
engine independently selects and authorizes installed providers.

The [Java SE 21 class format](https://docs.oracle.com/javase/specs/jvms/se21/html/jvms-4.html)
and [resolution rules](https://docs.oracle.com/javase/specs/jvms/se21/html/jvms-5.html#jvms-5.4.3)
separate local code from symbolic references. Kagari groups modules by
package and resolves imports eagerly so an embedding host can reject an
incomplete successor before publication. A [JAR manifest](https://docs.oracle.com/en/java/javase/21/docs/specs/jar/jar.html)
can declare an entry and an external class path. A Kagari application
closes all business dependencies at build time.

Offline generation builds Core/Alloc first, then Std in prerequisite order.
Only earlier products of that generation can supply external records. During loading each compiled-in image owns a lazily initialized,
immutable directory of expanded records. The
[platform check](../crates/kagari-bytecode/src/wire/archive/approval.rs)
compares the record bytes and resolved bindings, including referenced
functions, modules and type owners. A mismatch invalidates its dependent
records, even within a cycle. For example, changing the value behind an
unchanged constant operand prevents reuse of the caller. The writer
can emit that caller locally. A reader cannot accept an unapproved
platform reference. Only the installed catalog can supply this directory.
Runtime independently checks the installed services and eligibility for
[fixed execution](../crates/kagari-runtime/src/code/fixed.rs).

The [linker](../crates/kagari-bytecode/src/wire/archive/link.rs) constructs
a fresh Compact graph for initial installation. Later [patches](spec/bytecode/patches.md)
resolve against the installed directory. No actor resolves package names on calls.

## Offline bytecode inspection

[`kg inspect`](spec/toolchain-tools.md#kbc-disassembly) is separate from both source
tools and runtime preparation. The bytecode crate owns selection, identity/type
presentation, reference resolution and instruction rendering; CLI owns file IO,
arguments, buffering, final flush and diagnostics.

[`PreparedDisassembly`](../crates/kagari-bytecode/src/disassembly.rs)
accepts one file through `from_bytes` or a root and explicit companions through
`from_bytes_with_dependencies`. Both paths verify the entire graph including
any diagnostic attachment. Inspection retains the `VerifiedCompactProgram`,
executable fingerprint, source presence and delivery summary. It drops
attached source and needs no running engine or callbacks.

`write_directory` lists the resolved functions in global slot order.
`write_disassembly` resolves an optional exact qualified name or `@<index>`
before writing. This index is local to the linked graph. The renderer uses
function-local word PCs and retained source origins. Both operations stream
to a caller-owned writer and propagate the first IO error. The CLI handles
final flush and broken pipes.

The [artifact validation boundary](spec/artifacts.md#offline-disassembly-validation)
and [output contract](spec/bytecode.md#disassembly-output) define these guarantees
and the deliberate absence of raw-invalid inspection and source decompilation.

The design draws on established inspection mechanisms, not their runtime models:
[JDK 25 javap](https://docs.oracle.com/en/java/javase/25/docs/specs/man/javap.html)
separates compact function listings, code and debug facts;
[LLVM 22.1.0 llvm-objdump](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.0/llvm/docs/CommandGuide/llvm-objdump.rst)
keeps exact selectors beside symbolized operands;
[Lua 5.4.9 luac](https://www.lua.org/source/5.4/luac.c.html) explains register slots,
captures and missing debug data (the linked 5.4 source page tracks patch releases);
and [WABT 1.0.37 wasm-objdump](https://github.com/WebAssembly/wabt/blob/1.0.37/include/wabt/binary-reader-objdump.h)
retains small name/type/symbol indexes for later output. Kagari instead uses an
already verified immutable program: no JVM classpath or external source lookup,
Lua state/host addresses/one-based PCs, machine byte offsets, repeated binary
passes or relaxed invalid-input admission. These references justify presentation
and ownership choices, not performance claims or identical validation policies.

## Source package inputs

[Packages and workspaces](spec/packages.md) defines the manifest, identity, lock,
entry and update contracts; [the workspace example](../examples/package-workspace/README.md)
shows the CLI and SDK handoffs.

`kagari-package` acquires and resolves sources before compilation. `ProjectInputs`
combines workspace discovery, member selection, whole-workspace locking and isolated
source capture. It returns a candidate lock; filesystem publication remains explicit.
SDK `SourceSession::compile_package` publishes one capture to its source session and
uses the existing checked-program and artifact pipeline. A source-enabled engine
captures its source root at construction; `builder.source_root(...)` supplies an
explicit absolute lexical root without filesystem IO. Otherwise native construction
captures the current directory. Fresh sessions inherit the engine root rather than
consulting the current directory again. Authored providers use a checked capture
with explicit package scopes. Virtual `memory://` source identities
remain independent of the root. Browser hosts use
this boundary rather than a fabricated working directory or filesystem emulator. Checked results retain their
source acquisition provenance. Execution performs no package acquisition.

On [package replay](../crates/kagari/src/engine/source/replay/package.rs),
the last published source capture lends physical parses by display origin.
[Discovery](../crates/kagari-package/src/modules.rs) always reads current
bytes under the approved root, including both possible paths for a declared
child. It can read module declarations from an earlier clean parse only
when bytes and parser settings agree. It resolves child paths and checks
ownership again even when the parent syntax is unchanged. A new file at
`child/mod.kgr` can conflict with an unchanged `child.kgr`. A failed
update cannot become the next source of parses. Sharing exact documents
and [reusing import decisions](architecture/hir.md#reusing-import-decisions-after-an-edit)
are separate decisions made after discovery.

CLI project commands use these same inputs, select roots before execution and publish
one shared workspace lock. Each selected package produces a separate Program.
CLI source commands do not publish declaration views. Immutable build outputs
include checked-input and emitted-content identity and do not bypass source
checking. See [CLI loading](spec/module-loading.md#cli-loading) for selectors and the
command-line filesystem policy.

The Sema environment fingerprint covers analysis settings, including parser,
constant and diagnostic limits. All request documents, including bundled core and
alloc, and their effective `PackageEnvironment` belong to the source snapshot.
The SDK inputs also identify the exact package source, selection
and alias closure, callback-free authored provider contracts when applicable, and
the compiler contract. Callback captures and physical tooling origins are not
semantic input identity. A fingerprint is not executable evidence or a promise
of reuse across compiler revisions.

Source lowering records a checked manifest of the authored closure. Executable
loading does not require source text. Artifact `retain_source` is opt-in; source
packages and exact-splice updates require the original manifest.
A product without one cannot gain it by attaching editor exports or other text.
Whole-file updates use retained compilation inputs, not an executable lease or a
reconstructed source package. See [source updates](spec/embedding-api.md#source-updates).

SDK `PackageBuildSet` compares each selected root's complete immutable closure key.
An implementation, generic body, constant, alias, exact selection or provider change
therefore reports every selected dependent root, without a second mutable reverse
index. Removed roots are reported separately. Hosts associate families with their
own installations, compile affected candidates and advance their installed baseline
only after successful explicit reload. No installation is automatically unloaded,
no cross-Program atomic publication is implied, and admitted computations retain
exact bodies while ordinary inner calls select current implementations.

Immutable `ProgramInputs` retains one exact dependency closure and hands external/root files
to `kagari-source`; Sema discovers inline modules from those same captured bytes.
Inline units share immutable source content, line indexing and one physical
parse of their exact document while retaining independent module identities and HIR
arenas. See the [HIR query contract](architecture/hir.md#query-work-reuse-and-publication)
for logical traversal, diagnostic projection and physical parse validity.
The source database publishes captured batches and package scopes atomically.
[Package capture](../crates/kagari-package/src/snapshot.rs) shares immutable
text with the database and its files. A prior whole document can supply
its ID, revision and line index only for the same logical owner, diagnostic
origin and bytes. Reacquired buffers require content equality. The new
batch still checks key, module and file collisions. Invalid or cancelled batches leave old inputs
usable. Retained source and analysis snapshots own their previous scopes and bytes.

`PackageEnvironment` is a bounded, validated graph of importer-specific source
aliases and opaque selection fingerprints. It carries no filesystem or acquisition
policy. HIR resolves `crate`, `self` and `super` against structured module identities;
the root path is empty. Installed native aliases remain separately registered inputs.
An importer-local alias selects an available package; the binding alone does not
activate impls. Resolved references and explicit module edges determine the
participating closure. A package hub includes every member without all-to-all
edges, so uncalled bodies in participating packages are still checked. Source visibility still controls name lookup independently of closure membership.
Each request computes namespaces, types and callable facts from its captured inputs
at the requested analysis depth. Authored provider documents supply declarations to
HIR; their checked binding and Host contracts enter separately at executable admission.
Checked Programs also own the public namespace graph and canonical function
declarations, plus a separate root `main` capability. Module aliases
retain finite graph edges, including cycles; lookup bounds path length. Public generic
source declarations remain discoverable without executable applications, including
for source updates; typed binding separately requires carried executable evidence.
The compiler maps source references into the contract-owned `ProgramExports` graph.
MIR owns root, modules and exports together, including when verification seals are
discarded for editing or identities are imported into another context. Its portable
codec retains bounded namespace records and file-local definition references.
Source-free verification checks reachable graph edges, public declarations and
their contracts, available executable applications, and the separate zero-argument
root entry. Declaration discovery is not evidence that an application can execute.
Bytecode carries the same graph through canonical encoding and identity traversal.
Its verifier binds retained declarations to exact module/function slots and keeps
those bindings with suspension evidence. Runtime linking uses the retained graph
and bindings without renaming declarations or changing the supplying Program version.
[Typed program bindings](../crates/kagari-runtime/src/api/program.rs) resolve
public paths relative to the program root. `bind` and `bind_async` require
an exact callable and compatible carriers. Neither falls back to a private
declaration or the root entry. [Actor entry](../crates/kagari-runtime/src/api/runtime/entry.rs)
uses `run_entry` or `start_entry` for the separately verified `main`.

Compatible publication checks existing public paths, their signatures and the
separate entry contract. The existing path and typed handle preserve the
same declaration and both select its current body. New aliases may be added.
See [publication](architecture/runtime/reload.md).

## Workspace Shape

| Crate | Current responsibility |
| --- | --- |
| kagari-base | Portable definition identities and their codec, debug spans, identifiers, cancellation and shared bounded-decoding mechanisms |
| kagari-types | Source-independent types and semantic declaration headers, generic checks, language roles, symbolic type bindings and numeric semantics |
| kagari-source | Source documents/revisions, immutable package scopes, diagnostics, literal grammar, line indices and navigation provenance |
| kagari-syntax | Lexer, parser, CST and AST views |
| kagari-package | Compilation-only manifests/workspaces, source-derived package identities, exact dependency graph/lock, virtual/filesystem source capture and atomic handoff to source analysis/SDK/CLI |
| kagari-hir | Owned ID-linked HIR, exact source declarations and module import graph |
| kagari-sema | `SemanticDb` and immutable `ProjectView`s, recoverable lexical resolution, signatures, type checking and checked source inputs |
| kagari-reflect | Read-only declaration, attribute and signature views for external Rust tools |
| kagari-lint | Optional rules and private binding-usage/attribute-policy projections |
| kagari-exec | Executable declarations and envelopes, checked call/layout/operation contracts, linked verification and the physical `abi` module |
| kagari-mir | Typed CFGs, verification, bounded analyses/passes and portable encoding |
| kagari-compiler | Checked source lowering, specialization, bytecode emission and native input correspondence |
| kagari-image-data | Feature-selected static bytes for Core/Alloc and Std, independent of verification and binding authority |
| kagari-bytecode | Compact words, bounded record codecs, package and application linking and independent verification |
| kagari-codegen | Compilation-only interface for projected Compact native facts |
| kagari-codegen-cranelift | Shared scalar JIT/object emission and executable code ownership |
| kagari-runtime | Linked program, actor VM, paged heap, Host and Native boundaries, and task driver |
| kagari | Source requests, executable preparation, provider composition and the public Runtime facade |
| kagari-cli | Arguments, filesystem IO and presentation |
| kagari-analyzer | Protocol-neutral editor query library and demand-built indexes; stdio LSP lifecycle, URI adaptation and document synchronization |

Runtime and bytecode have no production dependency on MIR, source/syntax/HIR/Sema
or codegen. Among shared workspace crates, `kagari-types` depends only on
`kagari-base`, and `kagari-exec` depends on both. The `abi` module belongs to
`kagari-exec`, which shares concrete declaration, layout, proof, source,
update and ABI contracts. Runtime checks live bindings and actor ownership at their
respective boundaries. Bytecode verifies complete Compact executable inventory.
Compiler core can build without source analysis. Concrete backends use the checked
[JitBody projection](spec/codegen-backend.md) and shared ABI records
without depending on source, compiler, Bytecode or Runtime. Bytecode
projects verified operations. Runtime authorizes installed primitives
and reservations. The JIT compiler owns lowering and final code,
including links within a batch. [Pending calls](architecture/runtime/calls.md#same-image-machine-calls)
publish to Runtime before a collecting transition. SDK `aot-load` admits
a trusted platform image separately from compilation. See [AOT deployment](spec/aot.md).

The [shared-crate boundaries](#crate-responsibility-target) distinguish semantic
headers from similarly named executable declarations. Module declaration validation
also receives an explicit receiver-ownership lookup; installed declaration providers
supply canonical ownership without an implicit standard-library fallback.

Shared substitution, implementation matching and trait ancestry use canonical
`DefinitionId` names. Pure substitution preserves caller/family binders and
replaces one binder layer; it does not establish declaration membership or grant
verification evidence. Interface instantiation uses the applicable declarations
and proofs from its explicit environment. Bound substitution delegates merging and
ordering to the shared canonical bound normalizer: if two parameters both become `i32`, their constraints
merge and sort by exact definition identity, independently of ID allocation order.
Source lowering and Native declaration builders consume that same result.

[Built-in derive](spec/traits.md#derived-implementations) uses the same
implementation table and selection rules as handwritten impls. HIR retains
each requested name and its range. Sema assigns anonymous implementation
identities in canonical order, binds Core roles and computes open member
requirements before publishing a checked catalog. For recursive types it
translates external obligations across the recursive group and rejects
constructor growth. The checked receiver, method identity and member
declarations are sufficient for the compiler to emit ordinary MIR on
demand. A non-generic implementation supplies ordinary roots. Eq has no
method. Source-free libraries retain declaration and dependency evidence
even when a method has no authored body tokens. Installed occurrences are
matched by owner and protocol so reordering a list preserves live calls.
Compact and the execution engines use ordinary methods throughout.

Rust 1.92's [derive expansion](https://github.com/rust-lang/rust/blob/1.92.0/compiler/rustc_builtin_macros/src/deriving/generic/mod.rs)
builds syntax for an impl. Kagari can use checked member declarations
directly. The [Rust comparison expansion](https://github.com/rust-lang/rust/blob/1.92.0/compiler/rustc_builtin_macros/src/deriving/cmp/partial_eq.rs)
can group scalar comparisons first. In Kagari, comparing the first field
can mutate the second through an alias. Emit each pair of reads just
before its comparison and branch on the result before reading the next
pair. Ordinary call selection preserves reload behavior for each callback.

The [shared hash lowering](../crates/kagari-compiler/src/source/lower/expr/equality.rs)
combines member results in declaration order. An enum tag combines a
fingerprint of the canonical applied owner with the active variant name.
Compute the fingerprint once per emitted body. Its value is only an input
to hashing. Loading, linking and publication still use complete identities.
When a flat tuple would exceed the portable type representation, fold
chunks after all callbacks finish. See the [measurements](performance-baseline.md#built-in-derive-on-windows)
for tuple allocations and code size.

For a [dependent trait requirement](spec/traits.md#ordinary-associated-types),
the [shared type operations](../crates/kagari-types/src/ty/refinements.rs)
identify parent applications and construct sibling projections. A projection
includes its receiver, trait inputs, declaring member and member inputs.
An equality in its qualifier is an obligation. The declared implementation
must apply independently of the value the caller wants to obtain.

[Sema](../crates/kagari-sema/src/typeck/trait_solver.rs) expands an immutable
scope from the declaration, including the requirements inherited by an
associated type family. It checks written applications before reduction.
Method selection, argument checking, callbacks, patterns and completion
use that scope. Inference can revisit a projection after learning its inputs.
Only determinate results can be replayed within the same body and scope.
Replay checks cancellation and pays the original search cost.

**Executable bindings.** Sema owns family selection and predicate
diagnostics. Source lowering supplies concrete immediate parents and
ordered method signatures for each closed view. [Linked MIR](../crates/kagari-mir/src/program/views.rs)
checks their graph and the surrounding type structure. For a slot
returning `(T.Item, bool)`, selecting `i32` for the projection leaves
the second field fixed at `bool`. The [Compact catalog](../crates/kagari-bytecode/src/catalog/interfaces.rs)
checks the resolved receiver, slot signatures, parent edges, targets
and access. A direct alias cannot replace a table's definition.
An independently installed binding must authorize any Native, Host
or intrinsic operation. The [language inventory](testing.md#executable-language-inventory)
checks observable results across that boundary.

The source layer assembles the complete `SourceSnapshot` and one
`PackageEnvironment` before calling Sema. [Packaged core and alloc](../library/core/src/lib.rs)
arrive as ordinary authored documents alongside user and selected provider source.
Neither HIR nor Sema acquires library source or project import scopes. HIR solves
module namespaces; Sema checks language roles by canonical identity and signature.
Retained snapshots keep the original documents, effective scopes and checked facts.

## Reusable preparation and independent sessions

The linked `Engine` owns the sealed Rust bindings and Host schema authority.
`SourceSession` owns its source and environment. Multiple independent source
sessions can use the same selected provider contracts. A frozen checked capture
retains its own package scopes, text revisions and query settings. Source
preparation returns independently verified code; linking that code creates the
program that supplies actor construction and callable binding.

## Lowered source ownership

Each `LoweredModule` retains the exact authored source and its `Module`.
`Module.headers` holds span-free `ModuleItems`; `ModuleSourceMap` holds header
sites. `HirNodes` holds declaration type syntax and a directory of frozen,
span-free bodies paired with their `BodySourceMap`s. Function, constant and
static-initializer roots come only from `HirNodes::body_root`, not from the
headers. Named local functions have their own bodies; closures stay within the
body that contains them.

Stored node links are compact owner-relative slots. Borrowed node views qualify
those slots with the lowering and owner, and source lookups use the paired map
from that same lowering. On-demand item and body fingerprints describe lowered
structure independently of source ranges. They neither establish checked
identity nor enable cross-request reuse on their own. See
[HIR storage and IDs](architecture/hir.md#storage-and-ids) for layout and lookup.

## Source namespaces and import ownership

HIR import solving publishes one immutable `NamespaceCatalog` owned by
`ModuleGraph`. Each module's `ModuleImportFacts.scope` shares the catalog's exact
`Arc<NameTable>`; declaration and body resolution use that table. The catalog
owns unfiltered namespace candidates and the finished facts by source unit.
Nodes share the same facts through an `Arc`. Neither the facts nor the catalog
point back to the graph, the semantic view or the lowerings. Lookup supplies
the importer, host declarations and cancellation token, then checks visibility
at each path component.

`SourceUnit` records the file, revision, lowering and owning catalog. The catalog
maps it to the logical module. `SourceDeclRef` pairs it with a declaration item;
imports and module headers are not declaration items. `NamespaceId` distinguishes source modules,
associated member containers, host modules and installed package prefixes. Aliases
and public re-exports share canonical targets. The catalog projects foreign
declaration targets to `DefinitionId`, so moving a declaration to a different
slot does not change its semantic reference. Navigation and admission still use
the exact source address: indexing a local declaration requires the complete
matching source unit. Duplicate logical modules remain ambiguous while each source
unit retains its own facts.

A real import leaf produces one `ImportDirective` with its written path segments,
named/glob kind, optional explicit alias, leaf/root source ranges, resolution state
and direct dependency edges. The HIR guide's
[structured import paths and source sites](architecture/hir.md#structured-import-paths-and-source-sites)
separates written paths, normalized lookup inputs and resolved targets, including
exclusive prefix-end indices and physical segment spans. Scope entries always have
a local name and retain candidates separately by strength: declarations and explicit
imports, then globs, then package/prelude bindings. Strong collisions stay errors; equal glob targets keep
all origins. An unresolved strong name blocks weaker candidates. Import conflicts
belong to graph diagnostics; pure declaration conflicts remain declaration-stage
diagnostics. Entering
`m::nested::value` traverses namespaces without creating child scope bindings or
synthetic import records. Installed APIs supply ordinary namespace/package inputs
and registered dependency metadata without fabricated imports.

Lookup returns the canonical target and selected binding origins independently.
Import, expression and type path prefixes retain physical source sites for tooling;
executable lowering consumes qualified checked declarations and graph dependencies,
not syntax provenance. Source-free artifact loading and native backends do not
consume the HIR catalog. Signature projections follow declarations reachable from
the local scope and use the checked callee signatures prepared in that request.
Older snapshots retain their immutable catalogs and continue answering old queries.
A replacement can [project settled import decisions](architecture/hir.md#reusing-import-decisions-after-an-edit)
from its live predecessor into its own catalog.

Checked imported constants are source-owned prerequisites, not alias-owned
initializer syntax. During body-environment preparation, Sema checks constants
once per required owner module in a batch, or reuses eligible checked facts. A
full-module batch over all supplied modules prepares every owner; a selected-module
environment prepares its own constants and owners of reachable
constant declarations and visible inherent constants. This is owner selection,
not a filter on which constants were used inside the chosen function: the owner
pass still checks unused constants and local dependencies and detects cycles.
[`CheckedConstants`](../crates/kagari-sema/src/typeck/constant_facts.rs) retains
types, scalar values, a view of per-body facts and diagnostics for that exact
lowering. No second evaluation runs for aliases or consumers in the same batch.
The [semantic cache](architecture/hir.md#query-work-reuse-and-publication) can reuse
detached constant facts across views; it does not schedule cross-module evaluation.

[`ImportedConstants`](../crates/kagari-sema/src/typed_imports/constants.rs) projects only
reachable declarations whose complete SourceUnit matches the prepared owner.
The owner's constant prerequisites must have no error diagnostics, and the checked
value type must match its declared/inferred type; recovery facts cannot become
valid imported values. The projection is keyed by `DefinitionId` and carries the
checked scalar and original `Declaration`, so aliases share canonical identity
and navigation. Scalar payloads are not reinterpreted from spelling.

Both whole-module and selected-body analysis use constants from the view's inputs.
For example, changing `pub const CODE: i32 = 7` to `9` makes the new analysis see 9
although the consumer's `use ...::CODE as code` binding is unchanged. A retained
snapshot still sees 7 and navigates to its matching declaring constant.

Import solving is dependency-driven: namespace observations and reverse watchers
schedule affected modules. At quiescence the solver closes pending dependencies,
rejects self-supporting cyclic derivations and publishes only complete graphs.
Cancellation, exhaustion and non-convergence are distinct failures. The
[HIR guide](architecture/hir.md#an-alias-through-a-public-glob) explains the proof
and publication boundaries. No universal resolution speedup is claimed.

## Checked packages across roots

[One capture](../crates/kagari-package/src/snapshot.rs) can supply multiple
programs. The [driver](../crates/kagari/src/engine/source/driver/incremental.rs)
counts uses of shared immutable packages. The first successful check can
detach checked suppliers for later consumers. Dropping each root request
retires its claim, including failed builds and exact delivery hits.
The last check releases the batch's references before lowering. Each
checked consumer owns the facts it still needs.

[Sema](../crates/kagari-sema/src/db/supplier.rs) retains a supplier's
physical documents, logical lowerings, lexical names, signatures and typed
bodies. A batch follows effective aliases, preludes and checked dependency
edges from the requested owners, including cycles and unused aliases.
Foreign document references are weak. Scope,
participation, provider, implementation and analysis changes invalidate
affected users. New catalogs own their binding references, visibility
and overlap checks. This also supports [SDK library units](spec/artifacts.md#checked-library-admission).
File-only CLI output skips detaching in-process evidence. The
[external reader](../crates/kagari-compiler/src/source/unit/receiving.rs)
borrows one receiving view and provider set. It retains only admitted
member and Host schema identities between projections. Each supplier
still checks its own reachable program, diagnostics, declared physical
coverage and both pair sections. A previously admitted Host schema
must belong to the current closure. A module used earlier as a dependency
is admitted again when its own records are required. Partial projections
cannot certify an executable or a reload baseline. Each program closes
its concrete demands separately and retains its own execution contracts.

## Local compiler sessions

The [SDK package cache](spec/embedding-api.md#package-compilation-cache)
and CLI share [managed file operations](../crates/kagari-package/src/storage.rs)
including lock and atomic replacement. SDK entries under `sdk/` are private
to the selected source root, arithmetic policy and installed providers.
The exact identity additionally binds the compiler build, target, captured
source, query settings and physical origins. Only an encoded graph that
round-trips to the verified source graph can become a delivery. The reader
verifies the complete package set before linking.

An SDK miss skips the executable section and offers up to two private
body-only frames to the same compiler session used for CLI query reuse.
The selected root owns these frames, including dependencies. Sema checks
the query domain and observed reads and detaches the request's session
from the retained edit base. The SDK publishes the delivery and histories
in one replacement under the store lock, conditional on its predecessor.
The delivery checksum includes the previous seal to distinguish repeated
builds of the same text. Query frames carry independent compiler seals.

On a hit the source coordinator retains the immutable acquisition and
provider snapshot. First edit recovers the checked program and admission
baseline from those inputs outside the publication lock. It swaps the
recovered state in only for that same capture. A failed edit can reuse it.
A successful binary publication discards either form of source state.

The [disk poll](../crates/kagari/src/engine/source/replay/package.rs)
compares the original package provenance and physical origin bindings
before recovering the checked baseline. In-memory edits retain provenance.
Only a winning package publication can refresh a missing delivery. Export
from that revision's checked program outside the publication lock. Skip
staged families and live realignments of anonymous implementations because
their identities can differ from a fresh build of the same files.

The [external watch producer](spec/toolchain-tools.md#watching-a-package)
keeps one checked source graph, admission baseline and portable patch
directory in the [compiler](../crates/kagari/src/engine/source/watch.rs).
It shares package export verification and change lowering with the SDK.
It verifies encoded patches against the current predecessor under binary
rules, without source-only grants. The CLI owns polling, file order and
the decision to adopt a successor after successful file publication.
It retains the previous discovery outlines for byte-equal inputs, checks
missing alternatives again and rebinds Host declarations. A failed check
can suppress another attempt only for the same compiler inputs.
The consuming host owns its writable modules, live revision and callbacks.
No running program or actor is needed in the producing process.

[Project checks](spec/toolchain-tools.md#project-checking) and
[incremental builds](spec/toolchain-tools.md#exact-build-reuse) start with
current source discovery. A successful physical parse can move into Sema
once if it is exclusively owned and the complete text and parser options
agree. Rebind the source before lowering. Inline identities and diagnostics
belong to the receiving snapshot. Workers lower physical roots independently.
The coordinator assigns logical identities in source order. A concurrent
filesystem reader can overlap sibling reads with traversal. The first wide
sibling list scopes helpers to that subtree. Keep a bounded window per wide
list. Narrow lists stay serial. Publish in depth-first order and admit only
unique physical files before transferring syntax. A panicking reader returns
its failure to the caller in order, leaving the helper available to earlier
subtrees. Suppliers without concurrent read semantics retain the serial path.
Checks and forced builds transfer discovery parses. Builds eligible for an exact
delivery drop discovery syntax immediately. A miss parses the captured
bytes alongside parallel lowering.

A committed root can supply [previous output](../crates/kagari-compiler/src/source/reuse.rs)
to a new build after current source discovery. The private record binds the
environment and exact input comparison to the ordered delivery bytes.
Use `PackageProduct::artifact()` to encode and `PackageProduct::verify_export`
to reopen the root and all companions. Only an exact graph match can return
the private record, once. A different valid graph remains exportable without
that record. A mismatch or cancellation leaves the pending association
unconsumed. The lower-level compiler binder assumes its caller established
this pairing. It hashes length-delimited inputs, root and each companion.
The CLI additionally binds the manifest under its publication ticket.
The record can contain compressed source. It shares the local session
store's trust and clean boundary. Nothing in this record grants executable
authority or accompanies a distribution.

The [comparison](../crates/kagari-compiler/src/source/reuse/inputs.rs)
starts with the assembled physical documents, before lowering. Match the
selected root, package identities, aliases, settings, providers and exact
ordered script document bindings. Compare actual bytes against the private
record. An identical document under this domain also preserves its inline
modules. Provider sources belong to the installed environment.

The first different document can schedule its package as a candidate.
Project the current immutable files through all transitive dependency aliases
and preludes, retaining the assembled providers and original package scopes.
Never confer the caller's Host aliases on the dependency. Sema checks the
ordinary reachable program. The view must use the exact projection and its
selected root must match the checked catalog. Every changed document must
have the same ordered logical members and direct participation edges. Use
module identities and document-local ordinals so missing consumer modules
cannot shift a binding. Require byte equality outside paired blocks with
positive evidence on both sides. An uncovered change, failed projection or
failed admission falls back to the original physical snapshot. Reuse the
request's captured analysis settings even if a progress observer reenters.
A dependency program never becomes the checked application.

Unchanged documents retain their classifications only after the complete
comparison succeeds. Current declarations, bindings and the provider
domain fix the decisions of all other bodies, including erased demands.
An independently rooted synchronous function with built-in arguments and
result can change local scalar calculations without changing any request.
Calls, user operators, local items, additional layouts and generated bodies
are outside that proof. A change outside the boundary uses full planning.

Read the previous artifact through ordinary admission. Capture its read-only
[contracts](../crates/kagari-bytecode/src/patch.rs) without constructing an
installation or hashing a publication predecessor. Only a live directory can
accept an extension. Encode a verified delivery with its original relocation
candidates. Editable graphs still decode the word stream independently.
Lower the selected roots using the existing change planner and emitter.
Consume the old image, rebuild affected constant pools in canonical order
and relocate exports and document positions. A replacement that needs
another module table or script target requires normal assembly, as
does a change in instruction width. If an admission discarded
debug information, unchanged watches may no longer be recoverable, so
skip reuse. Recheck the final directory and affected bodies before publishing.
The [offline rewrite](../crates/kagari-bytecode/src/verify/rebuild.rs)
consumes a previously admitted image. Only ordinary bodies retaining
their identity, role, access, signature and reference bank can use the
local proof. The rewrite fixes incoming capture layouts, dispatch,
visibility, storage inputs and the entire function directory. It
rechecks every body of each rebuilt constant pool and any body whose
origins depend on a changed range. Invalidated inputs outside that
scope require full verification or a fresh build. No live
installation or generation, verified seal or retained MIR crosses processes.

CLI batches skip inter-revision memory caches. Selected roots can share
checked suppliers only from the same immutable acquisition. For a check
with no subsequent supplier consumer, workers return ordered diagnostics
and release typed bodies. The same signed declarations validate public
exports for checks and builds. Lint keeps the analysis it needs. Only builds
can restore a delivery or proceed to code generation.

Opt-in checks can consult compiler records directly. Builds consult them
after an exact delivery miss. Neither the check action nor the requested
output kind partitions the package history.
The [driver](../crates/kagari/src/engine/source/driver/incremental.rs)
binds the toolchain, compiler, settings and provider environment. The
project CLI gives checked bodies a package history keyed by the selected
owner and direct alias-to-selection bindings. The root owns the final
product. SDK callers choose independent package histories through
`QueryInputs.suppliers`. An empty history starts a new package frame.
Unlisted owners use the root frame. Consumers must still rebind each
body, including its observed reads or the wider workspace guard.
A live supplier bypassing checking leaves its previous history intact.

A successful incremental check or build can establish one clean root
verdict. Both compare exact documents, ordered participation edges and
the package environment. An exact check needs no new analysis snapshot
or body checks. When one package changes only ordinary function blocks,
check its full dependency closure. A declaration, participation or
multi-package change requires the original root. Check results confer
no typed body, export, delivery or installation authority. An executable
rebuild additionally requires independent-body evidence for **every**
changed block and the committed delivery binding described above.

The CLI can check against the compiler-sealed comparison in the current
output record without loading that executable. A later successful check
stores only the differing middle with matching prefix and suffix lengths
relative to that base, or one full comparison when there is no base.
The [store](../crates/kagari-cli/src/project/store/verdict.rs) requires
the same base generation, bounds reconstructed lengths and passes the
result through normal compiler admission. No chain of edits is replayed.
A committed replacement replaces the overlay with its 32-byte generation
and one byte selecting KBC or KAPP. This preference cannot authorize
reuse. Under the writer lock a check only replaces the generation it
observed, so an older check cannot resurrect a stale full copy.
Failed checks do not publish. These records can contain complete private
sources in compressed form. Their [input-relative bounds](spec/toolchain-tools.md) are
independent of the body map and supplier read budget. The CLI loads
body histories when it lacks a root candidate or a live shared supplier
precludes projection. A failed projection can always use ordinary
analysis.

[Session storage](../crates/kagari-sema/src/db/persistence.rs) admits
up to two previous generations per scope. It selects one body map per
build before partitioning the output by owner and sealing each nonempty
frame. The map retains at most 4,096 entries of at most 256 KiB
within 16 MiB. A prefix in stable digest order makes capacity decisions
independent of worker completion. Successful rebindings are candidates
for the next generation. Once eviction excludes a key, the ceiling can
only decrease. The body codec excludes unsupported headers such as async
functions before disk lookup. For eligible bodies Sema tries prior records
before deciding to record a miss. For large batches the digest rank
limits expected capture attempts to twice the entry budget, scaled by
eligible script functions in the selected owners. This leaves room for
unsupported bodies. The estimate can underfill storage. It never excludes a
prior lookup or a required check. A miss outside this sample or above the
retention ceiling skips read recording and encoding. Insertion rechecks the
current ceiling under the lock. Admission validates complete frames using
borrowed records. Only the newest payload per key is materialized. The CLI
releases input buffers at that point. Publication selects the predecessor again
under the writer lock and skips unchanged frames. Builds commit the
delivery manifest before replacing histories. A successful check can
refresh histories only within the clean epoch in which it read them.
The target directory requires trusted writers.

The approach follows the selective persistence of
[Rust compiler queries](https://github.com/rust-lang/rust/blob/5f4effd5795/compiler/rustc_middle/src/queries.rs#L733-L735)
and [ordered validation](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html).
Kagari uses a conservative capture key alongside the recorded reads. The
compiler has no complete dependency graph for individual trait goals.

The [body memo](../crates/kagari-sema/src/typeck/check/body_memo.rs)
prefers resident facts. For disk reuse, Sema matches the definition and
structural body within the selected compiler domain. A free function
using only literals, local and parameter reads and direct calls can use
its resolved signature in place of the workspace digest. Both ends of
each call must have only builtins or type parameters and no bounds.
Parameter names and order belong to the owner's signature. The current
resolver still chooses every callee and checks access. A name-shaped pattern
must resolve to a local, not a constructor, and no lexical declaration may
conflict with a visible constructor. An import can invalidate `val Token = 1;`
or `fn f(Token: i32) {}` even without a read of `Token`. Track Value lookup
misses as well as hits and decline the signature-only key in either conflict.
Other bodies also require the workspace declarations, participation,
imports and constant prerequisites, including scalar operations that use
protocols.

Sema validates [query answers](../crates/kagari-sema/src/typeck/queries.rs)
in first-read order, including absence and complete candidate buckets.
A mismatch stops validation and checks the body again. Trait solving uses
conservative invalidation. Changing one declaration may invalidate unrelated
bodies. Fresh resolution and current source maps rebind expression positions
and call targets. Only diagnostic-free, fully representable tables that
round-trip against a cold check enter the store. The [body records](../crates/kagari-sema/src/typeck/table/persistent.rs)
rebind expression, pattern, place and annotation rows in the current
lowering. A flat type dictionary shares repeated values and resolves
stable definitions. Member calls check the current receiver site and
spelling. Calls requiring conversion, closure or iteration facts outside
the codec are checked again. Each module can share computed query
fingerprints across capture and validation for one immutable set of
indexes. Body-local read order and capture budgets stay independent.
Other bodies and lint requests keep their normal analysis paths.

[Function lowering](../crates/kagari-compiler/src/source/lower/function.rs)
consumes the current checked inputs on both hits and misses. For example,
after a literal edit in `base()`, Sema can rebind the caller's checked
body. Ordinary lowering still visits the call in evaluation order, uses
its current span and requests the current callee. Calls to `bonus<i32>`
and `bonus<f64>` demand separate instances even if their results agree.
Generated adapters retain their entire parent identity. Local sessions
store neither MIR nor Compact fragments. Program scheduling, optimization,
verification, linking and live update admission retain their usual owners.

## Compilation Pipeline

```text
authored documents + one PackageEnvironment
  -> parse -> HIR lowering and namespaces -> recoverable Sema analysis
  -> CheckedProgram -> CheckedSourceModule views -> compiler executable admission
  -> compiler source lowering and bounded reachable monomorphization
  -> verified concrete MIR with bounded SSA optimizations
  -> Compact executable --------+
                               |
.kbc -> bounded decode --------+-> independent verification
                                   -> VerifiedCompactProgram
                                      |-> Runtime preparation -> VM
                                      |-> projection + installed facts -> JIT
                                      |-> canonical projection -> offline AOT
```

HIR owns authored structure and exact source addresses. Sema owns recoverable
semantic facts: [signature and per-body records](architecture/hir.md#one-function-through-the-tables)
project qualified handles and diagnostics against the matching snapshot. Analyzer
borrows those facts for position-based editor queries; lint derives optional usage
and policy projections. Compilation prepares neither editor scope histories nor
path-hit indexes; see [editor query views](architecture/hir.md#editor-query-views-and-indexes).
A recoverable result is not compiler input. Sema checks the reachable closure and
validates source views (roots, completion, ownership and scoped references); the
compiler matches independent executable provider and reload provenance evidence
before elaborating those views without rechecking source types.
MIR owns concrete typed operations, explicit CFG, effects and origins.
Its [optimizations](../crates/kagari-mir/src/passes.rs) change the Compact
program consumed by every engine. The compiler owns lowering. Executable
consumers derive data flow from verified operations without resolving
source syntax or types. Runtime owns shared execution services and the VM
drives interpreter frames.

After substitution, [concrete lowering](../crates/kagari-compiler/src/source/lower/completion.rs)
distinguishes normal completion from divergence before recording executable
edges. Only normal paths supply join arguments or implicit Unit. For example,
`if ok { 42 } else { fail(); }` with `fail() -> !` has one incoming value.
The other path retains the call and ends in Unreachable. MIR
[operation results](../crates/kagari-mir/src/instruction.rs) distinguish an SSA
value, discarded Unit and divergence for both Call and Await. Verification
checks the result against the signature, rejects Never temporaries and requires
a divergent operation to be last before Unreachable. Compact assigns slots on
this same graph and encodes the terminator as Trap.

A direct Never parameter makes entry impossible. The signature, source origin
and other parameter watches survive. An impossible field projection closes
its path after receiver evaluation. A container such as `[!]` can still be
empty. Its Core index call executes with a Never result contract so that
operand faults, bounds checks and diagnostic origins remain observable.

Sema scalar facts represent every integer, including i32, as an i128 payload with
an integer-only `kagari-types::scalar::IntegerType` tag. Checked construction
enforces the selected type's range; constant evaluation uses the shared integer
operations. Compiler lowering selects physical constants from that checked tag.

The [source driver](../crates/kagari/src/engine/source/driver.rs) emits
Compact and drops MIR before constructing the [verification seal](../crates/kagari-bytecode/src/verify.rs).
An [artifact](../crates/kagari-bytecode/src/artifact.rs) can carry diagnostic
source. This confers no additional authority. Both routes validate the physical
graph independently. The [native projector](../crates/kagari-bytecode/src/native/jit.rs)
borrows the seal before Runtime consumes the verified parts. The linker can
specialize authenticated adapters for its installation. Offline compilation
uses canonical calls. [Backend contracts](spec/codegen-backend.md) specify
the shared representation, machine code ownership and lifetime.

The interpreter consumes prepared Compact records with the verified
[frame layout](value-layout-design.md#canonical-vm-frame-layout).
Only native projection constructs [SSA definitions and joins](../crates/kagari-bytecode/src/native/ssa.rs).
Each compilation derives its own [working graph](../crates/kagari-codegen/src/compact/graph.rs).
It owns call expansion, escape analysis, field reuse, loop motion and
checked arithmetic proofs. The original projection supplies type and
recovery coordinates. No optimization decision crosses an installation
boundary without validating the binding it depends on.

[Graph admission](../crates/kagari-bytecode/src/catalog/graph.rs) indexes
module owners, direct dependencies, concrete layouts and interface views
for one verification. An indexed match still requires visibility and
operand checks. The verifier derives instruction boundaries, flow and
roots from the final words. The [installed directory](../crates/kagari-bytecode/src/patch/directory.rs)
preserves concrete contracts. Source preparation requests affected
applications even after the last source call disappears.
The loader has no implementation search or source proof cache.

Read-only type-limit checks use the codec's shared depth/node/arity rules without
constructing wire vectors. The traversal admits at most 64 levels and 4096 nodes;
encoding separately retains canonical binding ordering and identity-collision
checks. Graph/seal/artifact admission accepts caller cancellation; declaration,
binding and control-flow loops poll it and do not turn interruption into a successful
seal. Synchronous encoding/fingerprinting remains a bounded, separate operation.

### Program-owned instance scheduling

[Source program lowering](../crates/kagari-compiler/src/source/program.rs) owns one
compilation's retained module states and demand inventory. It initializes ordinary
function/method/static and declaration obligations once, delivers concrete
function, table and layout requests, and drains only pending work.
Single-module lowering uses the same lifecycle; there is no whole-module rebuild
fallback, process-global cache or separate generic implementation.

[Module lowering](../crates/kagari-compiler/src/source/lower.rs) separates owned
instance/layout/bridge state from short-lived contexts borrowing the shared checked
catalog, module lookup and bridge identities. Source origin and output placement
remain distinct. Layout discovery retains visited types, binder scope and input
cursors. Ordinary instance IDs index a stable function prefix; generated wrappers
are retained separately and receive candidate-local tail IDs. Their semantic
identities and outgoing planner-body references remain stable after later demands.

The [discovery owner](../crates/kagari-compiler/src/source/program/discovery.rs)
collects callable uses and [concrete interface demands](../crates/kagari-mir/src/program/construction.rs)
while visiting newly completed bodies and Native imports. Generic declarations
retain their binders. Each executable body is closed and contributes its own
demands. Only declared boxing operations, their selected nested witnesses
and Native result adapters introduce applications. Keep distinct applications
in encounter order across scheduling rounds. The request queue delivers
missing providers and boxing proofs. Ordinary calls and created bodies keep
their separate target and placement checks.

Linking collects demands independently from the final instructions and Native
targets. It validates applications against visible tables, then requires each
demand in its provider's own inventory. A consumer's copy cannot supply it.
Dispatch, slot contracts, inherited origins and Native authorization remain
independent of construction discovery.

[Candidate assembly](../crates/kagari-compiler/src/source/program/candidate.rs)
takes ownership of unoptimized products after demand closure. It completes
dependencies and private traits. The compiler's
[prepared input](../crates/kagari-compiler/src/source/program.rs) owns the
source manifest, body associations, boxing proofs and unoptimized MIR
with its pass policy, job budget and cancellation token. It carries no
verification seal. A package without document attachment releases checked
source here. [MIR linking](../crates/kagari-mir/src/program.rs) then
captures the commitments and static recipes from the original bodies.
Drop the associations before verification. All original modules must pass
verification before optimization starts. Transformed bodies need fresh
seals.
[Frame records](../crates/kagari-mir/src/program/updates/canonical/frame.rs)
describe the entry and result, parameter bindings, local and temporary slots
with ordered typed operands. Compiler-local comparisons can use the
initializer's unoptimized listing. The Compact reader reconstructs actual
instructions, roles and edges from the delivered program. The optional [reload contract](spec/bytecode/encoding.md#reload-contract)
preserves direct commitments and additional obligations absent from executable
operands. Cancellation and errors discard private work.

The named ABI checks parameter counts before lowering. Encoding a complete
function type separately charges the root, result and each expanded parameter
under [F7](spec/bytecode/encoding.md#limits-and-invalidation). With a scalar
result, 4,094 scalar parameters fit exactly. Replacing one with an array of
that scalar adds one node. The writer identifies the declaration on failure
so patchable source installation can report E0503 at its span.

**Current compiler.** The scheduler deduplicates concrete requests in
discovery order. Recursive descendants share a growth guard for the
active declaration. Independent roots have separate scopes. Earlier
modules consume no allowance from later modules. Closed generated
bridge tables introduce no new module-local layout roots. Explicit
layout demands still do.

The [scheduler](../crates/kagari-compiler/src/source/program/scheduler.rs)
may distribute the initial independent owners of a complete application.
Each worker borrows checked inputs, opens a local catalog view and owns
one module planner at a time. Ordered publication restores compilation
order before discovery. Later waves may charge one inherited method
across modules and run serially, as do changes against an installation.
Original MIR verification uses the same worker bound. The linker indexes
validated interface keys during export collection and still requires a
visible owner, exact arguments and matching construction operands.

[Compact emission](../crates/kagari-compiler/src/bytecode/compact_emit.rs)
assigns dense function slots and the first owner of each shared wrapper
before parallel lowering. Each owner builds its own pools in local order.
Ordered assembly joins the assigned ranges before resolving direct edges.
Patch references keep first-use order on the calling thread. Independent
Compact admission remains required for both paths.

During editing the [checked capture](../crates/kagari-sema/src/program/update.rs)
identifies affected definitions. The compiler seeds changed applications
from the installed index, stops discovery at unchanged installed targets
and checks newly reached code. Only supplied bodies enter the patch.
The [MIR evidence](spec/module-activation.md#retained-demand-coverage-and-bounds)
has no aggregate update budget. Local operand bounds still apply.

This follows the operation-owned root/use graph and visited-state principles of
[Rust 1.90's mono collector](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_monomorphize/src/collector.rs),
not Rust's linkage/drop rules or root selection. Kagari preserves source
diagnostics, checked concrete selections and live-update demand closure. The
[bounded measurements](performance-baseline.md#program-owned-instance-scheduling-2026-10-26)
establish removed regeneration on those workloads, not universal linear complexity
or a change to the runtime call-selection contract.

### Bounded flow, debug availability and MIR deletion

Bytecode verification builds one checked CFG and retains its edges for access
analysis. Definite initialization and backward liveness have independent,
duplicate-suppressing worklists, seeded from reachable graph order in the appropriate
direction. Every reachable node participates, including no-exit cycles. Entry
parameters constrain initialization even with backedges; point validation remains
PC-ordered. Ordinary and suspending functions retain independent bytecode checks.
Queue/order/visited scratch is admitted even for zero-slot functions, and graph,
edge and bitset work remains bounded and cancellable under the request's shared
budget. This follows the direction and result-consumption separation in
[Rust's dataflow guide](https://rustc-dev-guide.rust-lang.org/mir/dataflow.html)
(rolling documentation reviewed 2026-10-21), not a copied generic framework.

`kagari-bytecode::availability::DebugAvailability` borrows one function's admitted
local debug ranges into a start-ordered balanced index with subtree maximum ends.
It serves both verifier point checks and runtime slot preparation, including reverse
and arbitrary-PC queries. Coverage is half-open; overlapping records for one slot
remain independently active. Index construction never changes serialized record
order and does not confer a seal. Fallible construction/query charges caller work;
callers bound its O(D) scratch before allocation. Sorting polls cancellation via the
verifier's budget. The index dies with the operation, not a process-global cache.
Malformed ranges, including unreachable/empty records with invalid slots, are
rejected before filtering. Runtime allocation still falls back to distinct logical
locations on its own bounded optimization exhaustion; verification never falls back
to unchecked code. Construction overhead can exceed a scan for tiny inputs; see
[bounded measurements](performance-baseline.md#bounded-analysis-and-mir-compaction-2026-10-21).

MIR uses u32 logical temporary IDs. [Frame verification](../crates/kagari-mir/src/verify.rs)
checks that temporaries followed by locals fit one u32 index space.
Only physical [slot allocation](../crates/kagari-compiler/src/bytecode/compact_emit/slots.rs)
and Compact admission apply the [bank limit](spec/bytecode/encoding.md#limits-and-invalidation).
For example, 65,536 sequential scalar definitions can reuse a slot, while
dedicated allocation exhausts the bank.

MIR keeps dense working rows during verification and [seals each
point set](../crates/kagari-mir/src/analysis.rs) by population. After
the fixed point, one backward transfer updates the row and, when it fits,
an inline copy of the next point's live IDs. On overflow or after a larger
set, rebuild from the row and charge the scan. Larger sets use sorted IDs
or a bitmap, whichever takes fewer bytes. The original domain lengths
disambiguate namespaces and verifier limits still cover the dense worst
case. The verifier charges one shared heap-slot mask per function with
managed slots. Root queries filter the live set through that mask.
Suspension checks read liveness
directly. Debug availability and execution roots stay independent.
[Release source compilation](spec/debugger.md#safe-debug-points) skips the
lexical visibility snapshots and Compact watch ranges. Execution liveness
and source origins still follow the verified body.

MIR dead-operation policy stays in `passes::dead`. Its grouped descending decisions
feed one stable compaction of each affected block's instructions, spans and scopes.
One keep decision controls all columns; retained order and exact provenance survive.
This follows [stable filtering](https://doc.rust-lang.org/std/vec/struct.Vec.html#method.retain)
rather than repeated suffix shifts, adapted for aligned metadata and fallible work.
[Compaction](../crates/kagari-mir/src/passes/compaction.rs) polls
[cancellation](../crates/kagari-mir/src/passes.rs) during traversal and
bounded tail destruction. No-removal input needs no compaction scratch.
Editing consumes the old seal. Required reverification rebuilds facts before
publication and owns its analysis limits. Cancellation or verification
failure discards unpublished edits.

### Verified handoff references

This ownership follows the in-memory compilation handoff illustrated by
[Lua 5.4.9's parser](https://www.lua.org/source/5.4/lparser.c.html#luaY_parser),
the module resources/function-local state separation of
[wasmparser 0.240.0](https://docs.rs/wasmparser/0.240.0/wasmparser/struct.FuncToValidate.html),
and [Rust's typed MIR pass boundaries](https://rustc-dev-guide.rust-lang.org/mir/passes.html)
(reviewed 2026-10-20). Kagari keeps its own trait visibility, unstructured CFG,
GC, host-boundary and reload obligations; these references do not imply compatible
runtime models, a universal single-pass verifier or measured speedups.

Runtime linking consumes this bytecode-owned seal and shares immutable code
across runtime instances. Host bindings, heap state, authority and installed native
handles remain local to each runtime. Editable bytecode extraction discards the
seal while retaining ordinary records and their declaration names; decoded
or changed inputs are bounded, validated and sealed again. See
[artifacts](spec/artifacts.md) and [module loading](spec/module-loading.md).

## Language contracts and native implementations

The [core/alloc/std review](review.md#core-alloc-and-std-library-boundary)
records the rationale and validation status for this boundary.

The [source bundle](../library/core/) defines the language traits and their supporting
types. For example, `core::cmp::PartialEq` can be imported, implemented and used in a
generic comparison without stdlib. Sema checks the canonical declaration and the
compiler selects its `eq` method for `==`. The resulting Script call needs no Rust
binding. A Native implementation still requires a matching installation.

`[T]` is a fully initialized fixed-length array. `alloc::buffer::Buffer<T>`
shares its [physical storage](architecture/runtime.md#arrays-buffers-and-guards)
but permits vacant managed slots. Runtime owns exact storage checks, bounds,
tracing and synchronous Guard cleanup. Script owns logical membership, growth,
reordering, hash probes and cursor invalidation. For example, `Vec.reserve`
can replace the backing buffer without changing the shared Vec or its revision;
an existing cursor follows the Vec, not a pointer into the old allocation.
See [collection access](spec/collection-access.md).

Application and library providers bind [closed declarations](spec/standard-declarations.md#closed-provider-declarations).
An open impl or method is not eligible even if only one instantiation is used.
A Script algorithm may specialize normally and call concrete Native helpers.
The [foundation roles](spec/standard-declarations.md#language-owned-contracts)
for Future, tasks, arrays and Alloc storage require exact independent
evidence. They do not authorize generic providers, storage templates or overrides.

[`library/core`](../library/core/) is the sole source owner of `kagari-core` and
`kagari-alloc`. It owns the language traits, Script bodies for propagation,
blanket conversions and iterator adapters, and declarations for scalar operations,
fixed-array protocols and tasks. `alloc::string` owns `String`, `Default for String`
and inherent methods such as `trim`. [`library/std`](../library/std/) supplies only
`kagari-std`: facades, prelude, Script collections and interfaces, JSON, random
streams, `std::math::FloatMath`,
[`std::debug::Backtrace`](spec/error-reporting.md#explicit-script-backtraces)
and separately selected `std::io` and `std::log`.

SDK, CLI and editor analysis use the same packaged text, module identities and
stable source URIs. Checked `std` re-exports resolve to the authored definitions,
member spans and documentation. Other inputs cannot add to or replace modules in
Core, Alloc or Std. Replay freezes these documents with the rest of the source snapshot;
a new snapshot does not change an admitted program.

`kagari-core-image` verifies the shared [`core.kbc`](../crates/kagari-core-image/core.kbc)
and exposes callback-free evidence for compiler admission; Sema still sees only
source. Image generation emits that bytecode and Runtime's exact
[`core.map`](../crates/kagari-core-image/core.map) selector map together from
checked `library/core` source. Runtime uses the same verified image, checks the
map against it, and validates declarations, storage, callables and access before
publishing its bindings.
It does not require source, HIR, compiler, stdlib or application bytes to bootstrap
core. Application linking still checks actual Native imports against installed
implementations. This is an ordinary verified executable product, not a separate
binary declaration format.

See the [core image and binding contract](spec/standard-declarations.md#core-image-and-bindings)
and the [native registration guide](native-registration.md) for supported authoring
paths and typed examples.

### Character pipeline ownership

`kagari-source::literal` owns character decoding; syntax and HIR consume its
validated scalar rather than defining competing escape policies. Sema owns checked
constant, pattern and operation facts. `kagari-types` retains semantic Char, and
`kagari-exec::abi::representation` maps it to the explicit `ValueType::Char`.
MIR/bytecode carry those facts through their existing codecs and verifiers;
executable consumers do not reconstruct source spelling or infer types again.
Runtime uses the existing scalar bank and compact Value with a distinct Char tag.

`library/core` supplies the [`core::char` declarations](spec/builtins.md#character-scalar).
Runtime owns their bindings and [typed host/Serde admission](spec/host-interop.md#character-host-boundary).
[Executable validation and backend admission](spec/bytecode.md#character-representation-and-validation)
remain independent of source availability. Character support does not replace
String decoding, formatting or cursor ownership.

### Text literal ownership

The [literal design references](spec/syntax.md#literal-design-references) define
which Rust lexical mechanisms Kagari adopts and which ownership assumptions it
rejects. Shared `kagari-source::literal` decoding preserves original source spans;
HIR stores decoded String text and interpolation chunks exactly once, without
re-quoting or downstream decoding. Byte strings lower to checked array construction:
immutable payload sharing must not cache mutable array results. Each evaluation,
including an empty literal, creates fresh storage under ordinary array rules.
[Identifier-only interpolation](spec/syntax.md#interpolated-strings) uses ordinary
name resolution and the existing formatting path, not a second expression evaluator.

At execution, a [literal load](spec/jit.md) belongs to its defining
body. A private call may run without touching the callee's table.
Process-lifetime empty and ASCII byte objects need no actor registration.
For other strings the actor must hold the backing before a reference
becomes visible. An executing definition pins its immutable rows across
collection and reentry. After retirement the actor traces escaped leaves
independently of the code.

### String traversal ownership

String remains an immutable UTF-8 builtin. [Alloc](../library/core/alloc/string.kgr)
combines exact text and byte operations with Script methods. Each lazy cursor
retains its source and byte position in traced Script fields. For example,
`char_indices().next()` constructs the optional offset/scalar pair before
advancing. A failed construction does not consume the scalar.

`StringBuilder` owns a private `[u8]` and logical length. Growth prepares a
replacement array; materialization copies the valid prefix into an immutable
String through the closed `copy_utf8` operation. Neither traversal nor building
text depends on Std or an open element codec.

## Crate responsibility target

The three shared crates separate infrastructure, static language semantics and
executable contracts. Source frontends use the package assembler to supply library
and user documents to Sema; stdlib owns the optional native library.
The [implementation roadmap](implementation-roadmap.md) records follow-up work.

| Crate | Current responsibility |
| --- | --- |
| `kagari-base` | Spans, identifiers, cooperative cancellation, canonical declaration names and their portable dictionary codec, shared bounded-decoding machinery; no type or execution policy |
| `kagari-types` | Source-independent types, declaration headers, generic/member constraints, semantic role metadata, numeric semantics and declaration-level checks |
| `kagari-source` | Source documents/revisions, line indices, diagnostics, literal grammar and navigation provenance |
| `kagari-package` | Package acquisition, graph resolution and capture of the selected project sources |
| `kagari-syntax` | Lexer, parser, CST and AST |
| `kagari-hir` | Owned HIR, AST lowering, exact declaration addresses and module namespaces |
| `kagari-sema` | Recoverable lexical resolution, inference/trait selection, semantic snapshots and checked source views |
| `kagari-reflect` | [Compile-time reflection](architecture/compile-time-reflection.md) scoped to the selected package and its frontend snapshot |
| `kagari-analyzer` | Borrowing editor queries and demand-built position/navigation indexes; separate LSP lifecycle |
| `kagari-lint` | Optional rules, binding usage and attribute-policy projections |
| `kagari-compiler` | Executable admission for checked source inputs, MIR lowering, bounded specialization, bytecode emission and backend link preparation |
| `kagari-mir` | Lowered typed CFGs/instructions, analyses, passes, verification and portable MIR encoding |
| `kagari-exec` | Executable declarations, logical slots/layouts, checked operations and calls, linked verification, and `abi` for lowering, physical values/calls, helper signatures, backend descriptors and code ownership interfaces |
| `kagari-bytecode` | Interpreter instructions/programs, bounded artifact encoding and independent verification |
| `kagari-codegen` | Compilation-only backend interfaces, transient native values over verified executable facts and owned native products |
| `kagari-codegen-cranelift` | Cranelift machine-code emission |
| `kagari-runtime` | Canonical executable Program, Runtime, interpreter/debugger, scheduling, values, GC, Host/Native APIs, linking, versions and verified core/alloc bootstrap and bindings |
| `kagari-core-source` | Sole authored source owner for `kagari-core` and `kagari-alloc`, with alias metadata |
| `kagari-core-image` | Shared verified core bytecode and callback-free executable evidence; no Rust registration or source analysis |
| `kagari-std-source` | Optional `kagari-std` source and offered prelude metadata, independent of Runtime |
| `kagari-stdlib` | Optional std Rust bindings, library algorithms and portable installation |
| `kagari` | Source/MIR/backend preparation, artifacts and Engine composition over the canonical Runtime |
| `kagari-cli` | Arguments, filesystem IO and presentation |

The production dependency sketch below emphasizes the shared-crate boundaries;
it does not list every edge. MIR connects semantic records and execution
representations. Neither HIR nor Sema needs executable contracts to analyze source.

```text
types     -> base
source    -> base
syntax    -> source, base
package library assembly -> core-source, source
HIR       -> source, syntax, types, base
Sema      -> HIR, source, syntax, types, base
exec      -> types, base
MIR       -> exec, types, base
bytecode  -> exec, types, base
core-image -> bytecode, exec, types, base
compiler source -> Sema, HIR, core-image
runtime   -> exec, types, bytecode, base, core-image
stdlib    -> types, runtime registration/checked execution API
```

`kagari-base` has no reverse semantic dependency. `kagari-types` depends on
neither `kagari-exec`, frontend nor runtime. HIR depends on neither Sema
nor Postcard. Sema already uses Postcard slices for its private checked-body
cache. Both remain independent of `kagari-exec`. The compiler's `source` feature
consumes Sema and HIR; compiler core, `kagari-exec`, backends and runtime keep
their source-free boundaries.
Codegen/backends consume MIR and executable contracts, not runtime or stdlib.
Hosts compose stdlib only when needed; standalone analysis receives authored
declarations without installing a runtime.

[`kagari-types::declaration`](../crates/kagari-types/src/declaration.rs) owns
semantic headers such as `FnDecl`, `TypeDef`, `TraitDef` and `ImplDecl`.
It owns `FnSignatureCore`, shared by the semantic and executable callable records.
[`Ty` and `TyKind`](../crates/kagari-types/src/ty.rs), substitution, trait ancestry,
generic bounds, language roles and checked numeric rules also belong to
`kagari-types`. `Ty` is a pointer-width handle to an immutable, `Arc`-backed type
expression, shared by Sema and source-independent consumers. Equality and order
are structural; the cached process-local hash and shared leaf allocations are not
identity. `TypeFlags` summarize the whole tree, so detecting nested `Infer`,
`Unknown` or `Error` in one `Ty` is constant time. Those recovery types do not
cross checked boundaries; valid generic templates remain distinct from concrete
layouts. Type flags do not replace scoped membership, wire shape or cancellation
checks. Neither semantic headers nor HIR carry installed bindings.

[`kagari-exec::declarations`](../crates/kagari-exec/src/declarations.rs) owns native
provider contracts and portable executable declaration records, including
`ExecutableModule`, Native/Host storage and access policies and bounded
declaration wire records. The executable `FnDecl` uses
the same `FnSignatureCore` but adds implementation and access policy. For example,
Sema can check the signature of a Native `read` method without knowing the selected
binding or receiver access policy. Compiler admission and installation check that
additional executable evidence; `FnDecl::semantic()` projects the signature and
callable kind without carrying that policy back into analysis. Actual Rust callbacks,
storage, borrow state and publication remain runtime-owned.

The executable modules name their roles: `call_contracts` owns checked calls,
construction evidence and witnesses; `exec_types` owns concrete executable type
records and linked proofs; `numeric_exec` owns executable numeric contracts and
scalar payload adapters over shared numeric semantics; `protocol_exec` owns
executable protocol materialization; `builtin_bridges` owns closed runtime
primitive identifiers, not library declarations. `declarations::callable` is
separate from `call_contracts`: it describes implementation selectors and
receiver policy on declarations, not evidence for executable calls. The
`kagari-exec::source` module carries authored text and executable associations
for artifacts; it does not acquire packages, parse or type-check source.

`Ty` is not a runtime type identity. For example, a semantic `Point` type names its
nominal declaration and arguments, not an admitted instance. Runtime metadata
is local to its owning registry; a matching `Ty` confers no installation or generation authority.
`Ty` also has no physical representation method. Compiler and executable
verification use `abi::representation` for explicit semantic-to-slot lowering. That module owns
`ValueType` and the lowering functions; the physical enum itself carries no
nominal types, binders or proof information. Bounded codecs stay with their
records; the shared decoding mechanism belongs to `kagari-base`.

```text
user, packaged core/alloc and provider .kgr + package scopes
  -> library assembly -> complete SourceSnapshot with one PackageEnvironment
  -> parse/HIR lowering -> Sema checking -> checked source views -> compiler admission
    -> compiler lowering/specialization -> verified MIR
      -> bytecode emission -> verified Compact -> VM preparation
                                             -> projection -> codegen/backend -> owned machine code

registered Rust entries/storage -> runtime installation
```

Place new contracts and algorithms directly in their semantic or execution owner.
Do not introduce forwarding crates, compatibility aliases or extra lowering stages
to hide a mixed responsibility. Standard-library authoring must reuse runtime's
shared native lowerers rather than implementing a second interpretation of them.

## Unified library registration

Core/Alloc and optional Std use independently verified executable images paired
with exact binding selector maps. The offline producer matches bundled selectors
and checked signatures, injects callback-free evidence and verifies the encoded
image. At installation, the Runtime authorizes those exact declarations, policies,
callable requirements and storage. SDK source profiles independently select the
authored documents and verify that each provider's source anchors match its image.

Application providers follow the same separation. A source session receives
authored documents and callback-free contracts. `HostPackage` separately seals the
engine's Native storage, Native/Host callbacks, Host schemas and fields. Source-free
linking matches the application's imports against that authorized installation.
See [embedding](spec/embedding-api.md#authored-source-providers).

### Numeric scalar library ownership

Runtime's [prepared scalar execution](architecture/runtime/scalar-execution.md)
uses explicitly generated, committed Rust regions for instruction definitions,
preparation and dispatch, with a readable handwritten control-flow skeleton.

`core::num` owns scalar conversions, defaults, parsing, reductions, integer
policies and float utilities. Script implements scalar Sum and Product with
ordinary ordered iteration. Runtime binds closed scalar leaves through
width-aware kernels and exact adapters. Optional `std::math::FloatMath`
owns extended math for `f32` and `f64`; stdlib binds the ordinary trait impls.
A selected std prelude or `use std::math::FloatMath;` brings that trait into scope.
Each concrete declaration retains an independent checked target.
The [closed trigonometric leaves](native-execution-architecture-design.md#ni07-scalar-math)
take only a width-matched float. Only in-process installed JIT code may
embed their addresses. Prepared Option
symbols and the ordinary pinned Option/tuple return handoff preserve GC and
generation ownership; generic execution
loops do not dispatch numeric method names or acquire another API catalog.

Width-matched Rust operations supply float computation, with local clamp validation
into `ScriptTrap` and explicit power adapters for quiet/signaling-NaN unit cases and
exact `i32` parity. The `powi` adapter computes an absolute-base magnitude and restores
the sign; these adapters do not promise direct host agreement for every input or
portable approximate bits. [Value semantics](spec/value-semantics.md#floating-point-utilities-and-math)
owns the precise contracts and
[versioned primary references](spec/value-semantics.md#precision-and-implementation-references);
[builtins](spec/builtins.md#numeric-scalar-methods) owns the finite API inventory.
The same declarations serve source and source-free installation without new
opcodes, constant-evaluation machinery or broader native admission. Unsupported
native bodies still fall back before entry, never replay after a trap.

### Documentation in registered modules

Authored APIs attach module prose with `//!` and item/member prose with `///`.
Analyzer reads complete Markdown from the exact retained syntax. Re-export
navigation preserves the canonical declaration and its docs; explicit impl docs
take precedence over inherited member docs. Completion may derive a summary
without replacing the stored text. Document results, mutation and failure rules
and useful examples, rather than repeating signatures.

Executable registration supplies no HIR syntax or editor locations. Documentation
does not affect executable type identity or binding compatibility.

### Registration API

`HostPackage::install` configures a package from exact trusted `ExecutableModule`
records. The SDK and runtime each validate the facts they consume. The package
supports typed Native callbacks, explicit receiver loans and checked managed
storage. Host fields use typed getters and prepared setters with the declared
mutability, and scoped Host reentry validates actor ownership before resumption.
The [embedding](spec/embedding-api.md#typed-native-registration) and
[Host interop](spec/host-interop.md#host-field-registration) specifications own
public signatures and failure behavior.

### Responsibility boundaries

| Owner | Current responsibility |
| --- | --- |
| `kagari-base` | Spans, cancellation and definition identity infrastructure |
| `kagari-types` | Semantic types and declaration headers, generic constraints and role metadata |
| `kagari-exec` | Executable declarations and Host schemas, call/layout/operation contracts, linked validation and bounded encoding; `abi` covers physical calls and representations |
| `kagari-std-source` | Authored `kagari-std` source, docs and prelude |
| `kagari-stdlib` | Optional std Rust adapters and verified portable provider installation |
| `kagari-runtime` | Core/alloc bootstrap and bindings; closed provider checks, linking, heap/host services and execution state |
| `kagari` | Acquire exact provider inputs, associate checked declarations with Rust implementations, and expose the sealed installation; separately publish authored editor documents |
| `kagari-hir` | Lower authored syntax and solve module imports |
| `kagari-sema` | Prepare source snapshots, check types and roles, and publish semantic facts and checked source views |

`TraitDef` is a shared types model; a particular Add or List declaration is an
instance owned by its library. Neither `kagari-types` nor `kagari-exec` constructs
the standard library, owns its public API inventory or requires a default global
catalog.
Split semantic and executable fields/algorithms at their actual responsibility
boundaries; this migration does not create one crate per type or verifier.

CLI, web and hosts select stdlib explicitly; SDK source installation uses its
optional `stdlib` feature. HIR, compiler, bytecode and generic Runtime have no
production dependency on stdlib. Source-only tooling receives documents and package
bindings, not an execution runtime. Standard adapters use generic checked Runtime
operations, not unchecked heap access. Semantic language-role metadata belongs to
`kagari-types`; executable role bindings belong to `kagari-exec` where needed for verification.
Neither is a library API inventory.

### Core traits and static declaration checks

[Collection literals](spec/collection-access.md#construction) retain their
written target as a type reference. HIR fingerprints include the form and
ordered operand links, so an edit from `Dual::[a, b]` to `Dual::[a: b]`
changes the operation. [Sema](../crates/kagari-sema/src/typeck/body/collections.rs)
records one receiver and its checked constructor and optional insertion
protocol per literal. Only reachable completed operands constrain the
receiver. Selection is independent of the container name.

[Lowering](../crates/kagari-compiler/src/source/lower/expr/collection.rs)
keeps the receiver in one temporary and interleaves ordinary calls with
evaluation. The existing liveness and suspension machinery retains that
receiver and an evaluated key across an awaited value. Construction points
at the target type and insertions at the item or entry. Repeat uses ordinary
call completion. No intermediate array, pair object, privileged Buffer
access or additional Compact instruction is needed for these operations.

The 31 language roles refer to ordinary trait declarations in packaged Kagari
source. Their signatures and documentation come from that source, not a Native
registration or a generated view. The optional stdlib implements or re-exports
these contracts without redeclaring them.

Lowering collects role facts from the owning source declaration and its attributes.
Checking requires canonical identities, visibility, uniqueness, completeness, binder, parent and member-shape
checks against [independent language requirements](../crates/kagari-sema/src/language/items/shapes.rs).
No foundation-admission flag or producer-supplied duplicate trait catalog grants
eligibility. Forward conversion metadata must match the exposed result type,
method and associated error contract; unsupported extra supertraits/bounds reject.
A copied `#[lang]` attribute or same-named application trait is insufficient.

Navigation uses the exact retained root or inline AST and physical spans, including
for bundled declarations reached through a re-export. Core iterator adapters such
as `MapIterator` are authored Script declarations, not installed providers. Runtime
installation still requires matching checked bindings for Native operations.

### Binary products and scope

The former declaration binary, decoder, regeneration example and source/product
comparison workflow have been removed. Native registration needs no separate
binary declaration format. The verified core image is bytecode, distinct from the
optional std provider image and user-program KBC/MIR artifacts.

Crate metadata analogous to `.rmeta` is deferred to a concrete design for Kagari
crates, separate compilation and build scheduling/parallelism. It must not be
introduced to carry declarations between an engine and its own registered modules.

## Synchronous calls and registered storage

[Closed Native bindings](architecture/runtime.md#closed-native-bindings) use
exact carriers. A `NativeFn` receives a `NativeCtx` and decoded arguments.
A `NativeLoanFn` instead borrows a declared receiver for the call, with no
collection or reentry during the loan. External Host state stays outside the
heap. Managed Native payloads have exact registered owners and must trace any
retained edges. A typed Script reference is not a Rust payload projection.

[Std collections](architecture/runtime.md#library-owned-collections) retain
ordinary Script fields and use object-local guards across callbacks. Stable
sort publishes complete permutations; hash callbacks run before committing a
pending edit. Cursor reads check structural revisions even after suspension.
[JSON](../library/std/std/json.kgr) builds and traverses the DOM via public
collections, exchanging a private text tape with closed codec functions.
[Random](../library/std/std/random.kgr) keeps the four stream words in Script
and commits only an accepted sample. Rust checks the signed range span.

### Prepared native type facts

Linking checks each import against the selected declaration, applied types,
ordered callable dependencies, result, storage and access policy. A closed
signature can mention applied types. Its prepared facts do not authorize a
second application or select a Rust implementation by runtime type. Live
arguments and results still require roots and actor-local validation. Ordinary
calls select current code; admitted frames and created closures retain their
selected execution authority.

Builtin comparison result contracts use the same TypeArgument preparation and enum
construction path. Each exact runtime-linked program member lazily owns at most two
closed result arguments: Ordering and Option<Ordering>. Operand validation precedes
first preparation, and the optional result is prepared only after rooting any inner
Ordering value. Reuse still validates the installed owner and declared enum member;
payload checks and ordinary result allocation remain. These facts retain immutable
provenance, without Values or executable leases, and disappear with the member's
runtime record. Reload cannot inherit another version's result arguments.
TypeArgument shares immutable validated type facts, memoized parameters, exact
type/provenance identities and enum layout applications. Nominal type application
prepares a successful admission proof once, retaining only the immutable program,
complete canonical layout identity and aggregate kind. Scope preparation can retry a
previously unavailable proof; failures/absent identities are not cached. The proof
does not retain layout argument bindings, Values or executable environments, so it
cannot create a cycle through a supplied argument's type scope. Value matching reads
that proof through the existing bounded layout-admission owner; genuine cross-version
comparisons and missing identities keep the full scoped fallback. Enum type admission
accepts any valid member, while pattern admission independently checks its tag.
Native enum construction retains its member-selection facts, but no longer provides
a separate member-by-member type matcher. Each prepared member pairs its applied
layout with the complete portable declaration identity resolved at preparation.
Named construction reads the prepared final segment; portable VariantRef admission
compares the full identity, including module, segment kinds and occurrences, before
using that layout. Repeated construction reads the retained member identity directly.
Independently authored equal handles remain valid; same-spelled foreign members fail. Payload scope and generation
still come from the applied layout, with existing owner and heap checks unchanged.
These facts belong to TypeArgument's existing lazy member list, adding no separate
global/call-site admission cache, frame field or executable root.
Core adapters return `Option<Item>` through their compiled `next` bodies, not a
native advance/commit kernel. A Native function returning `Option` instead uses
the checked result type and variant identity for its publication. A symbolic enum
handle in an authoring catalog is not a cached runtime layout.
Struct application checks are shared by
nominal preparation and host object binding; enum preparation belongs to the common
type-application layer. Its borrowed type view carries
the checked closed result alongside the original expression and supplying scope.
Container/tuple projections preserve both trees; arbitrary lexical children inherit
closed evidence only when they belong to the checked closed tree. Storage contracts
establish heap-type validity before exposing this evidence. Compatibility reuses the
closed result while still checking nominal provenance and genuine layout differences.
Debug builds assert that supplied closed facts contain no unresolved types.
Script collections and iterators use ordinary struct admission, not a separate
value matcher for each container. Runtime admission adds live-value and Host
retention checks, including nested tuples. A backing copy requires matching
element contracts, not merely equal physical widths.
These views add a transient borrowed pointer, without new retained descriptors, frame
fields, type caches or executable roots. Interpreter aggregate
construction, native enum preparation and host object binding share one layout-scope
preparer. Its lazily created program-root store retains at most 128 declaration/argument
scopes and 128 complete applied identities per aggregate kind; each member separately
retains at most 128 struct and 128 enum applications, including their immutable scopes.
These use the same bounded index as executable descriptors, with distinct ownership rules:
layout facts own immutable provenance and no executable leases or GC edges. Cache
eviction, store borrowing or retirement can require preparation again; existing
descriptors remain readable. Supplying versions remain part of the exact identity.
At linking, equivalent struct/enum layouts across members of one pinned program
receive a canonical identity. An applied template resolves that identity during
preparation when a matching linked layout exists; the application cache retains
the result. Linked identity tables retain locations in immutable bytecode, not duplicated
layouts, native links, Values or executable leases. Complete equality establishes
identity; a hash only selects candidates. Runtime-only applications normalize complete
shape and scoped argument identities under the same program. A scoped application may
reuse a linked identity only when every argument has the same supplying provenance.
Application preparation seals scope and identity together; consumers cannot modify the
scope afterward. Dynamic IDs start after linked IDs and are never recycled on eviction;
scope IDs are also monotonic within their exact program. Exhaustion, detached facts or
a borrowed store retain full compatibility checks when no prepared proof is available.
Same-program accesses compare complete canonical identities instead of whole layouts,
including equivalent scoped/unscoped producers and consumers across members. A distinct
prepared layout pair goes through the shared struct/enum compatibility admission owner.
The consumer's immutable program description lazily retains at most 128 successful
relations across both aggregate kinds, keyed by complete producer/consumer identities
and the producer version. A weak producer descriptor must also match exactly on lookup.
This pure type evidence remains usable after executable retirement and cannot keep the
producer's code or runtime resources alive. A lazy mutex protects optional evidence when
type facts cross threads; graph comparison runs outside the lock. Missing identities,
eviction or unavailable cache access retain full checks. A new version cannot inherit an
old proof, and a proof never authorizes execution, a heap handle or mutable access.
Raw type-expression checks retain full resolution and graph-comparison fallbacks.
A borrowed closed spelling does not replace a complete layout proof.
Every value access continues to validate heap ownership, slot generation and access.
Enum variant comparison goes directly through this shared admission policy after
runtime/variant checks; the older same-member/Arc shortcut is removed. Interpreter
patterns, native enum argument access and raw enum type checks borrow immutable
tag/payload storage. A field read copies one Value without cloning the payload list.
The enclosing frame/native argument retains the root, and the borrow ends before
collection, heap allocation or callbacks. Intrinsic enum equality, ordering,
formatting and error previews use immutable views. Script
hash tables retain their typed keys, not extracted Rust lookup tokens.
Reflection copies the type name and releases the view
before allocating the returned script string. Host nominal validation and SDK
Option/Result conversion project only the layout and bounded payload state before
type preparation or user conversion; the existing host/conversion roots retain
inputs. Native child converters may collect or mutate aliases after the borrow
ends. Public `enum_snapshot` remains an owning inspection API, not an internal
execution adapter; its copies do not root payload handles.
Standard-library enum consumers use one checked borrowed projection for nominal
declaration, member and payload inspection. Iterator/construction readers copy at
most one Value, comparison readers return a Rust Ordering, and propagation copies
a bounded branch/payload state. The borrow ends before type preparation, allocation
or reentry; existing argument roots and explicit payload roots retain live values.
New enum constructors allocate their own required payload containers. Propagation
preserves result-type failure precedence and converts only the declared payload.
[Execution diagnostics](spec/error-reporting.md) are independent of Result values.
Standard adapters use canonical enum identities from checked declaration contracts,
not a second signature inventory.

Linked functions own one layout operand table for struct/enum construction, enum
patterns and applied field access. Equal operands within a function share one entry;
the logical PC selects it without reconstructing type arguments. Closed operands are
prepared before candidate publication. Scoped operands prepare at their first original
instruction, using the frame's exact immutable type environment, and publish only
successful layout facts. The same prepared table serves later reads and constructions.
Each linked member lazily retains at most 128 function/environment applications
through the common bounded index, keyed by FunctionRef and complete EnvironmentId
including owner and generation. Function entry selects that exact execution descriptor;
the frame uses its existing execution reference without a separate application field.
Descriptors share immutable call/primitive tables, constants and layout operands, and
own their applied layout cells. Optional eviction cannot invalidate an active frame's
descriptor. A debug-only environment field checks application identity. These cells
store immutable layout provenance, not Values or executable environment leases;
runtime ownership and environment generation admission stay with the frame. No store
borrow crosses collection or callbacks. Closed execution allocates no application
index. This replaces per-operation type resolution and the separate scoped-field
argument copies; enum storage is a separate Runtime decision.

Typed callbacks borrow their enclosing synchronous call's program retention.
Public standalone conversion scopes and escaping handles retain independent leases.
Argument values snapshot before user converters, and custom Rust mapping checks
continue to execute before effects. This preparation does not change enum allocation,
mutation commit ordering or the collector algorithm.

## Interface dispatch

Interface GC objects reference runtime-owned receiver descriptors by checked IDs.
Rooted calls select a checked fixed slot without copying the whole table.
Receiver signatures and operations retain their concrete evidence. Immutable type
facts preserve origins; executable environments and parent/operation/application
caches use checked IDs.
Coordinated tracing reclaims cycles across metadata, heap objects and old programs.
Inherited calls retain the original root; escaping upcasts publish normal checked
GC interface values. Metadata sharing does not replace GC roots or code ownership.

A trait with a method-local generic member is static-only, including when the
member is inherited. Static calls specialize; fixed-slot interface calls may
still carry concrete operation, construction and normalization evidence.
Native concrete-result adapters validate the return and box it through the
pinned interface table. Runtime dispatch does not infer types, search
implementations or specialize code.
See [traits](spec/traits.md) and [native declarations](spec/standard-declarations.md).

Bound-derived interface construction has one evidence owner in
[kagari-exec](../crates/kagari-exec/src/call_contracts/construction/evidence.rs).
A requirement names the source receiver and complete applied interface, separately
from method requirements. A caller supplies an exact implementation application
and its dependencies or an existing interface view. Empty traits require evidence
even though they have no method slots. Sema selects the proving bound; compiler
lowering specializes it and emits the concrete table selection. MIR and bytecode
validate receiver and target identities and selections without source analysis.

Tuple operations compose element capabilities. Compatible tuple interfaces use
concrete intrinsic bridges deduplicated by supplying module, receiver and applied
interface. ABI, MIR and bytecode checks retain the tuple shape, element bounds,
selected adapter and dependency evidence; intrinsic bridges do not enter ordinary
implementation search.

Checked construction retains the selected witnesses. Inventory
membership alone grants no capability. Existing environment, method-application
and interface-description owners carry the selections; their identities include
receiver/target type provenance and selected table/dependency-environment identity.
Associated output TypeArguments retain lexical layout provenance even for
methodless traits. Immutable type facts contain no executable selection cycle;
checked environment IDs trace the actual supplying programs and dependencies.
Construction releases transient frame borrows before allocating through the normal
interface snapshot/payload validator. Reload preserves retained type provenance
while ordinary calls select current code.

The design separates specialized instantiation as in
[Rust monomorphization](https://rustc-dev-guide.rust-lang.org/backend/monomorph.html)
from shared type/conformance evidence, following the principle described by
[Swift generic metadata](https://github.com/swiftlang/swift/blob/main/docs/ABI/TypeMetadata.rst#generic-argument-vector).
These living references were consulted on 2026-10-21. Kagari retains its own
verified artifacts, precise GC, host scopes and generation pinning; neither
runtime's memory layout or lifetime model is imported. Existing supported native
paths retain their capability checks and interpreter fallback; concrete emission
does not imply new native backend coverage.


## Definition identity ownership

`ModuleIdentity` names a module independently of any analysis or runtime. Clones
share immutable storage: a `PackageId`, the concatenated UTF-8 path, and per-segment `u16` end
offsets. Equality and ordering use package and segment values, not addresses.
A cached hash accelerates in-memory map lookups; it is not a persistent
fingerprint. See [module identity and limits](spec/module-loading.md#module-identity-and-package-roots).

[`DefinitionId`](../crates/kagari-base/src/identity/definition.rs) is the shared,
immutable declaration name used by HIR, Native/Host declarations, contracts, MIR,
bytecode and Runtime metadata. A root names a module; each child adds a kind, name
and occurrence. Clones share the parent chain, but independently constructed equal
names compare equal. Cached hashes and allocation identity are not persisted.
Constructing a name checks its path limits, not whether it exists or is accessible.

Graph nodes, namespace owners, dependency edges, checked source exports and
compiler request/instance indexes use `ModuleIdentity`. `NamespaceCatalog` owns the
association from source units to logical owners; a module name alone cannot resolve
a foreign unit, establish a module's existence or grant access to its members.
Source references require the matching file, revision and HIR arena. Definition
roots do not register lexical module prefixes; the namespace catalog owns the
actual hierarchy. Module order and reachability use the exact logical identities.

### Executable identity

The compiler plans bodies independently of declaration collection. Its instance
keys lower to [`ConcreteFunctionIdentity`](../crates/kagari-exec/src/exec_types.rs).
An authored callable uses its declaration and applied arguments; a static
initializer uses the exact static declaration and has no callable dispatch entry.
A generated entry uses the module root for placement, not as a function name.
`GeneratedEntry` describes its role and carries the remaining identity:

- Closures and async blocks record their exact enclosing instance and a non-trivia
  token ordinal. Async resume bodies record the exact factory and need no site
  index; an async block already is a Future body and has no separate factory.
- A callable adapter records the enclosing instance, site, receiver and applied
  interface. `run<i32>` and `run<bool>` therefore cannot share an adapter even
  when both convert the same receiver at the same site. Trivia-only edits keep
  the identity but update debug spans.
- A relocated local function keys by receiving module, exact authored local and
  its own arguments. Separate origin evidence checks its authored signature and
  preserves source/debug ownership; it does not create a receiving declaration.
- A generated interface table keys by receiving module and either its closed
  receiver/interface application or its shared tuple protocol/arity. An authored
  table keys by its impl declaration. Applications add ordered binder arguments;
  wrappers add the exact trait member. Helpers, wrappers and tables each keep
  their own binder scopes. Generated tables do not extend ordinary impl lookup.

Compiled keys are not slot numbers or execution authority. MIR and bytecode
reconcile `BodyClassification`, exact parent and creation roles against the body
inventory independently of debug names. Reload compares complete keys, but
retained closures, Futures and admitted frames still use the selected body and
type environment; ordinary inner calls still select current implementations.

### Membership and authority

- **Source:** HIR solves module imports; Sema checks uses against the current
  namespace and declaration records.
  `CheckedProgram` retains the root's checked module closure; compilation admission
  checks referenced declarations in their owners and matches provider evidence to
  the applicable dependencies. Equal names do not make a source address or body
  fact usable in another lowering or analysis.
- **Executable** — [MIR](../crates/kagari-mir/src/verify/ownership.rs) checks
  source-derived references against its declarations and linked suppliers.
  [Compact](../crates/kagari-bytecode/src/catalog.rs) independently checks
  the final graph. A direct call needs an ordinary body, a visible owner,
  access and matching argument and result types. A dispatch row also
  requires the exact receiver, view and ordered slot contracts. The
  caller cannot grant itself access by providing a matching signature.

- **Native/Host:** `ExecutableModule` records are validated against actual local
  declarations and explicitly supplied providers. An imported requirement is not
  a declaration or a complete provider. Registration and linking check storage,
  paths, signatures and bindings against the supplying records before publishing.
- **Runtime:** Loading shares the immutable verified product and links it to the
  recipient's providers and installation-owned state. Public paths use the verified
  export graph; equal declaration names do not identify a product version, a
  Runtime, or a live installation/generation. Prepared calls and types retain their
  supplying evidence and still require ownership, borrow and generation checks.
  Checked [publication correspondence](architecture/runtime/reload.md) can
  transport selected declaration/binder keys between generations of one installation
  without rewriting the executable or changing the supplying type provenance.

For example, independently constructing the name `dep::Point` lets a verifier
look up the same key, but does not make `Point` present. A linked caller must
reach `dep`, and `dep` must actually declare `Point`. At execution, matching that
name still cannot admit a receiver from another installation.

### Wire encoding and version identity

Specialization seeds aggregate layout and implementation queues in exact definition
order. Associated layout dependencies, callable requirements and collected Host
type declarations use that same semantic ordering. This keeps layout/native slots
and emitted bytes independent of name allocation order, without changing source expression
traversal or evaluation order.

[`identity::wire`](../crates/kagari-base/src/identity/wire.rs) retains the existing
portable KBC/MIR identity dictionaries and four-byte file-local references; format
and ABI identifiers are unchanged. Encoding collects referenced names and their
ancestors in canonical order. Decoding rejects out-of-range references, duplicate
identities, invalid parent order, paths above 64 segments and dictionaries above
one million records. It resolves references to shared names and drops the temporary
index. Dictionary entries do not declare anything, and decoding is not verification.
Existing envelope and type limits still apply. Executable keys use a separate
[flat chain codec](../crates/kagari-exec/src/exec_types/wire/module.rs): at most 64
entries, each enclosing reference pointing to its immediate predecessor. Terminal
entries have no parent. Type and node budgets account for the complete key,
including enclosing instances and typed bridge payloads. Decoding reconstructs
shared in-memory entries only after the count and parent order checks.

The standalone type-set codec owns private flat node records containing file-local
references. Encoding orders associated bindings by those references, including their
paired value subtrees; ID allocation order is not wire order. Serde bounds the flat
node/binding vectors, then explicit decoding checks shape, depth, canonical binding
order and references while building semantic types. It creates no execution evidence.
The type-set path does not instantiate the semantic type model with file references.

Common native declarations, external type schemas and path requirements use the
same codec-owned declaration/type records in KBC and portable MIR. Each codec
visits the referenced names and builds a canonical file table before
encoding. Decoding checks that table, resolves file references into IDs and checks
bounded shapes before semantic verification. Fields, parameters, concrete trait
arguments and path segments retain their contract order. There is no standalone
host declaration envelope, parallel host value tree or host-only ABI summary.
Canonical program/module hashes cover the surviving requirements; public ABI,
dependency and path summaries retain their distinct validation owners.

Public ABI fingerprints use opaque PublicItemRecord values at the contract owner,
with declaration records at kagari-types. Signatures, constraints, trait members,
conversion/default applications and interface/inherent tables encode IDs through
an explicit canonical table. Type expressions reuse the bounded flat WireType
codec; nominal associated-output keys and values are encoded together in file-key
order. Decoding resolves directly into semantic facts without ABI validation
or executable evidence. Artifact and reload owners retain their verification and
publication checks. The fingerprint API accepts specific program, module, artifact
or public-item inputs rather than arbitrary representation-rebindable records.

KBC's private artifact wire records serve file encoding/decoding, encoded-size
admission and program/module/artifact fingerprints. The same fixed records cover
functions, instruction operands, interface tables, parent mappings and claimed
verification summaries, composing the shared contract and Host codecs. Decoding
returns unverified records; serialized summary flags grant no executable authority. Header/ABI, resource,
content hash, graph and loader validation remain at the artifact owners.
Native-input correspondence requests complete canonical program bytes from this
wire owner through `encode_program_facts`, which checks collection and encoded-byte
bounds and cancellation. Both the sealed expected program and
fresh MIR lowering use this same fixed conversion. Exact bytes, including floating
payloads and debug origins, must match; fingerprints do not grant correspondence.

MIR's codec owns fixed module/function/block/instruction records and composes the
shared layout, Native callable, semantic-slot, module-ABI and Host records at their
contract owners. It never serializes a semantic MIR model instantiated with file
references. Encoding reads the verified records and checks the bounded wire shape
before publishing bytes. Decoding resolves the dictionary into unverified records;
verification rebuilds executable analyses. Shared Host wire conversions accept the
caller's cancellation token, including member and value-node traversal. Reference
conversion, record shape checks and executable verification remain separate steps.

`VerifiedProgram` owns a private `Arc<VersionToken>` created at verification.
`same_version` compares the root and token allocation identity. Clones preserve
the token; independently prepared equal bytes do not. The token owns no bytecode
and grants no execution authority.
authority. Runtime/epoch admission and actual callable/native dependency leases remain
separate, as specified by the [module store](spec/runtime.md#module-store).

Retained declaration names keep their own immutable ancestry, not a registry or
an executable lease. Type/layout holders can still retain their supplying program's
immutable code after executable retirement; [R13](review.md#r13--type-and-layout-provenance-retains-retired-code)
tracks that separate ownership issue.

## Persistent module state

Module statics separate three owners: immutable `StaticContract`/`StaticDescriptor`
records, runtime installation-owned cells, and checked per-generation bindings.
A source `StaticItem` owns its initializer body independently of ordinary functions;
checked lowering emits a private synchronous initializer and typed module accesses.
MIR, bytecode and artifact verification preserve declaration/supplier identity,
complete semantic types, access and initializer authority. They do not infer those
facts again from source or current values.

For example, after v1 increments `COUNT` to 100, publishing compatible v2 leaves
that same cell at 100. Retained v1 computations and new v2 frames both see and may
update that cell; ordinary calls from either select current implementations.
A separately installed root gets a different cell. An unread static still runs its
introducing generation's initializer recipe when v2 first accesses it, but ordinary
calls within that recipe select current helper bodies. Ready values and Failed states
remain unchanged by publication. Reload never implies a reset or snapshot restore.
The [activation contract](spec/module-activation.md) owns the compatibility rules,
including fixed direct initializer expressions/bindings, private schema checking
and candidate denial.

A cold access enters the retained recipe's `ExecutableModule` through ordinary frame
admission and shares cancellation, storage and session state. A private frame-owned attempt
settles success or failure; immediate shared completion prevents swallowed recursive
reentry from publishing success. A rooted return survives frame retirement and full
semantic admission before publication. The driver retries only the access instruction,
not prior index/RHS effects. Active attempts deny asynchronous work and parking;
there is no nested interpreter or new root session. Readonly inspection never invokes
an initializer. See [failure semantics](spec/failure-semantics.md#static-initialization-failures).

Joint GC traces installation/program bindings to cells, Ready values and pending
recipes. Immutable descriptor provenance is not an executable root. Clearing a stored
callback or releasing an installation permits otherwise unreachable code/state cycles
to retire. Stored `HashMap`/`HashSet` lookup protocols retain their checked key
relationships and select current Hash/Eq callback bodies per lookup. Users own stable key semantics across updates; publication
neither rehashes tables nor pins old protocol execution. Roots, reentry, cancellation
and borrow safety remain enforced even when user key semantics are broken.
Named callable/interface operations use current implementations; retained computation
bodies keep exact execution authority. Content comparison remains a separate
caller-selected operation.
[Runtime storage](spec/runtime.md#persistent-static-cells)
and [collection semantics](spec/collection-access.md) own those distinctions.

Linking resolves a generation's binding to one stable actor slot.
Runtime owns the cell, its current value and the initializer recipe.
A [linked JIT read](spec/jit.md) can recognize a ready reference
directly in the same root table the collector scans. No access scans
historical generations or all cells. Type and value admission, publication
and collection retain their own semantic and graph costs. Unsupported
native accesses select interpreter fallback before entry. No failure
restarts a computation after effects.

The design draws on [Rust 1.90 LazyLock](https://doc.rust-lang.org/1.90.0/std/sync/struct.LazyLock.html)
for distinct construction/first-access ownership and [Java SE 25 initialization states](https://docs.oracle.com/javase/specs/jls/se25/html/jls-12.html#jls-12.4.2)
for persistent failed initialization. Kagari instead has installation-local traced
storage, individual declaration initialization, no blocking/default-value recursion,
and its existing cancellation/quarantine semantics. ERTS `persistent_term`'s global,
read-mostly copy/update model is not adopted. Typed generation bindings and joint GC
are necessary for Kagari's shared-state/pinned-code boundary, not performance shortcuts.

## Live installations and publication

`Engine::link` creates a linked program with exact installed provider bindings.
`Program::into_shared` enables compatible publication for its independent actors.
The [SDK](spec/embedding-api.md#hot-reload-api) stages an independent
patch or lowers a source edit against the captured installation. Both
routes use the same checked changes and atomic commit. Preparing and
publishing run no script or Host callbacks. Existing actor-local statics retain
their value and original lazy initializer contract. Module and function-local
statics share the same storage model. See [shared program publication](architecture/runtime/reload.md)
and [module activation](spec/module-activation.md#live-installations-and-call-selection).

### Scope of compatible updates

The installation preserves
[every published concrete contract](spec/module-activation.md#compatible-declaration-changes)
including private named applications, layouts, dispatch and service
bindings, public paths and static recipes. Compare stable identities
and retain the cumulative requirements of old callers. No heap scan,
signature adaptation or state migration. Reject an incompatible update
before commit and leave the previous publication usable.

Sema checks edited declarations against installed headers, including
generic bounds. If an old Future can still call `process<Player>`, a
source edit to `process` must update that application even if new code
has no such call. Runtime never specializes missing code.

### Incremental hot reload

Keep complete verification for initial loading. Publish an
immutable revision that shares unchanged code and directories. Replacing a
body changes its stable slot's target. Append checked functions, types,
relationships for new receivers, nonconflicting exports and lazy module or
function-local statics. Preserve installed definitions and existing paths.
The host deploys a new installation for structural changes.

The compiler selects affected source owners and concrete instances. Bytecode
checks changed bodies and affected invariants against the resolved base plus
additions. Runtime owns the exact base transaction, backend dependency
invalidation and actor adoption. Selected computations retain their code
units independently of unrelated implementations. See the [ownership walkthrough](architecture/runtime/reload.md).

Apply [ordinary bounds](spec/bytecode/patches.md#incremental-verification) to the
input, work performed and resulting installed program. A replacement
reuses its slot. Check any change in code size and all additions against
the same capacities as a fresh installation. Retained computations keep
their actual allocations alive until release. No separate evidence quota
can disable patching of an otherwise eligible installation.

### Temporary scripts on an actor

**Deferred design.** A host may eventually run an independent ordinary
Program on an existing actor through an explicit reference to an installed
game. This requires cross-installation linking. Today's public lookup and
loading APIs do not provide it. Keep the same driver, checked calls, GC,
Host isolation, limits, cancellation and async scheduler. The host chooses
the lifetime. There is no separate evaluator or privileged access mode.

For example, the host passes the actor's rooted Player to a repair
function that calls the game's public `set_level(20)`. The original object
changes. A call into a game service sees that actor's existing game static
cells. The script owns its own declarations and statics. Completed writes
survive a later trap, cancellation or script retirement. A host requiring
atomic repair must use an explicit business transaction or validate and
commit through a game operation.

- Compile against a versioned public contract. Bind to the host-selected
  installation and verify the actor, generation and actual required
  exports before entry. Equal names, versions or bytes cannot select an
  instance. Use only already available concrete game applications. Reject
  missing specializations before execution. Script-local generics use
  normal compilation.
- Keep the two publication units separate. A game update compares game
  versions only. The script may rely on contracts already preserved by
  the game. Attaching it cannot add script bodies or private demands to
  game history. Its ordinary calls follow the bound game identity and the
  implementation current after actor adoption.
- A suspended task, Future or escaped callback retains its script code,
  captures, types, roots and provider bindings while needed. Dropping
  a handle cannot unload reachable code. After the last owner leaves,
  ordinary reclamation may release it. Suspension does not isolate state.

See the [linking requirements and acceptance cases](review.md#temporary-scripts-referencing-existing-installations)
and the [Compact boundary](spec/bytecode.md#references-to-an-installed-program).
The API and representation remain open.

## Runtime Model

The [Runtime architecture](architecture/runtime.md) owns the implemented Runtime.
Its six execution subsystems link code, run the VM, manage the actor heap, guard
external Host state, install Native adapters and drive tasks. SDK entrypoints
compose those same owners.

Checked source lowers to verified MIR and emits `CompactOp(u32)` words. The
bounded `.kbc` v2 codec carries those words and exact tables. Independent program
verification checks typed scalar/reference banks, call and branch targets, source
origins, static recipes, Native/Host contracts and retained publications before
Runtime linking. A source attachment augments inspection while the executable's
identity and validation remain the same.

Each actor has private roots, mutable state and a lazily allocated VM scratch.
Kagari uses a nonmoving paged heap. Enums use the [managed slot ABI](architecture/runtime.md#values-and-roots),
with immediate storage for eligible small values on 64-bit targets. Whole
object-safe dynamic interfaces retain exact associated type applications.
`Iterable::iter` returns its selected `Iter` with `Iterator<Item = Self::Item>`.
Sema records both applications. Instance planning substitutes each separately,
including nested output projections. A dynamic conversion can still have a
direct pull. The [collection interfaces](spec/collection-access.md#shared-interface-surface)
choose erasure through `dyn_iter`. The [Core adapters](../library/core/core/iter.kgr)
store the selected cursor types. Function-typed callbacks retain their own
dispatch and captures. A private `Current<I>` exposes an existing cursor
to generic consumers without a fresh conversion or restart.

Direct Host fields match exact
registered identities and access. Rust state is external to the heap. Native apps
and Host reentry use scoped loans and validate carrier, actor and generation.

GC checks belong to rooted allocation and backing growth. Automatic execution
cancellation is an independent, default-off Cargo policy, not a per-actor option.
The [execution specification](spec/execution.md) defines the observable boundaries;
[Runtime architecture](architecture/runtime.md#execution-policy-and-allocation-boundaries)
describes their ownership.

An ordinary call selects current code. Created closures and cold Futures, admitted
frames and queued invocations own the selected body and type environment. Their
ordinary inner calls select current code after publication. Static values persist
inside their actor. Compatible updates publish staged executable metadata and run
no initializers or candidate callbacks. Execution is not charged. Completed
operations retain their effects across traps and
cancellation. See [execution](spec/execution.md), [activation](spec/module-activation.md)
and [Host interop](spec/host-interop.md).

## Embedding API

The [SDK](spec/embedding-api.md) owns three embedding types. An immutable
`Engine` shares a sealed Runtime engine, actor defaults and optional source
provider evidence. It opens an isolated `SourceSession` per compilation.
A source-built `Program` owns the linked image, current checked program,
admission facts and a declaration view of the same winning input. The view
retains the edit base, with independently owned supplier results intact.
Exclusive local scratch can be released once the checked program owns its
bodies. A binary installation needs no source replay state.
`SharedProgram` adds a revision coordinator shared by clones. Runtime owns
the actor, typed and dynamic handles, root leases and checked execution. Its
source-free contracts have no dependency on SDK compilation.

During update preparation the SDK captures the baseline and Runtime pins its
committed base. The builder checks that the baseline is still current before
input acquisition. Source lowering receives that base's retained demands and
headers. All I/O, compilation, verification and linking occur outside the
coordinator lock. Commit rechecks revision identity and cancellation under the
lock, publishes through Runtime and swaps the prebuilt replay state. The
retired capture is released after unlocking. Actors never take this lock.
Dropping the last program handle releases replay inputs independently of live
actors and their provider leases.

A supplied replacement keeps the document identity. Detached revisions
use a process-wide counter disjoint from the consecutive generations of
a database writer, so sibling drafts cannot accept one another's spans.
Revision numbers identify locations. Only the coordinator can authorize
publication. Sema narrows update checking to the edited member and those
whose lexical references cannot detach from the catalog when it proves an
immediate body replacement against the same root and declaration workspace.
It rebinds unchanged checked members to the new catalog in installed order.
Other edits use the ordinary program comparison. Both routes produce the
same [change inputs](../crates/kagari-sema/src/program/update.rs) for
lowering against the installed concrete demands.

### Host data interaction models

Choose a model by asking who keeps the data alive, where a write takes
effect and how long the other side needs access. A call can combine several
models. The [SDK registration table](spec/embedding-api.md#ownership-models)
groups declarations into Value, Native and Host. Shared uses a Native
declaration with an immutable Rust owner. Root, Borrow and Exchange describe
how a caller retains, accesses or hands off data.

| Model | What crosses the boundary | Lifetime and effect of a write |
| --- | --- | --- |
| **Value** | Scalars, owned strings, DTOs and [converted collections](spec/embedding-api.md#value-collections) | The recipient owns the converted data. Editing a copy leaves the source unchanged. Explicit root fields retain their referenced identities. |
| **Native** | A managed object with a [registered Rust payload](spec/host-interop.md#native-payload-accounting) | The actor heap keeps the payload alive. An authorized exclusive edit updates the same object for all aliases. |
| **Shared** | A strong share of an [immutable Rust snapshot](spec/embedding-api.md#rust-snapshot-ownership), such as `Shared<Skill>` | Readers can share the allocation across actors. A projected child keeps its owner alive. Updates require a new snapshot. |
| **Host** | A [checked proxy](spec/host-interop.md#external-host-access-and-scope) for live Rust state outside the Script heap | An authorized write changes the Rust object. A scoped capability expires on activation exit. A durable registration remains revocable even while a proxy is rooted. |
| **Root** | Rust retains an [actor-local reference](architecture/runtime.md#values-and-roots), such as `StringRoot` or `NativeRoot<T>` | The lease preserves identity across calls and GC. Access still requires the owning actor, the exact type and any live authority. |
| **Borrow** | A temporary view into storage kept alive by its owner, including [Script text](architecture/runtime.md#scoped-native-values) and [fixed numeric arrays](spec/embedding-api.md#fixed-numeric-array-loans) | Shared readers may coexist. A writer needs exclusive access and changes the original storage in place. The view ends before collection, reentry or suspension on that actor. |
| **Exchange** (proposed) | A producer hands a completed buffer to a consumer through a [persistent channel](host-bulk-data-exchange-design.md#bx02b-persistent-exchange) | The channel owns the backing storage across calls. Publication transfers access to initialized data. The producer may reuse that storage only after the reader releases it. |

For example, a renderer can retain a Script frame array between ticks
using `ArrayRoot<i32>` (**Root**). Keeping the array alive does not freeze
its pixels. With **Borrow**, the renderer reads the pixels
as `&[i32]` until Script resumes. A render thread that still needs
this frame while Script draws the next one can take an owned copy (**Value**).
With **Exchange**, the reader would hold the completed buffer while Script
writes a different one.

[Current embedding contracts](spec/embedding-api.md) govern available APIs.
[BX02a](host-bulk-data-exchange-design.md#bx02a-single-activation-external-views)
would let Script borrow Host memory for one synchronous activation.
[Layout-checked records](host-bulk-data-exchange-design.md#bx03-layout-checked-records)
would extend the eligible element types. Call direction, async scheduling,
backend optimization and foreign-language bindings preserve the chosen
model's lifetime and access rules. A detached [completion](spec/embedding-api.md#detached-completions)
can deliver only an owned reply of an approved type. It cannot extend a
temporary loan.

### User-facing resource settings

Ordinary users can run with defaults or set just two
per-actor limits on `RuntimeLimits`. Both fields are `usize` byte counts.

| Field | Default | Scope |
| --- | --- | --- |
| `max_stack_bytes` | 8 MiB | Committed VM execution storage, including frame records, value banks, code leases and cleanup records. Synchronous reentry shares it. |
| `max_heap_bytes` | `usize::MAX` | Live GC-managed storage, including checked backing growth. The default imposes no additional heap quota. |

Use [`EngineBuilder::with_runtime_limits`](../crates/kagari/src/engine/builder.rs)
to set defaults. On both `Program` and `SharedProgram`,
[`actor()`](../crates/kagari/src/program.rs) inherits them and
`actor_with_limits(limits)` overrides them for that actor alone. For
example, a host can set a 256 MiB heap on one actor and inherit the
default stack via `..RuntimeLimits::default()`. A larger application or
a hot fix needs no extra program, compiler or reload settings.

These fields do not bound process RSS, arbitrary Rust allocations or the
embedding thread's machine stack. Keep [Native stack checks](spec/security.md#execution-control)
independent. Expose no logical frame count, instruction allowance, program
size preset, verifier counter, JIT work limit or patch quota in this API.

**Specialized controls stay separate.** Hosts that exchange owned values
can opt into `ConversionLimits` for depth, nodes and string bytes. Hosts
using the JSON adapter can set `JsonLimits` for input and output bytes.
Keep parser, constant evaluation and diagnostic settings on source tooling.
The optional [cancellation feature](spec/execution.md#opt-in-execution-cancellation)
supports host-driven interruption and watchdogs. JIT selection, arithmetic
overflow behavior, libraries, output, async scheduling and module registration
remain independent choices. None adds a required resource setting.

## Debugger and Tooling

The interpreter-first debugger uses source maps, safe points, rooted frame/value
inspection and module epochs. IDE/DAP transport belongs outside runtime.
DebugProtocolAdapter is the implemented boundary; see [debugger](spec/debugger.md#adapter-boundary).
Current pause notifications are snapshots, not interactive execution stops.
The [queued debugger design](debugger-design.md) preserves the Rust call chain by
waiting on the executing host thread; live command control and DAP remain unimplemented.
Attached observers force pre-entry fallback when native code lacks callbacks.
Ordinary reflection stays within declared metadata and member adapters.

### Language server foundation

`kagari-analyzer` has a protocol-neutral query library and a separate LSP binary.
The library's `AnalyzerQueries::queries()` borrows a `ProjectView` as `SnapshotQueries`.
Declaration, signature, selected-body and whole-module queries use that view's exact
sources and facts at the required depth. Scope, declaration-site, reference-token
and navigation indexes are demand-built. Calls, documentation and completion
presentation live here, while Sema shares semantic member eligibility. No
HIR/Sema/compiler/SDK production dependency points back to analyzer. See the
[query contract](architecture/hir.md#editor-query-views-and-indexes).

The binary defaults to stdio. TCP listen/connect are restricted to loopback.
Stdout contains only LSP frames and trace goes to stderr or a designated file.
It supports ordered UTF-16 incremental synchronization and complete replacements,
open-file push diagnostics and lint, completion, navigation, code actions,
selection ranges, whole-file and range formatting, and live workspace-folder
and configuration updates. See the [query and publication design](lsp-architecture-design.md),
[editor guide](../editors/README.md#language-server) and
[remaining work](implementation-roadmap.md#toolchain-distribution-and-modes).

The library depends on Sema, HIR, syntax and source, not SDK/runtime execution.
The LSP main loop exclusively writes the shared physical `SourceDatabase`, per-root
package graphs, request state and diagnostic buckets. Detached discovery reads the
frozen overlays and disk and returns path-keyed observations; only the main loop
assigns live `FileId`s. It rejects superseded root IDs and retries a scan whose disk
observations conflict with a sibling root's newer accepted bases, even under a live
overlay. Published package bindings and Host export identities belong to each context,
not the shared physical file. A loose file under a root uses its Host exports and
[Std profile](spec/packages.md#editor-declaration-exports). Rootless files
receive all embedded libraries and no project exports.

[The group inventory](../library/std-profile/src/lib.rs) has no executable
or source dependencies. Both the feature-gated installer and the editor
use its dependency graph. [The source projection](../library/std/src/profile.rs)
shares immutable documents across views. Changed selections replace the
affected projection through normal context versioning. A [file URI](../crates/kagari-analyzer/src/library.rs)
for a built-in maps to its embedded file ID. The read-only cache never
participates in the physical database, diagnostics ownership or editing.

Ordinary edits use the committed disk observations and the current overlays.
The package loader records the ordered module declarations that drove its search.
A worker inspects edited sources in their existing roots. If declarations and
the physical document bound still admit the same graph, Main
replaces the edited text in affected projections using their existing bindings
and package scopes. A malformed leaf can keep its bindings. Recovery in an
ancestor that used to declare children requires renewed discovery. Opening,
closing, saving, program-input watch events and explicit refresh still acquire
disk inputs. A silent disk change can remain invisible through subsequent typing
until one of these refreshes observes it. Accepted observations also invalidate
other roots that consume the changed shared base.

The semantic coordinator initializes and mutates Sema databases and returns
immutable views. Body checking uses the imported declarations recorded for
authored paths and direct bindings by HIR. Checked type surfaces are shared
within a view. Portable type identities still need an accessibility check at
their point of use. Each live context keeps its database across input revisions.
Removing a context releases its handle and cancels the outstanding build;
an in-flight job releases its own handle when it stops.
Each physical source allocation reuses live projected bindings by logical module
identity. Sema's exact-provenance document cache touches the active inputs before
eviction. Signature replay can reuse a matching declaration and participation key
when recovery errors stay inside balanced executable bodies.
The main loop publishes ready views alongside the captured physical snapshot. An
interactive request retains only the source and owning views it actually uses. A
request awaiting those views occupies no worker and cannot adopt a newer text revision
or silently switch an already bound root/context. Syntax-only requests use a separate
serial worker. For formatting, workspace creation and option-file notifications
queue an immutable snapshot of just the root's layout options on that worker.
Both formatting methods use the snapshots ordered ahead of their admission.
Settings-only changes do not refresh executable or semantic inputs. Before
returning a verified edit, Main checks the exact source revision and open-document
epoch. The open-file diagnostic lane debounces independently, merges
Sema and optional `kagari-lint` contributions by context, and rejects mismatched
run, context or buffer versions. Lint checks only the selected open files and
inherits policy from the ancestor declarations. `kagari.lintEnabled` defaults
to true and can change during a session.

A direct edit invalidates stale diagnostics immediately. To avoid blinking
underlines, [publication](lsp-architecture-design.md#edit-invalidation-and-outgoing-clears)
can hold an outgoing empty notification for up to 40 ms from the first
invalidation of the focused file. Later edits cannot extend the deadline.
Publish current errors as they arrive. Confirm a clean file only after all
current owners have supplied their open analysis and enabled lint. Closing
the file, changing ownership or starting fresh discovery ends the wait.

Closing a buffer reveals any retained base without mutating older snapshots. Client
versions can advance even when bytes, and hence source revisions, are unchanged.
Each notification applies its edits in order to a temporary buffer before publishing
one revision. UTF-16 edit columns past the line end clamp to the end, and an invalid
line or surrogate boundary rejects the batch.

The lexical index updates physical-file summaries on a background worker.
Its identifier and alias postings narrow cross-file lookups. Semantic references
and refactorings confirm each site in the retained consumer views, including
downstream package selections. An incomplete index falls back to checking the
eligible scope. Document outlines include source signatures. Adjacent
imports can fold together. Workspace symbols match package, module and
written receiver paths in syntax outlines without preparing semantic
views. Project matches precede dependencies and libraries. Read-only
library files can lead back to callers in consuming projects.

Definition, references and rename keep declaration identity through aliases
and alternative patterns. A rename checks affected spellings, including
unaliased import leaves, glob readers, generic parameters and implicit
pattern bindings. For an inherent constant, also check whether the new name
would capture an unedited trait read, even across a visibility boundary.
Rename edits use the captured open URI and client version when supported;
a document reopened at the same version has a different lifetime.
A single named `use` can introduce both a type and a value. Completion and quick fixes share the [conflict checks](../crates/kagari-analyzer/src/ide/imports/conflicts.rs)
with rename. Where an import could change an existing binding, qualify
the new reference if that path resolves to the intended target.

Completion uses the retained physical syntax to distinguish a new name
from a use, including at an incomplete initializer or missing closing brace.
The cursor selects a logical module, then the required signature or body.
Checked destinations guide field shorthand, patterns, closures, tuple
constructors and member calls. Missing trait methods can carry an anonymous
trait import when receiver lookup agrees. External module names come from
approved package directories and overlays. Local and member lists allow
client-side matching. Auto-import matches reachable spellings by prefix,
substring and, from three characters, ordered subsequence. Lexical postings
exclude only semantic sources they cover at the selected physical revision.
The response defers empty-prefix auto-imports and limits published import items
after all owning views agree. This limit does not apply to program validity.
An import completion includes its non-overlapping `use` edit immediately.
Clients can filter the list while typing and accept a candidate even after
the original revision has expired for documentation resolve.

A [derive request](spec/syntax.md#built-in-derive) links to the virtual
Core trait. A method use links back to the requested name when the
generated implementation applies. Conditional Debug can instead use
automatic formatting, so the analyzer resolves that distinction in the
caller's scope. Hover and [public API documentation](../crates/kagari-analyzer/src/documentation/implementations.rs)
render the checked bounds and hide inaccessible predicates. For a method
on an inferred, inaccessible receiver, show just the supplier signature
and documentation. Completion resolve keeps the authenticated request
range and reads the checked method's Core documentation on demand.
The authored syntax query stays separate. There is no editable generated body.

The initial completion response includes checked type or signature detail
where available. A matching parameter or field name breaks ties between
suitable values. Unknown types retain ordinary scope ranking. Markdown
is resolved on demand.
Resolve authenticates the issued target and edits without rebuilding candidate
lists. Both completion replies and Resolve replies check the document revision
and owning views before publishing their edits. When supported
by the client, `kagari.completion.callableSnippets` controls adding parentheses
at callable sites. The default is `addParentheses`. The optional
`fillArguments` mode provides a tab stop per agreed argument. The value
`none`, an existing argument list and import positions suppress added calls.
Choose per candidate: pass a matching callback by value, but invoke a factory
that supplies it. Never degrade a method to a same-named field. At a terminal
type use, snippet-capable clients get one stop per required type argument
independently of the call setting. Preserve an existing argument list or
`::` continuation. Templates respect the syntax slot and surrounding punctuation. At a declaration boundary, including before another
declaration, `fn` offers empty name and parameter stops, then the body for a
definition or a terminator for a signature. An existing name or parameter
list keeps the keyword alone. Postfix `.await` requires a checked awaitable
receiver in an async context.

The workspace check lane runs on save, manifest or lock change, and
`kagari/runCheck`. It pins context generations separately from open-file
diagnostics and reports progress to capable clients. Repeated saves preempt the
previous check even when the source revision is unchanged. External checker
diagnostics enter the editor only with a verified receipt for the current
source closure and its bindings. Ordinary external commands still report
their run status.

Semantic token clients negotiate a stable legend at initialization. The server
issues full or viewport results and computes deltas in units of the flat LSP
integer array. Token history belongs to the open document lifetime.
Negotiated modifiers distinguish mutable names, actual writes and
library declarations. Unused-name diagnostics dim just the name on
clients supporting the tag.

Call hierarchy reads checked call sites, including protocol dispatch.
Type definition and type hierarchy share the selected name's nominal
type. Implementation lookup on a concrete type or transparent alias
includes written blocks and derive sites for that type constructor.
It does not filter specializations by the queried type arguments.
Ranged inlay hints use
selected-body facts. Parameter labels share checked calls with signature
help and hover. Disable them independently with
`kagari.inlayHints.parameterNames`. Hover reads existing constant values
and checked operations without executing user code. CodeLens issues
syntax-only entries and resolves references or implementations on demand.
Inlay hints are enabled by default. Compound labels link each accessible
component to its declaration. The `refactor.rewrite` actions to add or
remove a local type annotation and the negotiated `inlayHint/resolve`
insertion use the same inference and source spelling checks. CodeLens
counts are enabled independently through `kagari.codeLens.references` and
`kagari.codeLens.implementations` in the server configuration.

[Code actions](lsp-architecture-design.md#compiler-evidence-and-document-versions)
use diagnostic evidence or a checked selection. Unused-name repairs keep
initializers. Mutability edits require a confirmed local binding. Missing
fields and match arms reuse constructor and coverage facts. An edit that
needs a user-supplied expression is marked **with TODOs**, uses an
unresolved placeholder and cannot be preferred. Resolve checks the issued
action against its dispatch snapshot. Versioned edits retain the captured
document versions so the client can reject a stale edit.

Only `kagari` documents are accepted. Invalid lifecycle requests return protocol
errors; invalid notifications are logged without responses or partial document
updates. Local file URI escaping and Windows drive paths share source normalization.
File URI queries/fragments, credentials, ports, non-local authorities and UNC are
rejected. Non-file URI text is explicitly supplied, never disk-loaded, and retains
opaque scheme-specific identity; source normalizes only the scheme's case.
Single-letter prefixes are reserved for Windows drives, so analyzer rejects
single-letter URI schemes explicitly. Source callers can use `./` to disambiguate
URI-like relative paths. The LSP adapter uses the same source-owned positions and
normalization for overlays, definitions and diagnostics. Package acquisition and
Host export discovery occur off the main loop. The dynamic watcher maintains the
Host export tree registration; other disk changes can be supplied by the client.

The optional JSON Lines trace is separate from the protocol stream. Its monotonic
timestamps correlate preparation, reply and workspace-check worker intervals.
Semantic preparation reports exact-provenance parse cache counts. Document
responses can report already prepared pure signature reuse, and open-diagnostic
ready events carry their captured client version. Reproducible wire benchmarks
live in [frontend benchmarks](frontend-benchmarks.md).

### Editor clients and syntax adapters

The [editor tooling workspace](../editors/README.md) independently owns a
Tree-sitter grammar, Zed queries and adapter, and a VS Code extension with a
bundled language client. Each platform package includes its own native
`kagari-analyzer` process, launched over stdio. VS Code resolves it beside the
client on the extension host. Zed resolves it in the extension's private work
directory, separate from the WASM and grammar installation. Explicit server
settings override the package; development installs without a bundled binary
use PATH. Grammar-based highlighting and editing remain
available independently. The compiler's syntax and HIR own typed semantics;
editor grammars stay outside analysis and compilation.

Tree-sitter's generated ABI15 C/JSON/header assets are built from the same
repository. Its stateless external scanner handles atomic nested comments and
literal boundaries; grammar productions own identifier-only interpolation and
structural recovery. Zed owns theme classifications and editing overrides.
For `val total = score + 2; "score={total}"`, only delimiters/text receive string
captures; the hole's identifier retains code classification. The old `f` prefix
and expressions inside holes are rejected. Editing overrides use whole-string
ranges and smaller identifier-hole ranges so empty strings and cursor positions
beside quotes remain covered without suppressing code pairing inside holes.
Zed also explicitly
allows autoclosing before `)]}`: scope eligibility alone does not permit insertion
before an existing interpolation `}` when the host's `autoclose_before` is empty.
Local development stages current grammar assets into a disposable, deterministic Git snapshot and
uses a resolved `file://` revision plus the monorepo subpath; no second maintained
grammar repository or machine-specific committed manifest is required.

VS Code independently uses TextMate/Oniguruma contexts and standard scopes.
Identifiers inside interpolation holes retain code scopes. Its VSIX packages the
client and activates on Kagari documents. Both adapters support multiline
cooked/raw text. Holes accept an identifier with an optional
[static format suffix](spec/syntax.md#interpolated-strings). Raw text never interpolates.
An unmatched String delimiter or block comment extends to EOF; a newline cannot
establish an unterminated String or promise recovery to the next declaration.
A small shared oracle asserts explicit code/string/comment regions independently
in both adapters. Detailed scopes/tree captures and incremental-state checks stay
with each adapter. Native/engine tests, actual editor-host checks and manual visual
acceptance provide different evidence and must not be conflated. The
[editor guide](../editors/README.md#validation-scope) records the tested environment
and selected acceptance boundaries; the roadmap retains unrun CI/platform scope.

## Canonical keys and stored records

`kagari-exec::canonical` writes ordered Serde projections into a digest
or comparison key. Counts are little-endian u64, variant indices u32,
booleans and option tags u8. Scalars preserve their bits. Strings carry
their UTF-8 byte length. Field order and collection order belong to the
producer. This grammar has no storage reader.

Compiler library headers and module identities, local checked bodies,
offline Native registrar data and KHST payloads use the Postcard 1 wire
format. The owner of each complete record checks exact consumption.
KHST carries a digest of the transfer payload. After checking declarations,
the receiver checks their canonical encoding and derives the semantic
fingerprint from the same ordered projection used at registration. Neither
digest grants authority. Compiler metadata still binds the exact companion
bytes, independently of semantic interface equivalence.

KGAO v1 uses little endian. In order the manifest contains `KGAO`, a u16
format, four UTF-8 strings (build, Runtime ABI, helper ABI, target) with
u64 byte lengths up to 64 each, a cancellation byte (0 or 1), a u32 update
mode (0 static, 1 reloadable), two 32-byte digests (bytecode, image) and
a u64 body count. Each row is five u32 fields in order (function, module,
entry PC, stack bytes, code bytes). The count must cover the exact remaining
bytes before allocation. Admission still checks the deployment contract,
body order, bounds, both digests and correspondence to verified functions.

## Baseline Cranelift native execution

`CompactJitCompiler` receives projected synchronous bodies with scalar and
reference definitions and exact fault PCs. Cranelift emits an immutable JIT
image owned by the verified code lease.
Runtime selects eligible bodies before entry, including at scalar call sites;
unsupported callees can interpret. A generated body that has started reports its
own trap or cancellation and is never restarted by a fallback engine. The
AOT loader verifies the sparse body table and matches the manifest's cancellation
mode before opening the trusted DLL. Both backends share Runtime admission and
publish the terminal word PC directly without a Return helper. See the
[JIT ABI](spec/jit.md#runtime-abi-and-safepoints) and [AOT bundle](spec/aot.md).

The Cranelift JIT plans switch chains against the current body's SSA
predecessors. Only a unique forward default edge to another switch on
the same definition can absorb an argument-free continuation. Its only
operations may be scalar constants. Its entry and successors require no
staged roots. A case sharing that edge, a repeated key or an intervening
effect ends the chain. Each original source and target pair retains its
own join inputs. Dense chains may send missing keys to the last default.
Rebound entries retain the independent lowering of their own body.

Each serial Cranelift JIT compilation owns one scratch context. Reset it
between bodies and before generating a core adapter. Copy the origin,
frame and text evidence for each definition before resetting it. No image
or later compilation retains this scratch. The plan borrows the matching
body directory for inline origins. Release JIT verifies the completed
Cranelift IR including any explicit e-graph transformation before defining
each function. In debug builds Cranelift performs this check at compiler
entry and checks intermediate passes as well. Offline objects retain
their existing compiler checks. None of these diagnostics admits Compact
input or replaces the checks on emitted machine bounds.

[TextMemory](../crates/kagari-codegen-cranelift/src/jit/text.rs) packs
executable definitions within one JIT image. Only the unsealed tail is
available to later definitions. Cranelift's system provider owns the
mappings, data sections, permissions and instruction-cache maintenance.
Finalization retires the tail before publication. The last code lease
releases the module and all its mappings together. See the
[dispatch and placement measurements](value-layout-design.md#jit-dispatch-and-code-placement).

## Contract and common responsibility cleanup

AC01-AC05 established an earlier partition, refined by CR01-CR02 and LR01-LR03.
FA03 then split semantic headers from executable declarations and consolidated the
shared crates. The [current crate boundaries](#crate-responsibility-target) describe
the resulting ownership; the [shared-crate review](review.md#shared-crates-boundary-and-consolidation-review)
records the earlier audit and its rationale.

### Agreed implementation order

AC01 first separated physical ABI data from executable contracts, followed by
source roles (AC02), native-generated views and declaration-driven library policy
(AC03), and loading/tooling ownership (AC04). Later consolidation moved the ABI
into `kagari-exec` without merging physical descriptors with semantic declarations.

### Ownership boundaries

| Responsibility | Implemented owner |
| --- | --- |
| Physical values, calling conventions, helper symbols/signatures, native entries and physical root locations | `kagari-exec::abi`; no semantic catalog, frontend or runtime implementation |
| Semantic types, declaration headers and generic/member checks | `kagari-types`; source-independent and separate from executable facts |
| Logical layouts, executable declarations, imports/interface records and linked verification | `kagari-exec`; consumes semantic and physical facts without a frontend |
| Syntax-required trait declarations and role selection | Authored core declarations, types role identities and compiler semantics using ordinary parser/HIR |
| Optional collection interfaces, extension methods and containers | Authored Std Script declarations and bodies; Runtime supplies checked storage operations |
| Substitution and implementation proofs | `kagari-types` performs semantic substitution/checks; `kagari-exec` validates linked executable proofs with bounds |
| Source, navigation and diagnostics | Source owns documents/provenance; Sema owns semantic diagnostics; analyzer owns editor navigation over retained syntax and facts; SDK export copies authored text |

### Naming policy for the split

Use short, meaning-based names with module ownership, following rustc's distinction
between types, declarations/definitions, signatures and physical calling data.
AC01 removed Abi prefixes/suffixes from semantic records. Do not replace them
with a blanket Contract prefix/suffix. `kagari-exec::abi` names the physical
boundary; a module name need not be repeated in every type it owns.

The naming references are rustc's [type model](https://doc.rust-lang.org/nightly/nightly-rustc/rustc_middle/ty/index.html)
(Ty, TraitDef, FieldDef, VariantDef and FnSig) and
[function declaration](https://doc.rust-lang.org/nightly/nightly-rustc/rustc_hir/hir/struct.FnDecl.html).
Its [FnAbi](https://doc.rust-lang.org/nightly/nightly-rustc/rustc_target/callconv/struct.FnAbi.html)
and [ArgAbi](https://doc.rust-lang.org/nightly/nightly-rustc/rustc_target/callconv/struct.ArgAbi.html)
describe native argument passing. Borrow the naming distinctions, not rustc's
interning, lifetimes, type system or record layouts.

| Retired name | Implemented name | Meaning |
| --- | --- | --- |
| AbiType | Ty | Semantic type expression |
| NominalAbiType | NominalTy | Applied nominal type, including its arguments and associated bindings |
| FunctionAbi | FnDecl | Named function declaration, including generics, parameters and implementation policy |
| ParameterAbi | Param | Named value parameter |
| TypeAbi / TypeAbiKind | TypeDef / TypeDefKind | Type definition and its struct/enum/native category |
| TraitAbi | TraitDef | Trait definition, parents and associated members |
| ConstAbi | ConstDef | Named constant definition |
| FieldAbi / VariantAbi | FieldDef / VariantDef | Field and enum-variant definitions |
| GenericParameterAbi | GenericParam | Scoped generic parameter identity |
| GenericBoundAbi / ConstraintAbi | GenericBound / Constraint | A type's bounds and individual constraints |
| AssociatedConstAbi / AssociatedTypeAbi | AssociatedConstDef / AssociatedTypeDef | Associated-member declarations |
| AssociatedTypeFamilyAbi | AssociatedTypeFamily | Implementation-side associated type family |
| InterfaceTableAbi | InterfaceTable | Checked interface implementation/member table |
| PublicAbiItem | PublicItem | Public module contract record |
| ModuleAbi | ModuleContract | Executable module's carried declaration/verification metadata |

The [SDK exporter](../crates/kagari/src/declaration_export.rs) uses `ModuleDecl`
for authored source text and its canonical module identity.
[ExecutableModule](../crates/kagari-exec/src/declarations/executable.rs)
describes the provider's closed executable declarations.
[ModuleContract](../crates/kagari-exec/src/exec_types.rs) carries the checked
declaration and verification metadata for an executable module.

NominalTy is not renamed TraitRef because it also represents struct/enum instances
and associated bindings. FnDecl is not FnSig because it carries names, binders,
bounds and implementation policy in addition to parameter/result types. Use FnSig
only for an actual isolated signature when a consumer needs that structure.
TypeDefKind describes declarations; TyKind would describe type-expression variants.
This naming task does not introduce either new wrapper solely to imitate rustc.

ABI keeps the physical boundary explicit through names such as `ValueType`,
`JitVmCtx` and `JitEntryFn`. Migrate direct consumers without forwarding aliases
or broad re-exports.

### Language items and ordinary trait records

A syntax-required declaration may use `#[lang = "add"]`. Parsing recognizes the
attribute; Sema collects a role-to-declaration ID and uses normal checked trait
selection. Executable consumers use selected callable identities/signatures/witnesses.
Ordinary library traits require no global protocol enum.

#### Core trait inventory

The source-defined core has 31 language traits.
Try/FromResidual supply propagation. From supplies checked implicit identity and
lossless conversion adapters. Other roles select syntax or implicit value implementations. Their declarations are ordinary foundation source, analyzed
through parser/HIR. Language roles select those declarations; builtin or native
implementations remain separate. Core source and role collection are implemented in AC02. AC03 implements native
view analysis and library capability/adapter records.

| Core traits | Count | Compiler consumer |
| --- | --- | --- |
| Add, Sub, Mul, Div, Rem | 5 | Binary arithmetic operators |
| BitAnd, BitOr, BitXor, Shl, Shr | 5 | Bitwise and shift operators |
| Neg, Not | 2 | Unary negation and logical/bitwise negation |
| PartialEq, PartialOrd | 2 | Equality and relational operators |
| Index, IndexSet | 2 | Indexed reads and replacement through matching applied traits |
| Fn | 1 | Existing callable/closure trait semantics |
| Iterator, Iterable | 2 | Iteration and `for` lowering |
| CollectionLiteral, FromElements, FromEntries, FromRepeat | 4 | Static calls for empty, element, entry and repeat literals |
| Debug, Display | 2 | Debug and ordinary interpolated-string formatting |
| Try, FromResidual | 2 | Output, residual and return-type obligations for `?` |
| From | 1 | Implicit identity and lossless numeric conversion adapters |
| Eq, Hash, Ord | 3 | Existing implicit eligibility, identity/composite equality and hashing, and builtin total ordering |

Eq/Hash/Ord are retained because the current compiler supplies implicit value
implementations, not because a hash container or sorting method alone needs a
language role. The completed ownership cleanup preserved PartialEq/Hash/Debug
defaults under the then-current rules; floats do not acquire Eq/Hash/Ord.
Explicit implementations take precedence where specified. The subsequent
[accepted comparison design](spec/value-semantics.md#accepted-comparison-design)
changes equality eligibility separately; it does not require moving every
remaining intrinsic protocol implementation into a library.

The following 19 foundation traits do not carry a language role:

| Library traits | Count | Ownership reason |
| --- | --- | --- |
| List, MutableList, Map, MutableMap, Set, MutableSet | 6 | Container interfaces, inheritance and algorithms are library policy |
| RangeBounds | 1 | Range syntax constructs a value; its bounds interface and implementations are authored in core |
| Into, TryFrom, TryInto | 3 | Ordinary conversion APIs; Result FromResidual selects From |
| FromStr | 1 | Parsing API |
| Number, Radix, Real | 3 | Static interpolation lowers to ordinary Core calls with these bounds |
| IteratorExt | 1 | Iterator extension methods |
| Default, FromIterator, Sum, Product | 4 | Construction and aggregation APIs |

Only the six collection interfaces in this table require stdlib. The other thirteen
are ordinary core traits available without installation. `core::convert` owns
the [conditional `Into` and `TryInto` impls](spec/builtins.md#conversion-protocols).
Sema selects the blanket method; lowering emits that Script body and its ordinary
forward call, not a reverse-call rewrite or VM instruction. Portable proof needs
the blanket impl as well as its forward bound. `TryFrom` metadata describes only
the forward contract; numeric implementations declare their own error outputs.
[Runtime admission](spec/standard-declarations.md#checked-executable-contracts)
checks the executable proofs and any demanded Native bindings; a core Script
blanket impl does not require a Native installation.

The audit evidence is the operator/format/propagation selection in Sema and the
implicit implementation rules in [`kagari-sema`](../crates/kagari-sema/src/language/semantics.rs). In that
implementation RangeBounds uses authored Script implementations, while Eq,
Hash and Ord participate in implicit eligibility. Use this behavior, rather than
module placement, to classify ownership.

Type/member bindings are a separate list: String literal representation,
ControlFlow variants for `?`, Option iterator results, Ordering results,
[range value declarations](#range-construction-and-iteration) and builtin Array bindings.
These bindings select checked declarations/members or intrinsic representations;
they do not justify adding all library traits to a language-role enum. Array literals
construct the builtin array independently of Vec/List declarations. String methods
remain ordinary library implementations.

The [`index_set` role](../library/core/core/ops.kgr) is a source operation,
not an intrinsic operator implementation. The [shared requirements](../crates/kagari-types/src/language/requirements.rs)
check two ordered binders, the applied parent `Index<Key, Output = Value>`
and the sole unit-returning `index_set(self, key: Key, value: Value)` method.
The role is appended to the existing inventories without renumbering earlier
entries. It introduces no Compact instruction, portable field or ABI identifier.

Nominal enums use ordinary library declarations and pinned layouts. For `?`,
[Sema](../crates/kagari-sema/src/typeck/body/standard.rs) checks `Try::Output`,
`Try::Residual` and the enclosing `FromResidual` obligation. It records the
[tested variants, return type and required calls](../crates/kagari-sema/src/typeck/table/propagation.rs).
Only matching Core `Option` or `Result` declarations with the standard projections
qualify for direct propagation. Neither names nor identical layouts suffice.

[MIR lowering](../crates/kagari-compiler/src/source/lower/expr/propagation.rs)
evaluates the operand once. On the direct path it tests the operand's variant
and projects the success payload. Failure returns the input for an identical
carrier, constructs the target `None` or `Err(e)` when only the success type
changes, or applies the checked `From` once before constructing the target
`Err` when the error type changes. Other cases, including `ControlFlow`, custom
`Try` and custom targets accepting Core residuals, test the `ControlFlow` from
`branch` and call `from_residual` only on `Break`. Explicit method calls are
unchanged. Executable loading validates the emitted operations and calls without
repeating [trait resolution](spec/traits.md#standard-protocol-identities).

Validate unknown/duplicate/missing roles, canonical owner, declaration kind,
binder arity and required member shapes. Application attributes or copied names
cannot acquire reserved roles. Preserve exact scopes and generation checks.

### Narrow ABI data inventory

ABI describes representations and the runtime/codegen calling boundary. It does
not describe a script declaration's meaning. The following inventory uses existing
type names to identify the data to retain or split, rather than proposing a second
parallel model:

| ABI data | Existing structures | Required content |
| --- | --- | --- |
| Lowered value representations | ValueType | Scalar slot representations and heap/host references; `Generic` marks declaration metadata, never an executable frame slot |
| Machine helper signatures | `HelperTable` | Invocation-time bindings to Runtime helpers at verified word PCs |
| Native entry/result convention | `JitEntryFn`, `JitVmCtx`, native status codes | Shared physical entry ABI for JIT/AOT; scalar results cross the ABI and references remain Runtime-owned |
| Target and executable entry descriptors | `BackendId`, `BackendTarget`, `JitEntry`, `NativeBody` | Target configuration and admitted per-body metadata; loaded addresses never enter the deployment manifest |
| Executable memory lifetime | `JitImage`, `NativeCodeOwner` | An immutable body table and opaque owner retaining executable pages while code is reachable |
| Safepoints and roots | Verified word PCs and Runtime banks | Helper sites retain exact trap and poll origins; the Runtime owns root windows across calls and allocation |

`abi::representation` owns both the physical `ValueType` enum and the explicit
`BuiltinType`/`Ty` lowering functions. A tagged generic representation does not
itself carry binders, arguments or proofs; executable contracts check them before
execution.

The verified bytecode retains semantic identities, typed frame slots and
source/debug metadata. Machine code receives scalar inputs and uses Runtime
helpers for managed values. Native helpers do not introduce a second GC stack
map or bind build-process addresses into a persisted image.

The data moved out of ABI is equally explicit:

| Data | Current owner |
| --- | --- |
| Semantic and scalar types, generic parameters/bounds, projections and substitutions | `kagari-types` |
| Function/type/trait/impl headers and associated members | `kagari-types::declaration`; executable declarations, module registrations and Native import requirements stay in `kagari-exec` |
| Interface tables, selected calls, generic bodies and implementation witnesses/proofs | `kagari-exec` callable/interface contracts and linked verification |
| StructLayout/EnumLayout and SemanticSlots | `kagari-exec` logical layouts and semantic slot metadata; these are not byte-offset layouts |
| EffectSet and logical RuntimePrimitive/operation contracts | Checked execution/MIR contracts; their machine helper signatures remain ABI |
| Protocol roles and language trait source | Language foundation and compiler role selection |
| Library traits, type definitions, defaults and collection policy | Authored Core, Alloc and Std declarations and Script bodies |
| Authored documents, spans and navigation | Source/tooling owners |

`kagari-exec` retains source-independent signature, layout, access and
generic/interface verification; consolidating the ABI removes none of those loading
checks. Keep runtime/helper ABI identifiers distinct from artifact format
identifiers, without routine unpublished-version bumps.

### Library identities and representation boundaries

Sema, contract and execution consumers read nominal implementation headers,
declared parents and checked members. Trait declarations carry no storage-access
marker. The [Core role inventory](#core-trait-inventory) is independent of Std.
Storage, inference, readonly matching, identity and interface dispatch do not recognize
collection names. [Source analysis](../crates/kagari-sema/src/language/types.rs)
checks the canonical String constructor. Ordinary Native providers
require closed types. Host schemas, paths and receiver loans are executable
evidence, not additional editor inputs. A new Script container needs no new
execution variant or Native storage registration.

Sema checks [supplied interface conversion targets](spec/traits.md#accepted-interface-conversion-context).
Context-free branches neither infer a common interface nor use sibling interfaces
as coercion targets. Lowering consumes checked conversions. Type syntax does not
promise allocation-free conversion or change runtime root/version ownership.

The [dynamic compatibility contract](spec/traits.md#interface-compatibility-rules)
checks the complete applied signatures, bounds, outputs and parents. One
incompatible member rejects the entire interface application without preventing
static trait use. Sema's applied catalog and source-independent contract validation
share this structural policy. Generic methods remain supported; no role blacklist,
member omission or name exemption supplies eligibility.

Generic and associated bounds directly contain shared `NominalTy` trait
applications in Sema and portable declarations. There is no separate
builtin-constraint representation or wire tag. Shared canonical normalization
preserves declaration identities, arguments and associated bindings; it does not grant
trait proof authority. Sema resolves and selects operations, while source-free
contract checking independently validates their applications and witnesses.

Implementation-header bounds are proved after the complete aggregate catalog is
available. Dynamic admission also checks associated-output constraints. Contract's
application validation distinguishes static trait references from interface value
types in declarations, layouts and body slots, even when no construction or call
uses them. MIR and bytecode share that value-type validation.

Library-owned key constraints are ordinary declaration/implementation bounds.
Sema and source-free verification check those proofs through the complete catalog;
there is no additional collection-family eligibility predicate. Scope-bound Host
values retain their independent placement validation.

Interface call slot validation checks the applied input/output types separately
from bound proofs. For `R: FromResidual<A::Residual>`, substitution can leave a
concrete associated projection in the bound even when all executable slots are
resolved. The linked contract checker normalizes that projection, validates the
resulting bound scope, and proves the constraint and its operation witnesses.
Declaration-level interface admission continues to check method binder scopes.

A generic implementation can store projected types, such as a predicate
over `I::Item`. The [layout checker](../crates/kagari-exec/src/layout/definition.rs)
checks identities, permissions and all fixed parts locally. MIR and Compact
each check exact types with the declaring template and the linked proof
scope. Construction checks use the same normalization for applied receiver
and interface types. Substitution can identify two bound subjects and
projection can then identify two required operations. Each distinct fixed
operation needs one selection. A checked existing interface view supplies
its own dynamic member slots. An unrelated impl on the same boxed type
still needs its own evidence.

Compiler-generated interface bridges retain either installed host mappings or
existing intrinsic protocol evidence. Intrinsic bridges call the ordinary checked
protocol adapters; MIR and bytecode verify their forwarding targets. Bridge tables
are excluded from implementation proofs, so materializing dispatch cannot invent
an impl or override static semantics. Equivalent intrinsic bridges emitted in
separate modules prefer the local bridge for parent views, with portable identity
as the tie breaker; distinct
implementation candidates still conflict. Parent views use the same structural
admission query as explicit conversions.

The [value contract](spec/value-semantics.md#accepted-comparison-design) requires
statically proven PartialEq and known concrete object types for identity operators.
Sema selects implementations; contract owns independent eligibility proofs. MIR and
bytecode reject primitive equality/hash instructions that lack exact semantic
type evidence or bypass explicit implementations, and reject interface identity
operands. Backends consume those checked facts. Runtime primitive comparison has
no general object equality/hash fallback or interface unwrapping for identity.

`core::array` owns conditional Array PartialEq. Stdlib owns concrete collection
content protocols and explicit [cross-implementation helpers](spec/collection-access.md#content-protocols-and-helpers).
The six collection interfaces [format contents](../library/std/std/collections/formatting.kgr)
through public cursors when the items (both keys and values for maps) implement
`Debug`. They do not forward to a hidden receiver's `Debug` or `PartialEq`.
Array equality is a Script loop with checked element comparisons and ordered
short circuiting.

Interface snapshots retain their concrete data, ordinary callable bindings,
parent views, result adapters and supplying generations. Construction demands use
ordinary ConcreteFunctionIdentity records; there are no receiver comparison
certificates, negative eligibility facts or comparison-only retention edges.
Content helper comparison operations belong to the caller's selected generation;
iteration through a retained view keeps its checked method selections; ordinary
invocations use their current implementations.
Invocation, cancellation, stack checks, roots and trap cleanup use checked calls.

Generated protocol adapter identities distinguish value-type arguments from their
applied protocol contract. A bound may leave `Iter` open. Lowering encodes
that application as declaration metadata. Executable validation requires an exact match
between identity arguments, signature and the checked protocol requirement.
Primitive Neg/Add/Sub/Mul/Div/Rem adapters also retain their original applied
interface in that identity. Bound and unbound associated Output applications can
coexist without marker collisions. Their bodies reuse ordinary checked primitive
operator lowering; proving a trait requirement alone never supplies a callable
witness or authorizes unchecked arithmetic.

Builtin Array typing and MakeArray/RepeatArray lowering own fixed-length syntax
and element context. `Ty::array_element` extracts the intrinsic element type
without consulting library interfaces. A `u64` array index selects direct
storage for writes and for reads when the element type is concrete and not
Never. [Core's Script setter](../library/core/core/array.kgr)
uses that direct store. Custom keys use checked protocol selection; tuple
positions remain constant selectors.

Under the [indexed replacement protocol](implementation-roadmap.md#indexed-replacement-protocol),
[Sema](../crates/kagari-sema/src/typeck/body/places.rs) must select the exact
`IndexSet<K, V>` application from the checked `Index<K, Output = V>`, not a
Std collection or a method spelling. [Place lowering](../crates/kagari-compiler/src/source/lower/place.rs)
separates a getter that captures an object before the RHS from a destination
resolved after it. A whole store skips the final getter; a compound operation
or tuple reconstruction reads the current value before one setter call.
The [evaluation rules](spec/value-semantics.md#evaluation-and-assignment)
preserve once-only root, key and RHS evaluation and completed effects.
No mutable loan or slot address spans the RHS.

The [shared array layout](architecture/runtime.md#arrays-buffers-and-guards)
uses packed scalar or managed slots. Repetition stores one evaluated value.
Core's `array::from_fn` roots a private array across synchronous callback reentry.
GC traces each completed edge and skips vacant slots. Only a fully initialized
fixed array can escape. Core's fill and copy methods share typed heap operations
with repetition and Buffer moves. Script collections control allocation and logical edits
through `Buffer<T>` operations. There is no automatic Rust Vec conversion.
String interpolation still uses fixed `[String]` temporary storage.

Builtin value hashing is independent of table policy. Script owns lookup for
all keys, including scalars. The [key contract](spec/value-semantics.md#hash-containers-and-user-obligations)
requires stable equality and hashes, not a particular probe order, operand,
callback count or cache strategy. Explicit comparisons retain their own order.

### Declaration preparation and dependency direction

```text
packaged core/alloc, provider and user documents + package scopes
  -> assemble complete SourceSnapshot with one PackageEnvironment
  -> parse/lower -> resolve and check roles, declarations and bodies
  -> compiler admission -> verified MIR -> bytecode/native products

checked executable products + installed Rust implementations
  -> source-independent validation/linking -> execution
```

Authored declarations own complete Script blocks and Native signatures. Generic
instance planning materializes selected Script defaults from checked body/call
facts. A trait default has implicit `Self` and cannot be a Native provider.
An impl can supply an explicit closed Native member instead of inheriting a
Script body. That member requires its own binding.

Portable interface tables retain authored-member/impl-placement `method_origins`.
[Executable type checks](../crates/kagari-exec/src/exec_types/verify.rs) verify the canonical
trait member, its placement and the selected implementation identity, while [materialization checks](../crates/kagari-exec/src/exec_types/materialization.rs)
tie emitted Script bodies to instruction-validated portable source/body records during
[bytecode program verification](../crates/kagari-bytecode/src/program.rs), independently
of an optional authored-source manifest. These checks establish internal
provenance, not installation authority. Native imports preserve the exact
declaration, selected operations, access policy and concrete result for
independent linking against Runtime implementations. These checks require
neither HIR nor source parsing. Authored provider preparation checks
its own selected source capture; Runtime independently validates imports and
installed contracts before publication. Signature queries remain body-free; cancelled analysis returns
no partial result, and recovery facts cannot admit invalid bodies to compilation.

`kagari-source` owns documents, `FileId`/`Revision`/`FileSpan`, diagnostics, line
indices and literal grammar. Frontend consumers import that owner directly;
compiler/SDK dependencies are gated by `source`, and backend/VM test dependencies
do not enter their production graphs. Portable definition identities, debug spans,
cancellation and shared bounded decoding stay in `kagari-base`. `kagari-types` owns
shared numeric semantics and symbolic type identities; executable Host schemas
stay in `kagari-exec`.
Neither `kagari-exec` nor runtime requires source analysis or a concrete library API
catalog to consume those facts.

Core documentation and navigation use the exact packaged source in the analysis
snapshot. Editor ranges in exported copies likewise belong to the parsed
documents, not Runtime registration records.
Source-free loading and reload consume executable evidence for core and validate
native dependencies against the actual installation. They do not require a native
registration of every core trait.

Runtime primitives are checked execution helpers, including value comparison
and formatting. Their signatures, effects and operand facts belong to
contract/MIR verification; Rust bodies belong
to runtime and physical helper calls to ABI/backend. No primitive owns or defines
a source trait. Existing storage layouts, roots, scoped host borrows, cancellation
and exact admitted computation ownership retain their current owners.

### Scope and completion boundary

The [roadmap](implementation-roadmap.md) owns future changes. The current
boundaries preserve the mandatory foundation, concrete generic applications, storage safety
and checked reload/retained-body ownership. They do not promise a stable external
ABI or compatibility readers. Performance effects require measurement. A future kagari-ffi C adapter
belongs over kagari; internal helper ABI stays separate, and no placeholder
crate is needed.

## Owned interpreter activation

Runtime owns active frame stacks and independently parked await continuations.
[IP14 await-only driving](interpreter-performance-plan.md#ip14--await-only-driving-in-progress)
removes transfer slicing: `Runtime::drive_ready()` and
`drive_observed(observer)` drain the ready FIFO to completion or genuine waiting.
Loops, ordinary calls and ready awaits continue in the active execution; there is
no execution quantum, arbitrary-PC parking or automatic actor-local CPU fairness.
Automatic cancellation follows the effective Cargo policy; GC is checked only
before rooted managed allocation/backing growth. Neither mechanism creates a
scheduling slice, and observation or step matching does not pause a drive. Default-off
active execution has no interruption guarantee; enabled cancellation is cooperative,
not a hard deadline. Ingress/lifecycle and queued/waiting retirement still check
cancellation independently.

Only an unfinished Await produces a parked running chain. `ParkedChain::capture`
protects the awaitable, snapshots verified continuation locals and validates the
retained graph before committing `Phase::Waiting`. Capture failure leaves the
running chain intact for fault cleanup, not continued execution. Readiness and
cancellation notifications remain durable across wait registration and parking.
Each parked frame is at an Await and retains its exact code lease. Future entry
places child locals directly after the parent's locals, allowing the
[chain snapshot](architecture/runtime.md#owned-task-driving) to preserve the frame
sequence with one scalar prefix and one sparse list of live references.

Parking checks the retained program graph together across frames and aliases;
optional debugger-only roots are admitted separately. Native trace hooks remain
guarded against mutation/reentry. Traversal scratch ends with the operation, and
later retention transitions recheck mutable aliases rather than cache safety.
See the [parking contract](spec/execution.md#owned-interpreter-driving).
The [RL02 evidence](performance-baseline.md#rl02-transition-owned-parking-2026-10-23)
records the earlier transition-owned parking experiment, not a current slicing
requirement.

Runtime's private driver supplies admission and await-only execution orchestration.
Synchronous Native/Host reentry cannot suspend, and Native bodies cannot be forcibly
preempted. Completion roots its output and releases frames; a wake requests host
attention without entering script. Typed cold producers use durable completion
reservations. A parked wait owns its pending consumer/destination; after checked
driver-side conversion, execution resumes at the saved destination without
re-running Await.
Heap Future state is claimed once, so aliases cannot repeat submission. Ordinary
entry and native installation reject resume bodies. MIR Await lowers into the same
instruction; both MIR and bytecode independently check initialized live values,
host capabilities at suspension points. Sealed bytecode
retains computed await liveness, which physical allocation maps to retained managed
locations. The runtime discards dead slots before its resource check, preserving
live aliases and debugger-visible locals. These facts are rebuilt after decoding,
never trusted from an artifact flag. The foundation owns `core::future::Future<T>`;
Runtime's `submit` returns a typed `Task` whose outcome does not drive the
shared scheduler. Per-execution cancellation is separate
from the host's shared context signal. Native preparation rejects resume bodies
before invoking a backend. Source async functions and explicit async closures lower
to ordinary factories plus private resume functions. An async block shares capture
and resume lowering but emits `MakeFuture` directly, without a callable factory
invocation. Portable `MakeFuture` captures
checked arguments without running the resume body; its sealed payload retains a
fully captured closure with the existing executable/type environment edges.
Independent verifiers check the Future storage role, resume target, exact capture
signature and output. Runtime graph checks cover reachable cells/interfaces and
native traced edges at capture, first drive and safe parking.

Completion transport owns terminal detachment and independent containment of host
payload, waker and cancellation-hook cleanup outside its locks. `session::owned`
owns guarded retirement: release frame windows before dropping frame owners,
continue cleanup after a fault, and drain retained inactive owners on quarantine.
Runtime destruction uses this path for standalone owners as well as Tasks. These
boundaries preserve reservations and roots without retrying failed host cleanup;
see the [completion contract](spec/host-interop.md#completion-transport-foundation).

Admitting a cold Future explicitly queues one Future layer. Ordinary calls
return cold values, including Future-valued outputs without flattening. Nested
script awaits push owned resume frames; native waits also work directly as a root
without an artificial script caller. Deferred for-body waits retain the selected iterator value and its traced state.
Custom iterator calls resume through ordinary checked dispatch; Runtime imposes no
container-specific revision or structural-edit policy. Cancellation and owner
retirement release all frame roots and generic leases. Task result handles do not
drive cleanup; the SDK uses explicit task cancellation and actor-owned scope close,
as described below.

The SDK binds typed `AsyncFunc` handles through `Program::bind_async`.
`Runtime::submit` evaluates the factory once and queues its cold Future;
`create_future` evaluates without queueing, and `TaskScope::spawn` admits that
already-created Future. `start_entry` queues an entry without executing its body.
Completion publication follows cleanup. `Task::outcome()` and
`EntryTask::outcome()` inspect results without driving script; `Task::cancel`
requests retirement, while `scope.close(&mut runtime)` retires that scope's work
on its owning actor. `set_task_waker` arms a one-shot host notification and
rechecks queued readiness. The [Rust Future adapter](../crates/kagari-runtime/src/api/runtime/driving.rs)
borrows the actor exclusively. It reuses the scheduler's queue and cancellation
subscription. A call waits for its own task while a full drive waits for idle.
The scheduler retires admission records and buffers bounded failure events
automatically. J07 enables existing synchronous JIT entries during an
unobserved drive of a JIT installation; async resumes remain interpreted. Observed
drives withhold native capability from all tasks, branches and synchronous reentry.
AOT scheduling remains interpreted. Neither IP14 nor J07 adds `yield_now` or
native suspension.
Playground Stop/Reset terminate and replace the Worker, without promising
rollback, destructor execution or delivery of unsent output; Web's mandatory
cancellation opt-in cannot make a same-Worker message preempt an infinite loop.
No shared-memory cancellation is added. See the [typed call contract](spec/embedding-api.md#typed-async-calls-scheduling-and-native-waits).

`task` owns bounded scope admission, generation-checked identities, readiness
and terminal reports. `session::dependencies` owns the bounded graph shared by
Task waits and structured parent-to-branch dependencies. `spawn` queues a checked callable without
invoking it; the first owned activation calls that factory and drives its Future.
Task payloads trace a cached result independently of execution/report records.
Waiters only observe that cache and subscribe to readiness; they never drive the
target. A waiter cancellation removes its dependency, while target cancellation
propagates the original failure identity. Scope close requests cancellation, and
the serialized driver drains cleanup even when IO or its dispatcher never replies.

`session::group` owns fixed-pair cold composition admission, internal owned branch
executions, rooted outputs and leaf-first descendant cleanup. A group wait is
registered while the parent is active, but branch sessions are reserved/claimed
only after it parks. Group work shares the ready FIFO with invocations and
Tasks; each selected branch runs until completion or a genuine unfinished await,
not for a granted quantum. There are no public per-branch Tasks, tickets or
failure reports.
`native::composition::PairContext` exposes checked type/variant and rooted aggregate
operations, not interpreter entry. Runtime binds `core::task`'s join/try_join
normal-output policy and owns claims, readiness, termination precedence and
cleanup-before-publication. Err rebinding validates
nominal/payload identity and copies the original optional origin rather than
recapturing it. Group ancestry carries pair nesting depth and the parent's RNG/host-call
recording owner. The [execution contract](spec/execution.md#structured-two-input-composition)
defines bounds, cycles and non-owning shared Task waits.

Waiting frames and cold factories retain their original executable/type environment
through compatible reload. New admissions through an existing named handle select
current code, and ordinary inner calls from retained bodies also use current routes.
Detached bounded Spawn/Await origins preserve portable task, scope and code identities without
retaining GC or version leases. Debug snapshots identify their root execution;
independent parked roots do not become synchronous reentry frames or consume each
other's single-step requests. Observers can be replaced between bounded drives.

The [async_tasks host](../crates/kagari/examples/async_tasks/main.rs) and its
source-free artifact consumer exercise two independently registered providers and
a coalesced runtime Waker without manual per-Task driving. No Tokio runtime, JIT
suspension or script threads are required. Native preparation declines resume bodies before backend entry.
