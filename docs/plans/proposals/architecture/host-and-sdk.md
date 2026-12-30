# 13 · Host interop, providers, the SDK and adapters

## Status and links

**Proposal, not shipped behavior.** [Integrated evidence](../../../performance/architecture/lifecycle.md#4-external-host-methods-reject-supported-arities) at `5400d80c9`.
[Overview](../architecture-overview.md) · [Host interop](../../../spec/host-interop.md) ·
[Embedding API](../../../spec/embedding-api.md) · [Native declarations](../../../spec/standard-declarations.md) ·
[Selection](linking-and-code-management.md) · [Calls](execution-engine.md) ·
[Scheduling](async-and-scheduling.md) · [Library](standard-library.md).

**P0: remove the second Host method arity limit (§3).** Preserve independent
installation and live authority checks. Adopt [10's notification guarantee](async-and-scheduling.md#4-order-cancellation-by-the-decision-it-can-still-affect)
at the SDK boundary (§7). These corrections lead the converged P0–P3 sequence in
[Host interop and async](../host-interop-and-async.md) and require neither a new
executor nor the optional reservation experiment. D measured behavior, not latency.

## Goal and non-goals

A tool can check a script without initializing a service. A binary-only host
can load stripped code with just the required providers. A script can pass
one small request or a batch without turning an external object into a Rust
reference it can save. No new format, ABI, ambient service, executor, compiler
dependency for the interpreter or requirement to trust generated code; P0 adds
no public API (only P1a opts into explicit `unsafe` `Shared*Source` traits and
nominal `*View` wrappers under `kagari::advanced`).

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

Measure rendering, parsing and root checks separately before sharing immutable
capture within a revision and provider environment. Never share admission across
roots. Generated headers would first need an origins, overlay and AST contract.

### 3. Correct the count at the Rust boundary

**Reproduced at installation, not registration or invocation.** The [SDK contract](../../../spec/embedding-api.md#synchronous-callbacks-and-typed-calls)
counts 0–16 **user** arguments. [D's full sweep](../../../performance/architecture/lifecycle.md#boundary-extensions-and-negative-controls)
used real external `&Report` with `i32` users and `&mut Report` with an injected
cancellation token and mixed text/`i32` users. Per VM and JIT configuration:

| Users per method | Declared positions including `self` | Observed boundary |
| --- | --- | --- |
| 0–6 | 1–7 | 14 registered and installed; contract round-trip and 28 stripped invocations passed. |
| 7–16 | 8–17 | 20 registered; all failed engine build with `Installation(Native, Method score, Mismatch)` before export. |
| 17 | No generated shape | Separate Rust rejection `E0277` at `IntoCallback<Method, _>`; a 17-input dynamic Script call returned 1,785. |

A wide [NativeType method](../../../../crates/kagari/tests/sdk_values.rs) bypasses this Host
check. Two receiver families locate the discontinuity, not all carrier combinations.

**Single authority: construct the typed adapter, then match it exactly.**

1. `kagari-runtime` generates user prefixes 1–16 with [`call_arities!`](../../../../crates/kagari-runtime/src/call_arities.rs)
   plus [zero](../../../../crates/kagari-runtime/src/native/binding/callback.rs#L494-L558).
   `host_method!` prepares the exact thunk, storage, signature and passing vector.
   `self` precedes the users in both vectors and occupies reference slot zero
   relative to the call. The optional leading Rust token occupies neither vector
   nor bank. Sixteen users therefore require **17** declared parameters, not 16
   or 18. [Wasmtime 36 `IntoFunc`](https://github.com/bytecodealliance/wasmtime/blob/v36.0.2/crates/wasmtime/src/runtime/func.rs#L1917-L1950)
   similarly generates forms with and without an injected `Caller`. Borrow the
   distinction, not its argument types; Kagari's receiver is a real operand.
2. `kagari`'s [`ModuleBuilder::method`](../../../../crates/kagari/src/module.rs#L192-L228)
   accepts a typed builder, not a grant. [Resolution](../../../../crates/kagari/src/module/resolve.rs#L385-L425)
   prepares against the provider index, verifies the local receiver and types,
   derives declaration facts and retains that same [callback](../../../../crates/kagari-runtime/src/native/provider.rs#L59-L95)
   for installation. No second Rust arity ceiling in SDK, derive or import data.
3. `kagari-exec`'s [`host_value_method`](../../../../crates/kagari-exec/src/declarations/host.rs#L258-L307)
   currently rejects `self + 7` via `signature.params.len() <= 7`. **Delete only
   that conjunct.** Replacing 7 with 17 still duplicates Rust generation. Keep
   exact method/impl and local Host identity, immutable `self` binding even for
   a unique payload loan, [closed obligations](../../../spec/standard-declarations.md#closed-provider-declarations),
   policy length, effects and receiver mode, immutable users, borrowed text only,
   recursive input/result carriers, wire limits and registered snapshots.
4. Runtime's [`HostPackage::bind_callback`](../../../../crates/kagari-runtime/src/api/engine/registration.rs#L112-L150)
   still requires an authorized ID, admissible storage, **ordered equality** of
   all parameter types (including length), result, receiver access and Host policy.
   Then check the Exec predicate, [schema and Rust payload](../../../../crates/kagari-runtime/src/host/binding.rs#L133-L147)
   before binding. Never zip a shorter list, truncate, retry dynamically or
   publish an incomplete package. A legal declaration alone constructs no thunk.
   No change to Script widths, tuple codecs, wire format or ABI.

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

[`HostLoans`](../../../../crates/kagari-runtime/src/host/store/loans.rs) reserves `plan.loans`;
zero needs no buffer. For explicit `HostFn` only, trial one inline entry chosen
before acquisition by loan count, not reference count. Keep fallible reservation
for larger plans, membership checks and reverse release. No mid-call spill or
shared recursion arena. Saving one buffer may enlarge every guard.

[Standalone model](../../../../benchmarks/tools/host_adapter.rs): with A uniquely reserved
and candidate reply `[B, readonly(A)]`, releasing early accepts both; publishing
leaf by leaf changes `[C,C]` to `[B,C]` before failure. Require conflict, `[C,C]`
and one completed edit. This injects a candidate reply, not a claim that `forward`
constructs it. It tests neither SDK arity nor real GC, reload or performance.

### 7. Keep other routes and products independent

**Cancellation is not result filtering.** [In D](../../../performance/architecture/handoff.md#when-notification-fails)
a subscriber panic skipped forwarding; +37 committed despite a Cancelled
[read](../../../../crates/kagari-runtime/src/api/runtime.rs#L250-L267). A read preserves a cached
error but may reject decoding success. Specify 10's proposed Base rule for
public tokens: attempt all captured wakes, isolate late wake and last release,
no rethrow. [`call_async_with_cancel`](../../../../crates/kagari-runtime/src/api/runtime/driving.rs)
forwards throughout; `submit_with_cancel` stops at admission. Pending calls
own cancellation on Drop; `drive_async` and ordinary handles do not.

**Borrowed context, cloneable signal.** [`NativeCtx::cancel`](../../../../crates/kagari-runtime/src/vm/native.rs#L227-L231)
returns a reference, but a provider can keep a token clone. In an unarmed task
it aliases the owner token; cancelling after Waiting bypasses `TaskHandle::cancel`.
[10's admission subscription](async-and-scheduling.md#2-keep-the-scheduling-graph-private-and-admission-transactional)
must wake the ticket without another poll or reply. Neither a watchdog's
one-way execution link nor the separate producer token in `try_pending` grants
that durable authority. Never retain the context, receiver or loan with a token.

**Outstanding [initializer prohibition](../../../spec/module-activation.md#async-activation).**
Check the active initializer chain before generating cold Native work, including
[generated snapshots](../../../../crates/kagari-runtime/src/native/binding/callback/asynchronous.rs#L115-L124)
which precede `try_pending`. Guard [direct `pending` and pair construction](../../../../crates/kagari-runtime/src/vm/native.rs#L180-L282)
too. Exercise indirect calls and provider reentry: no input conversion effects,
endpoint, startup or new async scope. Preserve earlier argument effects. Neither
an Await rejection nor a check only at first drive establishes this.

- [Fields](../../../../crates/kagari-runtime/src/vm/host.rs) use store access directly:
  prepare a write, observe applicable cancellation, revalidate and commit once
  under unique access. No implicit getter. [Fixed numeric loans](../../../../crates/kagari-runtime/src/native/binding/callback/slices.rs)
  check the whole live window after snapshots, including empty aliases. Keep
  Value copies, rooted identity, immutable Shared backing and traceable Native
  payloads distinct. Share closed type lookup and diagnostic paths, not one codec.
- Reject moving `HostStorage` rejection to compile time. [Ordinary storage](../../../../crates/kagari-runtime/src/vm/tests/host.rs)
  rejects even durable handles through tuples **after** operand effects. Retention
  follows reachable captures, cells and interfaces at Future creation/entry and
  parking; revoked durable proxies may remain, scoped or reserved ones may not.
  Only optional watches may be omitted. Transfer still requires live authority.
  A separate **transitive** verified-Compact `DefinitelyHostFree` proof bound
  to final values and installed revisions (distinct from shallow
  `opaque_storage_reference`; treating `Cell`, open `Interface`, unknown
  closures, mutable aliases, opaque Native payloads, generics and Futures
  conservatively) plus a safe `check_parkable` bypass only when no live **or**
  post-revocation residual Host proxies can exist may skip unnecessary scans on
  proven edges without changing trap timing or authority
  ([converged P1](../host-interop-and-async.md#2-high-roi-host-data-path-capability-isolation-and-sdk-extensibility)).
- [Detached work](../../../spec/host-interop.md#native-async-producers) snapshots owned inputs,
  starts on first drive and publishes a bounded reply before wake. Only the
  driver converts it. Reject duplicate sends and sends after retirement, but
  [Host string producers](../../../../crates/kagari-runtime/src/vm/tests/async_execution.rs) can outlive all current
  waiters. Reacquire authority after waits; no borrowed view travels.
- Keep [SDK features](../../../../crates/kagari/Cargo.toml) independent: defaults `source,native`,
  not Std or JIT. Preserve compiler-free defaults-off interpretation and `aot-load`.
  [CLI contracts](../../../../crates/kagari-cli/src/contracts.rs) inform check, lint and build,
  not run grants. [Web](../../../../crates/kagari-web/Cargo.toml) must distinguish actor
  readiness from entry completion; queued cancellation cannot preempt a blocked
  Worker. Neither edge gets a second linker.

## Remaining steps and acceptance

1. **P0 positive.** Replay [all 34 shapes](../../../../benchmarks/tools/architecture_cases/arity.rs)
   per backend with `derive`. Require registration, installation, canonical
   contract round-trip, export without source attachment, reload, scoped binding
   and two calls each. Assert every sentinel and token, shared 501 twice with
   state 500, unique 501 then 502 with matching state. Require VM zero and JIT
   two entries per case, not merely a feature flag. Separately build against a
   detached contract. Keep 17-user Rust `E0277` and dynamic 17 success / 16 refusal.
2. **P0 negative.** Extend [Exec tests](../../../../crates/kagari-exec/src/declarations/host/tests.rs)
   at 7/16 with illegal final carrier, missing snapshot, forged receiver, policy
   length/mode and effects. At the owning boundary assert SDK configuration
   failure for wrong local receiver, `Undeclared` for absent ID, Native `Mismatch`
   for callback disagreement and Host `MissingSchema`/`WrongRustType` at payload
   check. No partial installation. Force bad last input, output failure after
   mutation, readonly receiver and a nested method conflicting with an outer
   `HostFn` reservation. Check fault/stage, unchanged destination, completed
   effects, balanced loans/roots and successful reacquisition. Retire
   the [finding](../../../review.md#embedding-and-tooling-gaps) only after both gates.
3. **P0 SDK cross-check.** Use [10's owner and notification cases](async-and-scheduling.md#remaining-steps-and-acceptance).
   Finish the winning cancel before the next poll with a failing subscriber on
   either side of forwarding; require retirement without a reply, no +37 and rejection
   after retirement. Retain borrowed +37 and already committed writes as controls.
   Keep frozen D intact: [borrowed Drop](../../../../benchmarks/tools/architecture_cases/owners.rs#L354)
   and [replacement](../../../../benchmarks/tools/architecture_cases/owners.rs#L479) explicitly expect mode 3
   to unwind. Post-fix assert **no escape** instead, still Waiting then +37
   for borrowed, owned +0 and peer +9 for replacement. Require `catch_unwind`
   to return `Ok` for both owned Drops and [scope probes](../../../../benchmarks/tools/architecture_cases/scope.rs).
   Keep fan-out and ordinary close/remote Drop assertions; add explicit checks
   for the first close on retry, external cancel and actor destruction where
   the old probes tolerate or only log escape. Do not weaken effect assertions.
4. **Independent experiments.** Port §6's alias controls to real adapters under
   GC, nested failure, expiry, revoke/reuse, cancellation and reload. Compare
   0/1/2/many loans, allocations and stack bytes on paired release builds;
   separate cold link from warm execution. Drop the optimization absent a
   repeatable end-to-end win without regressions. Keep [pending publication](../../../spec/execution.md#optimized-synchronous-calls).
   Require provider/diagnostic parity across local, detached and editor views,
   unchanged old selection on failure and [isolated features](../../../../scripts/check_features.py).
