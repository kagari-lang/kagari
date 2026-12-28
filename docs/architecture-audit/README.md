# Architecture audit: decision guide

Use the [review queue](../review.md) for unresolved questions and the
[roadmap](../implementation-roadmap.md) for authorization. These notes give
small ways to distinguish the competing explanations. A number identifies
an observation, not a priority or a new limit. The [architecture viewer](../../tools/architecture-viewer/README.md)
is a separate snapshot, not evidence about the checked-out implementation.

| When changing… | Read the control for… |
| --- | --- |
| Source and MIR | [A01 demand identity](a01.md), [A02 operations and origins](a02.md), [A03 point facts and edits](a03.md) |
| Executable input | [A04 staging](a04.md), [A05 relocation](a05.md), [A06 verifier storage](a06.md) |
| Live execution | [A07 adoption](a07.md), [A08 calls](a08.md), [A09 parking](a09.md) |
| Backend and limits | [A10 lowering](a10.md), [A11 resource diagnostics](a11.md), [A12 indexed operations](a12.md) |
| Multiple owners | [Fact lifetimes](cross-layer.md), [middle/backend checks](middle-backend-red-team.md), [intrinsic and NI09 controls](ni01-ni06.md) |
| Open design questions | [HIR and Sema](hir.md), [collector findings](gc.md), [JIT controls](jit.md) |

For scale, compare the [versioned threshold inputs](evidence.md) with the
[verifier replay](../scale-audit/i-verifier.md) and [deployment measurements](../scale-audit/j-residency.md).
The former rejection points are not current acceptance criteria. In
particular, distinct dense sets can still cost more than repeated wide
ones. Source acquisition, valid bytecode and successful installation are
three different observations.
