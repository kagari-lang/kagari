# Compact Interpreter Remediation Checklist (`be1b772cb` → `95e1f031f`)

**Status:** IP13 first checkpoint and first-batch follow-up experiments are
recorded at `95e1f031f` in
[IP13](interpreter-performance-plan.md#ip13--first-checkpoint-2026-12-09) and
[IP13 follow-up](interpreter-performance-plan.md#ip13-follow-up--guarded-roofline-and-single-mechanism-experiments).
Retained so far: `IE01` (word-indexed), `IE04`, `IE12` (`RemI32Imm`), `IE03`
first checkpoint (in-loop direct call and register return), `IE10` first slice
(`f64` add/mul), and `IE08` first slice (Release same-block stable
reference-local read coalescing). Reverted experiments that must not be repeated
verbatim: narrow `IE09` adjacent i32 literal-move absorption, `IE02` naive
scalar `Cell` relocation into `drive_from`, naive `IE14` watch-scope merging,
and 16-byte boxed `Fault`.

[Section 4](#4-proposed-order) defines the reorganized **Wave 1–3 sequential
`/goal` queue (`G1`–`G13`)**, incorporating `IE19`–`IE21` from the post-IP13
39-row matched roofline and runtime audit. Decisions `D2`–`D5` and the
separate-track architecture items at the end of section 4 remain **not
authorized** for autonomous execution. Evidence and source line anchors below
note where `95e1f031f` supersedes the original `be1b772cb` baseline. Selected
items move to the owners named in
[relationship to existing plans](#6-relationship-to-existing-plans); this file
is then removed. It is not a second review queue: observations that remain
unresolved belong to the [review](review.md).

**Baseline:** original `be1b772cb`, refreshed at `95e1f031f` on `design/hir-native-model`.
**Scope:** warm execution cost of the pure interpreter without JIT: instruction
dispatch, the call/frame protocol, codegen for hot loops, runtime re-checks on
those paths, and the measurement method.
**Out of scope:** GC algorithm and heap policy, async scheduling, Host/Native
boundary contracts, Cranelift, wire and ABI identifiers, startup (cross-referenced).

## 1. Question and answer

Language features alone do not make an interpreter slow: the Java `-Xint` and
Lua comparison that motivated this review showed little effect. Pure Kagari
interpretation nevertheless remains far behind Lua ([section 2](#2-evidence)).
The question is where the architecture takes a detour or repeats work.

The answer in one sentence: **facts that are established once are re-derived at
every step.** The compiler and the verifier fix each operand's type, register
range and initialization, each call target and each signature; the emitter knows
every constant. The runtime still decodes every instruction from wire words,
re-checks bank bounds on every access and capacity on every call, and walks a
multi-stage handoff around two cheap polls. The emitter adds to this by modeling
a named variable as storage. Three costs multiply:

| Cost | Paid | Seen in |
| --- | --- | --- |
| Decoding and checking per instruction | every instruction | about 5.8 ns per instruction in `arithmetic`, whose loop is already minimal |
| Call/frame protocol | every call and return | the largest share: in the model, the step that restructures it removes 69% of what is left in `fibonacci` and 52% in `calls` |
| Storage-shaped codegen | every named variable | 10 instructions per call in `fibonacci` where 4.5 suffice |

## 2. Evidence

### 2.1 Gap to Lua

Two machines. Absolute numbers are not comparable across them.

| Workload | Repository machine (i9-12900K, Windows 11), Kagari/Lua | Dev box (i7-10700F, Windows 10), Lua | Dev box, Kagari | Dev box, Kagari/Lua |
| --- | ---: | ---: | ---: | ---: |
| `arithmetic` | 1.37× | 17.90 ns/iter | 17.38 ns/iter | 0.97× |
| `calls` | 2.97× | 45.92 ns/iter | 111.15 ns/iter | 2.42× |
| `fibonacci` | 4.92× | 21.10 ns/call | 107.31 ns/call | 5.09× |
| `byte_state` | 6.84× | not measured | not measured | — |
| `capture_cell` | 4.91× | not measured | not measured | — |
| `interface` | 3.87× | not measured | not measured | — |

The repository-machine column is the Phase 1 snapshot at `1465b8773`
([ledger](compact-performance-review.md#final-combined-snapshot)). The dev-box
columns are `be1b772cb`: medians of eleven samples from
`kagari-lua-benchmark --interpreter-only --workload=<name>`, checksums matching;
`fibonacci(20)` performs 21,891 calls. `arithmetic` reaches parity on the dev box
only. Its three instructions are already minimal, so what remains there is
per-instruction cost, and that cost depends on the machine. The row order is the
same on both: the more a workload calls and converts, the larger the gap.

### 2.2 What each loop executes

`kg inspect` on the benchmark bodies at the baseline, one iteration of the hot
loop, or one call for `fibonacci`:

| Workload | Executed | Avoidable today | Composition |
| --- | ---: | ---: | --- |
| `arithmetic` | 3 | 0 | `RemI32Imm`, `AddI32`, `ForLoopI32` |
| `calls` | 10 | 2 | caller: `RemI32Imm`, `MoveToOutScalar`, `CallDirect`, `AddI32`, `ForLoopI32`; callee: `Poll`, `MulI32Imm`, `AddI32Imm`, `RemI32Imm`, `ReturnScalar` |
| `fibonacci` | 13 on the recursive path, 7 on the leaf path | 5 on each | entry `Poll`, a copy of the parameter, two compute-then-copy sequences into the outgoing slot, constant `2` held in a register; a register-machine body needs 7 and 2 |
| `capture_cell` | 14 | 3 | caller: closure copied to a receiver temp, `CallClosure`, `AddI32`, `ForLoopI32`; callee: `CaptureRef`, `Poll`, cell reference copied to a temp, three cell accesses, three arithmetic, `ReturnScalar` |
| `byte_state` | 33 | 19 | 8 `NumericConvert`, 6 `NumericBinary`, 4 `LoadConst`, 2 `CallNative`, 1 `ArraySetScalar`, 7 moves, 5 loop and accumulate |

"Executed" counts dynamic instructions. "Avoidable" is what the codegen items
below remove; in `byte_state` the 19 are five conversions that keep the bits,
four constant loads, the two Native calls with their six staging moves (replaced
by two reads), and four loop-control instructions. About 14 would remain.

Three observations follow:

- `arithmetic` shows the floor of the current dispatch: three instructions, no
  call, no conversion, 17.38 ns per iteration.
- `calls` and `fibonacci` pay the call protocol on top. Averaged over its call
  tree, `fibonacci` executes 10 instructions per call; 107.31 ns divided by 10 is
  10.7 ns per instruction against 5.8 ns in `arithmetic`. The difference is the
  call and return around the instructions.
- `byte_state` is dominated by work the types already describe: eight
  conversions and six generic numeric operations per iteration for `u8` and
  `u32` arithmetic, plus two Native calls for array reads.

### 2.3 Isolated model

A disposable single-file Rust model mirrored `InstructionWords::at`, the
`drive_from` loop, `call.rs` and `scratch.rs`, then changed one mechanism per
shape. Shapes ran interleaved on one pinned core; every shape produced the same
checksum (`fibonacci(20)` = 10946). Medians are reported with minima because
medians are stable but the minimum shows the unperturbed cost.

| Shape | Change relative to the row above | `arithmetic` ns/iter | `calls` ns/iter | `fibonacci` ns/call |
| --- | --- | ---: | ---: | ---: |
| wire | today's interpreter | 22.07 / 16.81 | 124.57 / 98.28 | 109.69 / 93.47 |
| decoded | fixed-width records built at link | 13.51 / 10.57 (0.61) | 93.94 / 75.80 (0.75) | 90.30 / 74.07 (0.82) |
| decoded+raw | register access through the frame base, no bank check | 12.49 / 9.68 (0.57) | 92.82 / 75.10 (0.75) | 85.47 / 71.99 (0.78) |
| lean call | one admission helper, one poll per call, no scalar zero-fill; callee body without entry `Poll`, `fibonacci` with the 7/2-instruction body | 13.00 / 9.36 (0.59) | 71.18 / 58.80 (0.57) | 67.00 / 51.74 (0.61) |
| minimal | frame switched inside the loop, cached admission limit, infallible fast path, no observer or budget checks; cancel-only polls | 10.03 / 7.42 (0.45) | 32.07 / 24.95 (0.26) | 21.17 / 16.52 (0.19) |
| guarded | `minimal` with today's full polls | 9.82 / 7.54 (0.45) | 34.51 / 26.50 (0.28) | 21.12 / 17.27 (0.19) |

Cells are median / minimum; parentheses hold the median ratio to the wire shape.
Lua on the same box and runs: 17.90, 45.92 and 21.10 ns.

What the rows establish:

- **The polls are not the main cost.** `guarded` keeps the full poll of today
  (cancellation and heap predicate at calls, returns and back edges) and
  measures 21.12 against 21.17 ns on `fibonacci` and 34.51 against 32.07 ns on
  `calls`. The larger cost is the frame protocol around the polls.
- **Decode is about a fifth of `fibonacci`, a quarter of `calls` and two fifths
  of `arithmetic`.** The call protocol is the larger share once calls are
  involved: the last step takes a further 52% off `calls` and 69% off
  `fibonacci`. `arithmetic` has no calls and still drops 24% in that step. That
  part comes from the leaner loop without observer and budget checks, which
  production must keep, so it is an upper bound rather than a call gain.
- **Calibration.** The model's wire shape reads 2% above the harness on
  `fibonacci` (109.69 against 107.31), 12% on `calls` and 27% on `arithmetic`.
  Treat ratios as the result and absolute values as approximate.
- **Limits.** The restructured loops execute about 15 opcodes: no reference
  bank, debugger observer, cooperative budget check, reload or lease handling,
  closure, interface or Native call. Growth is one cold helper. The last two
  rows therefore bound what is reachable, not what the first implementation
  will measure. The model is not tracked; this section is its record.

If production reproduced the `guarded` ratios, the dev-box medians would be
about 20 ns per call for `fibonacci` (0.97× Lua), 31 ns per iteration for `calls`
(0.68×) and 7.8 ns for `arithmetic` (0.44×). This is an extrapolation from a
model that omits the mechanisms listed under limits, not a forecast.

### 2.4 Workload coverage

The checklist does not lift every benchmark row. The table maps each suite
workload to the items that change its hot loop; counts are executed
instructions per iteration from `kg inspect` at the baseline.

| Workload | Executed | Items that change it | Evidence |
| --- | ---: | --- | --- |
| `arithmetic`, `direct` | 3, 5 | IE01, IE02, IE12 | dispatch modeled; the division reduction is not |
| `branches` | 11 or 13 | IE01, IE08, IE09, IE12 | instruction count |
| `calls`, `helper`, `concrete_generic` | 10, 10, 12 or more | IE01, IE03–IE06, IE08, IE12 | call protocol modeled |
| `fibonacci` | 13 or 7 per call | IE01, IE03–IE06, IE08, IE09 | modeled |
| numeric matrix | not counted | IE09–IE11 | per-instruction cost |
| `byte_state` | 33 | IE01, IE08–IE14 | instruction count |
| `string_constants` | 17 | IE01, IE08, IE09, IE10, IE13, IE14 | instruction count |
| `string_calls` | 21 | as `string_constants`, plus IE03 and IE06 for a call with a reference argument and result | instruction count; the model covered scalar calls |
| `field` | 9, three through `dispatch_effect` | IE01, IE02, IE08, IE12 | instruction count |
| `capture_cell` | 14 | IE01, IE02, IE03–IE06, IE08, IE15, IE16 | instruction count |
| `interface` | 11 | IE01, IE03–IE06, IE08, IE17 | instruction count; carries a regression watch |
| `native`, `host_callback` | not counted | IE01 for the loop; the Native adapter protocol is outside this checklist | reasoning only |
| `entry`, CLI startup, `execution_controls`, lifecycle collection gates | — | none | out of scope |

"Instruction count" means the gain follows from executing fewer or cheaper
instructions and has not been timed. "Reasoning only" marks rows whose cost
sits in a boundary this checklist leaves alone.

## 3. Checklist

Items are grouped by owner. Each names the problem, the evidence at the
baseline, the change, what is preserved, and what must be proved before a check
may go, following the plan's [adoption rule](interpreter-performance-plan.md#adoption-rule).

| ID | Item | Status (`95e1f031f`) | Visible outside the runtime | Depends on |
| --- | --- | --- | --- | --- |
| [IE01](#ie01--pre-decode-instructions-when-linking) | Pre-decode instructions when linking | **Implemented** (word-indexed; dense PC deferred) | none | — |
| [IE02](#ie02--execute-non-allocating-accesses-in-the-dispatch-loop) | Execute non-allocating accesses in the dispatch loop | **Open — Wave 3 (`G13`)** (scalar `Cell` slice reverted: `array_ref_rw_host +9.2%`) | none | IE01, strict 45-row guard |
| [IE03](#ie03--switch-frames-inside-the-dispatch-loop) | Switch frames inside the dispatch loop | **Partial** (direct call/return done; self-tail bit/reuse in **Wave 2 `G10`**) | none | IE01, IE04 |
| [IE04](#ie04--cache-the-admission-limit) | Cache the admission limit | **Implemented** | none | — |
| [IE05](#ie05--stop-zero-filling-scalar-storage-on-every-call) | Stop zero-filling scalar storage on every call | **Gated (D3)** | none through the debugger API (D3) | IE03, reader proof |
| [IE06](#ie06--remove-the-entry-poll-instruction) | Remove the entry `Poll` instruction | **Gated (D2)** | debugger entry location (D2) | IE03 |
| [IE07](#ie07--reference-bank-precise-live-top) | Reference bank: precise live top | **Deferred** (measure ref-heavy share after Wave 2) | none | IE03, measurement |
| [IE08](#ie08--compute-values-into-their-destination) | Compute values into their destination | **Partial** (same-block scalar & ref reads done; **Wave 1 `G3`–`G4`**) | emitted code | — |
| [IE09](#ie09--keep-constants-as-immediates) | Keep constants as immediates | **Open — Wave 1 (`G7`)** (adj i32 literal move reverted: `1.9% < 3%`) | emitted code | IE01 for width |
| [IE10](#ie10--resolve-numeric-sites-to-one-kernel) | Resolve numeric sites to one kernel | **Partial** (`f64` add/mul retained; **Wave 1 `G5`**) | emitted code / link | IE01 |
| [IE11](#ie11--fold-conversions-that-keep-the-bits) | Fold conversions that keep the bits | **Open — Wave 1 (`G6`)** | emitted code | IE10 carrier proof |
| [IE12](#ie12--replace-division-and-remainder-by-a-constant) | Replace division and remainder by a constant | **Implemented** (`RemI32Imm`; other widths with `IE10`) | none | IE01 |
| [IE13](#ie13--lower-sealed-reads-to-opcodes) | Lower sealed reads to opcodes | **Gated (D5)** | one checkpoint fewer per lowered read (D5) | IE01 |
| [IE14](#ie14--fuse-more-induction-tails) | Fuse more induction tails | **Open — Wave 1 (`G8`)** (scope-preserving only) | emitted code | — |
| [IE15](#ie15--store-the-closure-target-in-the-closure-object) | Store the closure target in the closure object | **Gated (D4)** | heap layout (D4) | — |
| [IE16](#ie16--remove-the-per-call-signature-comparison) | Remove the per-call signature comparison | **Gated (D4 / proof)** | none | IE15 or proof |
| [IE17](#ie17--enter-interface-methods-through-the-direct-path) | Enter interface methods through the direct path | **Open — Wave 2 (`G11`)** | none | IE03, measurement |
| [IE18](#ie18--restructure-then-measure) | Restructure, then measure | **Active policy** | process | — |
| [IE19](#ie19--dense-jump-table-for-switch) | Dense jump table for `Switch` | **Open — Wave 1 (`G1`)** | none | — |
| [IE20](#ie20--string-equality-displaystring-alias-and-small-page-strings) | String equality short-circuits, `DisplayString` alias and small page strings | **Open — Wave 1 (`G2`: `IE20a`/`IE20b`) & Wave 2 (`G9`: `IE20c`)** | none | Miri for `IE20c` |
| [IE21](#ie21--route-current-epoch-callclosure-through-ie03) | Route current-epoch `CallClosure` through `IE03` | **Open — Wave 2 (`G12`)** | none | IE03, strict 45-row guard |

### Dispatch

#### IE01 — Pre-decode instructions when linking

- **Problem.** `PreparedFunc` keeps the verified wire words
  ([code.rs](../crates/kagari-runtime/src/code.rs#L873-L875)). Every dispatch
  calls `PreparedFunc::instruction`, which runs `InstructionWords::at`
  ([code.rs](../crates/kagari-runtime/src/code.rs#L1112-L1114),
  [read.rs](../crates/kagari-bytecode/src/word/read.rs#L195-L229)): a
  bounds-checked word fetch, the `Wide` tag test, a 256-entry
  `Option<(Opcode, bool)>` lookup, an extension branch with a second
  bounds-checked fetch, and byte-wise lane assembly. Operands are then read
  through accessor closures ([dispatch.rs](../crates/kagari-runtime/src/vm/dispatch.rs#L71-L104)).
- **Evidence.** The verifier already produces a decoded stream,
  `VerifiedCompactProgram.decoded`
  ([verify.rs](../crates/kagari-bytecode/src/verify.rs#L188-L198)), and
  `PreparedFunc::link` walks it
  ([code.rs](../crates/kagari-runtime/src/code.rs#L914)). In the model,
  pre-decoding alone is 0.61, 0.75 and 0.82 of the current shape on
  `arithmetic`, `calls` and `fibonacci`. CP-D1 and A5b changed how one word is
  fetched and measured up to 2.57× slower; both left the decode inside the loop.
- **Change.** At link, materialize one fixed-width record per logical
  instruction: opcode, operands resolved to frame-relative register offsets,
  the sign-extended immediate or the link-resolved site and target, and the
  instruction's word PC. The frame PC addresses records. The wire format, the
  artifact, the verifier and the backend input do not change.
- **Preserved.** Word-PC identity for `Location`, origins, watches, parks and
  faults, since each record carries its PC; `Wide` and extension words resolve
  once; untrusted products are still verified before linking.
- **Depends on.** Nothing. It enables IE02–IE06 and IE09–IE13.
- **Validation.** Location, origin, watch, park and `Wide` tests on the word PC;
  `kg inspect` output unchanged; paired `arithmetic`, `branches`, `calls` and
  `fibonacci`; link time and record footprint reported.
- **Status.** Implemented. Each word repeats its instruction's record, so the
  frame PC stays the word PC and no consumer of locations, origins, watches or
  parks changed. Records and their resolved operands take 16 bytes per word
  against 4; link time is unchanged within noise. A frame PC that addresses
  dense records remains open: it would shorten the cursor chain in the loop
  head and touches every word-PC consumer.

#### IE02 — Execute non-allocating accesses in the dispatch loop

- **Problem.** 58 opcodes leave the dispatch loop for `dispatch_effect`, an
  `#[inline(never)]` function that stores the PC, extracts lanes and extension
  again and switches on the opcode a second time
  ([effects.rs](../crates/kagari-runtime/src/vm/dispatch/effects.rs#L18-L246)).
  They include reads that neither allocate nor reenter: array get
  ([L49–L54](../crates/kagari-runtime/src/vm/dispatch/effects.rs#L49-L54)),
  cell reads ([L166–L173](../crates/kagari-runtime/src/vm/dispatch/effects.rs#L166-L173)),
  struct, tuple and enum field reads and tag tests
  ([L227–L236](../crates/kagari-runtime/src/vm/dispatch/effects.rs#L227-L236)),
  identity and string equality, static loads. A scalar cell read additionally
  calls `cell()`, which switches on the opcode a third time and returns a
  `Result<&[u64]>` for one word
  ([closures.rs](../crates/kagari-runtime/src/vm/closures.rs#L160-L169)). Banks
  are checked `Vec`s indexed through closures on every access.
- **Evidence.** `capture_cell` executes 14 instructions per iteration, three of
  them cell accesses, at 4.91× Lua. The earlier ablation moved only the array
  arms out and still called `array_access`: ratio 0.965 with pairs from 0.934 to
  1.012 ([section 6](compact-performance-review.md#6-windows-follow-up-instruction-counts-samples-and-cold-startup)),
  so it did not test inlining the access. In the model, removing the bank check
  after pre-decoding is a further 0.95 on `fibonacci` and 0.92 on `arithmetic`;
  `calls` did not move.
- **Change.** With IE01 records, execute non-allocating reads and writes in the
  loop body and route their faults to `#[cold]` helpers. Address registers
  through the frame base plus the verifier-proven offset. Allocating, reentrant
  and reference-writing operations stay out of line.
- **Preserved.** Trap kinds and their PCs; array bounds faults; Host storage and
  retention checks on reference writes; the poll points of allocating
  operations.
- **Proof needed.** Producer: the verifier's register checks (a local register
  lies inside its frame with an exact type; an outgoing window lies within
  `locals + max_out`). Consumer: the unchecked access in the loop. Validity: one
  instruction of one linked body. Invalidation: only an allocating operation
  can resize a bank or move frames, and it leaves the loop. CP-C3/CP-D3 already
  name this design and its Miri requirement.
- **Depends on.** IE01.
- **Validation.** Array, aggregate, enum, cell, identity and static contract
  tests with exact fault origins; strict-provenance Miri on the changed access;
  paired `capture_cell`, `field` and `byte_state`.
- **Post-IP13 status.** The exact Cell-only relocation preserved checks and
  the dynamic instruction histogram and was 7.4%/11.4% faster on the two Cell
  rows. It failed the Host reference array guard (+9.2% paired median, 7/7
  slower) and was withdrawn; no unchecked access was tested. See the
  [paired evidence](performance-baseline.md#ie02-experiment-3--checked-scalar-cell-dispatch-rejected).
  Keep this as a dispatch-cost diagnosis, not a reason to widen the patch to
  arrays and fields or to remove any Host check.

### Call and frame protocol

#### IE03 — Switch frames inside the dispatch loop

- **Problem.** One call and return performs:
  - three frame-PC publications through `frames.last_mut()`: at the call site,
    at the callee's entry `Poll` and at the return
    ([vm.rs](../crates/kagari-runtime/src/vm.rs#L810-L818));
  - `CallHandoff` → `ScriptCall` → `ReservedCall` on entry and
    `call_handoff().restore()` on return
    ([call.rs](../crates/kagari-runtime/src/vm/call.rs#L68-L111),
    [L128–L179](../crates/kagari-runtime/src/vm/call.rs#L128-L179),
    [L193–L232](../crates/kagari-runtime/src/vm/call.rs#L193-L232),
    [L271–L319](../crates/kagari-runtime/src/vm/call.rs#L271-L319));
  - four body lookups, two on entry and two on return, plus a `FunctionRef`
    resolution on entry; the last decodes the continuation instruction;
  - two `continue 'frame`, each reloading frame, lease, body and both bases
    ([dispatch.rs](../crates/kagari-runtime/src/vm/dispatch.rs#L40-L52));
  - `Result` plumbing through every step.
- **Evidence.** The repository's differential attributes 49.36 ns to a named
  script call over the inline recurrence, against 10.42 ns on Lua, for five
  added opcodes per call
  ([section 7](compact-performance-review.md#7-prioritized-follow-up-after-the-windows-measurements)).
  Frame reservation, entry, restore, capacity math and `memset` are about 22% of
  `fibonacci` leaf samples. Lua 5.4.9 runs `OP_CALL` → `luaD_precall` →
  `goto startfunc` and an inline `OP_RETURN1`
  ([lvm.c](https://github.com/lua/lua/blob/v5.4.9/lvm.c#L1681-L1697),
  [ldo.c](https://github.com/lua/lua/blob/v5.4.9/ldo.c#L614-L643),
  [lvm.c](https://github.com/lua/lua/blob/v5.4.9/lvm.c#L1763-L1790)): by source
  reading, about fifty machine instructions, one out-of-line call, a reused
  frame record, one stack compare and one GC-debt compare. In the model, on the
  same body and with today's polls, the restructured protocol takes `calls`
  from 71.18 to 34.51 ns and `fibonacci` from 67.00 to 21.12.
- **Change.** The loop keeps frame, body, bases and PC in locals. `CallDirect`:
  poll, admit against the cached limit, publish the caller's continuation once,
  push the callee record, switch the locals. `Return`: poll, read the value,
  pop, restore the bank lengths, write the caller's register, switch the locals
  back from the popped record. The verifier's self-tail certification becomes a
  record bit. Closure, interface, helper, Native, static-destination,
  retained-image, growth and fault cases go to cold helpers that use the same
  frame records.
- **Preserved.** Poll semantics are unchanged: the model's `guarded` shape keeps
  the full poll at calls, returns and back edges and stays within 7% of the
  cancel-only shape. Frame and byte limits, `ReturnTo::Static` retry, certified
  self-tail reuse, lease retention for older-image frames, and PC publication
  before observation, parking and faults remain.
- **Depends on.** IE01, IE04.
- **Validation.** Call and return, recursion, frame, stack and lease limits,
  retained-frame reload, self-tail, debugger step and watch locations, async
  parking and resume tests; paired `calls`, `fibonacci`, `direct`, `helper`,
  `interface` and `string_calls`.
- **Status.** First checkpoint implemented: frame, body, bases and cursor are
  loop locals, and a direct call and a return to a caller register switch
  frames there while every other case keeps the general handoff. Not done: the
  self-tail certification is still a sorted PC list searched per call rather
  than a record bit, and the frame PC is still published at the call site, at
  the entry `Poll` and at the return.

#### IE04 — Cache the admission limit

- **Problem.** `reserve_chain` runs on every call: four capacity loads, four
  limit comparisons and `stack_bytes`, four checked multiplies and three checked
  adds, against `limits.bytes`
  ([scratch.rs](../crates/kagari-runtime/src/vm/scratch.rs#L89-L124),
  [L166](../crates/kagari-runtime/src/vm/scratch.rs#L166)). Capacities change
  only when storage grows and `Limits` is fixed for an execution.
- **Evidence.** A4a added a capacity-fit branch and kept the arithmetic: about 3%
  on `calls` and `fibonacci`. Capacity math and `memset` are part of the 22%
  cited under IE03.
- **Change.** Store the admission limit per bank on `Scratch` when storage is
  allocated or grown. The fast path compares the new bank end with that limit
  and the frame count with `limits.frames`. Growth recomputes the limit and
  re-checks the committed byte budget.
- **Preserved.** Stack, frame and lease overflow faults; committed
  `limits.bytes` accounting, including spare capacity; `u32::MAX` bounds.
- **Depends on.** Nothing in the runtime; IE01 supplies per-site frame sizes.
- **Validation.** Existing `vm::scratch` tests, including spare-capacity
  budgeting and the committed-headroom check; stack-overflow tests.
- **Status.** Implemented. The record is compared with the storage and the byte
  limit on every use, so pooled storage, storage grown by other means and a
  changed limit return to the ordinary path.

#### IE05 — Stop zero-filling scalar storage on every call

- **Problem.** Entering a callee resizes its new scalar region with `0`
  ([call.rs](../crates/kagari-runtime/src/vm/call.rs#L304-L305) and
  [L313–L314](../crates/kagari-runtime/src/vm/call.rs#L313-L314); the entry
  path at [vm.rs](../crates/kagari-runtime/src/vm.rs#L695-L696)).
- **Evidence.** The verifier rejects any read or watch of an uninitialized local
  ([flow.rs](../crates/kagari-bytecode/src/verify/flow.rs#L99-L111)), so verified
  code never reads an unassigned scalar. The recorded consumer is
  `ParkedFrame::snapshot`, which copies a frame's whole scalar region
  ([parking.rs](../crates/kagari-runtime/src/vm/parking.rs#L246-L249)).
- **Change.** Initialize stack storage once, when it is allocated or grown;
  afterwards change only its length. A snapshot copies initialized bytes; stale
  contents are unreachable for verified code.
- **Proof needed.** Producer: the verifier's initialization dataflow, with
  parameters pre-initialized
  ([structure.rs](../crates/kagari-bytecode/src/verify/structure.rs#L119-L131)).
  Consumer: the callee body and `ParkedFrame::snapshot`. Validity: the linked
  body. Invalidation: debug inspection of a never-assigned local and any frame
  API that writes an arbitrary local. Both must be in the inventory first.
- **Visible effect.** None through the debugger API. `watch` serves a local
  only when the frame PC lies inside the local's verified word interval
  ([debug.rs](../crates/kagari-runtime/src/vm/debug.rs#L165-L182)), and the
  verifier rejects an interval that covers an uninitialized local. A never-assigned
  local is therefore reported as unavailable before and after this change. The
  proof inventory must confirm that the parked snapshot and the public frame API
  expose no other reader (D3).
- **Depends on.** IE03, whose admission path performs the fill.

#### IE06 — Remove the entry `Poll` instruction

- **Problem.** Every body starts with `Poll`
  ([function.rs](../crates/kagari-compiler/src/bytecode/compact_emit/function.rs#L167-L171)).
  For a synchronous call the call-site poll precedes it with no intervening
  work, so it adds one instruction, one frame-PC publication and one poll per
  call.
- **Evidence.** On the current interpreter in the model, the tight `fibonacci`
  body measures 0.84 of the emitted body with the entry `Poll` and 0.76 without.
  A4c kept the instruction for two reasons
  ([deferred items](compact-performance-review.md#deferred--requires-separate-design--evidence-before-implementation)):
  a slice can end between the call-site poll and the callee's first
  instruction, and `Phase::Runnable` resume checks cancellation without a heap
  poll ([driver.rs](../crates/kagari-runtime/src/vm/driver.rs#L859-L862)); and the
  emitter anchors initial debug watches and native lowering at the entry `Poll`.
- **Change.** Stop emitting the instruction. A resume performs the full poll
  itself. Debugger entry observation and native lowering anchor on the first
  executable instruction. The verifier's uninhabited-entry rule, which requires
  `[Poll, Trap]` at the entry today
  ([structure.rs](../crates/kagari-bytecode/src/verify/structure.rs#L66-L73)),
  requires `[Trap]`.
- **Preserved.** Cancellation at call boundaries; cancellation and heap checks
  on every resume, at back edges and at returns.
- **Visible effect.** Stepping into a function stops at its first executable
  instruction instead of a dedicated entry instruction, so the entry event
  reports the first statement's location rather than the function header, and
  a step sees one stop fewer per call (D2).
- **Depends on.** IE03.

#### IE07 — Reference bank: precise live top

- **Problem.** Entry clears the callee's reference tail and return clears the
  caller's outgoing reference window
  ([call.rs](../crates/kagari-runtime/src/vm/call.rs#L271-L278) and
  [L313–L314](../crates/kagari-runtime/src/vm/call.rs#L313-L314)) so that
  collection can scan the whole reference `Vec` as roots.
- **Status.** These bytes have zero length in the measured scalar workloads, so
  the cost is not on the attributed path. A4d records why narrowing the clearing
  is unsafe without a proof (stale returned references would stay rooted) and
  what a proof must cover
  ([deferred items](compact-performance-review.md#deferred--requires-separate-design--evidence-before-implementation)).
  Revisit only with a reference-heavy measurement, after IE03 defines the new
  frame record.

### Codegen

#### IE08 — Compute values into their destination

Post-IP13 audit: adjacent eligible checked assignments already alias their named
scalar home. `calls` has one steady-state staging move, not two. Ordinary
producers cannot write an outgoing lane under today's verifier, and retaining
entry `Poll` moves the practical `fibonacci` schedule to 10/3 with ordinary
staging or 8/3 with a separately admitted outgoing producer. See the
[guarded schedules](performance-baseline.md#structural-and-sampled-diagnosis-before-optimization).
Release now coalesces stable reference loads on the same local-slot proof as
scalar loads. It preserves a distinct snapshot before a later write, and
keeps standalone-expression observations. It does not redirect any result
producer into outgoing storage. [Paired evidence](performance-baseline.md#ie08-experiment-4--coalesce-stable-reference-local-reads-retained):
call 0.620, reference array 0.934, 45 passing execution rows.

**Boundaries of Release reference-load coalescing** ([slot selector](../crates/kagari-compiler/src/bytecode/compact_emit/slots/local_slots.rs)):

- **Cross-block uses are deferred.** A use in another MIR basic block keeps its
  snapshot, even when all branches appear to leave the local unchanged. A future
  extension must prove the same stored reference reaches each use on every
  incoming path, including back edges. Source braces alone do not define this
  control-flow boundary.
- **Standalone expression stops are preserved.** A read such as `record;` may
  have no value consumer but still owns a source observation. Keep the read
  unless an equivalent breakpoint site with the same watch availability is
  preserved.
- **Cell carriers are excluded.** A captured mutable binding can be updated
  through a shared `Cell` without replacing the frame slot that holds the Cell.
  The local-store proof does not establish stability of the Cell payload.

- **Problem.** MIR models a named variable as storage. `LoadLocal`, `StoreLocal`
  and `Move` all emit `MoveScalar` or `MoveRef`
  ([function.rs](../crates/kagari-compiler/src/bytecode/compact_emit/function.rs#L334-L352));
  the copy pass keeps stores "for debugger availability"
  ([copies.rs](../crates/kagari-mir/src/passes/copies.rs#L1-L4)) and does not
  remove a parameter's first load
  ([L160–L175](../crates/kagari-mir/src/passes/copies.rs#L160-L175)); every named
  local receives a dedicated slot at every emission level
  ([slots.rs](../crates/kagari-compiler/src/bytecode/compact_emit/slots.rs#L63-L72),
  [compact_emit.rs](../crates/kagari-compiler/src/bytecode/compact_emit.rs#L68-L72)).
- **Evidence.** [Section 2.2](#22-what-each-loop-executes): `fibonacci` executes
  10 instructions per call where a register-machine body needs 4.5; `calls`
  spends two of its ten instructions on copies; `capture_cell` copies the closure
  and the cell reference before using them.
- **Change.** At `Release`, a defining instruction writes the variable's slot or
  the outgoing slot directly, and copies between temps and locals coalesce.
  Debug information describes where a variable currently lives, as location
  ranges, instead of forcing a slot. This is the Rust `VarDebugInfo` separation
  that the interpreter plan already names as its model
  ([locals](interpreter-performance-plan.md#locals-debug-information-describes-storage-not-duplicate-execution)).
  `Debug` and `None` emission keep dedicated slots.
- **Preserved.** Watch and breakpoint availability at observation points, source
  origins, left-to-right once-only evaluation, and the destination contracts of
  the [bytecode plan](bytecode-optimization-plan.md).
- **Depends on.** Nothing in the runtime; emitted code changes.
- **Validation.** Debugger watch and step tests on reassigned, captured and
  conditionally assigned locals; paired `fibonacci`, `calls`, `capture_cell` and
  `branches`; fixture expectations regenerated as a batch.

#### IE09 — Keep constants as immediates

- **Problem.** The ISA has immediate forms only for i32 add, subtract and
  multiply, i32 remainder and the less-than branch
  ([word.rs](../crates/kagari-bytecode/src/word.rs#L9-L16)). The copy pass also
  deduplicates a constant inside a block
  ([copies.rs](../crates/kagari-mir/src/passes/copies.rs#L148-L159)), so a constant
  used twice lives in a register and blocks even those forms: `fibonacci` loads
  `2` for both `n < 2` and `n - 2`; `byte_state` loads four `u32` constants per
  iteration.
- **Evidence.** The tight body in the model uses `JumpIfLtI32Imm` and
  `SubI32Imm` with `2`; [section 2.2](#22-what-each-loop-executes) counts four
  `LoadConst` per iteration in `byte_state`.
- **Change.** Constants stay operands at every level; each integer width gets
  immediate arithmetic, bitwise and compare-branch forms. With IE01 the record
  carries the immediate, so the wire's lane width stops limiting the selection.
- **Preserved.** Checked overflow and shift semantics; fault kinds and origins.
- **Depends on.** The existing wire forms keep their signed i8 limit even with
  IE01. Wider/new forms or direct-to-out writes require separately admitted
  encoding and verification, not just an emitter selection change.
- **Post-IP13 status.** Adjacent literal-copy absorption selected `SubI32Imm 2`
  for recursive Fibonacci. The paired median was 0.981 of baseline despite
  −5.0% logical instructions, missing the 0.970 gate. The prototype was
  withdrawn. See [paired evidence](performance-baseline.md#ie09-experiment-2--absorb-adjacent-literal-move-rejected).

#### IE10 — Resolve numeric sites to one kernel

- **Problem.** `specialized` selects a first-class opcode only for i32 and i64
  add, subtract, multiply, equal and less-than
  ([function/numeric.rs](../crates/kagari-compiler/src/bytecode/compact_emit/function/numeric.rs#L190-L205)).
  Everything else is `NumericBinary`, `NumericConvert` or `NumericUnary`, which
  reads a numeric site, calls `Execution::numeric`, switches on the evaluation
  kind, validates operand domains again and switches on the operation
  ([vm/numeric.rs](../crates/kagari-runtime/src/vm/numeric.rs#L11-L37),
  [payload.rs](../crates/kagari-exec/src/numeric_exec/payload.rs#L63-L105)).
  A2a and A2b then added six conversion pairs and two `u8` kernels one case at a
  time.
- **Evidence.** `byte_state` executes six generic binaries and eight
  conversions per iteration; the numeric matrix reads 3.69× to 6.26×
  ([section 8](compact-performance-review.md#numeric-breadth-and-task-lifecycle)).
  Operand types are known when the product is emitted.
- **Change.** Emission or link resolves each numeric site to one concrete
  operation-and-width kernel, and the dispatch arm calls that kernel. The shared
  checked implementation in `kagari-exec` remains the semantic owner and the
  oracle.
- **Proof needed** for dropping the per-operand domain check inside kernels.
  Producer: the producing operation and every boundary where a scalar enters
  script storage. Consumer: the kernel. Validity: the value's lifetime.
  Invalidation: any unchecked boundary writer. Inventory these writers first;
  until then kernels keep the domain check and still save the two indirections.
- **Preserved.** Checked numerics; `InvalidOperandDomain` at entry boundaries;
  fault kinds and origins.
- **Depends on.** IE01 for a per-site kernel identity.
- **Post-IP13 status.** Link-selected exact `f64` add/mul is retained (0.718
  paired target; 45 execution rows passed). Same shared evaluator, no wire or
  cursor changes and no integer domain assumptions. Other widths/operations
  remain open. See [measurements](performance-baseline.md#ie10-experiment-1--link-selected-f64-add-and-multiply-retained).

#### IE11 — Fold conversions that keep the bits

- **Problem.** Integer scalars are canonical in 64-bit slots, with signed values
  sign-extended ([arrays.rs](../crates/kagari-runtime/src/vm/arrays.rs#L242-L244)),
  and integer casts wrap
  ([numeric.rs](../crates/kagari-types/src/numeric.rs#L19-L46)). A cast whose
  source range is contained in the target range therefore leaves the carrier
  unchanged. It is still an instruction through `convert`, an `#[inline(never)]`
  function that validates and re-wraps
  ([payload.rs](../crates/kagari-exec/src/numeric_exec/payload.rs#L140-L186)).
- **Evidence.** Five of the eight conversions per iteration in `byte_state` are
  such widenings: four `u8 → u32` and one `u32 → u64`. The other three, `u32 → u8`
  twice and `i32 → u32` once, change bits and become single kernels under IE10.
- **Change.** At `Release`, delete conversions whose source range is contained in
  the target range and whose carrier is unchanged: an unsigned source to a wider
  target, or a signed source to a wider signed target. Write the carrier rule
  down, zero-extension for unsigned and sign-extension for signed, as the
  representation contract that makes the fold valid.
- **Proof needed.** Producer: the carrier rule, established at every producing
  operation and boundary writer, shared with IE10. Consumer: the folded site.
  Validity and invalidation: as for IE10.
- **Depends on.** The IE10 inventory.

#### IE12 — Replace division and remainder by a constant

- **Problem.** `RemI32Imm` calls `i32_remainder`, then the generic `i32_binary`,
  then `checked_rem`: one hardware division per execution
  ([vm/numeric.rs](../crates/kagari-runtime/src/vm/numeric.rs#L49-L55)). The
  divisor is a link-time constant. `arithmetic` and `direct` execute one per
  iteration, `calls` two, and `branches` three (`% 65521`, `% 3`, `% 97` or
  `% 31`). These divisions remain in the model's final `arithmetic` row, which
  is why that row does not approach Lua further.
- **Change.** Precompute a multiply-and-shift reduction per width and constant
  when the product is linked, and store it in the site's record.
- **Preserved.** The `MIN % -1` overflow trap, the division-by-zero trap and
  their origins.
- **Depends on.** IE01, whose record carries the reduction. The other widths
  and operations arrive with IE10.
- **Status.** Implemented for `RemI32Imm`: a site with a reducible divisor
  carries its multiplier, and `-1`, `0` and `1` keep the checked remainder.

#### IE13 — Lower sealed reads to opcodes

**Scope update.** [Builtin array subscripts](stdlib-expansion-plan.md#collection-execution-work)
now lower directly in the checker for concrete non-Never elements with builtin
integer indices. This retires the `byte_state` part of the original proposal
below. Explicit Index calls still select their provider. String length remains
a separate decision.

- **Problem.** An array `Index` read and `String.len` are `CallNative` sites with
  staged argument moves. P0.2 and P0.3 added two leaf cases inside the generic
  Native route ([native.rs](../crates/kagari-runtime/src/vm/native.rs#L613-L636)).
- **Evidence.** `byte_state` spends two `CallNative` and six moves per iteration
  on reads that `ArrayGetScalar` expresses in one instruction.
- **Change.** The deferred A2c step already prescribes the route: keep wire
  `CallNative` and its verified evidence, and rewrite the admitted exact scalar
  leaves after link. With IE01 this is a record pattern: the staged moves and
  the call become one `ArrayGetScalar` record that carries the site's word PC.
  The two leaf cases in `call_linked_native` are then removed.
- **Preserved.** Authored `Index` dispatch, so a user-defined `Index` still calls
  its provider; bounds faults and their PC; evaluation order; retained demands
  and evidence; the source-free loader and Wasm, which keep the wire form.
- **Decision.** The opcode has no poll (D5). Today the read performs a full
  poll before and a cancellation check after
  ([native.rs](../crates/kagari-runtime/src/vm/native.rs#L587-L602)); the opcode
  performs neither, like `ArraySetScalar` in the same loop.
- **Depends on.** IE01.

#### IE14 — Fuse more induction tails

- **Problem.** The recognizer accepts one tail shape with exact use counts
  ([loops.rs](../crates/kagari-compiler/src/bytecode/compact_emit/fusion/loops.rs#L129-L265)).
  The counter of the `while` loop in `byte_state` is also read in the body and is
  not fused: loop control takes `LoadImmI`, `AddI32`, `MoveScalar`,
  `JumpIfLtI32` and `JumpBack`, where `arithmetic` uses one `ForLoopI32`.
- **Change.** Address the emitted watch-scope mismatch without weakening the
  update, condition or poll contract. A disposable scope-shortening probe
  restored fusion in `byte_state` and `switch_dispatch` with the same body
  counter reads. Neither edited fixture is a semantic-equivalence proposal.
  Both loops of `nested_loop` already fuse.
- **Preserved.** The checked update overflow trap and the back-edge poll origin.
- **Depends on.** Nothing.

### Runtime re-checks

#### IE15 — Store the closure target in the closure object

- **Problem.** A generated closure's lease and body live in `CallableTable`, a
  `HashMap` keyed by object address
  ([callables.rs](../crates/kagari-runtime/src/heap/callables.rs#L41) and
  [L58–L61](../crates/kagari-runtime/src/heap/callables.rs#L58-L61)); every
  closure call hashes the receiver
  ([closures.rs](../crates/kagari-runtime/src/vm/closures.rs#L74)).
- **Evidence.** `GcHeap::callable` alone is 7.3% of `capture_cell` leaf samples,
  with more in target hashing
  ([section 7](compact-performance-review.md#7-prioritized-follow-up-after-the-windows-measurements)).
  A3a removed one lease clone per call for 0.89 to 0.94 on the closure ladder.
- **Change.** A closure allocation stores its lease and body next to its
  captures. The sweep releases the lease for that allocation kind.
- **Preserved.** Exact old-body retention; created closures keep their selected
  body while their ordinary inner calls select current implementations; lease
  lifetime.
- **Depends on.** Heap allocation kinds and the sweep (D4).

#### IE16 — Remove the per-call signature comparison

- **Problem.** `call_closure` compares the target's lineage, parameter types and
  result type with the call site's static function type on every call
  ([closures.rs](../crates/kagari-runtime/src/vm/closures.rs#L84-L90)).
- **Evidence.** `MakeClosure` verifies that the destination register's function
  type equals the callee's signature
  ([closures.rs](../crates/kagari-bytecode/src/verify/structure/closures.rs#L35-L39));
  `make_closure` is the only runtime producer of closure values
  ([closures.rs](../crates/kagari-runtime/src/vm/closures.rs#L17-L57)); reload
  rejects a signature change of a named slot
  ([code.rs](../crates/kagari-runtime/src/code.rs#L136-L137)). A3b replaced this
  comparison with an interned ID and measured nothing. Removing it by proof is a
  different change.
- **Proof needed.** Inventory every producer of a function-typed register: call
  results, aggregate, cell, array and capture reads, constants and Host values.
  Include the cross-epoch case, a closure created by an older image and called
  from a newer frame. Keep the lineage and capture-count checks until the
  inventory exists.
- **Depends on.** IE15, or the written inventory per the
  [adoption rule](interpreter-performance-plan.md#adoption-rule).

#### IE17 — Enter interface methods through the direct path

- **Problem.** `CallInterface` resolves a view and a method in two tables, stages
  the receiver and uses the generic handoff
  ([interfaces.rs](../crates/kagari-runtime/src/vm/interfaces.rs#L117-L174)).
- **Evidence.** `interface` is 2.53× and `interface_poly` is 3.43× in the
  post-IP13 matched roofline
  ([table](performance-baseline.md#ip13-follow-up-matched-interpreter-roofline-windows-2026-12-09));
  `interface` also carries a narrow regression watch.
- **Change.** Flatten `(application, source_view, call)` resolution to a direct
  `BodyIndex` / `InterfaceTarget` lookup in link tables, then enter active-image
  script methods through IE03 in-loop frame switching (preserving `CallPrefix::Interface(receiver)`
  staging, Native interface dispatch and reload selection).
- **Status.** Scheduled in Wave 2 (`G11`) after Wave 1 `IE08` removes outer
  staging moves.
- **Depends on.** IE03.

#### IE19 — Dense jump table for `Switch`

- **Problem.** `PreparedSwitch::offset` runs `binary_search_by_key` over a boxed
  `(u64, i32)` slice on every `Switch` dispatch
  ([control.rs](../crates/kagari-runtime/src/code/control.rs#L6-L35),
  [dispatch.rs](../crates/kagari-runtime/src/vm/dispatch.rs#L295-L300)).
- **Evidence.** `switch_dispatch` (2.43× Lua) executes 43,752 switch searches
  over compact integer tags.
- **Change.** Represent `PreparedSwitch` as either a compact dense table
  (`Dense { base: u64, offsets: Box<[i32]>, default: i32 }`) when the sorted
  case keys span a bounded, sufficiently dense range (checked with wrapping-safe
  `u64` subtraction and a strict density/size cap to avoid link-time memory
  blowup) or the existing `Sparse` sorted binary search. No wire, verifier, or
  `drive_from` arm changes.
- **Preserved.** Exact default branch on out-of-range and gap values, signed/
  unsigned bit matching (`scalar_bits`), negative jump offsets, link
  cancellation polling and `Switch` fault/location identity.
- **Depends on.** Nothing.
- **Validation.** Unit tests for dense, sparse, negative signed keys, unsigned
  high-bit keys, gaps hitting `default`, and size-cap fallback; paired
  `switch_dispatch` and full 45-row execution guard.

#### IE20 — String equality, `DisplayString` alias and small page strings

Split into three independent, individually gated slices:

- **`IE20a` — `string_equal` identity and length short-circuits.**
  - *Problem.* `Execution::string_equal`
    ([strings.rs](../crates/kagari-runtime/src/vm/strings.rs#L89-L95)) always
    delegates to `compare_utf8`
    ([text.rs](../crates/kagari-runtime/src/vm/text.rs#L65-L86)), which compares
    4 KB chunks even when `left == right` or `left.len() != right.len()`.
  - *Evidence.* Post-IP13 roofline: `string_eq_same_ref` 2.22×,
    `string_eq_different_length` 1.98×.
  - *Change.* Validate **both** inputs with `string_input(left)?` and
    `string_input(right)?` first; then return `Ok(true)` if `left == right`, and
    `Ok(false)` if `a.len() != b.len()`; otherwise run `compare_utf8` with the
    existing chunked cancellation polls.
  - *Preserved.* Both inputs are validated before any short-circuit (so an
    invalid handle still faults on `left == right` or length mismatch); long
    equal-length distinct strings keep exact `TEXT_BATCH_BYTES` cancellation
    polling.
- **`IE20b` — `display_string` immutable-string alias reuse.**
  - *Problem.* `Execution::display_string`
    ([strings.rs](../crates/kagari-runtime/src/vm/strings.rs#L18-L32)) allocates
    a fresh `StringBuilder` (`Block::new`) and copies every byte of an already
    immutable `String` value.
  - *Evidence.* `string_concat` (4.31× Lua) performs three `DisplayString`
    allocations and byte copies per iteration before `StrConcatN` even joins the
    parts.
  - *Change.* Validate `let len = self.string_input(source)?.len();`, enforce
    `if len > MAX_DISPLAY_BYTES { return Err(Fault::StringFormatLimit); }`, and
    write `source` directly to `dst` without allocating or copying.
  - *Preserved.* `Fault::StringFormatLimit` above 1 MiB, invalid-handle
    rejection, and same-lineage literal/heap string immutability across GC and
    reload (`StringLiteralPool` leases outlive the actor lineage).
- **`IE20c` — Small page-allocated `String`s in `GcHeap`.**
  - *Problem.* `StringBuilder`
    ([storage.rs](../crates/kagari-runtime/src/heap/storage.rs#L489-L543))
    allocates every dynamic string via `Block::new` (system `malloc`/`free`) and
    registers it in `GcHeap`'s `individual` list regardless of size.
  - *Evidence.* `string_concat` (4.31× Lua) allocates a fresh 72–92 B string on
    every iteration; Release samples hit Windows heap allocator routines.
  - *Change.* For small mutable-heap strings whose `ObjHeader + len` fits a
    `Classes` size class (e.g. `<= 504 B` payload, matching fixed-size page
    slots), allocate from `GcHeap` pages after the exact same `poll_heap`
    budget/collection check; keep `Block::new` for large and immortal strings.
  - *Preserved.* Exact `live_bytes` accounting, `GC_IMMORTAL` literal handling,
    mark/sweep reclamation, `ObjKind::String` header layout, UTF-8 validity and
    allocation-failure rollback.
  - *Validation.* Dedicated heap/GC unit tests for small vs. large string
    reclamation, allocation-failure limits, and strict-provenance Miri on
    `kagari-runtime` heap storage tests before pairing `string_concat` and the
    45-row guard.

#### IE21 — Route current-epoch `CallClosure` through `IE03`

- **Problem.** `Opcode::CallClosure` always leaves `drive_from` through
  `dispatch_effect`
  ([effects.rs](../crates/kagari-runtime/src/vm/dispatch/effects.rs#L149-L158))
  into `Execution::call_closure`
  ([closures.rs](../crates/kagari-runtime/src/vm/closures.rs#L60-L120)), paying
  `CallHandoff`/`ScriptCall`/`ReservedCall` plumbing and a `'frame` reload on
  every call even for active-image closures with cached stack capacity.
- **Evidence.** Post-IP13 roofline: `closure_stateless` 4.14×,
  `closure_captured_read` 3.84×, `closure_captured_cell` 4.33×, `capture_cell`
  3.51×.
- **Change.** Handle the common active-image `CallClosure` case in `drive_from`
  using the same `IE03` local frame switch as `CallDirect` (both
  `Callable::Named` and current-image `Callable::Generated` with capacity fit
  and exact capture copy into the callee's prefix), keeping every existing
  lineage, signature and capture-count check, and falling back to `call_closure`
  on cross-epoch leases, growth, faults or invalid callables.
- **Preserved.** Cross-epoch closure body retention (`Callable::Generated` lease
  pinning), exact signature/lineage/capture-count validation (until `IE16` proof
  exists), poll and budget checkpoints, debugger observation, and reload
  semantics.
- **Depends on.** IE03; run in Wave 2 (`G12`) after `IE08` reduces outer staging
  moves, and verify all 45 guards (especially `array_ref_rw_host` and the four
  `CallNative` forms) against `drive_from` codegen perturbation.

### Method

#### IE18 — Restructure, then measure

- **Problem.** Phase 1 and Phase 2 measured single edits inside `drive_from`
  under a 2% retention rule. Removing the observer branch cost 8.4% on
  `arithmetic` (A5a), splitting the poll slow path 8.9% (A5c), and moving framing
  to a cold helper 157% (A5b). Each was attributed to changed code generation,
  not to the mechanism. Of nine steps, four were kept, each between 3% and 12%.
- **Change.** Retire the remaining Phase 2 micro-experiments, A5b, A5c and their
  retries, and CP-D1 and CP-D2 as separate steps. For each item, state the
  instruction count and the per-instruction cost it removes before editing. Run
  shapes interleaved on a pinned core and report minimum and median. Use the
  in-process harness only: whole-process `kg run` timing read 137 ns per call for
  `fibonacci` where the harness reads 107 on the same box.
- **Preserved.** Checksum verification, paired baselines and the regression
  gates.

## 4. Proposed order

### 4.1 Completed baseline checkpoints (2026-12-09)

- **IP13 first checkpoint (`7bc90dfa08`):** implemented `IE01` (word-indexed),
  `IE12` (`RemI32Imm`), `IE04` and `IE03` first checkpoint (`calls` 0.43×,
  `fibonacci` 0.46×, `arithmetic` 0.49×, `branches` 0.56× of `be1b772cb`;
  [ledger](interpreter-performance-plan.md#ip13--first-checkpoint-2026-12-09)).
- **IP13 follow-up batch (`fc65f405e` → `95e1f031f`):** retained `IE10` `f64`
  add/mul (`float_f64_loop` 0.718×) and `IE08` same-block stable reference-local
  read coalescing (`call_multi_arg_ref` 0.620×, `array_ref_rw` 0.934×). Reverted
  `IE09` narrow adjacent i32 literal-move absorption (1.9% < 3%), `IE02` naive
  scalar `Cell` relocation into `drive_from` (`array_ref_rw_host` +9.2%, 7/7
  slower), and 16-byte boxed `Fault` (Win64 `sret` + four `CallNative` forms
  +8.0%–10.9%). See
  [IP13 follow-up](interpreter-performance-plan.md#ip13-follow-up--guarded-roofline-and-single-mechanism-experiments).

### 4.2 Goal execution protocol (mandatory for every step `G1`–`G13`)

Execute steps strictly **one single mechanism at a time** in the order below.
Do not bundle unrelated mechanisms into one edit or one benchmark pair.

1. **Pre-declare before editing:** target workload(s), expected dynamic
   instruction or runtime cost removed, preserved invariants, and exact
   correctness/Miri commands.
2. **Retention gate:** primary target paired median **≤ 0.970** (≥ 3% faster),
   7/7 or non-crossing paired range, **and** all **45 execution guard rows**
   (`original` + `source-forms` + `micro-ops`) **≤ 1.050**. Explicitly inspect
   `array_ref_rw_host` and the four `CallNative` rows (`host_callback`,
   `native`, `string_calls`, `string_constants`) on any runtime/dispatch change.
3. **Stop-and-revert rule:** if a step misses the 0.970 target or breaches any
   1.050 guard, **revert production code immediately**, log the paired data and
   diagnosis in [performance-baseline.md](performance-baseline.md) and
   [interpreter-performance-plan.md](interpreter-performance-plan.md), and
   proceed to the next step. Do not widen a failing patch or weaken a guard.
4. **Local quality & correctness gates for every retained step:** focused crate
   tests (plus strict-provenance Miri whenever `unsafe` heap/pointer code
   changes) and all four workspace checks:
   ```text
   uv run --locked scripts/check_structure.py
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   git diff --check
   ```

### 4.3 Sequential `/goal` queue (`G1`–`G13`)

The Mac campaign completed this sequence. See the
[final 45-row match and remaining costs](performance-baseline.md#final-macos-match-against-lua-549)
and the [IP13 plan ledger](interpreter-performance-plan.md#ip13--compact-dispatch-and-call-protocol)
for step dispositions. The table below preserves the original trial order
and historical target ratios.

Steps are ordered to harvest **zero-`drive_from`-perturbation compiler and
cold-table wins first** (Wave 1), then **string allocation and dynamic/tail call
protocol wins** (Wave 2), and finally **strictly isolated, guard-gated
`drive_from` access inlining** (Wave 3).

#### Wave 1 — Compiler & cold-table wins (zero `drive_from` register-pressure risk)

| Step | Item | Scope & primary files | Primary target(s) (post-IP13 vs Lua) | Key invariant / proof gate |
| --- | --- | --- | --- | --- |
| **G1** | [IE19](#ie19--dense-jump-table-for-switch) | Add bounded dense jump table to `PreparedSwitch` (`kagari-runtime/src/code/control.rs`) | `switch_dispatch` (2.43×) | Exact `default` on gaps/out-of-range, signed/unsigned `scalar_bits`, density/size cap |
| **G2** | [IE20a](#ie20--string-equality-displaystring-alias-and-small-page-strings), then [IE20b](#ie20--string-equality-displaystring-alias-and-small-page-strings) | Two separate commits in `kagari-runtime/src/vm/strings.rs`: `string_equal` ptr/len short-circuit after validating both inputs; `display_string` alias reuse after `MAX_DISPLAY_BYTES` check | `string_eq_same_ref` (2.22×), `string_eq_different_length` (1.98×), `string_concat` (4.31×) | Validate both handles before short-circuit; keep chunk poll on equal-len distinct; keep 1 MiB limit and literal/heap lifetimes |
| **G3** | [IE08](#ie08--compute-values-into-their-destination) Slice 2 | Extend Release destination coalescing (`kagari-compiler/src/bytecode/compact_emit/slots/local_slots.rs`) beyond `Numeric\|Binary\|Convert\|Unary` scalar stores to other commit-on-success producers (`Call*`, `GetField`, `ArrayGet`, `CellGet`, `LoadConst`, aggregate constructors, `StrConcatN`, `DisplayString`) for scalar & ref locals | `struct_field_rw` (2.77×), `struct_field_flat_rw` (2.40×), `array_i32_rw` (3.06×), `enum_match` (2.80×), `string_concat` (4.31×), `calls` (1.51×), `fibonacci` (2.49×) | Producer must write destination only on success; no intervening read of old local value; keep standalone stops, `Cell` exclusion, and `None`/`Debug` dedicated slots |
| **G4** | [IE08](#ie08--compute-values-into-their-destination) Slice 3 | Cross-block stable `LoadLocal` coalescing for locals with zero stores across the CFG (params, `val`, immutable non-`Cell` captures); evaluate stopping `kagari-mir/src/passes/copies.rs` from invalidating non-`Cell` frame-local aliases on `effects().calls` | `closure_captured_read` (3.84×), `closure_captured_cell` (4.33×), `branches` (1.42×), `enum_match` (2.80×), `switch_dispatch` (2.43×), `string_eq_*` (1.47–2.22×), `nested_loop` (1.81×) | Prove zero writes to local on all CFG paths (including back edges); preserve watch ranges, standalone stops and `Cell` exclusion |
| **G5** | [IE10](#ie10--resolve-numeric-sites-to-one-kernel) Slice 2 | Link-selected kernels for `u8`/`u32`/`u64`/`i64` arithmetic, shifts, bitwise (`&`, `\|`, `^`), comparisons and remaining `f64` ops (`sub`/`div`/`cmp`) following the `f64` add/mul template (`kagari-runtime/src/vm/dispatch.rs`, `vm/numeric.rs`, `code/`) | `byte_state` (6.14×), `float_f64_loop` (~1.53×), numeric matrix | Keep shared `kagari-exec` checked semantics & existing domain checks; keep dispatch compact so `drive_from` does not regress any of the 45 guard rows |
| **G6** | [IE11](#ie11--fold-conversions-that-keep-the-bits) | First commit/record the complete canonical-carrier producer proof inventory (all scalar producers + boundary writers), then fold bit-preserving widening casts (`u8→u32`, `u32→u64`, `i8→i32`, `i32→i64`) at Release | `byte_state` (6.14×; removes 5 of 8 casts/iter), numeric matrix | Signed sign-extension / unsigned zero-extension proven at every producer & Host/Native entry; keep `InvalidOperandDomain` at boundaries and `None`/`Debug` unchanged |
| **G7** | [IE09](#ie09--keep-constants-as-immediates) Slice 2 | Stop `copies.rs` constant deduplication from blocking existing wire immediate ops (only when the constant fits wire width), plus link-time constant/immediate selection where verified | `fibonacci` (2.49×), `branches` (1.42×), `tail_recursion` (2.54×), `switch_dispatch` (2.43×), `byte_state` (6.14×) | Do not repeat the reverted sole-use `i32` literal-move slice; keep checked overflow/shift origins; no unverified direct-to-out writes |
| **G8** | [IE14](#ie14--fuse-more-induction-tails) | Scope-aware `ForLoop` induction fusion (`compact_emit/fusion/loops.rs`) | `byte_state` (6.14×), `switch_dispatch` (2.43×) | **Strict:** do not merge distinct update and condition lexical watch scopes; skip and record if no watch-preserving lowering applies |

#### Wave 2 — String storage & dynamic / self-tail call protocol

| Step | Item | Scope & primary files | Primary target(s) | Key invariant / proof gate |
| --- | --- | --- | --- | --- |
| **G9** | [IE20c](#ie20--string-equality-displaystring-alias-and-small-page-strings) | Allocate small dynamic strings (`<= 504 B` payload) in `GcHeap` `Classes` pages (`kagari-runtime/src/heap/storage.rs`, `heap.rs`) | `string_concat` (4.31×) | Exact `live_bytes`, `GC_IMMORTAL` preservation, sweep/mark, allocation-failure rollback, **strict-provenance Miri** on heap storage tests |
| **G10** | [IE03](#ie03--switch-frames-inside-the-dispatch-loop) remaining | Replace `callee.is_self_tail_call(pc)` binary search with a link-time bit on `PreparedInstruction` and handle active-image non-observed self-tail reuse in `drive_from` | `tail_recursion` (2.54×), `fibonacci` (2.49×) | Preserve debugger observation fallback, epoch/body match, certified tail reuse, poll & budget checks |
| **G11** | [IE17](#ie17--enter-interface-methods-through-the-direct-path) | Flatten `(application, source_view, call)` vtable lookup at link and route active-image script `CallInterface` through `IE03` in-loop frame switching (`code/interfaces.rs`, `vm/interfaces.rs`, `vm/dispatch.rs`) | `interface_poly` (3.43×), `interface` (2.53×) | Preserve reload selection, receiver null check, `CallPrefix::Interface(receiver)` staging, Native interface dispatch and narrow `interface` watch |
| **G12** | [IE21](#ie21--route-current-epoch-callclosure-through-ie03) | Route active-image `CallClosure` (both `Named` and current-image `Generated`) through `IE03` in-loop frame switching (`vm/closures.rs`, `vm/dispatch.rs`) | `closure_stateless` (4.14×), `closure_captured_read` (3.84×), `closure_captured_cell` (4.33×), `capture_cell` (3.51×) | Keep lineage, signature and capture-count checks; cross-epoch lease & growth fall back to `call_closure`; verify all 45 guards |

#### Wave 3 — Guard-gated `drive_from` non-allocating accesses (`IE02`)

| Step | Item | Scope & primary files | Primary target(s) | Key invariant / proof gate |
| --- | --- | --- | --- | --- |
| **G13** | [IE02](#ie02--execute-non-allocating-accesses-in-the-dispatch-loop) (guard-safe families) | Test **one small checked family at a time** (separate experiments & commits): (a) `GetStructField*` / `SetStructFieldScalar`, (b) `ArrayGetScalar` / `ArraySetScalar`, (c) `EnumTag` / `TestEnumVariant`, (d) `ArrayGetRef` (reads only; never bypass Host checks on ref writes). No `unsafe` unchecked bank access in this step. | `struct_field_rw` (2.77×), `struct_field_flat_rw` (2.40×), `field` (1.70×), `array_i32_rw` (3.06×), `array_ref_rw` (3.48×), `enum_match` (2.80×) | Each family must individually pass `<= 0.970` target **and** `<= 1.050` on all 45 rows (measuring `array_ref_rw_host` and `CallNative` controls explicitly). Revert any family that triggers codegen perturbation like the rejected scalar `Cell` slice. |

### 4.4 Explicit stop boundary — DO NOT execute inside this `/goal`

Stop after `G13` (and report the updated 45-row matched table). The following
items require separate user sign-off or a dedicated architectural plan and must
**not** be started autonomously:

- **Open contract decisions `D2`–`D5`:** `IE06` (remove entry `Poll`), `IE05`
  (stop scalar zero-fill), `IE15`/`IE16` (closure heap layout & removing
  per-call signature check), and `IE13` (lower sealed `[T]` read & `String.len`
  to poll-free opcodes). `IE07` (reference-bank precise live top) also waits for
  post-Wave-2 reference-heavy attribution.
- **Dense `PreparedInstruction` PC:** replacing word-PC indexing with dense
  record indices touches every `Location`, origin, watch and park consumer.
- **8-byte strict-provenance `NonNull<u8>` tagged `Fault`:** do not retry
  compact `Fault` until the Native `NativeOutput` stack-slot spill observed in
  Experiment 5 is isolated first; any future prototype must fit in a single
  8-byte Win64 register with zero-alloc `AllocationFailure` and pass Miri.
- **Unboxed `Option` / `Result` and `ErrorTrace` redesign:** separate major
  project owning the remaining gap on `option_chain` (5.66×) and `result_chain`
  (17.21×).
- **Startup, GC-mark, Host & multi-actor tracks:** `P0.4` startup (`A1a`–`A1c`),
  `PageHeader::slot_bit` reciprocal, `StructureOrigins` inline epoch,
  `SharedProgram` `AtomicU64` and Host setter single-box stay in
  [compact-performance-review.md](compact-performance-review.md).

## 5. Decisions for the discussion

- **D1.** Adopt the structural order and retire the Phase 2 micro-experiments
  (IE18).
- **D2.** Remove the entry `Poll` (IE06). A function-entry debugger event then
  reports the first executable instruction.
- **D3.** Stop zero-filling scalar storage (IE05). No debugger effect is
  expected: a watch range never covers an unassigned local. The item needs the
  proof inventory of the other slot readers first.
- **D4.** Change the closure object layout (IE15), or leave IE15 and IE16
  deferred.
- **D5.** Lowered sealed reads have no poll (IE13), like `ArrayGetScalar` and
  `ArraySetScalar`. The read then stops being a call checkpoint; loop polls
  still bound cancellation.
- **D6.** Where adopted items live: new phases in the
  [interpreter plan](interpreter-performance-plan.md), or an extension of the CP
  series in the [compact review](compact-performance-review.md). New phases are
  recommended: that plan already owns the call and instruction model and the
  proof-boundary rule, and the compact review then keeps only startup and its
  ledgers.

On 2026-12-09 D1 was authorized by starting the work, and D6 was applied as
recommended without an explicit decision. D2-D5 are open.

## 6. Relationship to existing plans

Lasting behavior of adopted items moves to the
[runtime architecture](architecture/runtime/calls.md) and the
[execution specification](spec/execution.md#common-executable-contract) when the
corresponding item lands. The [bytecode plan](bytecode-optimization-plan.md)
keeps ownership of slot and destination contracts.

| Existing item | Disposition |
| --- | --- |
| IE01, IE12, IE04 and the IE03 first checkpoint | implemented in [IP13](interpreter-performance-plan.md#ip13--first-checkpoint-2026-12-09); lasting behavior in [scalar execution](architecture/runtime/scalar-execution.md) and [calls](architecture/runtime/calls.md) |
| CP-D1 fast single-word fetch; A5b | superseded by IE01 |
| CP-D2 split cancel and heap predicate | not a separate step; `guarded` in [section 2.3](#23-isolated-model) shows the full poll is affordable once the protocol is restructured |
| CP-A1 scalar array load and store | IE02 and IE13 |
| CP-A2 narrow and bitwise numeric | IE10 |
| CP-C1 capacity fast path; CP-C2a continuation PC | kept as evidence; IE03 and IE04 restructure the same code |
| CP-C2b link-time self-tail bit | implemented as a sorted PC list searched per call; becomes a record bit under IE01 |
| CP-C3 and CP-D3 bank zero-fill, pointer hoisting | IE02, IE05 and IE07 |
| A3a closure lease borrow | kept; IE15 and IE16 continue it |
| A3b interned signature ID | closed |
| A4c entry `Poll`; A4d reference-window clearing | IE06 and IE07 |
| A2c and A2d sealed read wire replacement | IE13 |
| P0.4 and A1a–A1c startup | unchanged; stays in the compact review's [§9.1](compact-performance-review.md#91-p04-design-direction-refining-in-parallel--do-not-block-hot-path-work) |
| BO09–BO12 [prepared scalar execution](bytecode-optimization-plan.md#prepared-scalar-execution-follow-up-bo09-bo12) | prior art for IE01 on the retired runtime |
| [IP09](interpreter-performance-plan.md#ip09--internal-call-admission-and-return) and [IP10](interpreter-performance-plan.md#ip10--instruction-and-operand-model) | design constraints still apply; their runtime was retired |

## 7. What stays as is

Apart from the effects listed under D2–D5:

- the heap object model, root scanning and collection policy;
- poll semantics: cancellation checkpoints at calls, returns and back edges, and
  the heap predicate that keeps a pure-script loop collectable;
- the wire format, ABI and format identifiers, and the independent verifier as
  the gate for untrusted products;
- checked numerics and their fault kinds and origins;
- left-to-right once-only evaluation and trap order;
- the async execution contract, parking and resume;
- Host and Native boundary contracts, retention checks and reentry;
- [reload call selection](spec/module-activation.md#live-installations-and-call-selection).
