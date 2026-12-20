# Cross-layer review · how long does a fact last?

> H0 snapshot · [Current findings and priorities](README.md)

The largest simplification opportunity is at handoffs. A parameter can
take five trips through the same planner within one function.
An apparent second liveness pass can answer a different question with a
different slot numbering. The deciding test is whether the consumer has
the same object, interpretation, authority and lifetime as the producer.

## Revision comparison with H1

During review, `main` advanced from `688ad383c` to `020a3b167`.
The comparison below uses Git objects from that commit. Reproduce it
with `git diff 688ad383c 020a3b167 -- crates/kagari-runtime/src`.
The diagrams and local test results throughout this report stay on H0.

- **A07.1 has changed for the VM.** In H1, `code/lease.rs` lines 67–90
  resolve ordinary slots on the adopted root and select exact VM units
  on escape. `code/units.rs` groups cycles of exact dependencies. If A
  and B both require helper C, keeping A preserves C without retaining
  B through that shared dependency. Native selection still returns the
  root. Complete link preparation and Native retention remain distinct
  questions for H3 and H5.
- **A09.2 still applies with a changed identity rule.** H1
  `vm/parking.rs` lines 88–132 select the frame's unit and compare
  image IDs during restore. Two leases in the same image can occupy
  different allocations. Both `vm/driver.rs` and restore still request
  the saved chain requirements. Any local reuse must preserve the
  image comparison and end with the current adoption.
- **X3 and X6 remain relevant.** The diff leaves the Compact verifier,
  VM local-root preparation and tiered batch allocation unchanged.
  No H1 tests were run as part of this review.

## Which input reaches execution?

```mermaid
flowchart TD
    src["Checked source and concrete applications"] --> mir["Verified MIR after the selected passes"]
    mir --> emit["Emit Compact fields, words and optional evidence"]
    pkg["Independent package or application"] --> link["Resolve suppliers and relocate local indices"]
    edit["Edited Compact body"] --> verify["Verify final Compact product"]
    emit --> verify
    link --> verify
    verify --> bind["Bind contracts, providers and stable slots"]
    bind --> project["Prepare VM frames and requested Native projections"]
    project --> stage["StagedProgram"]
    stage --> initial["Fresh installation"]
    stage --> compare{"Successor still based on current image?"}
    compare -->|no| stale["Reject stale draft"]
    compare -->|yes| commit["Publish image and epoch"]
    initial --> active["Actor owns a selected image"]
    commit -->|adoption| active
    active --> run["VM or eligible machine entry"]
```

