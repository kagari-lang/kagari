# Large-project architecture review

**[Review after NI07 and steps 05–19](ni07-through-19.md)** · `345e23c87` ·
Reproduced verifier, multi-root, JIT retention and scheduling cases,
with recommendations before step 20. The original review follows.

**Review snapshot** · `896408c6d` · [Steps 04–23](../implementation-roadmap.md#implementation-order) · Windows x64

**Keep the measurement baseline first. Add an order-sensitive compiler
case now. Test the lifetime of shared inputs before adding parallelism
or expanding disk caches.** The existing architecture already provides
useful checked results and ownership boundaries. Several consumers
reconstruct or retain more of those results than their job requires.

[Cross-layer design and cost model](architecture.md) ·
[Reproducible experiments](evidence.md) ·
[10M operating targets](../implementation-roadmap.md#proposed-operating-targets)

## What changed after cross-checking

| Finding | Evidence | Recommendation for the existing steps |
| --- | --- | --- |
| Swapping two empty parent traits can change compilation success. | **Reproduced twice** at 1,366, 2,000 and 2,048 traits. An earlier 4,096-node traversal model did not explain the CLI result. [Probe](evidence.md#trait-assumptions) | Preserve a failing witness in 04. Isolate fixed-point ordering and charging before changing Sema scheduling. |
| A private upstream edit changes what the consumer may link. | **Reproduced** on two applications. Old middle pairs failed selection. Rebuilding them changed both results from 23 to 43. [Diamond](evidence.md#two-applications-sharing-a-diamond) | Keep exact selection checks. In 12 and 16–17 separate checking a caller from supplying current executable code. |
| A small edit can miss the local cache even when its observed answers remain valid. | **Code path.** A broad key runs before precise validation. Two generations may preserve the same bounded prefix. [F](f-incremental.md) | Measure reuse in 04. Count new, evicted and never-admitted records before deciding on storage changes in 18. |
| An exact library hit can still reconstruct every supplied syntax tree. | **Code path.** On a checking miss the physical owner loop adds U × F tests for U units and F files. Checking every body U times is unproven. [G](g-libraries.md) | In 04 distinguish acquisition, admission, syntax reconstruction, checks and relinking. Test a per-owner document index in 12 before changing the format. |
| Compiler peaks can precede worker dispatch and outlast individual tasks. | **Code path.** Candidate pairs, queued MIR analyses, output buffers and retained sessions have different owners. [B](b-sema.md), [C](c-mir.md), [D](d-pipeline.md), [E](e-parallel.md) | In 05 and 07 account for simultaneous live bytes. Test disjoint candidate heads and dropping unused analysis first. Compare 13–15 at matched memory and workload. |
| Sharing a Switch table can leave repeated root-solving work. | **Derived case.** 32 distinct edges can induce over 536 million lane visits under the stated shape. The full input was not executed. [I](i-verifier.md) | In 08 distinguish ordered arms from unique dataflow successors through VM preparation. Preserve each guard until both peak storage and residual work are covered. |
| A cold function can still require execution facts and occupy compiler or Runtime memory. | **Code paths and prior measurements.** Tiering can retain SSA before sampling. An idle actor and a retained closure pin different owners. [J](j-residency.md), [K](k-backends.md), [L](l-reload.md) | In 06 and 09–10 measure installed bytes by consumer. In 23 separate publication, adoption, pin release, collection and page retirement. |

## Run the first comparison

Use the [existing 04–06 protocol](../implementation-roadmap.md#cross-package-build-measurements)
with the six business archetypes, fixed seed 1234567, one release configuration
and a serial control. Start with 100k, then 250k, 500k and 1M. Keep the
same revision for the following comparisons.

- **04.** Single package, source workspace and explicit units.
  Compare clean, unchanged, private edit, new trait candidate and new
  specialization. Include prebuilt suppliers with empty consumer caches.
  Match each edit with an independent forced result. Include supplier
  time in clean totals. Report cache hits alongside work actually avoided.
- **05.** Separate build-only and offline AOT peaks. Count physical reads,
  pair probes, retained point rows, transformed bodies, worker scratch and
  serialized buffers. Keep memory instrumentation outside timing samples.
- **06.** Use a separate source-free host process. Measure read, verify,
  link, first result, broad execution and quiescence with VM and reloadable
  AOT, then tiered and eager controls. Compare one actor with staggered
  adoption. Retain small-program controls.

A failure at one size identifies a repair owner. Keep other independent
routes measurable. Carry the controls into [20–23](../implementation-roadmap.md#scale-and-sustained-operation).
This review supplies evidence for the current roadmap. It adds no project
phase and changes no implementation or specification.

## Twelve review chapters

Each chapter contains a flow diagram and an ownership diagram. Letters
locate evidence only. Priorities describe risk within a chapter. Use the
table above for the integrated recommendation.

| Batch | Chapter | Question |
| --- | --- | --- |
| Compiler | [A · Frontend](a-frontend.md) | How many copies can one import or physical source create? |
| Compiler | [B · Sema](b-sema.md) | Which unrelated declarations enter the same solve? |
| Compiler | [C · MIR and specialization](c-mir.md) | When do five live references require a dense row? |
| Compiler | [D · Pipeline](d-pipeline.md) | What survives checking, emission and verification? |
| Projects | [E · Parallel execution](e-parallel.md) | What is ready, what stays buffered and who selects the first error? |
| Projects | [F · Incremental records](f-incremental.md) | Does a candidate reach validation, and what did it cost to save? |
| Projects | [G · Library pairs](g-libraries.md) | Which upstream work still occurs without source files? |
| Projects | [H · Input authority](h-inputs.md) | When is an unchanged file or absent child known? |
| Deployment | [I · Compact and VM root preparation](i-verifier.md) | Which operations remain after sharing a table? |
| Deployment | [J · Residency](j-residency.md) | Which allocations belong to a program, unit or actor? |
| Deployment | [K · Backends](k-backends.md) | What does a cold function cost before execution? |
| Deployment | [L · Reload](l-reload.md) | Which owners can keep old code alive after publication? |

## Limits of this review

The [earlier audit](../architecture-audit/README.md) and the
[performance record](../performance-baseline.md#mixed-package-aot-memory)
supply context. The four focused tests and two new probes cover behavior.
No new full-scale timing, memory, multi-platform or long-running benchmark
was run. Static loop counts and conditional byte models are neither
measured slowdowns nor evidence of 10M capacity. Do not turn a modeled
threshold into an admission rule.
