# D. Where a compiled body stops owning source data

[Audit index](README.md) · Steps 04–07, 18, 20. Snapshot `896408c6d`.

A 500k source run can finish checking before its peak. Neither the largest
stage duration nor a peak reported by the parent identifies the owner.
For example, one CLI request can retain a checked package while it produces
verified bytecode and then serializes the next generation of reuse data.

## Current route

```mermaid
flowchart LR
    A[Project inputs] --> B[Analyze and check root]
    B --> C[Lower verified MIR]
    C --> D[Emit Compact]
    D --> E[Drop MIR]
    E --> F[Verify executable]
    F --> G[Build artifact]
    G --> H[Encode optional generation]
```

```mermaid
flowchart TD
    P[build_package] --> C[CheckedModule]
    P --> S[Optional BodySession]
    C --> I[Arc of CheckedInputs]
    I --> R[Source snapshot and reuse handles]
    C --> Q[Checked program]
    L[Lowered] --> M[Verified MIR]
    L --> T[CheckedCompilation]
    T -. borrows .-> C
    S --> B[Body and derived records]
```

## D1. Measure overlap before splitting the compiler · high priority

**Confirmed lifetime.** [build_package](../../crates/kagari/src/engine/source/driver/incremental.rs#L73-L118)
owns the checked result across artifact creation and optional record encoding.
[Analysis](../../crates/kagari/src/engine/source/analysis.rs#L161-L170)
retains [source inputs](../../crates/kagari/src/engine/source/inputs.rs#L36-L51).
[Lowered](../../crates/kagari/src/engine/source/driver.rs#L225-L265)
couples a borrowed compilation input and the verified MIR product.
[Emission](../../crates/kagari/src/engine/source/driver.rs#L274-L307)
already drops MIR before verification. Do not count MIR in a later verifier
peak solely because the caller still owns a checked module.

**Unknown cost.** Removing an owner can save zero bytes when another
snapshot or cache still points at the allocation. Count exclusive live
allocations and shared identities at check exit, MIR exit, emission,
verification and session encoding. Keep peak and total allocated bytes
separate. Read source, compiler and process metrics on the same run.

**Decision.** First test a smaller lifetime in the one-shot driver. Capture
required origins, declaration evidence, requested documents and derived
records by their final read. Compare releasing the checked owner before
session encoding with the original path. Only split the lowering input if
the earlier overlap dominates. Keep the SDK inspection and reload paths
able to refer to checked predecessors. Treat a failed build as unpublished.
Compare outputs, disabled and enabled sessions, diagnostic ranges, exact
source attachments, cancellation and updates with retained closures.

## D2. The scale worker mixes build and launch · high priority

**Confirmed measurement boundary.** In [run_kapp](../../crates/kagari/examples/mega_scale.rs#L218-L259)
the emission timer includes discovery, provider creation and writing.
The worker drops the bytes, artifact, checked result and session, reads
the file again and starts the verification timer *after* that read.
Provider installation is inside link timing. [The parent](../../scripts/mega_scale.py#L1116-L1126)
gets one process peak covering all of these stages. The project binding
remains in scope. Likewise [run_package](../../crates/kagari/examples/mega_scale.rs#L72-L113)
enters the SDK execution route. Subtracting the two timings cannot isolate
code generation. A maximum across two phases cannot be decomposed by
subtracting their byte totals.

**Control for 04–06.** Record a fresh build process ending at the published
file, a fresh source-free process with read, verify, provider setup, link
and first result timed separately, and the original combined worker.
Keep a clean end-to-end duration through independent verification with
explicit IO and no double counting. Compare the same checksum, artifact,
options and provider set. Attribute any peak shift before redesigning 07.

**Reference.** The [rustc memory guide](https://rustc-dev-guide.rust-lang.org/memory.html)
(live edition consulted for this review) describes long-lived interners
for shared compiler identities. That can reduce allocations while retaining
a whole arena. Kagari also has resident source sessions and retained
execution generations. Measure their last owners independently before
choosing an arena lifetime.
