# Native providers: preparation and open boundaries

Authored provider documents use the [ordinary HIR pipeline](../architecture/hir.md).
[Native declarations](../spec/standard-declarations.md) own language and
installation rules; [registration](../native-registration.md) shows current Rust
calls. The [roadmap](../implementation-roadmap.md#native-model-replacement)
owns follow-up. The proposals below do not replace today's working source,
image or installation paths.

## 1. Inputs and ownership

### Library source input ownership

Keep three inputs distinct: the captured package graph, provided library
documents with their declared identities and lookup defaults selected for
recipients. Providing `Vec` does not by itself make it an unqualified name;
a prelude cannot supply an absent provider. Provider internals retain their
own scopes. Explicit aliases, dependency participation and ordinary visibility
still apply. See [declaration inputs](../spec/standard-declarations.md#declaration-analysis-inputs)
and [editor profiles](../spec/packages.md#editor-declaration-exports).

Use the same authored documents and package edges for SDK and editor checks.
A source-only consumer needs no live Rust binding. A source-free consumer
needs verified code and installation evidence, not a frontend. Do not cache
an analysis-local ID across views or promote a package spelling to authority.
Generalized fragment checking, automatic provider discovery and sharing
acquisition/lowering traversal beyond the owning graph remain separate work.

### Host build exports, independent editor reads

The Host chooses when to [export](../spec/standard-declarations.md#engine-source-presentation).
The editor reads a separate publication, not a live engine. Compilation does
not read the mirror. Use a dedicated directory and one writer. Validate names,
authored syntax, owners and paths before rebuilding; a later I/O failure can
leave partial output. Do not promise transactional directory replacement.
Watch failed observations as well as committed inputs. Preserve open overlays
and retained snapshots on rescan, verify profile consistency and recover on
repair. Check a custom directory, an interrupted first export and an independent
editor process; navigation success alone does not demonstrate installation.

## 4. Checked libraries and Rust providers

**Deferred.** Decide whether reusable preparation justifies a private product
at all. Compare current costs with generated Rust tables and binary inputs;
measure production, decode, verification, recipient linking, first use and
retained memory separately. The existing [bundled images](../native-registration.md#regenerate-the-bundled-images)
do not establish a general third-party provider format.

A candidate checked library would share immutable declarations, relationships,
Host field identities, body contracts and entry requirements. Keep checked
body facts separate. A Rust provider would supply function, type and field
implementations for those contracts. Match scoped identities, applications,
access, required operations and results, not names. Reject duplicate, missing,
undeclared and incompatible entries including non-call metadata. A serialized
checked flag, origin or digest does not authorize installation.

Physical type IDs, storage adapters, scan/accounting/drop hooks, callbacks
and live services stay in the recipient process. Reuse the existing GC provider
protocol. Share only immutable inputs with a valid lifetime; no second heap,
hook registry, HIR dependency or mandatory render/parse cycle.

## 5. Calls, generics and reload

**Conditional preparation model.** Do not reopen [closed Native declarations](../spec/standard-declarations.md#closed-provider-declarations).
For generic Script callers and defaults, separate these cases:

| Application | Required proof before use |
| --- | --- |
| Known closed call | Check the application and demand closure; prepare identities, operations, codecs, access and result adapters before publication. |
| Shared entry with known environment | Supply checked type, operation and construction arguments and prepare the closed mapping before publication. |
| Later environment | Ship executable shared code and explicit requirements. Authenticate and map the supplied environment at admission; no recipient trait solving or compilation. |

A generic transport tag is not a type proof. Reuse existing semantic slots
and binder contracts. Any new cache needs measured preparation cost and an
owner: key by exact member, import, full generational environment, provider,
operation and protection dependencies. Eviction may require preparation again;
a cached descriptor cannot keep a managed application alive or authorize a
call. Do not replace known mappings with speculative cache warming.

Preserve roots and selected body/provider edges through execution. End physical
loans before reentry or collection, clean up pending results on every exit and
retain actual-value and cancellation checks. Refresh target-dependent mappings
under [ordinary versus retained call selection](../spec/module-activation.md#live-installations-and-call-selection).

## 6. Preparation and standard-library scale

### Private product and compiler/bootstrap boundary

A candidate producer would own a semantic key (model, explicit configuration,
authored inputs and dependency keys), portable target requirements, contracts,
shared executable code and compiler-only MIR templates. Use existing typed
MIR, not a second body language. Keep imports, body owners, default applications
and source availability explicit. Never serialize HIR handles, pointers, Rust
`TypeId`s, physical GC hooks or live environments.

Check all owned Script bodies, including unused defaults, with canonical
`Self`, trait and method binders. Include owned closure and resume bodies;
leave external dependencies as typed imports and bound operations as evidence
slots. Do not eagerly clone every inherited default or specialize all imports.
Only application compilation may specialize templates. A source-free consumer
missing executable coverage must fail, not invoke a producer. Verify local
bodies against imports and the complete selected graph after relocation.
Symbolic default export, reusable standalone MIR and import-aware verification
remain compiler work, not a claim about current products.

### Cross-target build integration

If choosing `build.rs`, a HOST producer may use the compiler, never its own
TARGET crate or a recursive Cargo invocation. Read authored files directly.
Produce private data and declaration keys in `OUT_DIR`; compile the live
adapters for TARGET. Do not import a build dependency's HOST feature selection
as TARGET semantics. Compare canonical semantic keys, not whole envelopes.

- Start with one explicit semantic configuration or a finite set of declared
  variants. A dependency accessor would return previously produced canonical
  data, not rebuild or register anything. Export the actual target selection
  separately. Validate portable requirements against `TARGET` and
  `CARGO_CFG_TARGET_*` and compare selected and actual dependency keys.
- Fail mismatches; never guess features or search other crates' output paths.
  Keep layouts, hooks and native/AOT code target-local. A deployed source-free
  graph must not acquire the compiler through its normal dependencies.
- Track authored files, configuration and producer dependencies. Write only
  changed outputs. Exercise a clean bootstrap without old images, unchanged
  rebuild, changed dependency, stale data and differing HOST/TARGET features.
  No private-product compatibility layer or portable ABI change follows.

### Proposed: declaration error ownership

**Not implemented as a unified migration.** Rebase on surviving boundaries;
there is no structured preview, HIR renderer or default-recipe builder to
restore. First identify which operation still loses the cause. For
`shop::get() -> items::Token`, distinguish:

| Decision | Evidence to preserve |
| --- | --- |
| Capture and package selection | Missing or conflicting `items` binding, importing module and selected package, distinct from I/O. |
| Authored resolution and checking | Absent, ambiguous, inaccessible or incompatible type; retain diagnostics, origins and namespace, not a formatted debug list. |
| Declaration validation and installation | Invalid supplied record versus duplicate, absent or mismatched implementation. Keep existing identity, transform, limit and access causes; registration is not execution. |
| SDK export | Manifest versus authored syntax versus directory error. A denied write to `shop/api.kgr` needs the operation, path and underlying I/O cause. Export does not resolve client signatures. |

Preserve rejection order and scoped identity. Use typed public categories and
[`Error::source`](https://doc.rust-lang.org/std/error/trait.Error.html#method.source)
for causes. Do not invent missing type details or leak an analysis-local ID.
Normalize cancellation separately from conflicts on every cancellable path.
Keep promised outer codes, clone/equality and retained-size accounting. Test
the same source cause through engine construction and analysis, a cancelled
and a non-cancelled failure, process path attribution and the source-disabled
SDK. No broad string catch-all or unrelated error migration.

## 7. Replacement boundaries and acceptance

For equivalent authored inputs compare declarations, signatures, default
selection, diagnostics and source sites across SDK and editor. Use independent
source-free controls for executable verification and installation. Include
wrong roles, stale/foreign handles, inaccessible members, unsatisfied bounds,
coherence conflicts and wrong provider results. Keep current runtime checks
for actual values, roots, cancellation, traps and reload. These are acceptance
criteria, not platform or performance results.

## 8. Review decisions and limits

[Native fields](../spec/standard-declarations.md#explicit-native-syntax-and-fields)
carry declared type, visibility and mutability, not Rust offsets. General
executable field adapters remain separate work. Reject unsupported paths;
never infer a capability from frontend success. A `val` slot prevents
replacement, not mutation through another authorized alias. Existing Host
field bindings are a different mechanism. Broader backend/platform coverage,
provider prebuilds and new reference APIs require separate decisions.

## 9. Frontend and linking boundary remediation

For `player.heal(10)`, the authored receiver and signature determine the
method. The Rust adapter's shared or mutable loan governs access **during**
the callback; it cannot change method resolution. A Script default can call
a private closed helper. Check its qualified owner even when a parameter
shadows the helper name. An explicit package alias wins over a local namesake.
Use canonical constructor identities, not spelling or shape alone. Do not
derive an intrinsic conversion that ignores extra obligations.

Keep three checks independent:

1. Sema owns declarations, defaults, applied bounds, associated projections
   and ordered operation requirements. Compilation consumes checked facts
   without a live callback registry; required, Script and Native bodies differ.
2. [Contract checks](../../crates/kagari-exec/src/exec_types/verify.rs) and
   [materialization](../../crates/kagari-exec/src/exec_types/materialization.rs)
   relate placement, `method_origins`, authored trait members, implementation
   identities and portable body records. A coordinated change to body, origin
   and digest can remain internally consistent. That is **not** independent
   authentication of inherited installed behavior. Compare against independent
   evidence where that claim is required, not merely a signature or Script tag.
3. [Native linking](../../crates/kagari-runtime/src/code/native.rs) checks the
   actual installation. An authorized closed import does not authenticate the
   Script caller. Source-free execution cannot reconstruct missing products
   from HIR or call a trait solver.

### G. Remove script reference views

There is no built-in Script `Ref`/`RefMut` external Rust reference view.
User-defined names remain ordinary names. Keep scoped Rust receiver loans,
opaque managed storage and checked Host access separate. Whether `Player`
should expose a distinct view, how it would be named or generated and who
would validate its handle lifetime and method authority remain undecided.
No implicit conversion or replacement wrapper is assumed.

## Design comparisons

Rust [foreign signatures and provided trait bodies](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_hir/src/hir.rs)
separate declarations from machine callbacks. [MIR export](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_metadata/src/rmeta/encoder.rs)
and [instance collection](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_monomorphize/src/collector.rs)
illustrate separate template and specialization decisions. Kagari additionally
requires independently verified executable coverage without a compiler and
recipient-specific installation authority. [Cargo build scripts](https://doc.rust-lang.org/cargo/reference/build-scripts.html)
run for the host even when their output serves another target.
