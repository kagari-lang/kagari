# Compiler, MIR & Bytecode Modernization Plan (`CM01`–`CM06`)

**Status: CM00–CM05 implemented; CM06 measured, performance acceptance open.**
See the [integrated evaluation](#integrated-evaluation), [field dispatch follow-up](#field-dispatch-follow-up)
and [latest 14-case results](performance-baseline.md#linked-field-dispatch-awfy-windows-2026-12-13).
The [roadmap](implementation-roadmap.md#interpreter-performance-follow-up) owns activation. `CM00` is preparation for the six implementation phases, not a
separate work queue. Phase IDs here refer to compiler modernization, not the
historical VM package migration. Keep the [interpreter plan](interpreter-performance-plan.md)
as the record of earlier experiments and the [benchmark guide](../benchmarks/README.md)
as the owner of runner commands and comparison rules.

**Objective:** reduce the work required to interpret ordinary Kagari programs.
First generate fewer instructions with existing operations, then reduce the
cost of executing the remaining ones. Keep the register VM, separate Scalar
and Ref banks, independently verified Compact programs and a portable Rust
interpreter. Native execution is a compatibility boundary, not a performance
target or deliverable of this plan.

## 1. Evidence and diagnosis

### Four-workload attribution at `a7ab9a22c`

These four [AWFY ports](../benchmarks/suites/awfy/micro/) executed no `CallNative`.
The ratios below are **Kagari divided by the other engine**, so lower is better.
They are not the 14-case speed score in the [historical baseline](performance-baseline.md#awfy-windows-2026-12-13).

| Benchmark | Dynamic Instrs (Kagari / Lua) | Amortized ns/Instr (Kagari / Lua) | Wall Time (Kagari / Lua) | Wall Time (Kagari / Java `-Xint`) |
| :--- | ---: | ---: | ---: | ---: |
| `Mandelbrot` | **1.55×** (173.2M / 111.7M) | **1.52×** (2.38 / 1.57 ns) | 2.35× | 1.95× |
| `Sieve` | **1.52×** (399.5M / 262.1M) | **1.36×** (2.49 / 1.83 ns) | 2.07× | 2.69× |
| `List` | **2.88×** (614.9M / 213.2M) | **1.24×** (2.95 / 2.38 ns) | 3.59× | 2.65× |
| `Permute` | **1.47×** (328.0M / 223.5M) | **1.45×** (3.74 / 2.58 ns) | 2.13× | 3.75× |

Windows 11, i9-12900K, 64 GiB, Rust 1.100.0 x86-64 MSVC, LLVM 23.1.5,
workspace Release, default Cargo jobs, `kagari-bench` defaults including source,
stdlib and native backend support, execution cancellation off. Cached KBC and
Java classes; setup, compilation and linking excluded. Official inputs, normal
GC, sequential isolated workers pinned to logical CPU 4, one warmup and median
of three samples per engine. PUC Lua 5.4.9 and Zulu OpenJDK 17.0.7 `-Xint`.
This is one exploratory round, not a stability claim.

Counts came from separate runs: Kagari's [observed entry](../benchmarks/src/profile.rs#L51-L73)
and a temporary counter at Lua's [`vmfetch`](https://www.lua.org/source/5.4/lvm.c.html#luaV_execute)
for one verified invocation after module setup. A comparison consuming a jump
or arithmetic skipping a metamethod instruction did not dispatch that skipped
word. Lua debug hooks are not a substitute. Amortized time includes all work
in the invocation; it is neither handler latency nor pure dispatch overhead.
Observing Kagari can disable [self-tail reuse](../crates/kagari-runtime/src/vm/dispatch.rs#L343-L355).
Do not assume the two counts describe identical units of work.

### Pre-implementation experiments at `a7ab9a22c`

| Case | Evidence | What remains unproven |
| --- | --- | --- |
| [Sieve](../benchmarks/suites/awfy/micro/sieve.kgr#L3-L18) | Replacing both integer `a <= b` conditions with `!(b < a)` selected `JumpIfLtI32` instead of `NumericBinary(Le)` plus `JumpIfFalse`. Two full-input ABBA pairs took 15.7% and 12.5% less time. The original ran 50.214M `NumericBinary` operations. | A source-shape experiment, not a shipped compiler speedup. The broader variant run timed out during List; Mandelbrot and Permute timings were noisy. |
| [List](../benchmarks/suites/awfy/micro/list.kgr#L39-L51) | In a temporary MIR probe, ordering blocks `0,1,4,2,8,5,7,3,6` reduced a successful two-node traversal from 18 to 13 dispatches and from six unconditional transfers (three `JumpBack`) to one `JumpBack`. Reverification and the full oracle passed. | Roughly 135M fewer dispatches on that path is an estimate, not a measured time saving. A general layout must not hardcode block IDs. |
| [Permute](../benchmarks/suites/awfy/micro/permute.kgr#L4-L28) | About 37.476M `LoadConst ()` operations (11.43% of 328M instructions) split between callers and callees. Changing five unused call destinations to `DiscardUnit` removed caller-side loads and passed the full oracle. | Callee returns and joins still materialized Unit. The timing benefit and elimination of both halves remain open. `v` is **`var`**, not `val`; optimized `swap` reads the field twice, not three times. |
| [Mandelbrot](../benchmarks/suites/awfy/micro/mandelbrot.kgr#L19-L30) | Release MIR still joins a comparison result and `false` before branching on `not_done && z < 50`. An explicit exit exposed `JumpIfLtI32Imm`. | No stable timing win from that spelling. Test direct condition lowering independently of numeric specialization. |

The earlier [List profiling run](performance-baseline.md#what-to-investigate-first)
used Release plus symbols. Of 4,901 samples, 1,548 (31.6%) landed in the
common fetch/dispatch sequence spanning the PC check, 12-byte record address
calculation and indirect jump. Sampling location is not removable time. The
26.4% reference moves in List and 32.3% total moves in Permute are dynamic
instruction shares, not evidence that all copies are redundant.

### Systemic causes at baseline

1. **Different kinds of liveness are mixed.** A source binding, an SSA value,
   a physical slot and a GC root have different lifetimes. Debug availability
   contributed to MIR liveness. Removing a statement stop alone
   neither frees a local slot nor proves a reference dead.
2. **Consumers rediscover facts from incidental instruction order.** A literal
   hoisted by LICM can cease to match an adjacent-immediate pattern. Promoting a
   loop variable can destroy the `StoreLocal` pattern used by `ForLoop`.
   Optimize from definitions and control flow, not accidental adjacency.
3. **Legality is coarser than the transformations.** Eliminating a first read,
   reusing a successful read and executing it before a guard require different
   proofs. A write to an array element is not a write to the struct field that
   holds the array. Different SSA receivers, however, may alias.
4. **Identity, order and representation were conflated.** `BlockId`
   influenced both traversal and branch direction. A wire word PC was also
   the executing frame's cursor. Separate these at the owning boundary, not
   by introducing a second general-purpose compiler IR.
5. **Optimization has a cost.** Longer live ranges, extra block arguments,
   larger frames, repeated analyses and link-time tables can outweigh fewer
   instructions. Measure them before retaining a more complex model.

## 2. Target architecture and ownership

```text
Checked HIR / Sema
  → context-aware source lowering (value / condition / discard)
  → verified MIR (existing SSA temporaries, explicit locals and cells)
  → Release: constant simplification, rotation, pruned local promotion,
             copies, memory and CFG simplification, CSE, LICM,
             final cleanup and fresh verification
  → Compact backend: operand selection, block layout, typed slot allocation,
                     edge copies, branch assembly and source locations
  → independently verified portable KBC
      ├─ Runtime linker → dense interpreter instructions → register VM
      └─ existing checked Compact projection → Cranelift JIT / AOT
```

The [architecture](architecture.md#L20-L21) does not give native codegen a
second source or SSA entry point. No source analysis is required at execution.
Debug and Release share language semantics, evaluation order, exact checked
arithmetic, completed effects, [call selection](spec/module-activation.md#live-installations-and-call-selection),
[execution boundaries](spec/execution.md) and source attribution. Physical PCs
and optimized-out local availability need not be identical across builds.

| Fact | Owner and lifetime | Consumers |
| --- | --- | --- |
| Exact types, carriers, field mutability and layout | Verified declarations and MIR semantic slots; derive field facts from `(owner, slot)`, not a duplicated writable flag | Legality, operand selection, independent Compact verification |
| CFG, dominance, loop membership, def-use | Function-local analysis of the current MIR; invalidate after relevant edge or definition changes | Promotion, SCCP, GVN, rotation, LICM, layout |
| Effects and proof of a legal transformation | Instruction effects plus operation-specific facts at that program point | DCE, forwarding, motion and specialization |
| Binding identity, statement stops and fault origins | Source provenance through MIR; backend maps surviving points to physical locations | Debugger, faults, backtraces, update evidence |
| Execution order and physical slots | One backend layout per selected function; runtime execution indices belong to the linked body and its lease | Branches, intervals, edges, assembly, runtime transfer and resume |

Prefer short-lived analysis over a permanent pass manager or cross-build cache.
Recompute invalidated facts when needed. A transform must never publish stale
verification, suspension masks or update records. The List probe initially
failed with `Updates(InvalidEvidence)` after semantic block renumbering; the
normal [update refresh](../crates/kagari-mir/src/program/updates.rs#L139-L164)
and [program verification](../crates/kagari-mir/src/program.rs#L199-L219) are
mandatory for edited MIR. Physical layout alone should not rewrite semantic IDs.

### Primary sources and limits of the analogy

| Mechanism | Reference | Kagari decision |
| --- | --- | --- |
| SSA promotion | LLVM 18.1.8 [PromoteMemoryToRegister](https://github.com/llvm/llvm-project/blob/llvmorg-18.1.8/llvm/lib/Transforms/Utils/PromoteMemoryToRegister.cpp); Braun et al. (2013), [Simple and Efficient Construction of SSA Form](https://doi.org/10.1007/978-3-642-37051-9_6) | Kagari already has a complete CFG, block arguments and typed SSA temporaries. Use pruned placement on this graph, not a second sealed-block builder. Preserve captured storage. |
| Speculation and memory effects | LLVM 18.1.8 [ValueTracking](https://github.com/llvm/llvm-project/blob/llvmorg-18.1.8/llvm/include/llvm/Analysis/ValueTracking.h) and [MemorySSA](https://releases.llvm.org/18.1.8/docs/MemorySSA.html) | Distinguish motion from reuse. Start with a small set of memory locations and conservative joins, not LLVM's full memory IR. Checked overflow and script traps are observable. |
| Allocation and observation | Wimmer and Franz (2010), [Linear Scan Register Allocation on SSA Form](https://doi.org/10.1145/1772954.1772979); Rust 1.85.0 [MIR variable debug information](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_middle/src/mir/mod.rs) | VM slots are typed memory, not scarce CPU registers. Reuse noninterfering locations; do not extend Release live ranges to preserve names. |
| Interpretation | [Lua 5.4 VM](https://www.lua.org/source/5.4/lvm.c.html#luaV_execute); OpenJDK 17.0.7+7 [template dispatch](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/interpreter/templateInterpreterGenerator.cpp#L343-L390) and [resolved field access](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateTable_x86.cpp#L3493-L3535) | Resolve known operands once at link time. Neither Java's stack machine nor assembly templates nor runtime bytecode patching are required. |

### What `javac` already avoids before interpretation

The local Zulu OpenJDK 17.0.7+7 `javap -c -p` disassembly of AWFY
[Java Sieve](../benchmarks/upstream/awfy/java/Sieve.java#L34-L53) illustrates
three decisions relevant to [Kagari Sieve](../benchmarks/suites/awfy/micro/sieve.kgr#L3-L18).
These inform existing phases, not new passes:

- **Consumer demand (`CM02`).** Both `<=` loops branch directly to their exits
  with `if_icmpgt` (bytecode offsets 8 and 33). In the same class, `verifyResult`
  needs a boolean return and emits `iconst_1`/`iconst_0`. [Conditional generation](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/jdk.compiler/share/classes/com/sun/tools/javac/jvm/Gen.java#L2144-L2175)
  keeps short-circuit edges until [a value is requested](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/jdk.compiler/share/classes/com/sun/tools/javac/jvm/Items.java#L777-L798).
  Likewise, [statement context](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/jdk.compiler/share/classes/com/sun/tools/javac/jvm/Gen.java#L1736-L1749)
  can avoid saving the old value of `i++`. Java `void` is not Kagari Unit:
  omit an unused payload, not effects or a required value at a typed boundary.
- **In-place updates (`CM02`, `CM04`).** `primeCount++` and `i++` use
  [`iinc`](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/jdk.compiler/share/classes/com/sun/tools/javac/jvm/Items.java#L413-L424)
  at offsets 20 and 53; `k += i` still loads, adds and stores. Prefer an existing
  immediate operation with shared source/destination when legal. Unlike Java
  `int`, checked updates must trap before committing an overflowing result.
- **Simple cleanup (`CM04`).** `javac` [removes jumps to the next instruction](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/jdk.compiler/share/classes/com/sun/tools/javac/jvm/Code.java#L1480-L1504)
  and [reclaims local slots at scope exit](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/jdk.compiler/share/classes/com/sun/tools/javac/jvm/Code.java#L2231-L2235).
  Its operand stack carries expression temporaries. Kagari's register VM must
  account for those lifetimes explicitly; scope reuse alone is not a substitute.

These are class-file observations, not dynamic dispatch counts or evidence for
any particular speedup. See [post-CM06 research](#post-cm06-hotspot-interpreter-research)
for what HotSpot can still do without a method JIT.

## 3. Phased remediation

Each phase must build and preserve existing behavior outside its stated policy
change. Substeps are checkpoints within the same phase. An experiment can end
with a documented rejection; a failed correctness gate cannot. Keep the
cheapest model that meets the measured need.

### `CM00` — Establish diagnostics before implementation

- Freeze the current interpreter baseline before changing lowering. Use the
  [AWFY workflow](../benchmarks/suites/awfy/README.md) for general performance,
  `matched` and `micro` for isolated mechanisms. Keep input, worker, features,
  machine, toolchain, GC mode, cache state and process order with the evidence.
- Expose developer-only, function-filtered MIR before/after dumps, CFG edges,
  pass changes/work/time and final KBC disassembly. Reuse MIR `Display`, the
  existing compiler entry points and `kg inspect`; do not introduce another
  compiler, benchmark runner or permanent execution probe.
- Record absolute counts of moves by kind (value, edge, argument), branches,
  immediate operands, logical instructions, wire words, locals/temporaries,
  peak live values, per-bank slots and outgoing maxima. Measure compile, verify,
  link and execute separately, including peak analysis memory and linked bytes.
- Distinguish observer events, wire instructions and real execution dispatches.
  Attribute counts and timings in separate runs on identical inputs. Only divide
  time by counts when routing is comparable; flag self-tail or fusion differences.
  Do not combine `count --reduced` (check inputs) with dev or full timings.

**Gate:** reproduce the four original shapes or explain current differences.
One command per selected diagnostic is sufficient; no IDE or reporting UI.

### `CM01` — Separate observation, execution and root lifetimes

- `None` and `Debug` preserve statement stops and inspectable local homes.
  `Release` preserves fault, call, backtrace and cancellation origins and
  best-effort variable locations, not execution solely to preserve a watch.
  Keep source retention independent of optimization and debugger attachment.
  Exercise real [CLI defaults](../crates/kagari-cli/src/compact.rs#L68-L101),
  [export/prepare defaults](../crates/kagari/src/engine/source/exports.rs#L38-L51)
  and explicitly selected debug builds, not just a test-only emitter setting.
- Separate program demand from [debug availability](../crates/kagari-mir/src/verify/analysis.rs#L116-L160)
  at terminators **and** ordinary instructions. Derive Release variable ranges
  from surviving locations or constants; report unavailable rather than a stale
  reused slot. Do not emit watch-only retention for unavailable variables.
  Preserve shadowing, captures and Debug-only references across real awaits.
- Address [statement retention](../crates/kagari-mir/src/passes/dead.rs#L180-L199),
  [copy provenance](../crates/kagari-mir/src/passes/copies.rs#L206-L234),
  [CSE](../crates/kagari-mir/src/passes/cse.rs#L88-L124), [LICM](../crates/kagari-mir/src/passes/licm.rs#L201-L230),
  [CFG barriers](../crates/kagari-mir/src/passes/cfg.rs#L410-L415) and
  [physical watches](../crates/kagari-compiler/src/bytecode/compact_emit/debug.rs#L81-L122)
  consistently. `StoreLocal` has no SSA output and is an effect; removing
  `distinct_stop` alone cannot delete it. Leave general dead-local removal to
  promotion in CM03 rather than adding a temporary store eliminator.
- Running allocations currently pass [Scratch refs](../crates/kagari-runtime/src/vm/aggregate.rs#L273-L276)
  to [marking](../crates/kagari-runtime/src/heap.rs#L805-L819). Parked chains
  [distinguish program and watch demand](../crates/kagari-runtime/src/vm/parking.rs#L177-L197).
  Preserve these ownership rules. Measure scanned/retained references and
  parked bytes; do not assume MIR root masks already drive running collections.

**Gate:** compare Release and Debug values, traps and completed effects, including
shadowed watches across GC/await. Release may omit dead pure statements, never
required update evidence or actual program roots. Update the [debugger contract](spec/debugger.md)
when implementing the policy; do not merely move failing Release tests to Debug.

### `CM02` — Lower by context and select operands by definition

1. Introduce value, condition and discard contexts in source lowering. Branch
   directly for `if`, `while`, `&&`, `||`, `!`, pattern tests and match guards.
   Keep a value-producing join when a boolean is actually consumed. Evaluate
   operands once, left to right, including effects in guards and short circuits.
2. Use [`DiscardUnit`](../crates/kagari-mir/src/instruction.rs#L43-L55) for
   unused successful Unit results of calls/awaits. Eliminate unconsumed Unit
   joins and emit `ReturnUnit` without loading `()` on the return path. Keep
   `Diverges` distinct. A generic argument, `Some(())`, a used binding or an
   observable Debug value can still require materialization. See [completion](../crates/kagari-compiler/src/source/lower/completion.rs#L52-L64)
   and [result emission](../crates/kagari-compiler/src/bytecode/compact_emit/function/result.rs#L15-L46).
3. Canonicalize the six built-in integer comparisons using operand order and
   branch polarity **after** evaluation. For `a <= b`, branch to the false edge
   on `b < a`. Do not apply integer complement rules to NaN or overloaded
   comparisons. [Compact](../crates/kagari-bytecode/src/word.rs#L17-L25) has
   `JumpIfEqI32`, `JumpIfLtI32` and signed-i8 `JumpIfLtI32Imm`, not a family for
   every width. Use them where legal; retain typed fallback elsewhere. Do not
   narrow operands or rewrite boundary constants with overflowing `+1`.
4. Use [def/use information](../crates/kagari-compiler/src/bytecode/compact_emit/fusion.rs#L145-L179)
   and [literal facts](../crates/kagari-compiler/src/bytecode/compact_emit/fusion/literals.rs#L23-L96)
   at each consumer, even after sharing or hoisting. Select an encodable immediate
   even if another use needs a register; erase the producer only if all demands
   are satisfied. Retain order constraints for effectful multi-op patterns.

**Gate:** Sieve branches without `NumericBinary I32.Le` in its hot conditions;
Permute removes both unused Unit loads; Mandelbrot has no transient boolean
join for the loop guard. Check shared/nonadjacent literals, signed extremes,
NaN, short-circuit effects, used Unit and diverging paths. Inspect final code
as well as MIR. Do not require new wire operations for these cases.

### `CM03` — Promote locals without losing existing optimizations

#### A. Legality, memory facts and pruned SSA

- Build on [instruction effects](../crates/kagari-mir/src/instruction.rs#L280-L360)
  and [DCE roots](../crates/kagari-mir/src/passes/dead.rs#L372-L379). Answer
  separately whether an operation may be deleted, reused after a dominating
  successful evaluation, or speculated onto a new path. For example, a checked
  division cannot be moved above its guard; a second identical division may
  reuse its successful result. Preserve first traps, allocations with observable
  effects, update evidence, checked widths and floating-point bit semantics.
- Refine [memory forwarding](../crates/kagari-mir/src/passes/memory.rs#L75-L151)
  with struct field `(owner, slot)`, array element, cell, static and unknown
  locations. Consult the [verified field layout](../crates/kagari-mir/src/verify/operation.rs#L695-L720)
  rather than copying `mutable` into every `AggregateFieldRef`. In `swap`,
  `self.v[i] = x` changes array contents, not `self.v`; `alias.v = other` can
  change the field. Immutable bindings do not freeze their referents.
  Start within a block. Across blocks, require the same available value on
  **all** incoming paths, including backedges. Dominance alone misses alias
  writes on one arm. Conservatively kill relevant facts at unknown calls,
  callbacks, initializers and suspension. Keep [alias and trap oracles](../crates/kagari-mir/src/passes/memory/tests.rs#L154).
- Promote only eligible direct locals. Reuse [dominance](../crates/kagari-mir/src/function/dominance.rs)
  and [typed block parameters](../crates/kagari-mir/src/verify/ssa.rs#L146-L204);
  place parameters only at live joins, rename uses and eliminate trivial
  parameters. Preserve entry parameter/capture homes, exact carriers, definite
  initialization and uninhabited paths. Captured mutable storage remains a
  `Cell`; no invented default values. Preserve parallel edge semantics.

#### B. Keep loop analysis and selection working across promotion

- Before enabling promotion by default, migrate [rotation](../crates/kagari-mir/src/passes/rotation.rs#L28-L56)
  and [counted-loop selection](../crates/kagari-compiler/src/bytecode/compact_emit/fusion/loops.rs#L137-L237).
  Rotation used to exclude parameterized headers; fusion expected an adjacent
  `StoreLocal`. Both assumptions break for `header(i) → next = checked_add(i, step)
  → header(next)`. Share natural-loop headers, latches, members, exits and
  preheaders derived from dominance. Recognize induction from the backedge
  value. Fall back to ordinary control flow for unsupported or irreducible CFGs.
- Model `ForLoop` as a constrained update: the old/new counter must be able to
  share a home, the limit must be distinct and stable, and required edge copies
  must run on the correct edge. Preserve update overflow, commit-before-test,
  `!=` steps that can skip the limit, cancellation on taken backedges and both
  source origins. Keep [existing fused and unfused controls](../crates/kagari-compiler/src/bytecode/compact_emit/tests/branches.rs#L184-L309).

#### C. Bounded cleanup and analysis cost

- Run promotion once. Reuse the [SCCP worklist](../crates/kagari-mir/src/passes/constants.rs#L100-L242),
  [dominator-scoped scalar CSE](../crates/kagari-mir/src/passes/cse.rs#L40-L83)
  and constructor elision. Follow early simplification with forwarding, then
  bounded loop transforms, then copy/parameter cleanup, CFG simplification and
  DCE. Repeat cheap cleanup only on reported changes with a finite cap. Do not
  rerun every pass three times. Keep a function-wide growth cap for rotation;
  [collect backedges once](../crates/kagari-mir/src/passes/rotation.rs#L135-L166)
  rather than walking the whole CFG per candidate.
- Separate mandatory input/verification limits and cancellation from optional
  optimization effort. [`Work`](../crates/kagari-mir/src/passes.rs#L156-L183)
  exhaustion is an error; do not catch it and publish partial edits. Skip an
  optional transform **before** mutation if its bounded work cannot fit, or
  discard the candidate and use a complete reverified result. Never skip final
  verification or silently increase hard limits.
- [Point analysis](../crates/kagari-mir/src/verify/analysis.rs#L14-L91) budgets
  three dense bitsets per point: `points × ceil((temps + locals)/64) × 24`
  bytes before headers and scratch. At 10,000 points and 10,000 IDs this is
  about 36 MiB; at 20,000 each, 143 MiB, above the shared 64 MiB limit. These
  are estimates, not measured peaks. [Compaction](../crates/kagari-mir/src/passes/compaction.rs#L15-L26)
  deletes instructions and blocks, not all dead value IDs. Measure peak bytes,
  work and retained IDs on scaled straight-line and branch-heavy functions.
  Prefer dense live-ID remapping and block live-in/out plus reverse scans where
  justified. Preserve per-point facts required for suspension, tuple projection,
  diagnostics or verification; audit consumers before removing storage.

**Gate:** promoted loops retain eligible fusions, `swap` needs one field load,
no avoidable SSA aliases survive, and checked errors remain ordered. Cover a
one-arm alias write, loop-carried values, nested exits, captures and await.
Compare compile time, peak analysis bytes and accepted input scale against CM00.

### `CM04` — Lay out blocks and allocate typed registers

#### A. Separate block identity from physical order

- Own a single layout in `compact_emit`, mapping `BlockId` to emission position
  and back. Start with reverse postorder, keep loop traces contiguous, prefer
  common fallthrough and place cold exits later. Infer direction from
  [layout positions](../crates/kagari-compiler/src/bytecode/compact_emit/layout.rs#L17-L75), never numeric IDs.
  Source identities and verified MIR logical offsets are not physical addresses.
- Use that order consistently for fusion eligibility, [interval positions](../crates/kagari-compiler/src/bytecode/compact_emit/liveness.rs#L35-L108),
  edge copies, watches, polarity and assembly. Select operands first; resolve
  layout-dependent forms against actual positions. [Conditional jumps are
  forward-only](../crates/kagari-bytecode/src/verify/structure/ops.rs#L272-L305).
  Invert or use a legal transfer block when necessary. Never skip edge copies
  or remove the only cancellable backedge of a cycle.

**Gate:** List's successful traversal has at most 13 dispatches and one
unconditional transfer, itself the `JumpBack`. Exercise nontrivial joins,
multiple exits, switch targets and cancellation, not just that trace.

#### B. Unify eligible locations, retaining exact slot types

- Combine promoted locals and temporaries in one linear scan per bank, still
  keyed by **exact `SlotType`**. [Compact verification](../crates/kagari-bytecode/src/verify/structure.rs#L173-L218)
  fixes parameter prefixes and each slot's semantic type. Nonoverlapping `i32`
  and `f64` do not yet share a KBC slot. Measure a bank-only lower bound before
  considering a new type-state verifier or a second physical remap.
- Coalesce compatible values and block arguments only when live ranges allow.
  Keep the [parallel-copy cycle resolver](../crates/kagari-compiler/src/bytecode/compact_emit/slots.rs#L169-L229).
  Allow cheap literal rematerialization instead of extending a live range over
  calls or awaits. Track peak slots, frame bytes, scanned refs and [parked
  scalar prefixes](../crates/kagari-runtime/src/vm/parking.rs#L68-L93), not just moves.

**Gate:** compare absolute value/edge moves and frame sizes on List and Permute.
Retain required swaps, source snapshots, GC roots and suspension masks. Check
both same-type reuse and rejection of mistyped source-free programs.

#### C. Decide the call-window contract separately

[Staging](../crates/kagari-compiler/src/bytecode/compact_emit/function.rs#L852-L890)
places arguments after locals. [`MoveToOut*`](../crates/kagari-bytecode/src/verify/structure/ops.rs#L183-L203)
establishes an exact typed write consumed by [window dataflow](../crates/kagari-bytecode/src/verify/flow.rs#L78-L130).
This is not merely allocator affinity. For `foo(a + b)`, compare a verified final
producer writing directly to the outgoing area against calling from a contiguous
ordinary range. Measure against today's overlapping [frame handoff](../crates/kagari-runtime/src/vm/call.rs#L385-L420).

**Decision gate:** retain staging unless one model wins and has a complete
proof for `foo(a(), b(), c())`, nested calls, live-through values, aliasing,
closures, reentry, failed calls, clean windows at await/backedges and reference
retirement. Keep input evaluation once and left to right. Any change to KBC
admission, calling convention or other consumers requires an explicit bounded
migration decision before integration; do not weaken verification or ship both
protocols as speculative alternatives.

### `CM05` — Reduce work per interpreted instruction

Test each mechanism separately on the post-CM04 compiler. Do not change the
wire format for execution-only specialization. Use profiling symbols and
optimized machine code to verify actual checks, dispatches and addressing.

#### A. Dense execution PC

- Translate verified instruction starts and targets once per linked body into
  contiguous `ExecPc` positions. Keep the same coordinate in the interpreter,
  frames, ordinary calls/returns, effects, parking and resume. [Return advances
  the caller directly](../crates/kagari-runtime/src/vm/dispatch.rs#L505-L516);
  converting PCs on every return would move rather than remove work.
- Translate closure entry, switch destinations, self-tail sites and park facts
  at link time. Preserve the executing call/await location separately from its
  continuation semantics. Map word PCs only at actual consumers such as source
  origins, debugger ranges and [native projection boundaries](../crates/kagari-runtime/src/vm/jit/call.rs#L22-L38).
  Use the frame's selected body/lease across reload. Measure whether a retained
  full reverse map is needed. Include maps, padding and specialization tables
  in linked bytes, not just the [record size](../crates/kagari-bytecode/src/word/read.rs#L285-L294).

#### B. Frame-local register access

Compare today's [absolute bank indexing](../crates/kagari-runtime/src/vm/dispatch.rs#L100-L159)
with frame-local slices and a narrowly verified window. Establish capacity and
operand guarantees at admission/entry. Reacquire windows after frame changes,
Scratch growth, observation, host reentry, unwinding and park/restore. No live
borrow or cached pointer across invalidation. Verify bounds-check elimination,
spills and code size in assembly; do not assume slices are faster or introduce
unchecked access on the strength of static types alone.

#### C. Typed handlers and leaf operations

- [Float add/multiply already have direct keys](../crates/kagari-runtime/src/code/numeric.rs#L42-L75).
  Measure remaining indexed operations such as `f64` subtraction, division and
  comparisons. Specialize only justified hot forms at link time, preserving one
  numeric semantics owner and tested fallback for other forms.
- Distinguish pure, leaf, frame-transfer, managed and cold-error work when
  designing handlers, **not** via another runtime classification switch.
  [Effect dispatch](../crates/kagari-runtime/src/vm/dispatch/effects.rs#L18-L38)
  now accepts the fetched record after PC publication. List ran
  58.39M `GetEnumPayloadRef` operations. Investigate a direct leaf path with
  precise cold fault construction. Reuse positive bank/offset proofs without
  deleting dynamic variant, array bounds, object validity, aliasing, borrow or
  GC obligations. Publish state before allocation, reentry, suspension and
  observation; preserve the exact faulting operation on failure.

**Gate:** accept only measured wins without unexplained control regressions.
Check retained old frames, ordinary inner calls, cancellation, GC under reentry,
source-free execution and resumed awaits. Confirm that a denser loop did not
make calls, linking or memory use disproportionately more expensive.

### `CM06` — Integrated interpreter acceptance

- Compare pre-CM01 and post-CM05 on the [official 14-case AWFY suite](../benchmarks/suites/awfy/README.md#official-size-comparison)
  and focused `matched`/`micro` controls. Use live VM/Lua pairs for scoring;
  `java-int` is a reference. The engineering target is parity with Lua, not a
  guaranteed result. Report all cases, outliers, incomplete rounds and unscored
  comparisons. Do not score library or embedding workloads as AWFY.
- Report wall time, compatible dynamic counts and amortized time, compilation
  and link time, peak analysis memory, KBC/linked size and frame pressure. If a
  target is missed, diagnose the remaining dominant mechanism before adding
  another specialization. An observed reduction in instructions is not itself
  performance acceptance.
- Sample affected compiler, verifier, interpreter, debugger, GC, async, reload
  and existing native-projection contracts locally. Follow [repository checks](../AGENTS.md)
  at implementation checkpoints; full workspace tests and exhaustive backend,
  platform and safety matrices remain CI scope. Do not call an unrun gate passed.

Focused feedback examples (not a request to run every suite at every step):

```sh
uv run python scripts/bench.py run awfy --only sieve,mandelbrot,list,permute
uv run python scripts/bench.py count awfy --only sieve
uv run python scripts/bench.py run matched --only calls --interpreter-only
uv run python scripts/bench.py run awfy --full --engines vm,lua
```

### Integrated evaluation

**CM06 is not performance acceptance.** On the [recorded machine, build and inputs](performance-baseline.md#compiler-modernization-awfy-windows-2026-12-13),
the CPU-pinned development comparison took **16.0% less time** overall. The
separate official VM/Lua run scored **0.7181×**; only Storage, Richards and
Havlak were faster than Lua. No isolated CM02/CM04 timing snapshots or full-size
old/new ABBA were collected. Do not attribute the overall gain to one pass.

**CM00 diagnostics.** Freeze before editing with `uv run python scripts/bench.py
freeze --name cm00-a7ab9a22c --suite awfy`. In a debug-assertions build, set
`KAGARI_DEV_MIR` to an exact MIR function name. For example, `counted` on
`kg build crates/kagari-compiler/tests/fixtures/compact-branches.kgr` shows
[pass work and CFGs](../crates/kagari-mir/src/passes/diagnostics.rs) and
[emission counts](../crates/kagari-compiler/src/bytecode/compact_emit/assembly.rs#L135-L182):
6 instructions, 7 words, 1 branch, 1 immediate, 2 edge moves, no value or
argument moves and 4 scalars in Release output. Use `kg inspect` for operands.
The diagnostic code is absent from the workspace Release compiler.

**CM01.** Running GC still scans Scratch refs. In the [shadowed-watch test](../crates/kagari-runtime/src/vm/tests/async_execution/debug_shadowing.rs),
a temporary probe at the two real awaits measured the following. Each resumed
through forced GC to result 7. Payload counts initialized frame, reference and
scalar vector contents only, excluding capacity, root slab and traced objects.

| Policy | Locals at stops | Retained refs | Watch-only refs | Parked payload B |
| --- | ---: | ---: | ---: | ---: |
| None | 8 / 9 | 4 / 3 | 3 / 3 | 200 / 176 |
| Debug | 6 / 4 | 4 / 3 | 3 / 3 | 160 / 136 |
| Release | 3 / 2 | 1 / 0 | 0 / 0 | 72 / 48 |

**CM02–CM04.** [Condition lowering](../crates/kagari-compiler/src/source/lower/expr/control.rs)
keeps short-circuit effects without materializing a boolean just to branch.
The [pass order](../crates/kagari-mir/src/passes.rs#L124-L153) rotates closed
conditions before copies share their snapshots (growth cap 256 per function).
[Pruned promotion](../crates/kagari-mir/src/passes/promotion.rs#L18-L88)
keeps parameter and Cell homes, skips suspending functions and unreachable
CFGs, reuses eliminated load IDs and skips optional plans that exceed their
budget or widen verifier bitsets. Forwarding distinguishes concrete field
slots, elements and cells; unknown effects invalidate memory facts. More than
32 available facts or an unprocessed backedge yields no propagated snapshot.
The final dead-code mark also identifies aliases; no whole-pipeline fixed point.

Physical reverse postorder prefers true fallthrough, not profile-guided order.
[Typed linear scan](../crates/kagari-compiler/src/bytecode/compact_emit/slots/scan.rs)
shares eligible homes in Release. [Loop fusion](../crates/kagari-compiler/src/bytecode/compact_emit/fusion.rs#L261-L290)
commits only after allocation confirms a shared counter, distinct limit and
copy-free taken edge. **Keep `MoveToOut*`**: neither alternate protocol has
proved the CM04-C lifetime and verifier requirements. No speedup assumed.

Static Release disassembly, before → after; moves exclude outgoing staging.
Slot columns are refs/scalars, not dynamic scans. `swap` reads `v` once instead
of twice. List's successful traversal takes **9** dispatches instead of 18,
with one `JumpBack`. `tak`'s unchanged total still adds two scanned ref slots.

| Function | Instructions | Value + edge moves | Slots |
| --- | ---: | ---: | ---: |
| `is_shorter_than` | 24 → 15 | 6 → 2 | 10/1 → 7/1 |
| `tak` | 56 → 52 | 7 → 7 | 12/4 → 14/2 |
| `swap` | 10 → 6 | 2 → 0 | 3/5 → 2/4 |
| `permute` | 43 → 28 | 7 → 3 | 2/9 → 2/4 |
| `sieve` | 33 → 19 | 5 → 0 | — |
| `mandelbrot` | 98 → 73 | 25 → 18 | — |
| `advance` | 108 → 96 | 5 → 1 | — |

Full-size `count awfy --only sieve,mandelbrot,list,permute` is a separate
observed execution. Old counts are rounded. The last column divides full VM
time by observed events for scale only; observer-dependent self-tail routing
precludes treating this as handler latency or a before/after cost comparison.

| Case | Old events | New events | Remaining work | ns/event |
| --- | ---: | ---: | --- | ---: |
| Sieve | 399.5M | 294,204,009 | 50.211M `JumpIfLtI32`, no generic hot `Le` | 2.84 |
| Mandelbrot | 173.2M | 138,091,422 | 74.507M `NumericBinary`, no guard join | 2.21 |
| Permute | 328.0M | 218,416,013 | 47.557M outgoing moves, 18.740M direct calls; 37.476M unused Unit loads gone | 4.39 |
| List | 614.9M | 355,291,511 | 66.849M false branches, 62.634M variant tests, 58.391M payload and 57.339M field reads, 29.672M outgoing moves | 3.65 |

**CM05.** [Dense linked records](../crates/kagari-runtime/src/code/control.rs#L15-L146)
use an 8-byte rank/start index per 32 words only for mixed-width functions.
Switch targets are site-relative on wire and linked per use. The frame stays
24 B. List's 247 functions shrank from 1,366,099 to 1,312,181 KBC bytes.
Prepared records plus start index: `5748 × 12 = 68,976` B before versus
`3634 × 12 + 2504 = 46,112` B for 5,139 words now. This combines compiler
and linker changes and excludes headers, switch data and other side tables.

- **Reject frame slices.** In optimized dispatch assembly, checked absolute
  indexing → frame slices left 63 bounds panic sites, increased slice failure
  sites 3 → 25, stack space 600 → 616 B and instruction lines 4,328 → 4,607.
  These are static counts, not executed branches. No unchecked window added.
- Linked `f64` subtract, divide and greater-than use the shared evaluator.
  [Reference payload reads](../crates/kagari-runtime/src/vm/aggregate.rs#L316-L387)
  check the tag on the leaf path and delegate faults to the full handler.
  CPU 4, identical KBC, ABBA against the intermediate generic tag-check path:
  NBody −9.3%, Bounce −11.7%, List −13.0%, Sieve +0.8%, Json −0.9% time.
  This isolates tag handling, not the dense PC or numeric keys individually.

**Remaining costs and acceptance limits:**

- NBody dev time rose 4.5% in the suite. With CPU 4, two warmups, seven
  samples, 100 ms target and median of three runs per combination, old/new
  KBC took **49.326/46.769 ms on the old VM** and **52.694/50.066 ms on the
  new VM**. The compiler helped both VMs; the interpreter lost time on both
  streams. Profile the same KBC before blaming PC layout, numeric keys or
  field dispatch. Do not add another specialization on this evidence alone.
- `matched --only calls --interpreter-only`: VM 260.4 µs, Lua 205.3 µs.
  `micro --only result_chain,option_chain --kagari-only --runs 2`: 4,588.90
  and 4,211.95 µs respectively; checksums passed. Separate CPU 4 ABBA setup
  medians (four records per revision across both micros): source to artifact
  422.51 → 412.52 ms, prepare 67.87 → 68.00 ms, link **10.92 → 12.15 ms**.
  Recheck link cost separately; too few samples for a stable cold-start claim.
- With `KAGARI_DEV_MIR=scale`, build `scale(b: bool, x: i32) -> i32` starting
  at `var v = x`, repeating `v += 1;` or `if b { v += 1; } else { v += 2; }`,
  then returning `v`. At 128/512 repeats, retained point bitsets before → after
  passes were 86,688 → 22,008 / 1,231,200 → 309,000 B (linear, module work
  13,323 / 52,491) and 554,400 → 323,640 / 8,410,464 → 4,907,016 B (branches,
  work 95,166 / 379,710). All built, but growth is still near quadratic.
  These are not peak RSS, a prior-compiler comparison or a maximum-input proof.
- Local filtered tests covered MIR promotion, rotation, aliases and traps,
  lowering, typed layout, invalid Compact inputs, debugger stops, source-free
  execution, async GC and resume, calls, cancellation, reload, CLI/SDK and
  sampled native projections. Structure, formatting and workspace Clippy passed.
  Full workspace tests and exhaustive feature, backend and platform matrices
  remain CI-only. Peak analysis allocation and total linked memory remain unmeasured.

### Field dispatch follow-up

**CM06 follow-up against `2663762ad`.** The [paired measurements](performance-baseline.md#linked-field-dispatch-awfy-windows-2026-12-13)
show −10.47% time across 14 dev cases and −20.07% for full NBody on identical
KBC. Full live VM/Lua score: **0.7329×**, still below parity. This addresses a
measured cost, not a unique causal explanation of the previous NBody regression.

`uv run python scripts/bench.py count awfy --only nbody` observed 201,250,773
instructions: 84,250,231 `NumericBinary`, 73,000,159 field accesses and 9,250,037
`CallNative`. Unlike the original four controls, [NBody](../benchmarks/suites/awfy/micro/nbody.kgr#L118-L148)
uses array length and `sqrt` in the loop. Its total time is not a scalar-only
measurement. With `profile awfy --only nbody` use the profiling build, not
ordinary Release (98.84% unresolved). The symbolized control had 4,341 RIP
samples: 922 in `try_field` (21.2%) and 2,446 in `drive_until_boundary` (56.3%).
`llvm-objdump -d` at the PDB-verified function RVAs showed four dispatch call
sites to one out-of-line handler, which checked a site index, addressed a
24-byte record and decoded the field kind before checking the receiver.

Keep [direct field operands](architecture/runtime/scalar-execution.md) and
inline just the nonallocating field transfer. As with the OpenJDK 17 resolved
field mechanism above, the opcode already identifies the kind. Unlike HotSpot,
Kagari knows its split-bank layout when linking a verified body and never
patches live bytecode. The [wire selectors](../crates/kagari-bytecode/src/word/form.rs#L480-L515)
fit in 16 bits; no change to KBC or native ABI. The selected body owns its
packed extension across reload. Wrong variants, bounds and storage faults
still go through the precise effect path. On the candidate, the sampled
field arm compares the actual tag against the high half of the operand
inside dispatch. 3,234/4,482 samples now fall inside the loop **including**
field work, not 72% dispatch overhead. Release PE `.text` grew 1,568 bytes;
the profiling loop's stack reservation rose from 568 to 584 bytes.

Exploratory CPU 4 dev ABBA screens used the same settings as the paired run.
Keep the combined design, not a general policy of inlining more handlers:

- Packing alone with a generic decoder was slower in both orders. Against
  inlining alone, the combined version reduced NBody/Bounce/List time by
  4.2/5.0/5.4% respectively in one screen. Changes to unrelated scalar cases
  indicate layout sensitivity; do not attribute the entire gain to table reads.
- Also forcing `try_enum_tag` inline cost 3.1% across the eight-case screen
  (NBody, Bounce, List, Mandelbrot, Sieve, Permute, Towers, Json). Splitting
  observed/unobserved loops via a const parameter cost 0.06% on all 14 dev
  cases and added 13,312 executable bytes. Reject both.
- Routing array length through the scalar Native adapter and reusing the
  caller's body helped NBody by roughly 2–5%, but the eight-case aggregate
  slowed in both orders. Retain the original Native protocol. Next isolate
  call-window staging/retirement on call-heavy workloads, not a `sqrt` or
  array-specific opcode. No unchecked bank access or templates introduced.

Local tests covered mixed layouts, wrong-tag fault PC and no failed write,
GC, reload, field mutations, projected roots and selected cancellation paths.
`check awfy --engines jit --only nbody,list,richards` confirmed actual native
routes and oracles without scoring. The new width boundary test writes scalar
field 256 without changing field zero. A generated 257-field **constructor**
hit `Update { stage: "capture preoptimization evidence", error: LimitExceeded }`
while lowering, before runtime. Reproduce by constructing all `f0: 0` through
`f256: 256` in `main` and calling `update` in the [width test](../crates/kagari-runtime/src/vm/tests/aggregates.rs#L145-L172).
The runtime test instead supplies the same rooted layout. Compiler update
evidence scaling remains open under CM03-C; no limits were relaxed. Structure,
format, workspace Clippy and diff checks passed. Exhaustive matrices remain CI-only.

## 4. Explicit deferrals

| Deferred work | Reopen only when |
| --- | --- |
| MIR inlining, escape analysis and broad scalar replacement | Call selection, allocation observability and measured escaping objects justify it. Private visibility alone does not freeze a callee. |
| Range proofs and bounds/overflow check elimination | Loop facts and guarded range proofs preserve trap order, checked updates and every legal edge. |
| Bank-only heterogeneous slots, full memory SSA or precise running GC maps | Measured slot pressure, alias misses or retained roots justify the new proof and storage costs. |
| Tiering, PICs, native ABI changes and reload-safe native inlining | A separately activated native plan owns them. This plan preserves existing verified projection only. |
| Persistent compiler daemon and function-level incremental compilation | Separate edit/check latency evidence and invalidation ownership exist. |
| Template dispatch, physical register caching, runtime rewriting or new instruction pairs | Reassess [after CM06](#post-cm06-hotspot-interpreter-research) against the portable interpreter, not the original baseline. |

### Post-CM06 HotSpot interpreter research

**Deferred, not an acceptance gate or a new phase.** Once CM06 is complete,
use its profiles to decide whether a separate study is warranted. If this plan
is retired, carry only the remaining questions into the runtime review.

On the local x86-64 Zulu OpenJDK 17.0.7+7, `java -Xint -XX:+PrintFlagsFinal -version`
reported `UseCompiler=false`, `UseInterpreter=true`, `ProfileInterpreter=false`,
`RewriteBytecodes=true` and `RewriteFrequentPairs=true`. `-Xint` disables method
compilation, not interpreter specialization. Enabled flags do not establish
which pairs ran or how much time they saved. Separate four mechanisms:

1. **Template interpreter.** HotSpot [generates shared machine-code handlers and dispatch sequences](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/interpreter/templateInterpreterGenerator.cpp#L293-L390)
   at VM startup, not a native copy of each user method. If dispatch remains
   dominant, compare a small handler set against optimized Rust on identical
   instruction streams. Inspect branch sites, spills and instruction footprint;
   include startup cost and platform maintenance before considering adoption.
2. **Top-of-stack caching.** [Typed entry points](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/interpreter/templateInterpreterGenerator.cpp#L334-L354)
   let [integer arithmetic](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateTable_x86.cpp#L1339-L1349)
   consume and leave a value in a CPU register. Kagari has no implicit stack
   top. First measure adjacent producer/consumer reuse and actual bank traffic.
   Try one scalar result only if the saved loads outweigh spills and state
   transitions. Publish required values before observation, faults, calls or
   suspension; a cached reference would also need an explicit GC root contract.
3. **Quickening.** HotSpot can [patch a resolved integer field read](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateTable_x86.cpp#L2866)
   to a typed handler. Prefer `CM05` link-time selection for known facts. Only
   study runtime specialization for measured, repeatedly resolved facts unknown
   at link time. Identify the owning linked body, layout validity and reload
   invalidation first; do not patch portable KBC or freeze ordinary call targets.
4. **Frequent pairs.** HotSpot can combine [two local loads](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateTable_x86.cpp#L614-L671)
   or [receiver load plus field access](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateTable_x86.cpp#L904-L960).
   Count *remaining* dynamic pairs after redundant work is removed. Try one
   link-time fusion before runtime rewriting. Exclude interior entry points and
   preserve precise faults, observation, cancellation and resume boundaries.
   Compare actual dispatches, elapsed time and code size, not opcode count alone.

Use Sieve and Mandelbrot for scalar chains, List and Permute for field access
and calls, plus an unaffected control. Vary one mechanism at a time. Retain the
portable design if gains are noisy, workload-specific or outweighed by complexity.
