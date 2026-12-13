# Kagari Architecture

This document describes current ownership and execution boundaries. Language
behavior is defined in [the specifications](README.md#language-and-execution-specifications).
[The roadmap](implementation-roadmap.md) owns pending work; proposals below are
explicitly marked and do not describe implemented behavior.

For source-level data structures and ID lookup, start with the
[HIR reading guide](architecture/hir.md).
The [Runtime architecture](architecture/runtime.md) maps the linked program,
actor-local values and paged collector. The [call walkthrough](architecture/runtime/calls.md)
and [publication](architecture/runtime/reload.md) show how exact admitted bodies
retain their code while ordinary calls select current implementations.

## Architectural Principles

- Kagari is a statically typed, GC-backed language for Rust-hosted applications.
- Recoverable syntax/HIR supports incomplete source and tooling. Only checked
  facts enter executable lowering; backends do not resolve syntax or traits.
- Verified MIR feeds Compact emission. Native entry compilation consumes an
  independently checked Compact projection.
- Executable loading and verification work without source analysis.
- Rust host state and the script heap have separate ownership and access rules.
- Ordinary calls select current implementations within a live installation;
  created closures/Futures and admitted frames/queues retain exact computation bodies.
  Shared program publication serializes an atomic metadata change. See
  [live installations and publication](#live-installations-and-publication).
- Left-to-right once-only evaluation, checked arithmetic, trap order, completed
  effects and cleanup are preserved across interpreter and native execution.
- Installed interfaces determine available APIs. Automatic execution cancellation
  is opt-in; tokens, lifecycle retirement, VM-byte and Native-stack protection
  remain independent. There is no generic permission matrix or execution charging.
- GC pressure is checked only before managed allocation/backing growth with
  complete roots, not on pure loops, calls, copies or returns. Low-level allocation
  and root registration never collect.

## Browser hosting

[`kagari-web`](../crates/kagari-web/README.md) compiles the existing compiler and
interpreter to `wasm32-unknown-unknown`; it is not a WASM code-generation backend.
Its default `source` feature enables virtual-source compilation, while an
independent no-default-features product loads validated `.kbc` without frontend
or native/AOT dependencies. SDK `web` is an independent platform capability,
forwarding the browser measurement clock without changing deterministic script
inputs. Both source and artifact-only Web products explicitly enable `cancellation`
on Runtime and Std, and on the SDK when present; this is not the default policy
for independent native consumers. Unsupported native loading reports an explicit
capability error. See the [Web feature manifest](../crates/kagari-web/Cargo.toml).

Script integer identities are fixed width on every host. Standard lengths,
indices and logical counters use `u64`; actual Rust storage positions remain
machine-sized and checked at memory/host boundaries. Resource ceilings may differ
between platforms, but narrowing never silently wraps. Language contracts remain
in [builtins](spec/builtins.md), not in a separate browser typechecker.

The adapter owns engine/session, prepared program, owned execution and rooted
result conversion. A module Worker owns one adapter instance and task-based driving;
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
| `kagari-lint` | Six static rules, documented exemptions, levels and suppression validation |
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
dependencies. Check/lint use ordinary closure capture and keep lock publication
separate. See [HIR optional facts](architecture/hir.md#optional-source-tool-facts)
and [formatter architecture](architecture/syntax.md#formatting).

## Offline bytecode inspection

[`kg inspect`](spec/toolchain-tools.md#kbc-disassembly) is separate from both source
tools and runtime preparation. The bytecode crate owns selection, identity/type
presentation, reference resolution and instruction rendering; CLI owns file IO,
arguments, buffering, final flush and diagnostics.

`kagari_bytecode::disassembly::PreparedDisassembly::from_bytes` reuses bounded KBC
decoding and complete envelope/bytecode verification under current compatibility
defaults. It owns an immutable `VerifiedBytecodeProgram`, a small header summary
and a MIR-presence flag. The decoded envelope and optional opaque MIR buffer are
released before preparation returns. It does not clone the whole verified program
just to preserve the header, construct a runtime, install providers or depend on
source analysis, compiler lowering, MIR interpretation or code generation. The CLI
binary may link those systems for its other commands; they are not this library's
inspection boundary.

`program()` borrows immutable evidence. `select()` resolves exact raw qualified
names or artifact-local `@m:f` slots. `write_summary()`, `write_directory()` and
`write_disassembly()` borrow the prepared value and stream to a caller-owned
fallible `std::io::Write`; full rendering resolves selection before any output.
The library stops on the first writer error and neither owns stdout nor flushes
the caller's writer. CLI handles bounded file reads, final flush and status-1 IO
errors, including broken pipes, without a buffered-drop retry.

Each rendering operation owns small borrowed resolution/reference indexes, jump
labels and per-function debug location/range indexes. References are collected
once from selected bodies and descriptor dependencies, not by traversing callee
instructions. There is no persistent cache, duplicate decoded IR, semantic
inference engine or CFG reconstruction. In particular, paths expose retained
`PathRecord` facts rather than reconstructing host schema declarations. Debug
annotations never become authoritative execution types or entry-slot mappings.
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
source acquisition provenance; no package acquisition runs during execution.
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
`SourceDatabase::replace_captured` publishes the complete batch and package scopes
atomically, preserves unchanged file IDs/revisions, and keeps diagnostic origins
separate from stable logical keys. Invalid or cancelled batches leave old inputs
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
`ExecutableModule::exported_function` resolves executable Program-root public paths
even on a child executable handle; `exported_function_declaration` also resolves
unspecialized declarations. `entry_function` separately retains the root entry.
Reload retains existing module ABI/path checks and additionally compares public
namespace/function paths and the separate entry signature. Function targets can
change when the public paths and semantic parameter/result types remain compatible.
Signature comparison uses canonical declaration names and checked reload
correspondence for the declarations and binders involved. Namespace equivalence joins
matching states, preserving cycles without flattening or product-graph expansion.
Typed runtime `bind_function` consumes checked export evidence and retains a live
call route; explicit declaration/application binding continues to consume installed
closed-entry evidence. Direct VM/SDK execution and native preparation use
`ProgramEntry`: strings select public export paths, while `ProgramEntry::Main`
selects the separate root entry. Typed conversion, owned execution and native
installation use the resolved target module and its pinned Program. CLI execution
selects `Main` explicitly. Raw opcode tests use explicit slots through a test-only
harness sharing production execution mechanics; they do not grant host entry access.

## Workspace Shape

| Crate | Current responsibility |
| --- | --- |
| kagari-base | Portable definition identities and their codec, debug spans, identifiers, cancellation and shared bounded-decoding mechanisms |
| kagari-types | Source-independent types and semantic declaration headers, generic checks, language roles and numeric/range semantics |
| kagari-source | Source documents/revisions, immutable package scopes, diagnostics, literal grammar, line indices and navigation provenance |
| kagari-syntax | Lexer, parser, CST and AST views |
| kagari-package | Compilation-only manifests/workspaces, source-derived package identities, exact dependency graph/lock, virtual/filesystem source capture and atomic handoff to source analysis/SDK/CLI |
| kagari-hir | Owned ID-linked HIR, exact source declarations and module import graph |
| kagari-sema | `SemanticDb` and immutable `ProjectView`s, recoverable lexical resolution, signatures, type checking and checked source inputs |
| kagari-lint | Optional rules and private binding-usage/attribute-policy projections |
| kagari-exec | Executable declarations and envelopes, checked call/layout/operation contracts, linked verification and the physical `abi` module |
| kagari-mir | Typed CFGs, verification, bounded analyses/passes and portable encoding |
| kagari-compiler | Checked source lowering, specialization, bytecode emission and native input correspondence |
| kagari-bytecode | Compact words, independent verification, bounded v2 codec and artifact envelope |
| kagari-codegen | Compilation-only interface for projected Compact native facts |
| kagari-codegen-cranelift | Shared scalar JIT/object emission and executable code ownership |
| kagari-runtime | Linked program, actor VM, paged heap, Host and Native boundaries, and task driver |
| kagari | Source requests, executable preparation, provider composition and the public Runtime facade |
| kagari-cli | Arguments, filesystem IO and presentation |
| kagari-analyzer | Protocol-neutral editor query library and demand-built indexes; stdio LSP lifecycle, URI adaptation and document synchronization |

Runtime and bytecode have no production dependency on MIR, source/syntax/HIR/Sema
or codegen. Among shared workspace crates, `kagari-types` depends only on
`kagari-base`, and `kagari-exec` depends on both. The `abi` module is inside
`kagari-exec` shares concrete declaration, layout, proof, source, update and
ABI contracts. Runtime checks live bindings and actor ownership at their
respective boundaries. Bytecode verifies complete Compact executable inventory.
Compiler core can build without source analysis. Concrete backends use a checked
scalar projection and shared ABI records without depending on source, compiler,
Bytecode or Runtime. SDK `aot-load` admits a trusted platform image separately
from compilation. See [AOT deployment](spec/aot.md).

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
Source lowering, linked proofs and Native builders consume that same result.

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
owns unfiltered namespace candidates and never points back to the graph, import
facts, declarations or lowerings. Lookup supplies the importer, host declarations
and cancellation token, then checks visibility at each path component.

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
Older snapshots retain their immutable catalogs and continue answering old queries
without participating in new analysis.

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

## Compilation Pipeline

```text
authored documents + one PackageEnvironment
  -> parse -> HIR lowering and namespaces -> recoverable Sema analysis
  -> CheckedProgram -> CheckedSourceModule views -> compiler executable admission
  -> compiler source lowering and bounded reachable monomorphization
  -> verified concrete MIR with sealed analyses
       -> compiler core bytecode emission -> verified bytecode
            -> Runtime Program + SDK Compilation (MIR retained on request)
       -> codegen + explicit helper links -> owned native product

.kbc envelope (bytecode + optional portable MIR)
  -> Runtime Program (checked executable)
  -> optional SDK Compilation (canonical MIR correspondence for backend use)
  -> runtime-specific linking and immutable module versions
  -> interpreter, or explicit native preparation/install/execute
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
MIR owns concrete typed operations, explicit CFG/effects/origins and checked execution facts.
Compiler owns
lowering, not script execution. Backends consume the verified handoff without
recovering semantics from bytecode or re-resolving syntax. Runtime owns shared
execution services; the VM supplies the interpreter frame driver.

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

Bytecode-owned `VerifiedBytecodeProgram` retains resource-bounded graph verification
in an immutable, non-serializable value. Consuming artifact validation checks the
entire open envelope and retains that seal. Native preparation decodes and verifies
MIR, lowers a bounded comparison candidate and requires exact canonical equality
with the sealed bytecode before publishing native input. Equality includes float
bits, dependency identities, layouts, imports, effects, roots and debug metadata;
the comparison candidate is never returned as executable code. Ordinary compiler
emission verifies each generated bytecode graph once and retains its seal. SDK
source preparation pairs that seal with its exact lowering MIR privately, without
constructing an artifact or serializing compiler input. Explicit export derives
envelope metadata from the same sealed graph. See the [source preparation API](spec/embedding-api.md#direct-source-preparation).

Graph admission first validates every module's local structure, then builds one
operation-owned set of proof resources and module/declaration/receiver indexes.
`kagari-exec::exec_types::proofs::resources::ProgramProofs` shares immutable records;
each module's catalog selects its exact dependency closure. Carried trait contracts
record all supplying modules, and equal duplicate records share structural validation.
Neither a global index nor a declaration's nominal owner grants visibility. Callable/
default obligations, associated-output proofs and function-local dataflow retain
their own scoped checks and budgets. MIR and bytecode graph resources reuse linked
catalog and override admission only for identical sorted dependency closures in
the same immutable graph; cancellation is checked on reuse. These entries are
discarded when verification finishes. Local assumptions and proof queries remain
uncached. Ordinary defaults use checked callable/body contracts and interface
materialization; [bytecode emission](../crates/kagari-compiler/src/bytecode.rs) has no
dedicated native-default catalog. Unused malformed contracts still reject. There is
no process-wide proof cache or first-call verification.

Read-only type-limit checks use the codec's shared depth/node/arity rules without
constructing wire vectors. The traversal admits at most 64 levels and 4096 nodes;
encoding separately retains canonical binding ordering and identity-collision
checks. Graph/seal/artifact admission accepts caller cancellation; declaration,
proof and control-flow loops poll it and do not turn interruption into a successful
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
extracts callable uses and construction summaries only from new bodies/imports.
MIR owns extraction; `kagari-exec` owns the construction-closure algorithm.
At closure barriers, method selection is refreshed over borrowed product views and
closure runs over retained summaries. Late target availability therefore remains
visible without rescanning old instructions. Generic declarations retain their
binders; reachable executable bodies, calls and table applications are closed.

[Candidate assembly](../crates/kagari-compiler/src/source/program/candidate.rs)
snapshots unoptimized products only after demand closure, completes dependencies
and private traits, captures checked call commitments and original static
recipes, optimizes candidate copies and obtains fresh verification seals.
[Frame records](../crates/kagari-mir/src/program/updates/canonical/frame.rs)
describe the entry and result, parameter bindings, local and temporary slots
with ordered typed operands. Only initializer-owned bodies retain a full
preoptimization listing. All bodies retain independently reconciled emitted
instructions and checked provenance. Publication/retained-demand coverage
may require another candidate; it resumes the same lowering state rather than
regenerating bodies. Uncovered non-progressing demands fail. State is discarded
on completion, cancellation or error, and incomplete candidates cannot publish.

Compilation limits retain two distinct accounting rules: persistent module-local
admission/instruction charges and emitted-product debits against deterministic
module-prefix allowances. Earlier module growth rechecks later allowances. Closed
generated bridge tables retain their post-module output debit and do not introduce
new module-local layout roots; explicit layout demands still do. Type traversal
and update/proof budgets retain their separate scopes. No output is charged again
for a duplicate request or candidate copy.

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

MIR dead-operation policy stays in `passes::dead`. Its grouped descending decisions
feed one stable compaction of each affected block's instructions, spans and scopes.
One keep decision controls all columns; retained order and exact provenance survive.
This follows [stable filtering](https://doc.rust-lang.org/std/vec/struct.Vec.html#method.retain)
rather than repeated suffix shifts, adapted for aligned metadata and fallible work.
Preparation, retained/dead traversal, moves and bounded tail destruction are charged.
No-removal input needs no compaction scratch; editing consumes the old seal and
required reverification rebuilds facts before publication. Budget/cancellation errors
discard unpublished raw state. Fewer redundant visits can admit previously
budget-exhausted valid programs, while newly charged work can exhaust a smaller pass
budget; semantic validation and limit values are unchanged.

### Verified handoff references

This ownership follows the in-memory compilation handoff illustrated by
[Lua 5.4.9's parser](https://www.lua.org/source/5.4/lparser.c.html#luaY_parser),
the module resources/function-local state separation of
[wasmparser 0.240.0](https://docs.rs/wasmparser/0.240.0/wasmparser/struct.FuncToValidate.html),
and [Rust's typed MIR pass boundaries](https://rustc-dev-guide.rust-lang.org/mir/passes.html)
(reviewed 2026-10-20). Kagari keeps its own trait visibility, unstructured CFG,
GC, host-boundary and reload obligations; these references do not imply compatible
runtime models, a universal single-pass verifier or measured speedups.

Runtime `VerifiedProgram` adopts this bytecode-owned seal and shares immutable code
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
binding. A call to an installed native implementation still requires a matching provider. See [builtins](spec/builtins.md) for the reduced current bundle
and [collection access](spec/collection-access.md) for the deferred library surface.

`[T]` is a builtin fixed-length array, independent of nominal library declarations.
Runtime owns its packed scalar/traced storage, checked bounds/types and GC roots.
Vec/hash/cursor implementations and their privileged storage, type/value tags,
codecs and host handles have been removed. NC owns their later library-only
reconstruction; generic native payload registration is the retained boundary.

Application and library modules use explicit native declarations and
scoped implementation blocks. `bind` and fluent implementation terminals select
raw/primitive, flat call-context or owned typed adapters against the same authored
Kagari signature. Rust signatures do not infer Kagari traits. Immediate builders
check the complete module at `finish`; module-owned batches separate semantic
sealing from native preparation. Installation validates dependencies and publishes
atomically. Runtime starts with core/alloc bindings; hosts explicitly select optional
stdlib for source or via its portable installation for artifact-only use. Each
Runtime retains independent heap and generation state.

[`library/core`](../library/core/) is the sole source owner of `kagari-core` and
`kagari-alloc`. It owns the language traits, Script bodies for propagation,
blanket conversions and iterator adapters, and declarations for scalar operations,
fixed-array protocols and tasks. `alloc::string` owns `String`, `Default for String`
and inherent methods such as `trim`. [`library/std`](../library/std/) supplies only
`kagari-std`: facades, prelude, collection interfaces, `std::math::FloatMath`,
[`std::debug::Backtrace`](spec/error-reporting.md#explicit-script-backtraces)
and separately selected `std::io`.

SDK, CLI and editor analysis use the same packaged text, module identities and
stable source URIs. Checked `std` re-exports resolve to the authored definitions,
member spans and documentation. Other inputs cannot add to or replace modules in
core or alloc. Replay freezes these documents with the rest of the source snapshot;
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
binary declaration format. Private `FoundationNative` is unchanged and is not the
mechanism for the ordinary core/alloc bindings.

See the [core image and binding contract](spec/standard-declarations.md#core-image-and-bindings)
and the [native registration guide](native-registration.md) for supported authoring
paths and a complete fluent example.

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

### String traversal ownership

String remains an immutable UTF-8 builtin. `alloc::string` owns len, is_empty,
contains, starts_with, ends_with, find, slice, trim variants and replace; Runtime
supplies their bindings independently of stdlib.
Length and offsets count bytes; slice checks bounds and UTF-8 boundaries.
StringByteLength is the single retained NativePrimitive and has an exact checked
String-to-u64 signature. Runtime has no source-container cursor or String traversal
payload. Chars/bytes/split and array/range traversal await library-owned providers.
Custom Iterator/Iterable implementations and generic lazy adapters remain ordinary
checked calls. Core adapters retain sources and callbacks in traced Script fields;
any native cursor remains responsible for its own payload and consistency checks.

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
| `kagari-analyzer` | Borrowing editor queries and demand-built position/navigation indexes; separate LSP lifecycle |
| `kagari-lint` | Optional rules, binding usage and attribute-policy projections |
| `kagari-compiler` | Executable admission for checked source inputs, MIR lowering, bounded specialization, bytecode emission and backend link preparation |
| `kagari-mir` | Lowered typed CFGs/instructions, analyses, passes, verification and portable MIR encoding |
| `kagari-exec` | Executable declarations, logical slots/layouts, checked operations and calls, linked verification, and `abi` for lowering, physical values/calls, helper signatures, backend descriptors and code ownership interfaces |
| `kagari-bytecode` | Interpreter instructions/programs, bounded artifact encoding and independent verification |
| `kagari-codegen` | Compilation-only backend interface over verified MIR and owned native products |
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
neither `kagari-exec`, frontend nor runtime. HIR does not depend on Sema;
neither depends on `kagari-exec` or `bincode`. The compiler's `source` feature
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
registration and portable executable declaration records: `ModuleDecl`,
`ExecutableModule`, Native/Host storage and access policies, paths, retained Script
expressions and bounded declaration wire records. The executable `FnDecl` uses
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
nominal declaration and arguments, not an admitted instance. Runtime-local
[`TypeId`](../crates/kagari-runtime/src/metadata.rs) indexes metadata in its
owning registry; a matching `Ty` confers no installation or generation authority.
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
      -> bytecode emission -> verified bytecode
      -> codegen/backend -> owned machine code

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
policies and float utilities. Runtime binds these declarations using the shared
width-aware kernels and exact scalar adapters. Optional `std::math::FloatMath`
owns extended math for `f32` and `f64`; stdlib binds the ordinary trait impls.
A selected std prelude or `use std::math::FloatMath;` brings that trait into scope.
Each concrete declaration retains an independent checked target. Prepared Option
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

Runtime module builders also retain Markdown for their own authoring records.
Those records do not provide HIR declarations, syntax or editor locations.
Documentation does not affect executable type identity or binding compatibility.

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
| `kagari-runtime` | Core/alloc bootstrap and bindings; generic native module builders, registration checks, linking, heap/host services and execution state |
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

The 26 language roles refer to ordinary trait declarations in packaged Kagari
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
The core/alloc/std paths, canonical re-export identity, explicit standard prelude
and existing language/GC semantics do not require a bundled Vec implementation. It does not add
no_std, broader JIT support, new language roles or a package manager.

## Synchronous calls and registered storage

Native entries return synchronously. NativeContext receives owned Rust arguments
or retained handles; recursive adapters check declared types and protect arguments
and results automatically. Object, Opaque and interface handles
preserve shared identity. `Function` and prepared Method/Field descriptors retain
checked identity and applied lexical scopes. Named call routes select current bodies;
field/layout evidence and exact computation bodies retain their required owners.
Weak binding caches retain no obsolete version by themselves. Selected trait
operations consume installed compiler evidence and reenter the same execution stack. The SDK with_context scope
applies cancellation, observation and execution policy to host object operations.

NativeStorage attaches a Rust payload to an ordinary nominal native type.
NativeData supports short fixed-data edits; ManagedStorage describes private traced
fields and checked writes. Complete builders root initializers until publication.
Advanced NativePayload supplies tracing, a fallible `HeapCharge` description and
Rust destruction. Its scoped borrows validate the registered Rust type and cannot
span collection or reentry.
Advanced NativeCall and borrowed views remain for storage operations; StoredCallable
is a traced heap edge, while host-retained callbacks use `Function`.
New payloads require no concrete Value/HeapObject variants. Scalar sequences use
typed compact buffers; GC-bearing sequences use traced Values. Hash callbacks run
outside table borrows with checked hashes and stable key tokens.

Each heap lazily constructs its sequence, map, set and iterator storage codec on
first use. These bounded per-heap cells contain immutable storage operations and
layout contracts, without script values, executable roots or applied-type results.
Unused codecs allocate nothing. This changes construction cost, not object layout,
installed binding authority, payload tracing or scoped-borrow validation.

Vec stable sorting edits its actual buffer through a scoped lease. Roots
protect reference elements during callback reentry. Cleanup restores valid storage
on every exit; failure may change ordering but preserves the original elements.
Completed payload mutations remain. No universal collection rollback is promised.
Lazy core adapters keep their cursor state and callbacks in Script fields and
closures. Ordinary method calls select current implementations; a captured
closure retains its selected body.
Collection cursors check structural revisions on each read; writes commit without
iteration leases, including while a cursor is parked. Generic execution does not name MapIterator.

### Prepared native type facts

Runtime-local linked native bindings own one scoped-signature preparation cell:
closed bindings populate it after staging establishes exact program provenance and before
candidate publication; applied generic bindings populate it during application preparation.
Signature consumers only read prepared facts. Preparation failure abandons the candidate
through its existing lease and collection protocol. Argument views, result validation
and native object construction
reuse those same immutable type facts; there is no separate applied-signature store.
Generic native applications are published under their linked member, import and
generational type-environment identity. Their signatures, result adapters and selected
calls are immutable program edges, retained through the common bounded descriptor
index. An active native frame window independently traces its application before
callbacks or collection, so reentry may evict an index entry without invalidating the
outer call. Selected-call edge tracing is shared with stored native selections;
escaping typed host handles still explicitly acquire their own roots. Generic entry
does not recreate native applications or host-style selected-call roots on a hit.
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
One value matcher serves raw and prepared views, preserving facts through array, map,
set and iterator admission. Tuple descent follows the bounded checked type tree;
matching no longer creates a worklist for every scalar or container. Runtime admission
adds live-value/host-root checks, including nested tuples; heap storage keeps its
host-free contract. Collection commit compares complete source/target contracts.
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
formatting, key extraction, range-bound reads and error previews use the same
immutable views. Their recursion only reads the script heap; Rust output/key
allocation does not collect or call user code. Key extraction copies Values into
its work stack and retains the key's required nominal data, without copying a
second payload vector. Reflection copies the type name and releases the view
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

[ConstructionScope](../crates/kagari-runtime/src/frame/types/construction.rs)
retains these exact selections alongside its finite program inventory. Inventory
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
- **Executable:** [MIR](../crates/kagari-mir/src/verify/ownership.rs) and
  [bytecode](../crates/kagari-bytecode/src/program/identity.rs) check reference
  membership against inventories derived from actual declaration records (including
  members derived from their owners), not from layouts, imports or other uses.
  Standalone bytecode checks local membership; standalone MIR checks its own
  declarations and can defer foreign references when dependencies are declared.
  Linked verification checks the supplying owner and its declaration inventory
  against the referencing module's reachable dependency closure. Retained update
  evidence uses the body placement's or authored recipe's closure, respectively;
  the association between an authored source and a materialized body is checked
  separately. Membership does not replace ABI, visibility, proof, or callable checks.
- **Native/Host:** `ModuleDecl` and the Native catalog validate against actual local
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
admission and shares cancellation/depth/session state. A private frame-owned attempt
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

Access resolves one generation's indexed binding and one cell-table lookup, then
checks that declaration's contract/recipe; it does not scan historical generations
or all cells. Type/value admission and publication/collection retain their own
semantic and graph costs. This structural property is not a measured speed claim.
Native backends still reject unsupported accesses before entry, selecting existing
interpreter fallback rather than restarting execution after effects.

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
`SharedProgram::prepare_update` stages and verifies the complete candidate against
the expected base. Publication atomically changes the selected executable after
checking retained demands and unchanged declaration contracts. Preparing and
publishing run no script or Host callbacks. Existing actor-local statics retain
their value and original lazy initializer contract. Module and function-local
statics share the same storage model. See [shared program publication](architecture/runtime/reload.md)
and [module activation](spec/module-activation.md#live-installations-and-call-selection).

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
`Iterable` returns its associated `Iterator<Item = Self::Item>` contract, and
`IteratorExt` uses ordinary checked iterator calls. Direct Host fields match exact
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

The SDK composes `SourceSession`, the Runtime-owned `Engine`, verified `Program`
and actor-local `Runtime`. `SharedProgram` adds compatible publication. A
bound `TypedFunc` or `AsyncFunc` can be used by sibling actors, subject to exact
argument, result and actor-root checks. Application registration and reflection
use the checked declaration/type/field contract, with scoped access to Rust
payloads. See [embedding](spec/embedding-api.md).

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

The binary defaults to stdio; TCP listen/connect are restricted to loopback.
Stdout contains only LSP frames and trace goes to stderr or a designated file.
It supports ordered UTF-16 incremental synchronization and complete replacements,
open-file push diagnostics and lint, definition,
type definition, document highlights, hover, signature help, completion and resolve,
document symbols, folding and selection ranges, whole-file and range formatting, and live
workspace-folder and configuration updates. The [editor guide](../editors/README.md#language-server-development)
owns launch options; the [roadmap](implementation-roadmap.md#toolchain-distribution-and-modes)
owns deferred features, editor integration, and pending CI.

The library depends on Sema, HIR, syntax and source, not SDK/runtime execution.
The LSP main loop exclusively writes the shared physical `SourceDatabase`, per-root
package graphs, request state and diagnostic buckets. Detached discovery reads the
frozen overlays and disk and returns path-keyed observations; only the main loop
assigns live `FileId`s. It rejects superseded root IDs and retries a scan whose disk
observations conflict with a sibling root's newer accepted bases, even under a live
overlay. Published package bindings and Host export identities belong to each context,
not the shared physical file. A loose file under a root uses its exports; an
`untitled:` or other rootless file uses only the bundled foundation.

The semantic coordinator initializes and mutates Sema databases and returns
immutable views. Each live context keeps its database across input revisions.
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
interactive worker. The open-file diagnostic lane debounces independently, merges
Sema and optional `kagari-lint` contributions by context, and rejects mismatched
run, context or buffer versions. Lint checks only the selected open files and
inherits policy from the ancestor declarations. `kagari.lintEnabled` defaults
to true and can change during a session.
Closing a buffer reveals any retained base without mutating older snapshots. Client
versions can advance even when bytes, and hence source revisions, are unchanged.
Each notification applies its edits in order to a temporary buffer before publishing
one revision. UTF-16 edit columns past the line end clamp to the end, and an invalid
line or surrogate boundary rejects the batch.

The lexical index updates physical-file summaries on a background worker.
Its identifier and alias postings narrow cross-file lookups. Semantic references
and refactorings confirm each site in the retained consumer views, including
downstream package selections. An incomplete index falls back to checking the
eligible scope. Workspace symbols use the syntax outlines without preparing
semantic views. Auto-import actions resolve qualified paths with module
visibility and both name namespaces checked before inserting a `use`.

The workspace check lane runs on save, manifest or lock change, and
`kagari/runCheck`. It pins context generations separately from open-file
diagnostics and reports progress to capable clients. Repeated saves preempt the
previous check even when the source revision is unchanged. External checker
diagnostics enter the editor only with a verified receipt for the current
source closure and its bindings. Ordinary external commands still report
their run status.

Semantic token clients negotiate a stable legend at initialization. The server
issues full or viewport results and computes deltas in units of the flat LSP
integer array. Token history belongs to the open document lifetime. Call
hierarchy reads checked call sites, including protocol dispatch. Type hierarchy
reads checked trait and implementation relations. Ranged inlay hints use
selected-body facts. CodeLens issues syntax-only entries and resolves references
or implementations on demand. Inlay hints are enabled by default. CodeLens
counts are enabled independently through `kagari.codeLens.references` and
`kagari.codeLens.implementations` in the server configuration.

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
bundled language client. Both editors launch the separate `kagari-analyzer`
binary over stdio by default. Grammar-based highlighting and editing remain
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
cooked/raw text. Holes accept only
`{name}` or `{name:?}` without whitespace or comments. Raw text never interpolates.
An unmatched String delimiter or block comment extends to EOF; a newline cannot
establish an unterminated String or promise recovery to the next declaration.
A small shared oracle asserts explicit code/string/comment regions independently
in both adapters. Detailed scopes/tree captures and incremental-state checks stay
with each adapter. Native/engine tests, actual editor-host checks and manual visual
acceptance provide different evidence and must not be conflated. The
[editor guide](../editors/README.md#validation-scope) records the tested environment
and selected acceptance boundaries; the roadmap retains unrun CI/platform scope.

## Baseline Cranelift native execution

`CompactJitCompiler` receives verified Compact scalar bodies with exact word
PCs. Cranelift emits an immutable JIT image owned by the verified code lease.
Runtime selects eligible bodies before entry, including at scalar call sites;
unsupported callees can interpret. A generated body that has started reports its
own trap or cancellation and is never restarted by a fallback engine. The
AOT loader verifies the sparse body table and matches the manifest's cancellation
mode before opening the trusted DLL. Both backends share Runtime admission and
publish the terminal word PC directly without a Return helper. See the
[JIT ABI](spec/jit.md#runtime-abi-and-safepoints) and [AOT bundle](spec/aot.md).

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
| Optional collection interfaces, extension methods and Rust bodies | Explicit native library registration; generated `.kgr` views support navigation |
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

ModuleContract names a specific responsibility, not a suffix applied to every
semantic record. The executable `declarations::module::ModuleDecl` owns native
authoring registrations, documentation and templates; `ModuleContract` carries
the checked executable subset.
ImplDecl and TraitContract retain their existing meaningful names;
PublicAbiItemBuffer is removed in favor of Vec<PublicItem>.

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

The source-defined core has 26 language traits:
Try/FromResidual supply propagation; From supplies checked implicit identity and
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
| Index | 1 | Indexed reads; writable indexing keeps its separate checked bridge |
| Fn | 1 | Existing callable/closure trait semantics |
| Iterator, Iterable | 2 | Iteration and `for` lowering |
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

The other 15 foundation traits do not carry a language role:

| Library traits | Count | Ownership reason |
| --- | --- | --- |
| List, MutableList, Map, MutableMap, Set, MutableSet | 6 | Container interfaces, inheritance and algorithms are library policy |
| RangeBounds | 1 | Range syntax constructs a value; its bounds interface and implementations are authored in core |
| Into, TryFrom, TryInto | 3 | Ordinary conversion APIs; Result FromResidual selects From |
| FromStr | 1 | Parsing API |
| Default, FromIterator, Sum, Product | 4 | Construction and aggregation APIs |

Only the six collection interfaces in this table require stdlib. The other nine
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
ControlFlow variants for `?`, Option iterator results, Ordering results, range
construction, builtin Array protocol bindings and writable indexed access.
These bindings select checked declarations/members or intrinsic representations;
they do not justify adding all library traits to a language-role enum. Array literals
construct the builtin array independently of Vec/List declarations. String methods
remain ordinary library implementations. IndexMut is not introduced.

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
| Native library trait/type definitions, defaults and collection-specific policy | Their native library owner, expressed through ordinary contract records |
| Authored documents, spans and navigation | Source/tooling owners |

`kagari-exec` retains source-independent signature, layout, access and
generic/interface verification; consolidating the ABI removes none of those loading
checks. Keep runtime/helper ABI identifiers distinct from artifact format
identifiers, without routine unpublished-version bumps.

### Library identities and representation boundaries

Sema, contract and execution consumers read nominal implementation headers,
declared parents and checked members. Trait declarations carry no storage-access
marker; legacy Map/Set access descriptors belong to concrete host/storage admission. The language
Protocol inventory contains only 26 core roles. Storage joins/inference, readonly
matching, identity/equality and interface dispatch do not recognize collection
names. The [language/type owner](../crates/kagari-sema/src/language/types.rs)
interprets canonical String/Range constructors with common shape/arity checks;
ordinary Native declarations retain their own identities, fields and generic
contracts. Host schemas, paths and receiver loans are registration evidence for
executable admission, not additional editor inputs; storage and adapters belong to Runtime.
The removed script reference wrappers have no replacement. Checked Host paths and
Opaque loans are independent of constructor interpretation. Ordinary new containers
use nominal NativeStorage registration without
a new generic type or execution-dispatch variant.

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
The six collection interfaces implement `Debug` as a constant Script preview,
without invoking hidden receiver methods or forwarding `PartialEq`. Array equality uses
checked element callbacks with roots, cancellation and ordered short circuiting.

Interface snapshots retain their concrete data, ordinary callable bindings,
parent views, result adapters and supplying generations. Construction demands use
ordinary ConcreteFunctionIdentity records; there are no receiver comparison
certificates, negative eligibility facts or comparison-only retention edges.
Content helper comparison operations belong to the caller's selected generation;
iteration through a retained view keeps its checked method selections; ordinary
invocations use their current implementations.
Invocation, cancellation, call depth, roots and trap cleanup use checked calls.

Generated protocol adapter identities distinguish value-type arguments from their
applied protocol contract. Encoding Iterable's contract as an interface value would
invent an erased Iter output and change the adapter identity. Lowering encodes that
application as declaration metadata; executable validation requires an exact match
between identity arguments, signature and the checked protocol requirement.
Primitive Neg/Add/Sub/Mul/Div/Rem adapters also retain their original applied
interface in that identity. Bound and unbound associated Output applications can
coexist without marker collisions. Their bodies reuse ordinary checked primitive
operator lowering; proving a trait requirement alone never supplies a callable
witness or authorizes unchecked arithmetic.

Builtin Array typing and MakeArray/RepeatArray lowering own fixed-length syntax
and element context. Array indexing and indexed assignment carry intrinsic checked
facts; assignment does not require MutableList. `Ty::array_element` extracts the
intrinsic element type for contextual inference; it does not consult library interfaces.
Nominal Vec and List indexing use checked Index/MutableList contracts. Place lowering
preserves once-only root/index/RHS evaluation and completed effects.

Runtime-owned Array objects have an exact `gc::arrays::ArrayPayload` and a
Runtime-local descriptor independent of nominal Sequence storage declarations.
`gc::arrays::storage::PackedStorage` retains scalar packing and traced-value
representation. There is no nominal-sequence bridge, growth kernel or detached edit lease.
Builtin array replacement retains bounds, owner/generation and callback guards.
Runtime supplies no automatic Rust Vec conversion or collection-specific codec. String interpolation uses fixed [String]
temporary storage owned by its compiler/runtime primitive contract.

Builtin structural hashing belongs to `value_semantics::hashing`: checked primitive,
string, tuple and declared-enum contents/identities form the immutable structural
key. RuntimePrimitive::ValueHash consumes that mechanism directly. Collection MapKey/custom-token/table policy is removed; builtin hash semantics
remain independent of any library implementation. Existing depth/size/type and
owner validation remain unchanged.

String literal typing/representation may remain intrinsic while its methods are
ordinary native-authored implementations. Adding trim or split needs no compiler
method enum. Audit storage layouts, reference access, standard enums and
RuntimePrimitive separately: they may carry required tracing/access/operation facts.
Retain those at their consumer layer; do not erase host restrictions or replace
every engine instruction merely to move declaration ownership.

Existing range syntax remains supported, including `1..3`, `1..=3` and open-bound
forms. `1..=3` constructs RangeInclusive<i32> under ordinary integer inference;
the authored `RangeBounds` implementation returns included bounds for both ends.
The compiler needs range construction/type bindings, not a `RangeBounds` language
role. Range construction does not imply an installed iterator provider.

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
facts. A Runtime-only registration can retain a canonical
[`ScriptExpr`](../crates/kagari-exec/src/declarations/script.rs) for independent
executable authentication; that expression is not HIR input. An authored Native
trait default stays Native and inherits the declaring trait's binding unless an
impl overrides it. A private adapter template does not change the checked member
identity or create a separate binding for the inherited placement.

Portable interface tables retain authored-member/impl-placement `method_origins`.
[Executable type checks](../crates/kagari-exec/src/exec_types/verify.rs) verify the canonical
trait member, its placement and the selected implementation identity, while [materialization checks](../crates/kagari-exec/src/exec_types/materialization.rs)
tie emitted Script bodies to instruction-validated portable source/body records during
[bytecode program verification](../crates/kagari-bytecode/src/program.rs), independently
of an optional authored-source manifest. These establish internal materialization
provenance, not semantic authentication: a product can change its body and carried
evidence together. [Runtime Script authentication](../crates/kagari-runtime/src/native/registry/scripts.rs)
compares the actual bytecode call/value trace against the independently installed
canonical ScriptExpr and function contract. It applies trait/receiver/method binders
and normalizes associated outputs/families through the checked applied impl before
comparison when a product claims an inherited installed Script body. A substituted
body with the same signature and fresh instruction evidence is not authenticated.
Omitting the impl method inherits the default; a signature-matching explicit impl
selects its own body instead. Authored traits without an installed owner need no registration.
Native materializations preserve applied bounds, ordered requirements, access policy
and concrete results for independent linking against Runtime implementations. These
checks require neither HIR nor source parsing. Authored provider preparation checks
its own selected source capture; Runtime independently validates imports and
installed contracts before publication. Signature queries remain body-free; cancelled analysis returns
no partial result, and recovery facts cannot admit invalid bodies to compilation.

`kagari-source` owns documents, `FileId`/`Revision`/`FileSpan`, diagnostics, line
indices and literal grammar. Frontend consumers import that owner directly;
compiler/SDK dependencies are gated by `source`, and backend/VM test dependencies
do not enter their production graphs. Portable definition identities, debug spans,
cancellation and shared bounded decoding stay in `kagari-base`. `kagari-types` owns
shared numeric and range semantics; executable Host schemas stay in `kagari-exec`.
Neither `kagari-exec` nor runtime requires source analysis or a concrete library API
catalog to consume those facts.

Core documentation and navigation use the exact packaged source in the analysis
snapshot. Editor ranges in exported copies likewise belong to the parsed
documents, not Runtime registration records.
Source-free loading and reload consume executable evidence for core and validate
native dependencies against the actual installation. They do not require a native
registration of every core trait.

Runtime primitives are checked execution helpers, including value comparison,
formatting and range endpoint projection. Their signatures,
effects and operand facts belong to contract/MIR verification; Rust bodies belong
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
[chain snapshot](architecture/runtime.md#owned-task-driving) to preserve call
depth with one scalar prefix and one sparse list of live references.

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
rechecks queued readiness. There is no borrowed driving Call or result-ticket
poll API. The scheduler retires admission records and buffers bounded failure
events automatically. J07 enables existing synchronous JIT entries during an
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
recapturing it. Group ancestry carries logical depth and the parent's RNG/host-call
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
