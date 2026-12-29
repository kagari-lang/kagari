# 13 · Host interop, providers, the SDK and adapters

## Status and links

**Candidate design, not shipped behavior.** Baseline `abde5a652`.
[Overview](../architecture-overview.md) · [Host interop](../../../spec/host-interop.md) ·
[Embedding API](../../../spec/embedding-api.md) · [Native declarations](../../../spec/standard-declarations.md) ·
[Selection](linking-and-code-management.md) · [Calls](execution-engine.md) ·
[Scheduling](async-and-scheduling.md) · [Library](standard-library.md).

**Decide separately:** reproduce and remove a conflicting adapter limit; keep
current declaration capture and distinct installed call routes; experiment with
one inline reservation **only for explicit Host calls**. Do not authorize the
[earlier combined redesign](../host-interop-and-async.md). Evidence below is
source/test inspection, an independent protocol model and cited historical
measurements, not a new Kagari run or a latency estimate.

## Goal and non-goals

A tool can check a script without initializing a service. A binary-only host
can load stripped code with just the required providers. A script can pass
one small request or a batch without turning an external object into a Rust
reference it can save. No new public API, format, ABI, ambient service, executor,
compiler dependency for the interpreter or requirement to trust generated code.

In the [resize example](../../../../crates/kagari/tests/sdk_values/automation.rs),
Script edits a request map between asynchronous listing and saving. Even if no
user expression names the map exporter, the compiler needs that adapter demand.
It needs neither the disk nor permission to save. Interrupting a save can drop
its preparation and reject a late reply; rejecting a result cannot undo a file
already written. Smaller calls have exactly the same distinction between
**authority to start**, **completed effects** and **permission to publish**.

## Key decisions and invariants

### 1. Resolve once per owner, not once for all purposes

| Owner and lifetime | Data to keep | What it cannot establish |
| --- | --- | --- |
| [`kagari-derive`](../../../../crates/kagari-derive/src/lib.rs) and SDK module construction | Rust schema, carrier requirements and typed binding builders. `ModuleBuilder` gathers unresolved references. | Public membership, installation or access to an instance. |
| [SDK assembly](../../../../crates/kagari/src/module.rs), one provider set | Sorted module roots, `TypeIndex`, then `ProviderSpec { executable, dtos, snapshots, index_impls }` (last two source-only), collection demands keyed by owner and field. Keep Rust installers separate. | Analysis of an importing package; permission to use a similarly named declaration. |
| Source session / editor revision | Captured documents, package bindings, origins, checked declarations and separate evidence. Drop revision scratch after its last reader. | Authority to call Rust; a running body must not need the session. |
| Runtime installation / linked supplier | Exact schema and field bindings, storage tags, DTO codecs, typed thunks and prepared import rows. Keep selected descriptors and captures while usable by retained code. | A live actor, non-conflicting loan or permanently valid machine address. |
| Actor / activation | Actor data, Host store and heap proxies; scope owner holds external `&mut T`. Call guard owns only this call's reservations and temporary protections. | A root keeps a proxy alive, not a revoked registration. A reservation is not a Rust reference. |

**Assembly protocol.** Collect all type identities before resolving callbacks;
reject duplicates and missing owners regardless of input order. Stage schema and
storage bindings before callbacks, bind DTO graphs, and fail the whole candidate
on any error or cancellation. [`HostPackage`](../../../../crates/kagari-runtime/src/api/engine/registration.rs)
checks authorized records before configuration and requires complete binding.
Link independent bytes against the selected providers, including carried but
unreached field demands, exact applications, ordered callbacks, importer access
and result adapters. A smaller installation works only if it covers every demand.
Never defer an unresolved import to an unreachable-looking call site.

