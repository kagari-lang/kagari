# Explicitly typed collection literals

**Active implementation.** The [construction rules](spec/collection-access.md#construction)
and [syntax](spec/syntax.md) describe the four forms. The inference witnesses
and the end-to-end implementation share the first buildable checkpoint.
Each phase gets an independent review before acceptance.
This feature is independent of NA, VL, W, [Iterator Route B](native-execution-architecture-design.md#na05-c-concrete-iterator-types-through-adapters)
and the resource policy rollout. Keep official performance workloads unchanged.

## Recommended decision

**Keep the first implementation small.** Use the [four base protocols](#base-core-contracts)
and ordinary checked calls. Every element list uses ordered insertion,
including `Vec::[1, 2, 3]`. Repeat has its own factory. Keep
`Vec::from(array)` as the explicit route for an existing array.

Do not add a public `LiteralData<T>`, implicit caller state or a privileged
Buffer constructor. Defer the fifth protocol and packed KBC data. The
[measurements](#evidence-from-existing-kagari-programs) show compiler
pressure on large inputs. They do not establish that a second copy is a
runtime bottleneck. [The ownership review](#bulk-construction) explains
what a safe single copy would require.

```text
val array = [1, 2, 3];
val numbers: Vec<i64> = Vec::[1, 2, 3];
val empty = HashMap<String, i32>::[];
val teams = HashMap::["red": Vec::[1, 2], "blue": Vec::[3]];
val ids = HashSet::[1, 1, 2];
val queue = VecDeque::[first(), second(),];
val shared = Vec::[make_cell(); count()];
val distinct = Vec::from_fn(count(), |i| make_cell());
```

### Syntax and scope

Recognize `path` plus optional type arguments followed by `::[` in expression
position. After parsing the first expression, a comma or closing bracket
selects elements, a colon selects entries and a semicolon selects repeat.
Empty brackets form a fourth case. Allow a trailing comma only on nonempty
element and entry lists.
Reject mixed forms, missing operands and extra repeat operands at the
offending separator. Recover at the next sibling or closing bracket.

Accept module-qualified paths, nested type arguments, aliases under the
[existing alias rules](spec/syntax.md), and `Self` or a type parameter with
the required static evidence. A generic alias still needs explicit arguments.
Keep `Vec::[1][0]` as construction followed by indexing. Reject `make()::[1]`.
Arrays keep their fixed-length meaning even in a collection context. No
implicit choice of implementation for a collection interface, spreads,
comprehensions or constant pooling of mutable results.

### Base Core contracts

Use public static-dispatch protocols in [core::ops](../library/core/core/ops.kgr).
Std supplies ordinary Script implementations. Use the following signatures.

| Form | Protocol and associated outputs | Required method | Initial Std mapping |
| --- | --- | --- | --- |
| `C::[]` | `CollectionLiteral` | `begin_literal(hint: u64) -> Self` | All four use `with_capacity(hint)` |
| Ordinary `C::[x, y]` | `FromElements: CollectionLiteral`, `Element` | `append(self, item: Self::Element)` | Vec push, VecDeque push_back, HashSet insert |
| `C::[k: v]` | `FromEntries: CollectionLiteral`, `Key`, `Value` | `put(self, key: Self::Key, value: Self::Value)` | HashMap insert |
| `C::[x; n]` | `FromRepeat: FromElements`, inherited `Element` | `from_repeat(value: Self::Element, count: u64) -> Self` | Vec only |

- One constructor resolves `Dual::[]` even when both list forms work.
  It returns fresh, empty storage. Its hint counts written items or pairs
  before duplicate handling, including zero for empty. Custom code may
  ignore it. The stronger [Std capacity guarantee](spec/collection-access.md#concrete-std-surface)
  stays on the existing inherent methods. [Default](../library/core/core/default.kgr)
  can produce a nonempty value. [FromIterator](spec/collection-access.md#construction)
  can stop consuming a source early. Neither supplies this contract.
- Associated outputs give each receiver one input shape per form. Generic
  trait inputs would admit multiple disjoint applications on one receiver.
  `Element` avoids competing with `Iterable::Item` in generic code. Repeat
  inherits that output from its [declaring parent](spec/traits.md#trait-inheritance-and-upcasting).
  This excludes repeat-only types and avoids a second element definition.
  Sets gain no implicit repeat operation.
- `append` and `put` mutate the same receiver and return unit. Keep static
  factories off the [dynamic collection interfaces](spec/traits.md#interface-compatibility-rules).
  Static members would make them unusable as interface values.
- Use canonical [language roles](../crates/kagari-types/src/language/role.rs)
  and checked declaration shapes. Imports, lookalike traits and inherent
  methods cannot redirect syntax. No prelude additions or collection-name
  dispatch. A Core-only package can implement both shapes on its own type.

## Observable behavior

For `HashMap::[k1(): v1(), k2(): v2()]`, the required order is

```text
begin_literal(2) → k1() → v1() → put → k2() → v2() → put → result
```

Ordinary element lists likewise alternate evaluation and insertion. A failed
constructor prevents even the first operand. A failed insertion skips the
next operand. [HashMap::from_entries](../library/std/std/collections/hash/map.kgr)
receives an already evaluated array and starts with `new()`. Capacity,
allocation failure timing and completed effects can differ. Keep these
APIs independent. Avoid automatic rewrites between them.

Keep sequence order, the first equivalent set member and the original map
key with the last value. Never pre-deduplicate. Preserve [probe guards and key
stability](spec/collection-access.md#stored-key-protocols-across-reload).
Hash and equality callbacks may have effects. The table owns probe counts
and comparison order. Discard existing insertion results after the call.
[Replacement](../library/std/std/collections/hash.kgr) constructs the previous
value before committing the write, even when its caller ignores the result.

For `dst = Log::[a(), b()?, c()]`, a propagated error from `b` skips `c`
and prevents the final assignment to `dst`. An alias published by the
constructor can still observe the first insertion. Preserve completed
effects across return, propagation, traps and cancellation. Freshness is a
library obligation. It gives the compiler no proof of purity or exclusive
access. Follow [ordinary cleanup and commit rules](spec/execution.md#common-executable-contract).

Repeat evaluates the value and then the `u64` count once, even at zero,
then calls only `from_repeat` once. Each evaluation produces a fresh
collection. As with [array repeat](spec/value-semantics.md#repeat-arrays-and-bulk-replacement),
slots share referenced objects, including inside enums and tuples.
[Vec::from_fn](../library/std/std/collections/sequence/vec.kgr) already
supports a separate call per index and skips its callback at zero.
Use checked storage and a cancellable fill loop in the Vec implementation.
Never expand the count into source-sized code or synthesize a callback.

## Bulk construction

**Decision.** Defer both direct-copy designs. The smallest
useful experiment is a checked copy inside [Vec::from](../library/std/std/collections/sequence/vec.kgr).
That experiment needs neither a new literal protocol nor a KBC change.

### Where the bytes live

For `Vec::[12, 57, 38]`, the base design reserves three slots and appends
three values. It creates no temporary array. In the separate expression
`Vec::from([12, 57, 38])`, the fixed array is an ordinary argument. The
current factory allocates a private Buffer and calls `write` for each item.

The [current constant format](spec/bytecode/records.md#4-program-and-module-records)
has individual scalars and UTF-8 strings. Integers can also be immediate
operands. The [linked constants](../crates/kagari-runtime/src/code/constants.rs)
do not contain an ordered, contiguous array of these values. For example,
the source `[7, 2, 7]` needs three positions even if both sevens name one
pool entry. [MakeArrayScalar](spec/bytecode/instructions.md#arrays-and-strings)
consumes staged values. Both direct-copy designs first need an independent
[packed data decision](#compact-data-proposal).

| Approach for 10,000 i32 values | Live element storage during construction | Decision |
| --- | --- | --- |
| Preallocated Vec with ordered insertion | One 40,000-byte Buffer, 10,000 logical appends | First implementation. Preserves ordinary effects. |
| Explicit array to private Buffer | Two 40,000-byte payloads while both are live | First candidate for a bounded bulk copy. Keeps independent slots. |
| Public image-backed `LiteralData<i32>` | One 40,000-byte Buffer plus a live data handle | Decline. A retained handle needs an owner beyond the caller. |
| Eliminate a proven temporary internally | One 40,000-byte Buffer filled from ordered image data | Defer. Requires proof across the complete allocation and copy path. |

These are payload estimates for exact capacity. They exclude image data,
headers, roots and temporary execution storage. Each evaluation still
needs a fresh mutable result. Sharing the input never authorizes sharing
the output.

### Why a public view is expensive

A custom factory could store `LiteralData<i32>` in a static and return.
After a reload the caller's old frame can retire while that static remains
readable. Read-only access does nothing to keep its bytes alive. A public
view must either keep the exact data alive until the last reference dies,
copy it, or prevent escapes through fields, closures, Futures and calls.
Even [string literals](architecture/runtime/reload.md#exact-old-bodies-current-ordinary-calls)
use table leases, heap attachment and [retirement accounting](spec/execution.md).
Adding another such contract solely for construction is too much machinery.

### Can Std initialize its private Buffer directly?

Yes in principle. The simplest safe model keeps the ordinary array call
as the reference behavior and removes a temporary only inside a proven
fixed implementation. No handle crosses the Script boundary.

```text
Reference     ordered image data → fresh [i32] → private Buffer → Vec
If proven     ordered image data ───────────────→ private Buffer → Vec
```

The copy itself is local. The [heap initializer](../crates/kagari-runtime/src/heap/storage/arrays.rs)
has exclusive access to a fresh allocation before publication. A future
packed initializer could copy verified, layout-compatible i32 bytes there.
The current [array copy](../crates/kagari-runtime/src/heap/arrays.rs) takes
two live heap objects. Image bytes cannot stand in for a GC slot.

The difficult part is proving the destination is private and the input
has no independent observer.

- `Vec::with_capacity(n)` returns an empty Vec. The caller cannot write
  its private buffer or commit its length under [I6](spec/bytecode/instructions.md#objects-and-cells).
  A public `from_buffer(b)` or callback receiving the destination would let
  an alias call [write or release](../library/core/alloc/buffer.kgr) behind
  the guard and cursor revision. An ordinary bytecode producer could call
  that entry too. A caller's pool ordinal, PC or helper name grants no
  authority under [B1 and B2](spec/bytecode.md#linking).
- With `val a = [1, 2]; val v = Vec::from(a); a[0] = 9;`, `v[0]` must
  remain 1. The same holds for aliases hidden in callbacks. The optimizer
  must see the complete consumer, exclude retention, mutation and other
  observations of the temporary, and keep the Std field writes in Std.
  [OpenJDK 21 collection factories](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/java.base/share/classes/java/util/ImmutableCollections.java#L164-L208)
  likewise restrict array reuse to inputs with no retained caller aliases.
  Kagari cannot grant that guarantee to arbitrary supplied bytecode.

If measurements justify reopening this, consider **only a local optimization
after complete call expansion**. Require the [fixed Std and Alloc implementations](spec/module-activation.md#reload-scope)
and all transitive assumptions to be established by the installation.
Match a fresh packed i32 array whose only uses are a known length and
one checked copy to fresh storage. Reject unknown uses, debug exposure,
reentry, suspension or intervening effects that defeat the proof. Use
the retained caller's image, verify the exact type, byte extent and byte
order, and finish initialization before exposing the result. Preserve
access checks, required call polls, fault attribution, roots and completed
effects. Fall back before any effect if the proof fails. Never replay
construction after an allocation or call failure.

[Heap accounting](spec/runtime.md#machine-and-resource-boundaries) charges
actual storage. Eliminating an allocation can change GC timing and the
minimum quota. Every remaining allocation still needs admission. The
[current native escape analysis](../crates/kagari-codegen/src/compact/graph/escape.rs)
does not establish array-to-Buffer ownership transfer. The interpreter
also lacks that [native working graph](architecture.md). Do not build a
second analysis, a hidden argument convention or a special VM entry for
this one case. If the existing optimization machinery cannot prove it
locally, keep the copy.

### Smallest experiment if runtime cost warrants it

First profile explicit `Vec::from([…])` and preallocated pushes on equal
inputs. If the per-item `Buffer.write` calls matter, prototype a checked
array-to-Buffer copy for exact i32 storage within the existing
[Alloc binding boundary](spec/standard-declarations.md#language-owned-contracts).
Keep the array rooted across allocation, reacquire storage after GC,
check lengths and layouts, and retain independent mutable slots. Use
[existing cancellation rules](spec/execution.md#opt-in-execution-cancellation)
for a bounded native copy. Preserve the existing path for other layouts,
including managed references and Host checks. Do not expose an incomplete
generic operation.

Only if this helps actual workloads reconsider the optional fifth
protocol `FromLiteralArray: FromElements` with a single static method
`from_literal_array(values: [Self::Element]) -> Self`. Its argument is
a complete, fresh GC array that a custom factory may retain. For a pilot,
limit selection to whole nonempty direct i32 literal lists on explicitly
participating targets. Mixed lists keep ordered insertion. Sema would
select the factory once after ordinary inference, using declared evidence
for generic receivers. No change of observable method by size, folding,
specialization or tier. A failure must never retry via append. This
would change which calls run, so requires a separate language decision.

Keep Map and Set on the existing [guarded probe and commit path](../library/std/std/collections/hash.kgr).
They still need current user Hash and Eq calls, duplicate handling and
failure ordering. A scalar copy cannot replace those operations.

## Large literals

The base design leaves one insertion site per explicit item. A public
builder would still need a write per input and add a finish call. Large
inputs remain a separate compiler issue.

### Evidence from existing Kagari programs

These are **proxies** at `08d26683d`. The proposed syntax and packed
path do not exist yet. Generate one `main` with `i32` keys `i` from zero
through `N - 1` and values `v(i) = (7919 * i + 19) % 10007`. Emit decimal
literals for each explicit input. Preallocate `N` for push and insert.
The loop controls compute the same values at runtime. Every program checks
length and every `get` against the formula in a final loop. Counts include
these checks. The loop controls carry a formula, so their small size does
not predict the cost of storing arbitrary data.

| Existing construction | N | Instructions in main | Encoded 32-bit words in main |
| --- | ---: | ---: | ---: |
| Vec push per value | 10,000 | 40,029 | 50,042 |
| Vec from an explicit array | 10,000 | 20,030 | 39,807 |
| Vec push in a loop | 10,000 | 43 | 58 |
| HashMap insert per pair | 4,096 | 22,931 | 42,849 |
| HashMap from_entries with explicit pairs | 4,096 | 18,836 | 38,741 |
| HashMap insert in a loop | 10,000 | 43 | 57 |
| HashMap insert per pair or from_entries | 10,000 | Both failed MIR verification | No KBC |

Both failing inputs hit the per-function [retained analysis budget](../crates/kagari-mir/src/verify/analysis.rs)
of 64 MiB. This budget accounts for retained analysis payload per function.
Wrapping insert in a unit-returning function also failed.
At the same size, individual inserts with `v(i) = i` or `((7919 * i + 19) % 10007) + 10000`
instead of the original values compiled and ran. The latter separates all
values from the key range. The former keeps reuse local.

With `KAGARI_DEV_MIR=main`, the original insert case passed initial
verification and failed rechecking after optimization. [Scalar CSE](../crates/kagari-mir/src/passes/cse.rs)
can reuse the first constant across distant calls, enlarging the
[live sets saved at each point](../crates/kagari-mir/src/analysis.rs).
This is a hypothesis to isolate with a pass comparison. With `KAGARI_OBSERVE`
set to a fresh trace path, the pair array fails before the optimization
stage. Array creation requires every pair to be live together.
Do not infer a single cause or raise the guard. Keep any general CSE fix
with the MIR optimizer and test noncollection code too.

Reproduce with `cargo build --locked -p kagari-cli --bin kgc --bin kg`,
then `kgc probe.kgr --single-file --profile release --std collections`,
`kg inspect probe.kbc --list-functions` and `kg run probe.kbc`.
Windows x64, i9-12900K, 64 GiB, rustc 1.100.1, workspace dev CLI, default
features and parallelism, no standalone incremental cache, OS cache
uncontrolled. All emitted samples above ran successfully in the interpreter.
These are code shape and admission observations. No runtime speedup,
compiler timing, peak memory, JIT or AOT result is inferred.

### What transfers from mature implementations

| Source | Mechanism and boundary for Kagari |
| --- | --- |
| [Go 1.24 maplit](https://github.com/golang/go/blob/go1.24.0/src/cmd/compile/internal/walk/complit.go#L390-L459) | Above 25 remaining static entries, emit read-only key and value arrays and a loop of map assignments. Adopt the data layout idea. Keep source order across dynamic items and measure our own crossover. |
| [CPython 3.13.16 list construction](https://github.com/python/cpython/blob/v3.13.16/Python/compile.c#L4144-L4225) | A constant list of more than two items can extend a fresh list from a constant tuple. Large dynamic lists use individual appends to bound stack depth. Share immutable inputs only. |
| [Lua 5.4.9 parser](https://www.lua.org/source/5.4/lparser.c.html#closelistfield) and [SETLIST](https://www.lua.org/source/5.4/lvm.c.html#luaV_execute) | Flush pending array fields in bounded groups into VM-owned tables. Kagari must finish a potentially observable insertion before evaluating the next item. |
| [Roslyn 17.12 collection expressions](https://github.com/dotnet/roslyn/blob/Visual-Studio-2022-Version-17.12/src/Compilers/CSharp/Portable/Lowering/LocalRewriter/LocalRewriter_CollectionExpression.cs) and [array initializers](https://github.com/dotnet/roslyn/blob/Visual-Studio-2022-Version-17.12/src/Compilers/CSharp/Portable/CodeGen/EmitArrayInitializer.cs) | Eligible known-length List construction uses SetCount and span writes. Array constants can use a data block. Direct stores alone still leave per-item code. A replaceable Script method carries stronger obligations. |
| [Rust 1.85 vec!](https://github.com/rust-lang/rust/blob/1.85.0/library/alloc/src/macros.rs#L21-L55) and [into_vec](https://github.com/rust-lang/rust/blob/1.85.0/library/alloc/src/slice.rs#L89-L97) | A boxed array can transfer exclusive ownership of its allocation. Kagari arrays have shared identity and a separate [Buffer contract](../library/core/alloc/buffer.kgr). |
| [Swift 6.0.3 ObjectOutliner](https://github.com/swiftlang/swift/blob/swift-6.0.3-RELEASE/SwiftCompilerSources/Sources/Optimizer/FunctionPasses/ObjectOutliner.swift#L13-L91) | Proven constant array storage can move into a global initializer. Kagari mutable collections lack Swift's copy-on-write isolation. |
| [OpenJDK 21 javac, visitNewArray](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/jdk.compiler/share/classes/com/sun/tools/javac/jvm/Gen.java) | Indexed stores still generate instructions per explicit element. Removing method calls alone leaves code growth. |

A local CPython 3.13.16 control illustrates the distinction between code
and data. Compile two comma-joined lists without spaces using
`compile(expr, "<literal>", "eval")` on Windows x64. For the integers
0 through 9,999, `len(code.co_code)` was 10 bytes with one LIST_EXTEND,
while `len(marshal.dumps(code))` was 50,107 bytes. For 10,000 occurrences
of the variable `x` the same sizes were 40,006 and 195,715 bytes with
10,000 LIST_APPEND operations. Both had stack depth two. These sizes
illustrate the representation choice within one interpreter.

### Compact data proposal

**Deferred.** Treat code size separately from eliminating a heap copy.
If compiler measurements justify ordered data, collect checked constants
before expanding one MIR temporary per item. A fixed-array constructor
could materialize a typed column. Ordinary inserts would instead need an
indexed read in a loop, with two equal-length columns for Map entries.
This retains every logical call. Preserve order across dynamic operands,
back-edge cancellation and [per-item origins](spec/bytecode.md#executable-origins-and-final-pcs).
A shared call PC alone cannot identify a faulting row.

Before any encoding change, specify the exact element type, byte order,
framing, checked extent, addressing, relocation and failure rules in the
[Compact specification](spec/bytecode.md) with examples. Derive counts
from validated data. Never encode heap pointers or private collection
layout. Require source-free producers, rewriting, split-package, malformed
and boundary controls, plus interpreter, JIT and AOT coverage. No format
or ABI identifier change is proposed.

## Implementation and acceptance

**CL01 and CL02 checkpoint.** The four signatures are frozen. The inference
witnesses use the real parser and canonical declarations. Both phases share
a build boundary because the expression inventory, checked facts, compiler
and bundled libraries must agree. Neither the portable instruction set nor
the runtime ABI changed. The first batch hit a stale standard binding map
while images were being generated. The completed generation, image check
and repeated compiler tests resolved that mismatch.

Independent reviews of CL01 checked canonical roles, inheritance, bounds,
aliases, generic receivers, unreachable inputs and interface coercions.
The checker reuses ordinary argument diagnostics. An input inferred from
a sibling cannot introduce an implicit interface conversion. A skipped
repeat follows ordinary argument completion. A list still requires a
receiver before its first operand.

CL02 cross-review found and corrected a fingerprint tag collision with
return and missing admission visits for protocol declarations. Separators
stay in the AST. The compiler derives insert ranges from the first and last
operand of each item. No extra per-item source records are required.
Constant initializers continue to reject Script calls. The source role
tests, parser and recovery, grammar inventory, HIR fingerprint tests and
focused MIR and source-free checks exercise distinct boundaries. Full
workspace and platform tests remain with CI. CL03 owns integration and
measurements below.

### 1. Validate inference before committing to the API

Start with a focused Sema prototype using provisional Core declarations,
a custom generic receiver and the proposed Std signatures. Exercise both
concrete targets and `C::[x]` under `C: FromElements` with `x: C::Element`.
Use the [iteration checker](../crates/kagari-sema/src/typeck/body/iteration.rs)
as the model. Combine explicit arguments and matching expected result
constraints first. During solving, a [unique matching impl header](../crates/kagari-sema/src/aggregates/relationships.rs)
can expose `Element = ?T` on `Vec<?T>` before bounds are known. For repeat,
read that output from `FromElements`. Pass known constraints into operands
and nested literals before numeric defaulting. Respect [supplied interface
targets](spec/traits.md#accepted-interface-conversion-context).
A header hint supplies no call evidence. Prove each required application,
parent and bound on the final receiver in the ordinary selection pass.
Record selected methods and substitutions once per literal for lowering.

| Inference witness | Required result |
| --- | --- |
| `teams` above, also checked against a declared return type with `i64` elements | Infer `HashMap<String, Vec<i32>>` alone and propagate the wider expectation when supplied. |
| `val xs: Vec<Option<Cell>> = Vec::[None; n];` | Infer the inherited element type and check the count as `u64`. |
| `Vec::[]` without context, or `Bag::[1]` where `Bag<T>` always takes `i32` | Ask for a target argument. No inverse projection solving or guessing from impl order. |
| Wrong entry value, missing key bounds, ambiguous selection | Point to the offending operand or target. A provisional match cannot bypass Eq or Hash. |
| `Vec::[{ return 7; }, 1]` without context | The constructor runs first and needs a known target. The unreachable `1` cannot supply it. With `Vec<i32>`, construct, then return. |

Keep independent diagnostics in unreachable operands. A repeat count that
always exits prevents the factory call, following ordinary [argument
completion](spec/syntax.md). If the witnesses need a broader solver, revisit
the protocol sketch here before proceeding.

### 2. Integrate syntax, identities and checked calls

- Recognize the suffix before requiring a member name in the [expression
  parser](../crates/kagari-syntax/src/parser/grammar/expr.rs). Keep shared
  pattern parsing unchanged. Preserve exact separators in the AST. HIR retains the target, form and
  operand spans. Derive the span of each complete entry from its operands. Include target, type arguments, form and ordered
  children in [HIR fingerprints](../crates/kagari-hir/src/hir/nodes/storage/fingerprint.rs).
  Editing `Dual::[a, b]` to `Dual::[a: b]` must change the selected operation.
- Integrate canonical Core declarations, role inventory and [shared shape
  checks](../crates/kagari-types/src/language/requirements.rs) across source
  and supplied libraries. Coordinate Core and compiler updates for the four
  base roles. Test a dual-form type without Std, shadowing and malformed
  role declarations. Keep
  [executable admission](../crates/kagari-exec/src/declarations/schema.rs)
  independent of source analysis. Refresh affected library images together.
- Lower the ordered steps to ordinary MIR calls with the constructor attributed
  to the target and each insertion to its item or entry.
  [Array lowering](../crates/kagari-compiler/src/source/lower/expr/aggregates.rs)
  evaluates every element first and cannot implement this order. The baseline
  for ordinary insertion needs no source array, synthetic pair, iterator
  or Compact change. Root the receiver and any evaluated key across calls,
  allocation and suspension.
  Reuse existing guards, checked allocation and [Host placement and retention
  checks](spec/collection-access.md#host-storage-boundary).

### 3. Verify integration and cost

- Use a custom event log to check constructor failure, insertion failure,
  early propagation and observable partial state. Strengthen existing Std
  coverage for duplicate identity, reentry, zero repeats and shared references.
- Suspend at `LogMap::[k1: v1, make_key(): fetch().await]`. Force GC,
  replace the body of `put` compatibly, then resume. The old frame keeps
  its receiver, first entry and second key alive. The second insertion
  calls the [current body](spec/module-activation.md#live-installations-and-call-selection).
  Cancel a parked run separately and verify temporary root cleanup.
- Verify formatting round trips, highlighting, hover, hints, navigation,
  rename and diagnostics. Sample source and stripped execution, KBC
  dependencies, KAPP, actual JIT and existing AOT routes. Keep exhaustive
  matrices in CI. Update the owning language and library specs on delivery.
- Compare equal pure inputs against explicit insertion with equal capacity
  and separately against `Vec::from` and `HashMap::from_entries`. Inspect MIR
  and Compact with inlining off and on. Direct buffer writes and guarded
  pushes have different costs. Measure copies, calls, allocations, bytes,
  GC and execution time separately from compilation and verification.
  Include small nested inputs and a 10,000-element list. Record peak
  memory, KBC and native size. Check that generated code size stays
  independent of the runtime repeat count.
  Constants alone cannot justify bypassing replaceable calls or cancellation.

### Limits and stop conditions

- Keep the two 10,000-pair failures with MIR analysis. Isolate scalar
  constant reuse across distant calls with the same input and a controlled
  change to CSE. Compare live slots and retained bytes before and after
  optimization. Preserve the guard and check both failures independently.
  A Vec optimization cannot resolve them.
- For the [optional copy experiment](#smallest-experiment-if-runtime-cost-warrants-it),
  test singleton, typical and large inputs, caller aliases, GC pressure,
  heap exhaustion and cancellation. Compare peak live bytes, allocated
  bytes, copied bytes, call counts and runtime separately. Verify the
  original array and two results can each be mutated independently.
- Stop after the base design unless a measured cost warrants more work.
  Reopen direct initialization only if the temporary array itself remains
  a material cost and the local proof fits existing machinery. Require a
  negative control with a retained input, retained code across reload and
  matching observable results on the unfused path.
