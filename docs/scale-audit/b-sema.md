# B · Which trait work does the index avoid?

[Scale audit](README.md) · An order-dependent failure and a large flat bucket need different controls.

## Step 07 · Semantic checking

A known operation such as `x + y` used to discover every interface of
`x`, prove applicable declarations and construct every intrinsic protocol
view before asking which `Add` inputs could type `y`. Named constraints
now use the existing trait and receiver buckets. They retain inherited
and assumed interfaces, unresolved receivers and wildcard implementations.
An operator view already carries its validated output. Inference still
has to establish a unique shape and checked selection still proves
bounds. Tooling and unqualified names can require a full interface list.

[rustc 1.85 trait lookup](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_middle/src/ty/trait_def.rs#L89-L167)
combines blanket impls and a simplified receiver. Kagari also has flat
sets like 4,097 distinct `Marker<Tag>` impls on `i32`. Before the change
one unique lookup exhausted 4,096 checks. The same frozen catalog now
indexes first input heads with one additional 8-byte member reference
per parameterized implementation on x64 plus bucket ranges. A trait
without arguments needs no input bucket. A parameterized implementation
with an open first input still participates in wildcard lookup. Select the shorter candidate
list, merge wildcards in definition order, poll cancellation and check
visibility before filtering on the remaining head. A disjoint receiver
with the same tag costs no proof either. The [charging rule](../architecture/hir.md#trait-search-budget-and-replay)
still covers actual matches, unresolved heads, recursive proof and
replay. Deeply nested arguments sharing both heads remain unpruned.
No extra answer cache survives the catalog. Signature diagnostics group
reachable providers by conservative receiver head before comparing or
memoizing pairs. Earlier provider order and both original spans remain.

**Single observations.** Windows x64 i9-12900K, Rust 1.100.1 MSVC,
`be6d400a6` and the isolated Sema change, default Cargo parallelism,
locked dev CLI,
default providers. Fresh process per case, one check job, uncontrolled OS
cache, other builds possible. Set `KAGARI_OBSERVE` to a new path each time.
Use [scale04_inputs.generate](../../scripts/scale04_inputs.py) with
100000 and single, then check the game manifest offline. Both checked 5,296 functions in 309 logical
modules, 98,660 game lines, no diagnostics. Discarded a preexisting CLI
control with a different body count.

| Inclusive work | Baseline | Step 07 |
| --- | ---: | ---: |
| Implementation checks | 2,543,101 | 45,040 |
| Inference rows across nine scans | 2,205 | 213 |
| Inheritance visits | 69,227 | 17,903 |
| Provider visits | 37,698 | 37,698 |
| Provider pair probes / distinct misses | 47,541 / 165 | 0 / 0 |
| Function check wall sum, seconds | 8.73 | 2.42 |

Timing includes observation overhead. The change in work is the evidence.
In a separate non-incremental standalone input, give 128 inline modules
their own `Tag` and implement one shared marker, importing each module
as in the generator. Provider visits remained 37,260. Pair probes fell
from 1,071,156 to zero, removing 8,265 stored results including 137
from the providers alone. Same-head and wildcard conflicts still require
comparison.

For the [parent permutation](evidence.md#trait-assumptions), at 1,366
traits 5,778 initial assumptions led to 6,707 versus 8,072 attempts
and E0503 only in reverse order. Sorting and deduplicating the first
generation after charging original entries gave 6,355 attempts and
3,677 rounds in either order including providers. Both orders passed
at 1,365, 1,366, 2,000 and 2,048. Both still exhausted the budget at
2,049. A source test also verifies the inherited associated output.
An independent callback test isolates duplicate traversal at capacity,
a real cycle and a 4,097th distinct application.

### Authored implementation pairs

Before the catalog exists, [surface checking](../../crates/kagari-sema/src/typeck/check/trait_surface.rs)
needs conflicts against earlier accepted headers in the same file.
[LocalHeaders](../../crates/kagari-sema/src/aggregates/implementations/overlap/local.rs)
partitions those rows by trait and arity. It searches the smaller of
the receiver and first argument buckets, merging exact and open entries
in declaration order. Only closed receivers allow pruning on the first
argument. A generic receiver can exhaust the comparison budget before
reaching the argument. An invalid combined shape stays open on both
axes and conflicts conservatively at equal arity. The [matcher](../../crates/kagari-types/src/ty/matching.rs)
validates the immutable shape once for this index and creates fresh
binder state for each surviving pair. Cancellation interrupts shape
validation and candidate walks. Dropping the file-local index leaves
provider comparison and independent external admission unchanged.

Use the [worker control setup](e-parallel.md#prepared-files-and-function-distribution)
and check a standalone file with one local `pub trait Marker<T> {}`,
N empty public structs `TagI`, one `impl Marker<TagI> for i32 {}` per
struct and a main returning 1. Instrument the former same-trait matcher
entry and compare with `sema.local_overlap`. All checks succeeded.

| N | Earlier local comparisons | Indexed local comparisons |
| ---: | ---: | ---: |
| 16 | 4,306 | 190 |
| 64 | 6,202 | 190 |
| 256 | 36,826 | 190 |
| 4,097 | 8,394,842 | 190 |

The counts include bundled sources. The control with no user impls
recorded 4,186 and 190 respectively. The 4,097 tags added 8,390,656
comparisons before indexing and zero afterward. The separate provider
counter `sema.pair_probes` stayed at zero. This says nothing about
arbitrary headers sharing both heads or end-to-end time.

## Repeated ancestor at capacity

At `896408c6d` the traversal tested length before detecting a duplicate.
Model a root with parents
A and B. A lists L then 4,092 unique leaves. B lists only L. All are
parameterless. In a PowerShell stack replay of the reverse-push loop,
A first rejected the repeated L on pop 4,097. B first completed with 4,096 results. [Signature checking](../../crates/kagari-sema/src/typeck/supertraits.rs)
reports closure errors as invalid traits. Both permutations of the unpadded source probe failed at A before it could distinguish this modeled boundary.

Check cancellation, declaration cycles and path depth first, then skip seen
applications before enforcing distinct-result capacity. Do not remove bounds
on actual expansion. Test both permutations via the lookup callback, a real
cycle, 4,097 unique nodes and [inherited arguments](../../crates/kagari-sema/src/tests/typeck/traits.rs).