[Source emission](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari/src/engine/source/driver.rs#L278-L295)
drops MIR before sealing Compact. [File loading](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari/src/engine/input.rs#L63-L83)
can also start without source. [The linker](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/code.rs#L573-L692)
has installation inputs that neither route supplied to verification.
[Publication](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/publication.rs#L108-L149)
compares the exact predecessor while holding the lock. A second draft can
be well typed and fully linked yet lose this race. No previous proof
licenses deleting that comparison. The diagram shows H0 whole-successor
publication. The [patch contract](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/docs/simplified-hot-reload-design.md#implementation-plan)
assigns the transition to H1–H7.

## Which representation survives?

```mermaid
flowchart TD
    mir["VerifiedMirModule"] --> facts["Logical point facts"]
    facts -->|live and visible values| emit["Compact emission"]
    emit --> prog["CompactProgram"]
    seal["VerifiedCompactProgram"] -->|owns| prog
    seal -->|owns| flow["VerifiedFlow and original slot roles"]
    seal -->|owns| park["ParkLiveness by Await PC and ordinal"]
    flow -->|original bank| roots["VM LocalRoots"]
    flow -->|optional placement| native["Native input and SSA"]
    native -->|canonical map only| roots
    stage["StagedProgram"] -->|cold checks| cold["LineageReloadState"]
    stage -->|runtime| image["ProgramImage"]
    image -->|owns| lease["CodeLease"]
    lease --> func["PreparedFunc"]
    func -->|prepared control| park
    func -->|ordinary frames| roots
    suspended["Parked frame"] -->|pins| lease
    suspended -->|ordinary inner call via adopted image| image
```

Arrows with verbs include derivation and lookup. A parked frame retains its
lease. A later ordinary call uses the actor's adopted image **after resume**. [Code preparation](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/code/compiled.rs#L153-L229)
can reuse a projected or mounted root map only for canonical placement.
[The handoff](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify.rs#L539-L599)
moves decoded records, layouts and suspension facts into the linker's
parts. The full verification CFG does not travel in those parts.

## Findings that change the recommendation

### X1 · Simplify the first consumer before introducing a cache

- **Confirmed, high confidence.** [The parameter loops](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-compiler/src/source/lower/state.rs#L151-L198)
  request the same physical value three times and the same semantic value
  twice. [Both planner methods](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-compiler/src/source/lower/instances.rs#L997-L1041)
  instantiate and normalize. Reuse each result within its existing loop.
  Five calls become two by inspection. Combining the two loops could change
  which parameter fails first and needs separate evidence. Reusing across
  foreign substitutions in [A01](a01.md) has a different validity condition.
- **Confirmed, high confidence.** [MIR field admission](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-mir/src/verify/operation.rs#L710-L738)
  proves arity, range, uniqueness and types for the same nominal layout.
  [Emission](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-compiler/src/bytecode/compact_emit/function.rs#L654-L695)
  sorts evaluated values and checks coverage again. The sort serves a real
  purpose. First drop only the repeated coverage proof for sealed MIR.
  Then compare a linear scatter with the current sort. Keep evaluation
  order, allocation failure handling and the physical bank checks. A
  rewritten or independently supplied Compact program still needs its
  [own aggregate verification](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/structure/aggregates.rs).

### X2 · The three root questions have different owners

| Question | Current owner | Safe simplification |
| --- | --- | --- |
| Which live MIR values have heap types? | [Point analysis](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-mir/src/verify/analysis.rs#L371-L392) | Derive a logical subset for the developer trace and public query. Retain tests of operands and old destinations. |
| Which reference lanes are live in an executing frame? | [Compact root derivation](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/roots.rs#L177-L225) and [Native projection](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/native/jit.rs#L436) | Reuse only across identical placements. Measure dense lane scratch separately. |
| Which values survive suspension? | [Await analysis](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/liveness.rs#L205-L265) and [parking](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/parking.rs#L48-L100) | Keep program and optional debugger demand distinct. The pending operand has an independent root. |

I traced the logical root accessor through the repository. The [emitter](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-compiler/src/bytecode/compact_emit/liveness.rs#L50-L102)
uses live values. The [developer trace](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-mir/src/passes/diagnostics.rs#L180-L202)
and [tests](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-compiler/src/tests/analysis.rs#L22-L70)
do use the logical subset. Migrate those consumers before deleting any
materialization. This change cannot remove the other two analyses.

### X3 · Move the removal gate downstream

[The four threshold pairs](evidence.md) isolate real changes of outcome.
The fifth check, 32 MiB for backward park rows, is presently implied by
the forward row charge. Dropping the second check alone changes no
capacity. Relaxing the first check destroys the implication.

There is a second dependency even for an ordinary function with no Await.
[Root solving](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/roots.rs#L44-L115)
queues one word at a time but simultaneously allocates all lanes, each
with two u64 fields. Under the 8,192-block flow probe, admitting the
larger function would imply `8192 × 512 × 16 = 64 MiB` in lanes alone.
This is a forecast from the layout. The measured verifier stops before
that allocation. The [VM path](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/code/compiled.rs#L196-L229)
can request it with JIT off. Budget removal needs a bound for those
lanes, predecessor lists and repeated propagation **as well as** both
verifier workspaces. Keep the current checks until replacement. The
same rule applies to [parallel Switch edges](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/flow.rs#L497-L546)
and [dispatch preparation](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/code/control.rs#L501-L543).

### X4 · Resolve once inside an adoption, then let the fact expire

On the [artifact entry path](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm.rs#L469-L540)
the selected slot maps to a body for result type, again through
[function](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/code.rs#L395-L401) for bank
sizing, and again at [entry](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm.rs#L778-L793).
These are three source-level resolutions within the same selected
image. No speedup is claimed. Pass the local body index through the
existing entry path. Check the same result type, location on early
failure, cancellation order and actor isolation. A change of lease or
a later call ends the guarantee.

By contrast, [machine entry](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/jit.rs#L172-L252)
depends on actor exclusion and the selected code view. Reuse across the
first two lookups in [A08](a08.md) remains conditional on a stable view.
Bank growth can change the available resources. Keep the actual stack
test at entry and never carry a machine choice across a callback.

### X5 · Keep optional diagnostics from multiplying execution work

Watch interval indexing ends at verification. It cannot answer whether a
Host proxy can be retained at suspension. [Parking](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/parking.rs#L248-L286)
walks program edges together then invokes [Host retention](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/host.rs#L288-L341)
per Watch-only edge. Exact aliases may repeat the traversal. Reuse only
a completed decision in the same non-reentrant capture, if measured.
Two distinct roots can share a descendant and differ in borrow eligibility.
A shared visited set left over from a rejected walk would be unsound.
Never drop distinct saved slot indices or turn a mandatory failure into
a missing watch. An optional mask storage improvement cannot by itself
address this runtime work.

### X6 · A small tiered batch still visits the entire image

The [tier selector](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/compact/jit/tier.rs#L355-L408)
fills an image-sized vector before the ordinary root availability check.
[Graph construction](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-codegen/src/compact/graph.rs#L300-L347)
walks the slice and [Cranelift planning](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-codegen-cranelift/src/jit/compact/plan.rs#L84-L96)
uses its length again. A body-count or code-page allowance cannot prevent
those writes. First move the stale-request check ahead of allocation.
For the larger migration in [A10](a10.md), a dense batch must include
borrowed dependencies even if they will never be published. Preserve wire
identity in relocations and fallbacks. Recheck against H3 and H5 before
changing shared publication. The extra work is visible in source. Its share
of foreground latency is unknown.

### X7 · Keep independent failures in the correct layer

The [source environment](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-source/src/package.rs#L101-L134)
can reject a count that [default acquisition](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-package/src/graph.rs#L24-L36)
allows. The [construction probes](evidence.md) isolate that mismatch before
MIR. Removing the check requires reviewing default aliases and incremental
owner insertion too. Conversely, [the only URI handoff](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/code.rs#L688)
receives a manifest already filtered at admission. Clipping it to the
same size again is expendable as long as that path stays closed.

[Buffer prefix validation](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/native/buffer.rs#L259-L296)
needs both the request extent and occupancy. A range fits and can still
contain a hole. [A12](a12.md) can reduce header reads within a chunk.
It must retain range failure precedence, cancellation and reacquisition
after a possible collection. This is narrower than erasing dynamic
bounds checks under a static type guarantee.

## Operation index

These are representative source paths, including the stages where facts
can change. The paths come from source inspection. [Focused checks](evidence.md)
identify the cases also exercised locally.

| Operation | Follow the operation | Why the remaining branch matters |
| --- | --- | --- |
| i32 addition | [MIR binary](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-compiler/src/bytecode/compact_emit/function.rs#L314) → [opcode](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-compiler/src/bytecode/compact_emit/function/numeric.rs#L192) → [typed operands](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/structure/ops.rs#L190) → [dispatch](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/dispatch.rs#L338) | A checked operand type says nothing about overflow of these values. |
| Mixed direct call | [A04 staging](a04.md) → [relocation](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/code.rs#L996) → [handoff](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/dispatch.rs#L467) → [return](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/call.rs#L250) | Physical argument banks and returned aliases must survive child cleanup. |
| Field access | [MIR field type](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-mir/src/verify/operation.rs#L739) → [field dispatch](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/dispatch.rs#L616) → [fast field access](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/aggregate.rs#L685) | Installation selects physical storage. |
| Reference array read | [Compact array rules](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/structure/arrays.rs) → [load](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/arrays.rs#L359-L376) | Conversion and bounds depend on the current operand and object. |
| Generic call | [A01 scheduling](a01.md) → [A02 substitution](a02.md) → [A03 final MIR](a03.md) | Reuse one substitution inside a request. Different applications can require distinct code. |
| Interface method | [Receiver lookup](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/interfaces.rs#L143) → [mixed call test](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/tests/interfaces/native.rs#L565) | Same box, new method table after adoption. |
| Closure creation | [Capture checks](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-compiler/src/bytecode/compact_emit/function/closures.rs#L49) → [construction](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/closures.rs#L24-L49) | A named value carries a slot. Generated code keeps the exact lease. |
| Await | [A06 verified sets](a06.md) → [A09 chain](a09.md) → [restore](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/parking.rs#L106) | Restore saved frames and root the pending operand independently. |
| Host method | [Host admission](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/code/host.rs#L46) → [scoped call](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/native/host.rs#L150) | Static access cannot predict a borrow conflict during reentry. |
| Replace a function | [Prepare](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/code.rs#L529) → [commit](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/publication.rs#L108) → [retained caller](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/tests/async_execution.rs#L720) | H0 prepares a complete successor. H1–H7 own the change to incremental updates. |
