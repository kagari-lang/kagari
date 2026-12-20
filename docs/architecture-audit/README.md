# Kagari architecture review

**From concrete types to execution · H0 · `688ad383ce63997ed4efab3668478806666a37e2`**

**H1 update.** A later commit, `020a3b167`, narrows retention of escaping
VM frames and closures. The whole-array retention case in A07.1 is
historical for that path. See the [revision comparison](cross-layer.md)
for the Native exception and the effect on A09. The diagrams and all
test counts refer to H0.

Start with the [cross-layer review](cross-layer.md) for seven decisions
and ten operation traces. The [focused checks](evidence.md) distinguish
observed outcomes from storage calculations. For the five Compact limits,
read [A06](a06.md) alongside [A09](a09.md) and [A11](a11.md).

The clearest unnecessary work occurs when a consumer asks the producer
the same question again with unchanged inputs. The largest risk in
removing a limit is a later consumer that still builds the full table.
Both patterns appear between verification and execution.

## What deserves attention first?

| Review priority | Finding and evidence | Smallest useful change to evaluate |
| --- | --- | --- |
| High · local | [A05](a05.md) allocates space for a declared function directory before decoding its first identity. The reservation path is confirmed. Allocation refusal was not induced. | Reuse the reader's fallible growth strategy. Preserve the declared count for references and check truncated input and allocation refusal. |
| High · several consumers | [A06](a06.md) and [X3](cross-layer.md) show how a 32 MiB forward check also screens a later VM root allocation. [Paired inputs](evidence.md) isolate the first refusal. | Establish bounds for root solving, backward scratch and forward flow together. Measure peak live rows and edge visits before relaxing admission. |
| High · several consumers | [A10](a10.md) traces an image-sized table for a small tiered request. Graph construction and planning follow that size. The latency share is unknown. | Reject stale requests before allocating. Evaluate a batch that includes required dependencies while preserving wire identity and fallback. Recheck after reload changes. |
| High · source boundary | [A11](a11.md) and [construction probes](evidence.md) show independent package and alias ceilings below the default acquisition policy. | Review fresh, incremental and default alias insertion together. Preserve explicit caller limits and cycle validation. |
| Local simplification | [A02](a02.md), [A04](a04.md), [A08](a08.md) and [A11](a11.md) expose repeated questions on stable inputs. | Reuse the two parameter facts within their loops, consume proven field coverage, resolve the entry slot once per adopted image and omit repeat URI clipping on the closed path. Check error order. |

### Five Compact limits

| Resource | What happens today | What must change before removal |
| --- | --- | --- |
| 16 MiB expanded operands | A shared Switch still expands per use. A required check can reject the function. | Share parameter layouts and distinct analysis offsets. Keep each use's base, ordered dispatch and target checks. Follow edges into code preparation. |
| 64 MiB program park records | Full maps can repeat at many Await sites. Required output can fail verification. | Share equal maps, migrate readers and handle distinct dense sets. Optional debug maps have a separate allowance. |
| 32 MiB forward state | A wide chain can fail without any Await. | Reduce simultaneously stored block rows and bound downstream root derivation even with JIT off. |
| 32 MiB backward scratch | The current forward dimensions imply this numerical bound. That implication depends on the dense layout. | Revisit backward storage when changing forward flow. A sparse forward solver alone loses the implication. |
| 32 MiB Watch scratch | The same 2,560 intervals can all survive or all disappear as slot spacing changes. The program still verifies. | Track changes per word, preserve alias counts and zero transitions, and check lookup work and product-wide fallback. |

There is no recommendation to delete these five checks as a group.
[Execution roots, suspension maps and logical MIR roots](cross-layer.md)
answer different questions. Sharing within one representation is easier
to justify than carrying a proof across a change of slots or authority.

## Review map

Four batches covered ten subsystems and two cross-cutting questions.
Each chapter pairs an implementation flowchart with a data relationship
diagram. The two overview diagrams connect the chapters. The last column
identifies the step that makes the route harder to follow.

| Batch | Chapter | Where the reader has to switch context |
| --- | --- | --- |
| 1 | [A01 · Concrete types and specialization](a01.md) | Local demand queues feed module sweeps. Deduplication and recursive growth have different owners. |
| 1 | [A02 · MIR construction](a02.md) | One parameter crosses the planner five times. Operations and origins travel separately. |
| 1 | [A03 · MIR verification and optimization](a03.md) | Point facts outlive some consumers. Changes to edges invalidate a different set of facts from value edits. |
| 2 | [A04 · Compact emission](a04.md) | Source evaluation order, layout order and bank placement meet in aggregate staging. |
| 2 | [A05 · Files and relocation](a05.md) | The same record bytes acquire different targets through supplier maps. Inspection work leaks into loading. |
| 2 | [A06 · Compact verification](a06.md) | Scratch, saved output and an optional diagnostic index fail in different ways. |
| 3 | [A07 · Installation and publication](a07.md) | Local IDs become stable slots. A valid draft can lose a publication race. |
| 3 | [A08 · Synchronous VM](a08.md) | Ordinary selection, retained execution, stack checks and Host reentry have different lifetimes. |
| 3 | [A09 · Futures and GC](a09.md) | A suspended caller retains code. A resumed inner call may select a newer body. Watch-only reachability adds separate retention decisions. |
| 4 | [A10 · Native SSA, JIT and AOT](a10.md) | Batch membership, compilation dependencies, physical placement and publication diverge. |
| 4 | [A11 · Resource limits](a11.md) | Similar constants govern validity, optional work, representation and explicit Host policy. This is a selected inventory. |
| 4 | [A12 · Array and Buffer proofs](a12.md) | Capacity can be known while occupancy remains mutable. Allocation can trigger collection between inspection and copying. |

## Scope and interpretation

This report describes the committed H0 implementation in an isolated
worktree. It excludes uncommitted changes. Whole-image
replacement and lease retirement overlap the [existing reload plan](../simplified-hot-reload-design.md#implementation-plan).
Recheck affected findings after H7 before considering changes in the
[native execution plan](../native-execution-architecture-design.md#p2b-s-verification).
The [roadmap](../implementation-roadmap.md#host-api-and-update-execution)
continues to own sequencing. The review changes no implementation or plan.

A branch in a diagram earns scrutiny when it repeats work on unchanged
input or mixes independent owners. A change of generation, a possible GC,
a new provider map or an independent bytecode input can justify another
check. Keep checked arithmetic, cancellation, dynamic Host authority,
scope cleanup, explicit roots and independent test oracles.

The diagrams trace selected production paths at this revision. The
[28 focused tests and temporary probes](evidence.md) cover specific
contracts. Proposed alternatives have no measured speedup or peak-memory
claim. Full workspace and platform coverage remain outside this review.
