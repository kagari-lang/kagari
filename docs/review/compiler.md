# Compiler checks from specialization to bytecode

Compare the same program before and after removing work. Trace which facts
survive each transformation and which checks belong to a new consumer.
The [compiler architecture](../architecture/compiler.md) describes the current path.

## Specialization demand

[Scheduling](../../crates/kagari-compiler/src/source/program/scheduler.rs)
feeds processed owners to discovery. Count cold setup, changed headers
and demand propagation separately. A catalog projection outside discovery can
still walk the entire project; replacing the queue would not remove that work.

**Instance planning.** Lower a generic caller with two calls at the
same closed type, a closure and a callable coercion. Count conversions in
[instance planning](../../crates/kagari-compiler/src/source/lower/instances.rs)
versus distinct bodies emitted. Compare a closed argument with an associated
result requiring substitution. Check whether the containing MIR instance
already supplies the exact parent, including enclosing applications and
capture origin. Equal printed types or identical closure text do not prove
this. Prefer passing the existing result to a second conversion cache.

**Recursive demand.** Feed a diamond and a recursive permutation
back to an existing key, then grow a tuple on each recursive edge. Only
the last must keep consuming the recursive growth budget. Change a trait
assumption or the supplier of a default; demand deduplication cannot prove
applicability. Retain cancellation, authored access, materialized placement
and earlier publication demands independently. See the [shared-body inputs](../review.md#shared-body-admission-follow-ups).

## MIR construction and source identity

[FunctionLowerer](../../crates/kagari-compiler/src/source/lower/state.rs)
computes the concrete argument, representation and encoding once per
authored parameter. Writing parameter and local metadata is not
a second type conversion. Keep the parameter binding span, captures and
failure order when changing this loop.

**Check the survivor, not just the lengths.** Emit two operations
under differently shadowed bindings. Delete the first and merge blocks;
compare the remaining instruction, trap span and lexical scope. A swap of
only the scopes preserves all vector lengths but changes the visible
binding. Keep append, removal and transfer coordinated at the block owner;
check cancellation before publishing edits and independently validate
editable input. This is a maintenance risk, not a reproduced bad binding.

**Edge payloads.** Count copied pairs in `jump_with_arguments`
for zero, one and several values. A singleton needs no sorting, but two
pattern alternatives can bind the same names in opposite orders. Preserve
canonical parameter order and simultaneous edge transfer. An effectful
Never call runs but supplies no continuation edge; neither discarded nor
materialized Unit has that meaning. Check both completion and effects.

## MIR analysis lifetimes

**Logical roots (C10, N3).** At a call followed by Await, make one reference an argument,
one live after resume and one visible only to Watch. Compare logical roots
from [point analysis](../../crates/kagari-mir/src/verify/analysis.rs) against
live slot types and call operands. Account separately for trace/API readers,
tuple-field facts used by emission and suspension requirements. Measure
retained bytes and query work before replacing a saved set with derivation.
Vary instruction count with fixed live width, then grow both; a dense
product need not imply quadratic growth at fixed width. Do not infer
physical roots or debugger visibility from that equality.

**Verification boundaries (C11).** [Input and final seals](../performance/scale/build-memory.md#input-verification-and-retained-slots)
have different subjects. Input traces precede release of point analyses;
the optimized queue does not retain all those analyses. Compare no passes,
an unchanged function and an edge rewrite, with trace on and off. Count
analysis builds, peak live rows and final ownership checks separately.
Preserve malformed-input rejection, first error and final verification.

**Graph reuse.** Count graph construction and dominator solves for [memory
forwarding](../../crates/kagari-mir/src/passes/memory.rs) followed by CSE.
Forwarding needs traversal order and ordered predecessors. Reusing adjacency
requires unchanged successors: selecting an enum arm can change them.
Include parallel edges with different arguments, an unreachable predecessor
and a backedge. Preserve pessimism on unprocessed paths and cancellable
compaction; eliminating a read must not remove the earlier write or trap.

## Aggregate and closure staging

**Field order.** In [struct emission](../../crates/kagari-compiler/src/bytecode/compact_emit/function.rs),
`make_struct` sorts fields and checks length and contiguous slots. Use
`Point { y: next(), x: next() }`: run `y` first, exactly once, then place
`x` before `y` in declaration order. Count the coverage pass separately
from sorting or scattering. Only the same verified layout can discharge
coverage. A malformed editable record with a duplicate slot must still fail
before emission, and an independently encoded wrong bank must fail admission.

**Capture signatures.** [Closure creation](../../crates/kagari-compiler/src/bytecode/compact_emit/function/closures.rs)
compares the suffix by slice. Measure construction of `signature(callee)`,
not an assumed suffix clone. Compare no captures, a mutable captured cell
and mixed scalar/reference captures. The public function type excludes the
prefix; the physical carriers and exact creating parent still include it.

**Physical layout.** Allocation can coalesce logical temporaries or change bank and
window coordinates. Recheck final staging, overlapping arguments, return
aliases and outgoing capacity after allocation. MIR type equality alone
cannot establish the physical assignment.

## Archive inspection and relocation

**Truncated directories.** A count admits forward references, not a reservation for every
advertised function. Compare a huge directory count and truncated first row
with many small valid entries. Check the failure layer, allocation requests
and cancellation in the [wire reader](../../crates/kagari-bytecode/src/wire/io.rs).

**Inspection overhead.** [Archive linking](../../crates/kagari-bytecode/src/wire/archive/link.rs)
constructs summary strings in `finish` while checking coverage. Count
formatted rows in execution versus disassembly. If material, defer only
formatting; reject missing or unused suppliers and unassigned pool records
on both routes. Preserve inspection output and transitive platform selection.

**Supplier maps.** Relocate one body under two supplier maps, then test an empty
map with a target that needs translation, a malformed suffix and an edit
after decode. [Relocation](../../crates/kagari-bytecode/src/wire/relocation.rs)
can stop before a complete instruction scan. Only an unchanged, completely
translated private stream could donate decoded operands to verification.
Compare walks, retained bytes, failure PC and error class. Shared operand
storage does not fix a relative branch destination or authorize a supplier.

## Verification work and storage

Replay the [four paired inputs](../performance/scale/verification.md#historical-admission-thresholds) through direct admission and
encoded delivery. [Step 08](../performance/scale/verification.md#control-flow-and-root-storage) owns the changed
outcomes, including the isolated old backward solver. Do not reinstate the
old forward, backward, expanded operand, park or Watch byte thresholds.

- **Flow analysis.** Compare a wide straight path, a final Await, diamonds and
  dense independent joins. Count live forward rows, predecessor storage,
  backward revisits and downstream VM root work through link and patch.
  A first rejection can mask a second allocation. A queue processing one
  word at a time does not by itself bound all retained words.
- **Switch tables.** Compare one repeated Switch layout with distinct layouts and
  one successor with many. Count retained operands separately from edges
  processed. Change one relative offset at one use; unrelated shared uses
  must still dispatch to their own targets.
- **Suspension.** Compare equal park sets with a changing word and independently
  dense sets. For Watch vary alias overlap, transitions to zero, interval
  stride and seeks. Count actual initialized slots and retained intervals,
  not stride alone. Optional diagnostic loss cannot remove mandatory resume
  roots or the return origin.
- **Group assignment.** Count decoded and flow clones in [group assignment](../../crates/kagari-bytecode/src/verify/groups/assign.rs)
  for all-external versus mixed placements. Delay copies only if no local
  consumer needs them. Distinct placements require their own bindings;
  cancellation and rollback must leave the previous product usable.

## Resource diagnostics and boundary inputs

**Packages.** [Package projections](../performance/scale/library-reuse.md) share
immutable alias tables. The [old environment pairs](../performance/scale/verification.md#package-and-uri-boundaries)
are growth controls, not present ceilings. Compare independent packages,
a shallow star and many aliases to one supplier on fresh and edited paths.
Count inserted edges and retained tables. Check missing endpoints, conflicting
defaults, cycles, explicit Host policy and cancellation independently.

**Capacity diagnostics (C12–14).** Use the [torture generators](../../fuzz/examples/torture/cases.rs)
with the release `kagari-syntax-fuzz` example `torture`, feature `verification`,
`--filter NAME --verbose` with the full case name. The [driver](../../fuzz/examples/torture/main.rs)
launches `--case NAME` in a child with a parent timeout. `PROBE` can
succeed on either compilation or rejection. Inspect the first failing
stage, resource and span; capture the full diagnostic if the report clips
it. `Capacity` requires the VM value, VM reload of the exported product
and a JIT entry on the source route. It does not establish independent
production or split delivery. See the [scale controls](../performance/scale.md#measurement-guides).
No proposed source quota follows.

| Vary one dimension | Distinction to preserve |
| --- | --- |
| `locals_4096` versus `locals_66000_overflow` | The former can pass Release (sum 8,386,560); 66,000 still exposed a MIR limit. Identify the limiting ID and diagnostic before blaming physical packing. |
| `long_jump_40k` with few user locals | Virtual temporary growth differs from simultaneously live physical slots. Compare the 120,000 result with independent single/split KBC; omit the companion as a rejection control. Measure eager definition apart from calls. |
| [Direct bank verification](../../crates/kagari-bytecode/src/verify/tests/control.rs) | Give `ReturnUnit` 65,534 i32 and 65,534 String slots plus one outgoing slot in each bank. Increase either outgoing count alone to two: require `Limit("compact slot bank")`. This checks neither wire delivery nor machine execution. |
| `struct_4097_fields_overflow`, `enum_4097_variants_overflow`, `tuple_4097_overflow` | Distinguish `private type records` for fields and variants from the tuple's less specific `definition reference limit exceeded`. Require resource-specific diagnostics, not any rejection. Compare `struct_4096_fields` and `tuple_256_arity`. |
| [Named signature](../../crates/kagari/src/engine/tests.rs) | 4,094 scalar parameters round-trip. At 4,095 or 4,094 with one array, check expanded type nodes, E0503 and the declaration excerpt; export has its own `SignatureLimit`. At 5,000 check the parameter diagnostic instead. |

[MIR public ABI validation](../../crates/kagari-mir/src/verify/layout.rs)
still maps non-cancellation failures from `abi_verify::validate` together.
Establish whether a reachable limit loses its identity there with a direct
input; the source parameter case no longer proves that. Vary repeated long
dictionary symbols and Host contract prefixes independently of file size.
Keep checked growth, recursion, convergence, stack and cancellation guards.

**URI clipping.** Compare ASCII and multibyte URIs at 4,096/4,097 bytes through
admission **and** [linked symbols](../../crates/kagari-runtime/src/code/symbols.rs),
full and patch. Only remove repeated clipping for proven admitted documents.
Optional manifest loss is not executable rejection.

## Deferred call rewrites

Three portable call rewrites remain **unenabled** and require independent
source-free verification, publication authority and runtime admission before
any future activation:

- **Sealed-foundation leaf inlining:** only authenticated immutable foundation
  helpers; neither `#[inline]`, size nor private visibility freezes a target
  across reload.
- **Local interface devirtualization:** eliding lookup from a verified
  `MakeInterface` still owes method admission, receiver checks and current
  implementation selection after reload.
- **Tier-0 primitive substitution:** requires an authenticated immutable
  provider and equivalent bounds, overflow, alias, trap and cancellation
  behavior at the original call site.
