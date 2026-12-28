# Large-project evidence and acceptance

**Resume step 20.** The [roadmap](../implementation-roadmap.md#scale-and-sustained-operation)
owns scheduling and [operating targets](../implementation-roadmap.md#proposed-operating-targets).
These chapters keep the independent controls needed through 23. The
original inspection at `896408c6d` and the [NI07 review](ni07-through-19.md)
are historical. Reproductions describe the named revisions, not commands
or performance guarantees for today's binary. Compare the input shape,
observations and negative controls even when the old instrumentation is gone.

## Acceptance by size and operation

| Step | What the measurements must establish | Evidence that does **not** close it |
| --- | --- | --- |
| 20 · 1M | Run both roots of all [three layouts](../implementation-roadmap.md#cross-package-build-measurements) from source, independent KBC and delivered KAPP. Verify `main_checksum` and broad trace on VM, eager and tiered JIT and separately produced compiler-free AOT. Record actual transfers, first result, background and warm work, current vs general eager definitions and first rebind. | [Windows and macOS samples](../performance/scale.md) differ in route, coverage and host. Exit status cannot check an i64. |
| 21 · 2M and 5M | Grow one dimension at a time on each route. At the first failure record the stage, narrowest representation, owner, allocation and retained work. Repeat that input after repair. | A split-game VM run cannot substitute for a single package, a viewer build or a native deployment. |
| 22 · 10M | Execute the actual mixed sources and products. Report measured, missed, blocked and unrun separately. Score build peak, edited delivery and launch independently. | [10,123,337 lines](../performance/scale.md#windows-split-build-through-10m-lines) reached the VM but missed memory and first-result goals. [Budget probes](../performance/edits.md) change the policy. |
| 23 · each viable size | Compare three leaf updates, a fan-out edit and an addition cumulatively against fresh builds. Check exports and identity, rejection and recovery. Rotate files, actors, pins and coverage; measure through teardown. | [Five updates](../performance/edits.md#five-cumulative-updates-at-1m) and [one actor](j-residency.md) do not test staggered adoption. |

Freeze inputs, worker defaults, providers and caches per route. Separate
clean production of every supplier from prebuilt consumption. Compare
bytes against forced builds **within** a layout and diagnostics, access,
selected applications and results **across** layouts. Check deleted sources,
stale middle pairs, negative reads and first use of a previously pruned
supplier. For timed acceptance use the roadmap's sample counts, failure
policy and paired error/repair protocol. Do not extrapolate a single sample.

## Findings and independent checks

Start with the [cost model](architecture.md), [standalone source and diamond
inputs](evidence.md) and [cross-layer regression cases](ni07-through-19.md).

| Decision | Evidence and counterexample |
| --- | --- |
| [A · Imports and views](a-frontend.md) | Sharing prefix bytes does not bound lookup visits or pinned snapshots. |
| [B · Trait work](b-sema.md) | Count local comparisons, catalog candidates and expansion separately. |
| [C · MIR](c-mir.md) | Sparse rows change retained bytes, not the width of dense scratch. |
| [D · Peak attribution](d-pipeline.md) | The largest allocator by volume did not own the peak. |
| [E · Workers](e-parallel.md) | A tiny sibling reduced concurrency. Extra workers can raise peak scratch. |
| [F · Replay](f-incremental.md) | Even 4,095 hits hardly changed lowering. Keep the forced oracle. |
| [G · Suppliers](g-libraries.md) | Live checked evidence cannot authorize stale external pairs. |
| [H · Inputs](h-inputs.md) | A parse hit cannot prove that a missing file stayed missing. |
| [I · Verification](i-verifier.md) | Distinct edges save work. Ordered arms and mandatory roots still matter. |
| [J · Residency](j-residency.md) | Separate shared installation, actor roots and mapped pages. |
| [K · Backends](k-backends.md) | Deferring projection can retain more memory than it frees. |
| [L · Reload](l-reload.md) | Publication, adoption, release and collection have different owners. |