[Wasmtime 36 `Linker`](https://docs.rs/wasmtime/36.0.2/wasmtime/struct.Linker.html)
separates reusable `func_wrap` definitions and `instantiate_pre` checks from
store-bound instances; adding a store-owned global restricts reuse. Take that
lifetime split, not string lookup, shadowing or synthesized missing imports.
Kagari needs exact owners and [retained selections](../../../spec/module-activation.md#live-installations-and-call-selection):
a v1 closure can still need its provider under v2 while an ordinary inner call
selects the adopted v2 implementation. Release the old supplier on last use,
not when its name stops selecting it. No actor pointer in a reusable thunk plan.

### 2. Keep the detached contract and the source boundary

- [`HostContract`](../../../../crates/kagari/src/module/contract.rs) holds canonical specs
  and registered demands, not Rust closures, service state, aliases or local
  Script DTO grants. Preserve the compiler match, 8 MiB framed bound, checksum,
  canonical order and [structural checks](../../../../crates/kagari/src/module/contract/validation.rs).
  A fingerprint detects disagreement; it authenticates neither publisher nor grant.
- Both local `install` and detached `project` [render](../../../../crates/kagari/src/module/source.rs)
  module trees including missing parents. [`bind_host_contract`](../../../../crates/kagari/src/engine/source/contracts.rs)
  constructs prospective providers and a snapshot, checks compilation input for
  **each** imported package, then swaps. A single package may be aliased; do not
  implicitly expose sibling packages or grant imports to dependencies. Bad alias,
  missing map adapter, conflicting owner or cancellation leaves the prior view.
- **Reject direct `ExecutableModule` injection into Sema.** It lacks the rest of
  `ProviderSpec`, the package tree and physical origins. [Analysis today](../../../spec/standard-declarations.md#declaration-analysis-inputs)
  requires source, AST and ranges. Keep [checked signature projection](../../../../crates/kagari/src/engine/source_bindings/signature.rs),
  printable [editor exports](../../../../crates/kagari/src/declaration_export.rs), [independent evidence](../../../../crates/kagari-hir/src/host_declarations.rs)
  and authored documents. Neither HIR nor Sema should load Runtime or Exec.

**First cost experiment if binding dominates:** count render bytes, parses,
supplier checks, root-specific checks and overlapping snapshots separately.
Repeated requests are not proof of repeated work. Try sharing immutable captured
inputs inside one prospective session, keyed by physical revision and exact
provider environment (including aliases, Core/Std selection and demands). Never
reuse a root's admission for another root. Discard on change, cancellation or
failed publication. Only consider SDK-to-HIR generated headers if reuse loses to
parsing, with a prior spec decision on origins, overlays and AST parity. Replace
only generated compilation capture on success; no permanent parallel frontend.

### 3. Correct the count at the Rust boundary

[SDK contract](../../../spec/embedding-api.md#synchronous-callbacks-and-typed-calls):
zero through sixteen **user** arguments. [`call_arities!`](../../../../crates/kagari-runtime/src/call_arities.rs)
emits prefixes 1–16; [`adapters!`](../../../../crates/kagari-runtime/src/native/binding/callback.rs)
adds zero. `host_method!` prepends `self` to both parameters and passing styles.
A leading cancellation token consumes neither a position nor a bank slot.
`HostPackage::bind_callback` checks exact types, policies and storage, then for
Host methods calls [`host_value_method`](../../../../crates/kagari-exec/src/declarations/host.rs)
before the Host payload check. Its `signature.params.len() <= 7` includes `self`.

| `&Report` plus `i32` users | Declared positions | Generated Rust shape | This length predicate only |
| ---: | ---: | --- | --- |
| 6 | 7 | yes | true |
| 7 | 8 | yes | false |
| 16 | 17 | yes | false |
| 17 | 18 | no | not needed to reject a Rust adapter |

**Source prediction, not a reproduction:** otherwise matching seven- and
sixteen-user bindings should hit `NativeLinkFault::Mismatch`. The existing
[wide callback case](../../../../crates/kagari/tests/sdk_values.rs) uses a **NativeType**
`GameCounter`, not an external Host receiver. [Exec tests](../../../../crates/kagari-exec/src/declarations/host/tests.rs)
challenge loan and carrier legality, not this end-to-end boundary.

After reproducing, remove that conjunct, **not** replace 7 with 17. The Rust
implementations determine constructible adapters. Preserve wire limits, exact
local method and immutable `self` parameter shape, [closed obligations](../../../spec/standard-declarations.md#closed-provider-declarations),
policy length and effects, receiver borrow, shared text only for borrowed user
inputs, recursive carrier and registered snapshot checks, payload and schema.
Do not widen tuple codecs, cap Script signatures or reinterpret a dynamic entry
as a generated Rust callback. No ABI bump or compatibility shim.

### 4. Prepare the adapter, not a signature-derived effect class

Use [`PreparedNativeCall`](../../../../crates/kagari-runtime/src/native/binding.rs) as the
linked row: invoker, signature, two bank counts, payload tags by source ordinal
and prepared result. Keep [Host variants](../../../../crates/kagari-runtime/src/native/binding/host.rs)
`Method(Arc<BoundThunk>)` and `Handles { thunk, plan: Arc<HostPlan> }`. The latter
stores reference-bank ordered `(Ty, Option<HostBorrow>)` entries, loan count,
recursive scalar/handle/tuple result plan and reentry permission. A scalar does
not advance this reference cursor. Do not add a parallel dispatch or grant table.

[Compact imports](../../../spec/bytecode/records.md) carry Native receiver access,
not Host passing styles or the effect summary. Before binding assume maximal
effects and no access. The [same stripped `hit`](../../../../crates/kagari/src/module/tests.rs)
expects 79, 71 and −1 under different installations; changing the **Native**
`Config.multiplier` loan instead rejects linking. [Text policy](../../../../crates/kagari-runtime/src/vm/tests/native/host_text.rs)
also varies independently of the import. A shared receiver can mutate a service.
No `NativeCtx` parameter does not make the codecs non-collecting or the body pure.

**Typed rights are an upper bound.** `Host<T>` conveys an opaque identity;
`SharedHost<T,P>` and `UniqueHost<T,P>` select different accessor rights under
one declaration, with the exact Rust payload checked at installation. Unique
requires the mutation effect; `HostFn::REENTRANT` requires allocation, trap,
service and mutation effects, not suspension. Effects alone grant no reentry.
`NativeRef<'call, _>` selects a rooted coordinate, not an address or durable key.

**Live rights are checked per use.** [Store](../../../../crates/kagari-runtime/src/host/store.rs)
validates registry, actor, slot, generation, kind, exact schema and active scope.
Readonly restricts this alias. All aliases share the registration's `Free |
Shared(checked count) | Unique` state; two reads coexist, a writer excludes any
other loan. A live reservation blocks removal. Revocation plus slot reuse never
renews a stale proxy. Do not key conflicts by the full handle including readonly.
Like [mlua 0.11 scoped userdata](https://docs.rs/mlua/0.11.4/mlua/struct.AnyUserData.html),
lend through a closure with dynamic type and conflict checks. Unlike a guard
lasting just through that closure, a Kagari `HostFn` must exclude conflicting
nested operations **between** accessor calls too.

### 5. Two different release points

Evaluate once left to right. Protect the outgoing windows across conversion,
collection and reentry; retain indices, not slices across growth. An optional
route may decline before doing work. Never replay a conversion or callback.
Check sticky failure **before** nested admission, even before invalid arguments
or loan conflicts. It belongs to the outer activation, not the actor's store;
[teardown](../../../../crates/kagari-runtime/src/vm/scratch.rs) clears it for the next outer call.

**SDK method** — decode owned arguments in order; a DTO map conversion can run
Script. Preserve original bases for parameter diagnostics, starting user cursors
at `(ref_base + 1, scalar_base)`. Recheck termination after decode, before
resolving the live receiver from the rooted window. Form string views and borrow
for the synchronous body only. No reentry, collection or suspension in that loan.
Release **before**
`output.finish`; recheck termination before publishing its result.
[Conversion-limit assertions](../../../../crates/kagari/src/module/tests.rs)
leave HP 100 on failed input, 97 on failed output, then allow reuse. Extending
the borrow through either codec can spuriously block a legitimate nested call.

**Explicit [`HostFn`](../../../../crates/kagari-runtime/src/vm/native/host.rs)** — decode
scalars and coordinates, then:

1. Create the guard before admission. Validate every reference including opaque
   inputs, in plan order. For each requested loan acquire and record one exact
   key and mode without a fallible gap. On the first failure drop just that
   successful prefix in reverse; no callback. Count duplicate readers separately.
2. Lend `&P` or `&mut P` only from the matching reservation inside `read` or
   `write`. End Rust payload and actor-data borrows before synchronous reentry;
   keep logical reservations, caller roots and selection. [Reentry](../../../../crates/kagari-runtime/src/vm/reentry.rs)
   checks depth and owns a fresh suffix. A handled conflict restores the parent;
   terminal cancellation or exhaustion stays sticky even if Rust returns success.
3. While still reserved, check terminal failure and validate the **whole** reply
   recursively, including live transfer and retention on every handle. `forward`
   already checks retention; `HostOutput::registered` is still only a candidate.
   A final leaf aliasing a loan must fail before creating any proxy. Construct
   tuples privately with rooted children through collecting allocation.
4. Drop `HostCtx` on success, error or unwind. [Native exit](../../../../crates/kagari-runtime/src/vm/native.rs)
   restores the outgoing handoff where present, checks sticky failure then
   applicable cancellation, materializes and publishes once. A late fault leaves
   the destination untouched, **not** the service. Keep panic containment at
   machine boundaries; no Rust unwind through generated frames.

[Rooted interface tests](../../../../crates/kagari/tests/artifact_features/host_interfaces/reentry.rs)
expect a conflicting nested write, later successful mutation, and 42 during
publication versus 43 on the next outer entry. A peer can already see 43.
A still-rooted revoked receiver must fail before the callback.

### 6. Change only the reservation log if it earns its cost

[`HostLoans`](../../../../crates/kagari-runtime/src/host/store/loans.rs) requests exact
`Vec` capacity for `plan.loans`; zero needs no buffer. Only `with_host_call`
here constructs it. Try `Inline(Option<(HostHandle, HostBorrow)>) | Many(Vec<…>)`
chosen **before** acquisition from the installed count, not reference count.
Use inline for zero/one; retain fallible exact reservation for larger plans.
Keep membership checks and reverse release on the same recorded slice. No
mid-call spill, arena shared across recursion, raw pointers or second log. This
saves at most one buffer per single-loan invocation and may enlarge every guard.

Standalone Rust model (`host_adapter.rs`): eight tests, including
8 admissible outer arguments × 9 × 9 ordered inner pairs. An independent pairwise
oracle over two identities, a readonly alias and three modes checks first error;
every child must restore the exact parent state. Additional cases cover stale
and foreign ingress, capacity rejection, unwind, cancellation swallowed by a
callback or either codec, and clean reuse on the next outer call. With A uniquely
reserved and reply `[B, readonly(A)]`, deliberately releasing early accepts both;
writing each valid leaf changes `[C,C]` to `[B,C]` before failure. Correct result:
conflict, `[C,C]` and one completed edit. This injects a candidate reply, not a
claim that `forward` constructs it. Fixed durable slots, one schema, simulated
terminal state; no SDK registration, arity, real GC, scope, reload or timing proof.

### 7. Keep other routes and products independent

- [Fields](../../../../crates/kagari-runtime/src/vm/host.rs) use store access directly:
  prepare a write, observe applicable cancellation, revalidate and commit once
  under unique access. No implicit getter. [Fixed numeric loans](../../../../crates/kagari-runtime/src/native/binding/callback/slices.rs)
  check the whole live window after snapshots, including empty aliases. Keep
  Value copies, rooted identity, immutable Shared backing and traceable Native
  payloads distinct. Share closed type lookup and diagnostic paths, not one codec.
- Reject one `may_contain_host` test. [Ordinary storage](../../../../crates/kagari-runtime/src/vm/tests/host.rs)
  rejects even durable handles through tuples **after** operand effects. Retention
  follows reachable captures, cells and interfaces at Future creation/entry and
  parking; revoked durable proxies may remain, scoped or reserved ones may not.
  Only optional watches may be omitted. Transfer still requires live authority.
- [Detached work](../../../spec/host-interop.md#native-async-producers) snapshots owned
  inputs, starts on first drive with endpoint installed, bounds outstanding work
  and reply bytes before publication, publishes before wake. Only the driver
  claims and converts under the retained contract. Retire a cancelled wait once,
  not necessarily its producer. Cancelling the last current [Host string waiter](../../../../crates/kagari-runtime/src/vm/tests/async_execution.rs)
  leaves the Host-owned producer live: later publication and new waiters are legal.
  Reject duplicate sends and sends after endpoint retirement. Reacquire authority
  after waits; no context, reservation or borrowed view travels.
- [SDK features](../../../../crates/kagari/Cargo.toml): defaults `source,native`, not Std
  or JIT. Keep defaults-off Core/Alloc interpreter and `aot-load` without compiler
  or backend. `native` can pull compiler/MIR without source; `jit` can use
  Cranelift without the compiler. `aot-build`, `derive`, `serde`, Std groups and
  [automatic cancellation](../../../spec/execution.md#opt-in-execution-cancellation) remain explicit choices.
- [CLI](../../../../crates/kagari-cli/Cargo.toml) defaults to JIT; `full-stdlib` adds
  logging. [Contracts](../../../../crates/kagari-cli/src/contracts.rs) inform package check,
  lint and build, not run grants. [Web](../../../../crates/kagari-web/Cargo.toml) keeps
  source optional, bounded transport and one active entry. Actor readiness does
  not determine entry completion. Replace a blocked Worker for Stop/Reset;
  queued cancellation cannot preempt it. Neither edge gets a second linker.

## Remaining steps and acceptance

1. **Correctness first.** Extend the wide SDK fixture with actual shared/unique
   Host receivers, 0/6/7/16 users, token and mixed banks with distinct sentinels.
   Isolate registration before contract round-trip, detached build and stripped
   VM/confirmed JIT execution. Check 17-user Rust rejection separately from a
   wider dynamic Script call. Forge wrong owner, policy, payload and snapshot;
   require exact failures. Retire the [review finding](../../../review.md#embedding-and-tooling-gaps) only then.
2. **Protocol gate.** Run `rustc --edition 2024 --test -D warnings benchmarks/tools/host_adapter.rs -o target/host_adapter_tests.exe`
   then `target/host_adapter_tests.exe`. Port the counterexamples to real adapters;
   add forced GC in decode/tuple construction, nested depth failure, scoped expiry,
   revoke/reuse, cancellation on/off and reload. Assert fault origin, effects,
   root/loan balance and next-call reuse. No weakened checks on any route.
3. **Cost gate.** Compare current vector and candidate on matched release builds,
   same workload and grants. Separate cold assembly/link from warm VM and observed
   machine entries. Count loans 0/1/2/many, allocations, guard/stack bytes, roots
   and transitions outside timing. Include nested calls, fields, SDK methods,
   DTOs and packed BX01 with real consumption. [IP20](../../../performance/records.md)
   records/words at 10,001 nodes were 1.1635× VM and 1.0050× JIT **excluding**
   consumption. Require repeatable end-to-end gain outside paired noise without
   control or stack regressions; replace the old log or delete the experiment.
   No inferred 5–15 ns target. Defer [leaf transfer](../../../../crates/kagari-runtime/src/vm/native/transfer.rs)
   to a measured sealed scalar invoker with full exit semantics; keep required
   [pending publication](../../../spec/execution.md#optimized-synchronous-calls) until coordinated ABI cutover.
4. **Product gate.** Compare reordered, renamed, missing and cancelled providers
   across local, detached and editor views; require identical identities and
   diagnostics and unchanged old selection on failure. Exercise [CLI watch](../../../../crates/kagari-cli/tests/contracts.rs),
   [isolated feature graphs](../../../../scripts/check_features.py) outside dev unification
   and [Web cases](../../../../crates/kagari-web/src/session/tests.rs) including missing providers,
   waiting siblings and reset. Reject any dependency leak or authority expansion.
