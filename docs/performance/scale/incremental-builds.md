# Incremental builds: what does a cache hit save?

[Large-project measurements](../scale.md#measurement-guides) · [Acceptance criteria](../../implementation-roadmap.md#scale-and-sustained-operation)

The [incremental model](../../plans/incremental-compilation.md) owns current replay.

The step 16–18 counts describe earlier codecs, including a scalar MIR
recipe **since removed**. Compare each edited output with a cache-disabled
build. A saved body, a rebound read list and an avoided lowering are three
different observations. The decisive [same-binary test](#isolating-scalar-replay)
charged both cold recording and warm replay.

## Recheck ordinary direct calls independently

Adding an unused declaration changed the workspace key before Sema
could compare any recorded read. Computing that digest took only
0.33 ms in the control below. Lost body matches were the issue.
The [disk key](../../../crates/kagari-sema/src/typeck/check/body_memo.rs)
uses the same stable owner, span-free content and resolved callable
facts as resident updates. It hashes the owner's signature with the
[caller's answer encoder](../../../crates/kagari-sema/src/typeck/queries/fingerprint.rs).
That includes parameter names and order omitted by the content hash.
Only unbounded free functions using builtin or parameter types,
literals, locals, parameters and ordinary direct calls use this key.
The existing codec independently rejects incomplete facts. Caller
resolution and access checks still run and direct targets must match.

This follows [rustc's ordered validation and stable identifiers](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
for read validation. Kagari checks prepared answers
until the first difference. It cannot force arbitrary missing queries.
Operators, formatting, candidate selection, bounds, constants and
statics retain workspace and prerequisite invalidation. Resident
diagnostics retain the original key and geometry checks. Constant
evaluation, demand selection, optimization including inlining, linking
and publication remain independent. A body hit never selects old code
or supplies source ranges.

The six-body test first reproduced zero hits on adding an unrelated
struct. Three bodies now rebind and three involving addition recheck.
A same-arity result change with the same target rejects the recorded
answer. Mismatched arguments, result and competing trait imports
matched forced codes, byte ranges and excerpts. The competing trait
call itself lies outside the codec. A changed local constant, shifted
origins, a new inferred generic demand and a damaged generation matched
fresh package bytes and fingerprints. The edited branch still reuses
five bodies and three MIR instances. The read-list test independently
changes a missing answer and adds a method after the old winner.

**One process per build.** Windows x64 i9-12900K, Rust 1.100.1 MSVC,
default Cargo parallelism and CLI features, dev CLI and scripts.
Isolated `be6d400a6` with 07 Sema and 13–14, then this key alone.
Generate `split` at 100000 with [scale04_inputs](../../../scripts/scale04_inputs.py),
seed 42. For each compiler start with an empty target and build
the incremental game KAPP offline with one worker before and after
`apply_edit(root, "additive_decl")`. Use a separate `KAGARI_OBSERVE`
file per process and force the edited build with `--no-incremental`.
The OS file cache and concurrent builds were uncontrolled. CPU uses
GetProcessTimes. Sample PeakWorkingSetSize every 25 ms.

| Edited build | Body hits | Checked script bodies | MIR hits | Wall s | CPU s | Peak working set MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Workspace key | 0 | 4829 | 199 | 11.54 | 10.63 | 535.1 |
| Direct key | 236 | 4593 | 199 | 7.05 | 6.97 | 534.9 |
| Forced with direct key build | 0 | 4829 | 0 | 7.17 | 6.91 | 535.8 |

All edited KAPP bytes matched. The new run compared 239 answers and
rebound 236 of 267 prior records. The two cold runs took 12.90 and
8.66 s despite identical check counts. No end-to-end speedup follows.
Only 267 of 4828 initial script bodies encoded, well below the
retention ceiling. The remaining cost is largely outside the subset
of representable facts. Broader coverage must preserve round-trip
equality, query guards and fresh binding.

## Persist ordinary control flow

The earlier format could describe an addition and direct call but lost
the local bindings and assignments of a loop. The [record](../../../crates/kagari-sema/src/typeck/table/persistent.rs)
now projects each expression, pattern, place and written type reference
in HIR order. It carries selected fields, method targets, call signatures,
positional enum payloads, and built-in propagation routes that perform no
conversion. An empty variant mapping differs from an absent mapping.
Literals are rebound from the current syntax with their checked type.
The [type dictionary](../../../crates/kagari-sema/src/typeck/table/persistent/dictionary.rs)
shares repeated body values. It encodes shallow aggregates with leaf
children and reuses the stable definition wire table without introducing
an executable-layer dependency. A record cannot recursively expand.
The existing per-record limits apply. Unrepresented types, tables,
coercions or nested demands fail the whole-facts equality check on save.

A change of alias target can invalidate an annotation whose initializer
and body text are unchanged. The direct key now limits bindings to plain
unannotated names. Methods, protocol operators, matches and propagation
all keep the conservative key. An ordinary helper body edit can reuse
them, while a workspace header edit can still miss them all. This is the
remaining loss of precision on the declaration control. Closures,
interface coercions, nested type payloads, custom propagation calls and
non-free functions remain outside this record family.

On the split workload above, substitute the `leaf` edit for the declaration
addition. The larger records made ordered validation visible. The first
trial used 522 ms of 1020 ms in restore for 58,475 query checks. Siblings
often ask the same question. [Module answers](../../../crates/kagari-sema/src/typeck/queries.rs)
retain at most one maximum read list's worth of answers until the
module's immutable indexes expire. Workers share no mutable entries.
Each hit charges the original expansion to the body so order cannot
change persistence eligibility. Each recording preserves its own first
read order. Both wide runs produced the same 3,324 hits and 58,475
comparisons. The last run shared 72,100 answers across cold recording
and validation within the edited build. Read validation took 78 ms.

| Leaf edit, one observed process | Body hits | Checked | Read bytes | Restore s | Function checks s | Wall s | CPU s | Peak working set MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Earlier codec with direct key | 266 | 4562 | 113837 | 0.013 | 2.904 | 11.24 | 9.92 | 544.1 |
| New codec, independent answers | 3324 | 1504 | 8404283 | 1.020 | 0.933 | 9.98 | 9.00 | 574.6 |
| New codec, module answers | 3324 | 1504 | 8404283 | 0.697 | 0.895 | 13.61 | 9.58 | 574.1 |

All three incremental runs reused 198 concrete MIR instances. Their
edited KAPP bytes matched all three forced builds. Initial coverage rose
from 267 to 3,325 of 4,828 script bodies, below both generation ceilings.
The larger frames cost about 8.3 MB of additional reads. Wall time for
the three forced runs ranged from 8.27 to 16.34 s under concurrent
compilation. The measured work reduction and increased storage are clear.
An end-to-end time advantage remains unproven. Check [frame ownership](#ownership-and-selection),
duplication and eviction for larger sessions.

## Ownership and selection

Following [Rust's query model](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html),
stable declaration identities can be hashed directly from their structural
path, including every parent. Kagari rebinds checked bodies against
current inputs and plans the concrete calls on each build miss. A complete dependency graph would
permit skipping more work. See [local sessions](../../architecture.md#local-compiler-sessions)
for the record contract.

**Leaf edit.** One observation per configuration on Windows x64,
i9-12900K, 24 logical processors, Rust 1.100.1. Use default Cargo jobs,
release CLI with `aot`, default
script profile, warm filesystem without flushing and fresh processes.
Other builds shared the machine. In [the generator](../../../scripts/scale04_inputs.py)
use `generate(directory, 100000, "single")`, select the 98,660-line
game project, change the first `leaf_salt` literal in
`src/l2/g000/m00000.kgr` from `5i64` to `6i64` then `8i64`.
The control included an intermediate `7i64` edit. Each measured edit
changes one byte with two prior generations. For each compiler use a
fresh target directory, then keep it for successive builds. Use a fresh
output and `KAGARI_OBSERVE` file per invocation.

Build the game manifest to incremental KBC with four workers.

Compare the earlier replay implementation (step 16) with the ownership
changes (step 18) using matching observation spans. Also build the final
source with `--no-incremental`. Poll process working set and private bytes
every 5 ms. Wall includes startup, delivery and exit. All three KBC files
matched. Both incremental runs checked 1,504 bodies and rebound 3,324.
MIR hits rose from 198 to 201 of 5,028 instances.

| Build | Process s | Peak working set MiB | Peak private MiB | Frame bytes | Read ms | Decode ms | Writer lock ms | Session stage ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Earlier replay | 3.48 | 566.05 | 563.47 | 16,808,702 | 16.42 | 12.10 | 57.84 | 27.28 |
| Revised ownership | 4.60 | 541.39 | 537.71 | 16,809,160 | 14.92 | 7.67 | 76.04 | 33.54 |
| Forced | 5.02 | 525.29 | 522.44 | 0 | — | — | — | — |

Frame bytes exclude two 68-byte headers. The CLI releases 16.03 MiB
after admission, before body checking. Of 3,527 stored records in the new
run, 3,525 matched prior payloads. Borrowed parsing avoids allocating
a second payload for shadowed keys. The writer includes staged sync,
manifest and export work. Session staging inside that interval still
rereads 8,404,351 or 8,404,580 predecessor bytes respectively, but
[streams the parts](../../../crates/kagari-package/src/storage/publication.rs)
without a combined frame buffer. The [publication test](../../../crates/kagari-cli/src/project/store/tests.rs)
covers competing writers, cancellation, cleanup, stale tickets, corrupt
and truncated generations. Timing and process peaks cannot isolate
individual changes.

**Independent records trial.** In a release probe on the same host use
the two verified earlier replay frames (16,808,838 bytes). Of 3,526 distinct layer and key pairs,
3,522 appear twice with identical payloads totaling 8,277,303 bytes.
Pack one copy per key, with two generation IDs, a u32 count, 74 bytes
per entry (layer, generation mask, 32-byte key, u32 offset and length,
BLAKE3 digest), then a 32-byte index digest. This takes 261,024 index
bytes and 8,277,589 payload bytes. Building from resident frames took
9.36 ms and writing with sync took 6.53 ms. Reading and checking the
index and one middle record took 0.36 ms for 263,289 requested bytes.
Reading the 3,522 hits in sorted order including map assembly took
13.09 ms for 8,538,327 bytes. This optimistic trial omits distinct
payload variants, concurrent repair and reclamation. In this dense case
even the entire original read and decode were below 1% of process wall.
A shared index would also couple recovery of the two generations.
Keep the two independently sealed frames, atomic replacement and existing ceilings.

## Instance and object reuse

**Scalar call control.** Same host and build policy. Generate eight public
modules `mI` with a private `fn choose<T>(a: T, b: T) -> T { a }` each.
For J from 0 through 524 emit public `stepJ(seed: i32) -> i32`
returning `choose(choose(I+J, seed), I+2*J)` using evaluated integer
literals. Change the entry from `m0::step0(0)` to `m0::step0(1)`.
Of 4,209 instances, prior MIR hits rose from eight to 4,096. Sema
rebound 4,095 bodies and checked 114. Cold capture attempted 4,207
body saves and encoded 4,208 MIR records. Three exclusions preceded
encoding and 223 evictions followed. One and four workers produced
identical session files and KBC. Forced KBC matched. The [SDK test](../../../crates/kagari/src/engine/source/driver/incremental/tests.rs)
also changes equal-typed parameter positions, argument order and an
unused concrete type argument against forced builds. Coverage still
excludes control flow, protocols and generated adapters. The latter
retain full parent identity. No Compact fragments are persisted.

Four-worker process wall changed from 0.47 to 1.73 s. Summed lowering
spans rose from 59.71 to 192.18 ms, including one 56.64 ms span.
Current shape matching, validation, demand and budget replay still cost
work. The counts demonstrate broader binding coverage. These samples
provide no evidence of an end-to-end speedup.

**AOT object trial.** Use the [513-body input](backend-startup.md#offline-handoff)
with four workers and LLD 16.0.4 on the same host. In a temporary
same-process control save the 364,499-byte COFF object after image
projection and Cranelift emission, plus 4,617 bytes for presence,
code and stack sizes per slot (one byte and two little-endian u32s).
Hash with BLAKE3 and verify on read. Check both against the original
object and evidence, rebuild export bindings using the same verified
artifact and dependencies and publish each through the normal linker
to separate fresh destinations. Preparation took 244.67 ms, save
1.37 ms and warm restore and rebind 0.46 ms. The restored object
linked in 404.20 ms within 441.09 ms of publication. Fresh linking
took 668.23 ms within 676.05 ms. KBC, DLL and manifest bytes matched.
The single text section had zero relocation records. Calls use the
invocation context and external relocations are rejected. This samples
real linking but cannot quantify nonzero relocation cost.

The trial knows the original object. A disk cache would have to prove
code and stack evidence, target settings and whole-graph inlining
dependencies again after edits. Keep exact native bundle admission
separate from disposable compiler sessions.

## Isolating scalar replay

Compare the [pre-removal implementation](https://github.com/kagari-lang/kagari/blob/6129c37c97d5ce44292f222028f2c0c79796ec86/crates/kagari-compiler/src/source/lower/function/reuse.rs)
with ordinary lowering in the **same** release binary. At `6129c37c9`,
temporarily gate only the driver's `with_mir_session` call per process.
Count entries to the ordinary named-function Builder branch in
[lower_function](../../../crates/kagari-compiler/src/source/lower/function.rs)
and recorder starts in [body checking](../../../crates/kagari-sema/src/typeck/check.rs).
Use the locked release CLI with default
features and Cargo parallelism. Windows x64, i9-12900K, 24 logical CPUs,
Rust 1.100.1 MSVC, warm build and filesystem caches without flushing.
One diagnostic observation per configuration, including tracing overhead.
Use the [leaf workload](#ownership-and-selection) offline,
dev scripts, four workers and separate fresh stores at the same source
path. Run enabled then disabled for each input, keeping each store across
edits. Use the eight-module control above and the 98,660-line game
(`5 → 6 → 8`, measure the last edit). Compare the entire package
`sessions.bin` after every step. Each pair was byte-identical.
The empty MIR envelope remained in the disabled control.

| Input | Sema checked / rebound | Recipes built / hits | Builder on / off | Extra bytes read / written | Summed mir.lower ms on / off | Process s on / off |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Nested cold | 4,209 / 0 | 4,209 / 0 | 4,209 / 4,209 | 0 / 490,117 | 91.48 / 53.49 | 0.526 / 0.485 |
| Nested edit | 114 / 4,095 | 4,209 / 4,095 | 114 / 4,209 | 490,117 / 980,234 | 54.17 / 55.23 | 0.455 / 0.461 |
| Leaf cold | 4,828 / 0 | 202 / 0 | 5,759 / 5,759 | 0 / 8,580 | 907.00 / 903.70 | 3.461 / 3.395 |
| Leaf edit | 1,504 / 3,324 | 202 / 201 | 5,558 / 5,759 | 17,160 / 17,160 | 947.31 / 951.69 | 3.326 / 3.329 |

Use `KAGARI_OBSERVE` counts for `mir.supported_functions`, `session.mir_hits`,
`session.read_bytes` (prior payload) and `session.write_bytes` (full publication).
The leaf considered 5,028 package functions for replay. Builder counts
also include functions outside those packages. Both edited products matched
forced builds (0.457 and 3.339 s respectively). Summed spans can overlap.
The small warm differences do not establish a speedup.

For `outer(inner(x), 7)`, a hit still reconstructed the current ordered
loads and calls, hashed them, compared their encoding with saved bytes
and executed the reconstructed steps. Misses also translated ordinary
MIR back into steps. Even the high-hit case barely changed lowering
time while cold capture added work. The recipe, reverse capture, private step interpreter and derived frame
were removed. Keep ordinary lowering and
the independent forced-output controls. A future improvement to checked
call lowering should benefit both cold and warm callers.
