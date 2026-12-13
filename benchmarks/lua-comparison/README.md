# Kagari and Lua comparison

The Compact benchmark runs all seven original workloads: `entry`, `arithmetic`,
`branches`, `calls`, `fibonacci`, `arrays`, and `maps`. The unchanged collection
fixtures run on the restored Std `Vec` and `HashMap` providers.

Pair a Compact workload with the separately frozen pre-cutover binary and report:

```text
uv run python scripts/benchmark_lua.py --workload entry --runtime-cutover --baseline-executable <frozen>
uv run python scripts/benchmark_lua.py --source-forms --runtime-cutover --baseline-executable <frozen-forms>
```

Both commands verify the frozen harness and lockfile against the baseline Git
commit. They check identical workloads, Rust reference checksums, Lua recurrence
source, and external package identities. `--runtime-cutover` permits different
Rust runtime adapters and workspace dependency edges. The Compact setup stages
time encoding and decoding the actual v2 envelope. Source-form host-callback
results include the switch from generic value carriers to exact `i32` adapters.
The Compact execution-controls suite submits tasks parked on separate host
completions, then measures ordered completion or cancellation. The legacy
execution-controls report measures a different lifecycle.

For a focused PUC Lua table-field access measurement, build and run the
[lua_field_access example](examples/lua_field_access/main.rs):

```text
cargo build --release --locked -p kagari-lua-benchmark --example lua_field_access
target/release/examples/lua_field_access 0
```

Use `.exe` on Windows and process indices 0 through 6 sequentially. Each process
prints raw CSV from three warmup and eleven measured cycles, with 50000 iterations
per case. The [Lua fixture](examples/lua_field_access/workload.lua) compares named
table fields, integer array indices and local-variable controls for reads, writes
and increments. Each batch makes one host-to-Lua call; its inner loop runs entirely
in Lua. Initialization/compilation and explicit collection are untimed. Collection
is stopped during measurement; no metatables, callbacks or loop allocations are
introduced. All return values and final fields are checked outside the timer.
These times include bytecode dispatch, arithmetic and loop control, so they are
not pure lookup costs or matched comparisons with native Rust GC field APIs.
The [GC characterization](../../docs/performance-baseline.md#lua-context)
records the measurement and environment. No existing Runtime/Lua gate is replaced.

For the [script collection experiment](../../docs/stdlib-expansion-plan.md#script-collections-on-existing-arrays), run from the repository root:

```text
cargo build --release --locked -p kagari-lua-benchmark --example script_collections
target/release/examples/script_collections
target/release/examples/script_collections --reverse
```

Use `.exe` on Windows. Alternate the two orders in sequential processes. Each
CSV row reports the median of eleven calls after three warmups, in ns per
complete invocation, not per lookup. Frame counts come from a separate probe;
`mixed` and `fallback` are not all-JIT timings. Setup goes to stderr. These
[i32 Vec](examples/script_collections/vectors.kgr) and
[positive-key Map](examples/script_collections/maps.kgr) controls neither
implement the general collection contract nor change the regular benchmark gates.

Run the regular suite from the repository root:

```text
uv run python scripts/benchmark_lua.py
```

To measure only the arithmetic loop, without native preparation or other workloads:

```text
uv run python scripts/benchmark_lua.py --interpreter-only --workload arithmetic
```

The driver builds `kagari-lua-benchmark` in the existing release profile and
default target directory, then launches two sequential processes. It saves CSV
samples, JIT diagnostics, executable/workload checksums, machine/toolchain metadata,
separate build duration and summarized JSON under ignored `target/lua-comparison/`.
No system Lua installation is needed: this benchmark-only package embeds standard
Lua 5.4 through `mlua` with `lua54,vendored`. Kagari production dependencies do
not gain Lua. The lockfile pins the measured dependencies.

The dependency refresh on 2026-10-13 selects mlua 0.12.2 and lua-src 551.0.2,
retaining the `lua54,vendored` features. Historical measurements below retain
their original dependency versions and are not measurements of this updated
configuration. New performance comparisons need a fresh matched baseline.

For correctness checks without a performance claim:

```text
uv run python scripts/benchmark_lua.py --check --runs 1
uv run python scripts/benchmark_lua.py --source-forms --check --runs 1
```

The [October Windows cost attribution](../../docs/performance-baseline.md#bo08-kagarilua-cost-attribution-windows-2026-10-27)
records 29 original/source-form/numeric rows and independent instruction/lifetime
observations at `03246d94` on Windows 10 / i7-10700F. The 16 matched non-entry
workloads take 1.47-100.84x PUC Lua 5.4.9 time. Current native-frame routing and
per-invocation method computation records supersede applying old boundary/allocation
attribution to HEAD. This is fresh analysis, not a before/after regression claim.

The [earlier Windows follow-up evaluation](../../docs/performance-baseline.md#interpreter-follow-up-evaluation-windows-2026-10-17)
records retained call/polling changes and rejected collection experiments on its
own image/machine; lifecycle timing acceptance remains outstanding. The
[roadmap](../../docs/implementation-roadmap.md#interpreter-performance-follow-up)
owns active/deferred work. These analysis measurements do not close IP12/BO04,
establish Lua parity or substitute for complete GitHub CI acceptance.

## Report format

Every run with both interpreters writes `lua-comparison.md` beside `results.json`
under `target/lua-comparison/<run>/` and prints the same table. The table records
revision, machine, profile, locked vendored Lua version and Kagari JIT status.
Each row is identified by suite and workload. Time is reported in µs per complete
invocation, excluding setup. In JSON, the corresponding `lua_comparison` entries
use nanoseconds per invocation. Raw CSV and JSON samples retain their original
units, batch sizes and checksums.

For each candidate process, divide execution samples by batch size, take each
engine's sample median, then compute Kagari VM / Lua using those two medians.
The reported ratio is the median of the process ratios, with their min/max and
process count. The two absolute time columns are independently aggregated
process medians: dividing those columns is not the ratio estimator. This format
applies to `original`, `source_forms`, `micro_ops`, cost, numeric and migration
runs wherever both interpreters execute. A `--check` report is labeled as a
checksum check, not a timing baseline.

`Compact/unit` is blank unless `--micro-counts` or `--cost-counts` collected
instruction evidence in a separate run. Full counts remain in `instruction_counts`.
Native Kagari JIT timings, when available, appear separately and do not enter
Lua ratios. Execution-only lifecycle controls have no Lua rows. For a runtime
change, use the distinct [before/after workflow](#beforeafter-workflow); its
candidate/baseline Kagari ratios remain the only timing gate. Historical tables
below retain their recorded estimators and units.

## Matching and timing

Kagari and Lua have different grammars. The paired `.kgr` and `.lua` files use
equivalent source constructs, loop bounds, algorithms, constants and inputs.
The original workloads use explicit `while` loops in both languages. The scripts
perform the measured work, and independent Rust reference calculations verify
each result.

The original workloads execute private `main` as the verified Compact entry.
Numeric and source-form workloads bind named public exports through `TypedFunc`.
The profiler counts Compact opcodes in a separate observed task drive after the
sampling window. For a named export, an entry wrapper calls that export during
the counting pass. The observer covers the outer drive and its ordinary
script calls. A synchronous Native callback can start a nested drive
without this observer. For example, the [collection review](../../docs/runtime-architecture-review.md#101-count-the-same-work)
accounts separately for 14,000 additional dispatches in the maps workload
at `15d8fb28c`. The [collection changes](../../docs/stdlib-expansion-plan.md#collection-execution-work)
allow the unobserved interpreter to evaluate these exact integer protocols
directly. Count selected calls separately from instruction dispatches.

The strict `--source-forms` suite measures eleven workloads: direct, helper,
concrete generic, interface, captured cell, field, byte state, native,
host callback, string constants and string calls. All use 5,000 iterations and
checked reference results. String routes alternate 62-byte and 68-byte ASCII constants;
string_calls additionally passes each value through a script identity function.
The result is 325,000 bytes in both engines. These fixtures compare byte length,
not Unicode character-count semantics or global string interning.

`host_callback` calls the same checked Rust arithmetic helper through both engines'
host adapters. The older `native` row compares a Kagari native callback with a Lua
script helper. Interface dispatch compares observable algorithms, not equivalent
language type systems. The historical shared generic identity is now measured
separately from this suite.
The numeric matrix uses bounded exact inputs, with Kagari while and Lua numeric-for
loops. Its ratios are diagnostic, outside the frozen matched parity gate; it does
not claim Lua implements Kagari's entire integer/float domain or checked-overflow
semantics.

## Differential cost breakdown

```text
uv run python scripts/benchmark_lua.py --cost-breakdown --cost-counts --runs 7
```

This separate suite uses matched [Kagari](workloads/cost_breakdown.kgr) and
[Lua](workloads/cost_breakdown.lua) modules, with an independent Rust checksum
for every case. Both engines run 5,000 iterations per sample with JIT off; the
dense arrays/tables are populated before warmup and measurement. It reports raw
end-to-end loop time and signed deltas against controls for each engine:

| Family | Control and added work |
| --- | --- |
| Numeric | The same recurrence and loop control with a `u8` round trip (Lua masks the byte) or a shift/XOR pair. |
| Array | The same index calculation with no memory access, an indexed read, or a write/read pair. The added-write contrast uses different read values; it is not a pure store instruction latency. |
| Call | The same recurrence inline or called through a named script function, a closure created once per run of the loop, or the same Rust callback. The Host contrast moves the computation into Rust; it does not measure a bare calling convention. |
| Ref | The same literal selection and length query, with or without a script identity call to pass and return the reference. |

Within each process, subtract the control's sample median from the case's
sample median and divide by 5,000, then report the median and range of those
per-process differences. `extra Kagari cost` is the median of the within-process
Kagari-minus-Lua differences. A signed difference near zero (or a range crossing
zero) is not evidence of an optimization. These are workload deltas including
any related control flow, moves and setup inside the entry, not machine or
opcode latencies. Lua integers and dense tables do not implement Kagari's exact
checked numeric and array semantics outside these bounded inputs.

`--cost-counts` adds checked candidate opcode counts and Lua hook events to the
JSON in **separate** processes after all timings; the observer wrapper contributes
a small fixed count. The two totals are not one-to-one. Counts for wire
`CallNative` events include prepared fast paths; they do not imply callback
entries. Physical bank cleanup, allocations and capacity misses are not observed
by opcode counting. To reproduce a single untimed observation, run the release
benchmark binary with `--cost-breakdown --profile=cost_call_closure`.

## Micro-op suite

```text
uv run python scripts/benchmark_lua.py --micro-ops --check --runs 1
uv run python scripts/benchmark_lua.py --micro-ops --micro-counts --interpreter-only --runs 7
uv run python scripts/benchmark_lua.py --interpreter-only --runs 7
uv run python scripts/benchmark_lua.py --source-forms --interpreter-only --runs 7
```

`--micro-ops` alone includes native comparison. Use `--interpreter-only` to
skip it. The four matched fixture pairs in
[`workloads/micro_ops`](workloads/micro_ops/) cover control/calls, data, dynamic
calls, and strings/allocation/float. Every warmup, sample and observed run checks
that engine's result against the independent Rust oracle in
[`micro_ops.rs`](src/micro_ops.rs). A `*.kgr` fixture supplies named functions;
the benchmark appends an entry selecting exactly one of them. Static linking,
source compilation and Lua chunk setup are outside the execution samples. Small
entry work (including construction of fixed receivers and the final checksum) is
included. This measures matched operations, not isolated opcode latencies or
complete numerical/Host equivalence between the languages.

- Scalar and reference calls have separate one-argument controls. The five-argument
  versions return the same last argument (or read the same single field), so they
  add argument staging, not extra callee arithmetic or field reads.
- The array scans use i32 indices with a bit mask and no narrowing or remainder;
  Lua offsets them by one for dense tables. Reference stores rotate existing
  objects. The Host-registered contrast links the identical code against an
  installed, unused Host schema, exercising the normal-reference storage check;
  it does not store a Host handle, price failures, or traverse transparent tuples.
- Interface calls rotate three prebuilt concrete receivers at one call site.
  The same closure loop is used with no capture, an immutable capture, and a
  mutable capture with a cell read and write. The stateless row still calls an
  actual generated closure, not a named direct function.
- String equality compares long strings: unequal lengths, same length and
  different content, equal content in distinct objects, and the same reference.
  Compare the two true rows for an identity/content contrast; true and false
  take different checksum branches. Concatenation has three string fragments, no
  scalar formatting. Allocation rows retain one live result at a time at most,
  use the same reader on each engine, and leave automatic collection enabled.
  The struct reuse control swaps construction/allocation for a field write.
- `Option` and `Result` exercise both successful and propagated outcomes; Lua
  uses a status/value pair without heap boxing or Kagari error origins. The float
  loop uses an exactly representable recurrence and converts once, at exit.

`--micro-counts` uses the same Release binary and fixture inputs in a separate,
untimed pass. It saves the exact `.kbc` used by the opcode observer and the output
of `kg inspect` under `micro-evidence/`, and checks that every observed opcode
exists in the disassembly. `kg inspect` only describes static sites; the observer
provides the dynamic counts. A Compact instruction is a logical decoded opcode,
not a word, dispatch cycle or CPU instruction. Lua hook events are also recorded,
but are not equivalent units of work. Self-tail compilation uses ordinary
`CallDirect`; observation disables frame reuse. Successful unobserved execution
of 1,000 recursive calls with an eight-frame limit proves reuse; the inspected
self-call followed by `ReturnScalar` accounts for the 1,000 extra observed
returns (11,016 observed, 10,016 reconstructed for timing). Other totals are
observed. No GC events, profiler samples, or per-op latencies are inferred from
opcode totals alone.

The original suites and their strict frozen-binary validation keep their old
rules. Their workload definitions remain directly comparable; a freeze from
before the shared runner gained the new suite has a different runner hash and
is not silently treated as a strict binary pair.

### Post-IP13 micro-op baseline

Runtime revision `7bc90dfa086249c33de3378efca8e7062bcb2ece` plus this benchmark
change, Windows 11 10.0.26300 / Intel Core i9-12900K (24 logical CPUs), Rust
1.100.0 x86_64-pc-windows-msvc and workspace Release opt-level 3. PUC Lua 5.4.9
is the C source selected by locked `lua-src` 551.0.2 through `mlua` 0.12.2
(`lua54,vendored`), not LuaJIT. Cargo used default parallelism and the existing
build cache; execution used single-threaded, sequential fresh processes with
three warmups, eleven samples, alternating order within and across processes,
and JIT disabled for Kagari as well. No forced CPU affinity. The medians are
per-process medians aggregated across seven runs. The ratio is the median of
**within-process** Kagari/Lua ratios. All 26 rows marked in bold exceeded 1.3×
in all seven processes; this is a screening threshold, not a statistical test.

Times are µs per complete entry; 50,003 operations per entry except 1,000
self-tail calls and 50,032 inner loop iterations (3,127 × 16). The `Compact`
column gives logical instructions per entry and per operation. The opcode
column names relevant executed work and plausible cost sources, not attributed
CPU samples. The complete histograms, Lua hook totals and per-process ranges
are emitted to `results.json` by the reproduction command above.

| Case | Kagari µs | Lua µs | K/L | Compact / entry (per op) | Relevant opcodes and initial interpretation |
| --- | ---: | ---: | ---: | ---: | --- |
| `result_chain` | 42006.2 | 2432.4 | **17.21×** | 2,975,177 (59.50) | `TestEnumVariant`, `CallDirect`, `MakeResultErr`, `MakeErrResidual`: expanded propagation, boxing and reporting origins |
| `option_chain` | 13435.6 | 2389.5 | **5.66×** | 2,475,157 (49.50) | `TestEnumVariant`, `CallDirect`, `MakeEnum`: expanded propagation and boxed cases |
| `closure_captured_cell` | 4745.9 | 1097.0 | **4.33×** | 800,063 (16.00) | `CallClosure`, `ReadCellScalar`, `WriteCellScalar`: call boundary plus heap cell work |
| `string_concat` | 14533.4 | 3392.2 | **4.31×** | 1,250,090 (25.00) | `DisplayString` ×3, `StrConcatN` (internally builds a fragment array), `CallNative` (length) and length conversion |
| `closure_stateless` | 3602.8 | 863.5 | **4.14×** | 600,047 (12.00) | `CallClosure`, `MoveToOutScalar`, `Poll`, `ReturnScalar`: call path even without captures |
| `closure_captured_read` | 3727.8 | 971.1 | **3.84×** | 600,050 (12.00) | `CallClosure`, `AddI32`, moves; `MakeClosure` captures a scalar once, no per-call cell load |
| `array_ref_rw_host` | 2295.6 | 605.8 | **3.79×** | 650,084 (13.00) | `ArrayGetRef`, `ArraySetRef`, `MoveRef`: identical opcode counts to the no-Host route |
| `array_ref_rw` | 2095.0 | 600.2 | **3.48×** | 650,084 (13.00) | `ArrayGetRef`, `ArraySetRef`, `MoveRef`, `NumericBinary`: ref slot traffic even without Host registry |
| `interface_poly` | 4398.0 | 1313.4 | **3.43×** | 950,081 (19.00) | `CallInterface`, `MoveRef`, `GetStructFieldScalar`: dispatch plus rotation and field read |
| `array_i32_rw` | 1881.7 | 612.4 | **3.06×** | 550,057 (11.00) | `ArrayGetScalar`, `ArraySetScalar`, `NumericBinary` (mask), checked add |
| `call_multi_arg_ref` | 3659.2 | 1212.9 | **3.02×** | 850,081 (17.00) | `MoveToOutRef` ×5, `MoveRef`, `CallDirect`; one field read |
| `enum_match` | 4384.9 | 1569.0 | **2.80×** | 1,375,102 (27.50) | `TestEnumVariant`, payload loads, moves and branches; no loop allocation |
| `struct_field_rw` | 2836.1 | 1011.6 | **2.77×** | 750,069 (15.00) | `GetStructFieldRef` plus 2 scalar gets and 2 scalar sets; nested access adds a ref load and move |
| `tail_recursion` | 36.0 | 14.2 | **2.54×** | 10,016 (10.02) | `CallDirect`, 2 `MoveToOutScalar` and entry `Poll`: reuse avoids frame growth, not staging |
| `switch_dispatch` | 2517.1 | 1037.9 | **2.43×** | 943,808 (18.88) | `Switch` 43,752, `EqI32` and `JumpIfFalse` 87,503 each, `JumpBack` 150,009: more than one dispatch opcode per selection |
| `struct_field_flat_rw` | 2286.4 | 968.6 | **2.40×** | 650,059 (13.00) | `GetStructFieldScalar` / `SetStructFieldScalar` ×2 each, scalar moves |
| `alloc_struct_reuse_control` | 2806.9 | 1195.0 | **2.36×** | 750,057 (15.00) | `SetStructFieldScalar`, `CallDirect`, `GetStructFieldScalar`: field and call cost, no loop allocation |
| `string_eq_same_ref` | 1502.4 | 680.9 | **2.22×** | 450,045 (9.00) | `StringEq`, ref moves, true-path jumps; the ratio does not isolate byte comparison |
| `float_f64_loop` | 871.4 | 416.8 | **2.09×** | 250,027 (5.00) | 2 `NumericBinary` (f64 Mul/Add), 2 `LoadConst`, `ForLoopI32`: VM path despite fewer events than Lua |
| `call_one_arg_ref` | 1990.4 | 958.5 | **2.06×** | 450,041 (9.00) | `MoveToOutRef` ×1, `CallDirect`, `GetStructFieldScalar` |
| `string_eq_different_length` | 1249.2 | 627.8 | **1.98×** | 350,039 (7.00) | `StringEq`, ref moves, same false-path instructions as equal-length mismatch |
| `call_multi_arg_scalar` | 2112.5 | 1088.9 | **1.94×** | 750,055 (15.00) | `MoveToOutScalar` ×5 and immediate loads, `CallDirect` |
| `nested_loop` | 476.6 | 264.7 | **1.81×** | 178,250 (3.56) | `ForLoopI32` 53,159 (inner and outer sites), `AddI32` ×2 per inner iteration |
| `string_eq_equal_distinct` | 1511.0 | 981.8 | **1.57×** | 450,056 (9.00) | `StringEq`, same true path as same-ref; one-time slice before the loop |
| `call_one_arg_scalar` | 1222.0 | 829.2 | **1.48×** | 350,031 (7.00) | `MoveToOutScalar` ×1, `CallDirect`, `Poll`, `ReturnScalar` |
| `string_eq_equal_length` | 1311.6 | 887.4 | **1.47×** | 350,039 (7.00) | `StringEq` with an equal-length late mismatch; more Lua time for same hook count |
| `enum_construct_match` | 5972.1 | 6833.7 | 0.87× | 1,475,102 (29.50) | `MakeEnum` ×1 plus variant test and payload loads; faster than fresh Lua tables in this case |
| `alloc_short_lived_struct` | 3686.6 | 5036.3 | 0.73× | 750,054 (15.00) | `MakeStruct`, direct reader call and field load; cheaper here than fresh Lua tables |
| `alloc_short_lived_enum` | 4374.1 | 6203.5 | 0.71× | 1,050,072 (21.00) | `MakeEnum`, reader call, `TestEnumVariant`, scalar payload load |

**What the contrasts distinguish:**

- Four extra staged arguments add **17.69 ns/call for scalars** and **33.70 ns/call
  for references** on Kagari, vs. **5.19/5.07 ns** on Lua (within-process
  differences, then median). Both Kagari variants add eight decoded instructions
  per call, but time does not rise equally. Investigate ref-window preparation
  and clearing separately from excess emitted moves rather than concluding that
  instructions have interchangeable costs.
- Enabling the Host registry adds **3.95 ns/reference swap** in Kagari (Lua
  control +0.09 ns) with identical instruction histograms. It does not explain
  the remaining 3.48× gap when the registry is absent. Likewise the nested field
  route costs **+10.99 ns** per iteration on Kagari versus **+1.97 ns** on Lua.
- Immutable capture adds **3.04 ns/call** over a stateless closure in Kagari;
  cell capture adds a further **20.32 ns** (Lua: **+2.17**, then **+2.55 ns**).
  Focus first on the shared closure call protocol, then on the cell-specific
  carrier/heap path. The equal-content-vs-same-reference contrast is only
  **+0.26 ns** for Kagari, versus **+5.90 ns** for Lua; the whole-loop ratio
  alone does not demonstrate a missing identity shortcut.
- `float_f64_loop` executes 250,027 Compact instructions versus 300,026 Lua
  hook events. Together with the disassembly, that points to investigating
  the generic numeric/constant/dispatch path, not just reducing operation count.
  For switch/enum tests and propagation, the compiler also has visible room to
  remove control flow or materializations. `Result` additionally preserves error
  provenance, unlike the Lua control; the data does not price that feature alone.
- Fresh short-lived struct vs. reuse costs **+18.13 ns/iteration** in Kagari vs.
  **+77.04 ns** in Lua; mixed enum construction adds **31.00 ns** vs.
  **105.23 ns** over prebuilt match. These contrasts include the allocation
  representation and differences in field writes or staging. They do
  not establish that either GC is faster in general or that boxing is free.

The unchanged companion runs also passed all checksums (µs per entry except the
entry row). Their K/L column is the historical driver’s ratio of aggregate
medians, not the paired micro estimator above.

| Suite and case | Kagari | Lua | K/L |
| --- | ---: | ---: | ---: |
| Original `entry` (ns) | 85 | 37 | 2.27× |
| Original `arithmetic` | 385.2 | 367.5 | 1.05× |
| Original `branches` | 942.2 | 663.7 | 1.42× |
| Original `calls` | 329.1 | 218.0 | 1.51× |
| Original `fibonacci` | 734.5 | 294.8 | 2.49× |
| Forms `byte_state` | 803.8 | 130.9 | 6.14× |
| Forms `capture_cell` | 451.7 | 128.7 | 3.51× |
| Forms `concrete_generic` | 169.2 | 111.0 | 1.52× |
| Forms `direct` | 63.7 | 55.3 | 1.15× |
| Forms `field` | 173.9 | 102.0 | 1.70× |
| Forms `helper` | 160.1 | 113.5 | 1.41× |
| Forms `host_callback` | 183.9 | 173.6 | 1.06× |
| Forms `interface` | 305.5 | 120.8 | 2.53× |
| Forms `native` | 184.2 | 113.1 | 1.63× |
| Forms `string_calls` | 396.6 | 137.8 | 2.88× |
| Forms `string_constants` | 265.9 | 81.4 | 3.27× |

## Fast interpreter micro runs

For a quick directional check, select just the entries you are changing:

```text
uv run python scripts/benchmark_lua.py --micro-ops --only result_chain,option_chain --kagari-only --precompile --runs 2
```

For repeated A/B work, freeze **before editing**. A full freeze can serve any
subset. Use a new destination per baseline and keep equal-length executable
paths in the same directory (omit `.exe` on Unix).

```text
uv run python scripts/benchmark_lua.py --micro-ops --kagari-only --precompile --freeze-baseline target/release/kagari-lua-reference.exe
uv run python scripts/benchmark_lua.py --micro-ops --kagari-only --precompile --only result_chain,option_chain --baseline-executable target/release/kagari-lua-reference.exe --runs 2
uv run python scripts/benchmark_lua.py --micro-ops --kagari-only --precompile --group enum --baseline-executable target/release/kagari-lua-reference.exe
```

- `--only` takes unique, exact names separated by commas. `--group` selects
  `dispatch`, `calls`, `aggregate`, `enum`, `dynamic`, `string`, `allocation`
  or `numeric`. Choose one selector or omit both for all 29. Selection keeps
  suite order and its usual reversal, sizes, entry wrappers and checksums.
- `--kagari-only` skips Lua initialization and execution, not the independent
  Rust oracle. Omit it on **both** commands for matched Lua measurements.
- `--precompile` compiles the selected entries once per candidate invocation
  into the report's `kbc/`. Freeze saves a copy at `<binary>.micro.kbc/` next
  to `<binary>.micro.json`. Keep these together. Each timed process reads its
  own version's bytes, verifies them, links and initializes a fresh Runtime.
  Missing or changed artifacts invalidate the run. Baseline and candidate KBC
  need not match each other. Without `--precompile`, every process compiles
  the sources as before; use that path to study source setup.
- All four switches imply `--interpreter-only` and require `--micro-ops`
  without `--aot` or `--micro-counts`. Pair the same precompile and engine
  modes. Harness changes invalidate old freezes. The checker reports the
  selected scope; a subset is not full regression evidence. Short runs are
  diagnostic only; the ordinary gate still requires at least seven pairs.

`results.json` includes `time_seconds`: Cargo build, candidate precompile and
measurement process wall times, cumulative timed phases (including KBC read,
verification, linking and per-engine execution) and remaining process time
including warmups. Phases are **inside** measurement wall time; do not add
them twice. Python orchestration and report writing are not subprocess time.
Paired `vm_comparison` ratios describe the selected execution samples only.
Use the checker below for declared gates, not the quick summary.

## Before/after workflow

1. Before editing the runtime, save its release executable and workload report.
2. After editing, build once and run the old/new executables sequentially in seven
   pairs, alternating which goes first. Both execute the same selected inputs.
3. Check results, then compare execution time. Compilation and preparation are
   reported separately; they are not included in execution time or its pass/fail.

```text
# Before the runtime change (one process; saves executable + original.json):
uv run python scripts/benchmark_lua.py --freeze-baseline target/release/kagari-lua-reference
# After the change (seven pairs by default; discovers the matching .original.json):
uv run python scripts/benchmark_lua.py --baseline-executable target/release/kagari-lua-reference
uv run python scripts/check_benchmark.py <paired-results.json>
```

Use paths of equal byte length in the same directory for both images.
The example matches the name length of `kagari-lua-benchmark` on macOS.
On Windows include the matching `.exe` suffix. On Apple M1 Max, even
byte-identical copies at different path lengths produced an apparent
22% entry regression. The [matched A/A control](../../docs/interpreter-performance-plan.md#entry-timing-control-for-p1-and-later-comparisons)
brought the paired median back to 1.000. If launcher conditions change,
check identical executables before interpreting a short workload.
Keep the ordinary limits and retain failed observations.

Use `--source-forms`, `--cost-breakdown`, or `--execution-controls` on both
steps for those suites. Strict pairing requires the same harness inputs;
old saved reports remain historical measurements after a harness change. A focused
`--workload calls` run can use the full original baseline report. Optional
`--baseline-report` selects a report stored elsewhere. Use `--target calls=0.90`
with the checker when a 10% improvement is required; otherwise the execution
regression limit is 1.05. Smaller ratios mean faster execution.

Each process prepares each workload once, then performs three warmups and eleven execution samples with results
checked outside the timer. For each pair, divide the candidate sample median by
its baseline sample median; report the median of those seven ratios. This is the
only pass/fail estimator. Raw samples, per-process medians and the min/max paired
ratios remain available. The range is not a confidence interval, and a threshold
pass alone is not statistical proof of a small speedup. Investigate visibly noisy
results before making a performance claim; do not select favorable samples.

The fixed run count is chosen before starting (`--runs` overrides it). There is
no report extension, second estimator or fixed near-threshold margin. A follow-up
experiment produces a separate report and must disclose earlier conflicting
results. Workload/engine reversal changes every two pairs independently of the
alternating baseline/candidate order; each group of four pairs covers all four
order combinations. Keep the image paths fixed during a run. Build and test before
measurement; do not overlap timing with other benchmark or profiling work.

The checker validates complete rows, sample counts, pair identities, sizes, batches,
checksums and matched build settings. One workload checksum covers the selected
harness and fixtures; executable checksums identify the two images and are checked
again after timing. For forms and migration, the runner also hashes the embedded
fixture bytes reported by each process and requires them to match the selected
manifest. Fixture evidence is emitted outside the timers. Revision/status,
dependency lock, machine, toolchain, features, profile and cache treatment are
recorded once per run. Runtime source trees are not fingerprinted.

Only Kagari execution and the selected Kagari lifecycle controls affect the
comparison's exit status. Kagari setup and all embedded Lua timings remain visible
as diagnostics. The driver still prints candidate Kagari/Lua execution ratios for
cross-language context; Lua timing is not a before/after regression gate for a
Kagari change. Startup optimization requires a separately specified startup
experiment, including an explicit cold/warm process contract. There is no independent
Lua setup executable or reference calibration requirement.

This simplified workflow replaces the old independent-reference and continuation
protocol. Old reports remain historical records and are not converted into passes.
Regenerate disposable baseline reports using this driver against the intended old
runtime checkout with the same toolchain and fixtures; do not substitute the new
runtime as the baseline for an existing optimization. Timing checks do not establish
memory, semantic correctness or CI acceptance.

`--execution-controls` measures a separate Kagari actor lifecycle matrix. It
admits 1, 32, or 256 tasks, each waiting on a separate scalar completion, then
completes or cancels them in tail, forward, or seeded random order. Admission
includes submitting and driving tasks to `Waiting`. Retirement includes
signalling and driving each outcome, with checksums for success or cancellation.
The diagnostic build records allocator requests and bytes for both phases with
`--execution-controls --diagnostics`. Measure throughput with the ordinary build.

| Workload | Input | Measured script work |
| --- | ---: | --- |
| entry | 1,000 calls per batch | Return `40 + 2`; primarily host entry overhead |
| arithmetic | 50,000 iterations | Sum `i % 97` |
| branches | 30,000 iterations | Bounded integer recurrence and two-way branch |
| calls | 10,000 iterations | Call a script arithmetic helper once per iteration |
| fibonacci | n = 20 | Recursive Fibonacci, without memoization |
| arrays (archived) | 2,000 elements | Append, mutate each indexed element, then sum |
| maps (archived) | 1,000 keys | Insert, read/update, then read/sum sparse integer keys |

Measured execution starts after source compilation, artifact verification,
runtime construction, linking and native preparation. Each supported route gets
three untimed warmup calls and 11 measured samples per process. Engine order
rotates each sample; the second process reverses the initial engine and workload
order. The reported execution median is the median of process sample medians,
normalized by batch size; raw samples and process ranges remain available.
Historical pooled reports below retain their original methodology.
Every timed batch accumulates a checksum and validates it after the timer;
warmup results are also validated. The timer is Rust `Instant` on both routes.
Host API entry, return conversion and default GC during execution remain included.
Console output, source file I/O, expected-value calculation and setup are excluded.
No profiler or counting allocator is installed.

Setup is recorded once per workload per process, using a fresh Kagari engine
and Lua state. The resulting program and runtime are then reused for warmups and
execution samples. Kagari source-to-artifact includes static analysis, MIR,
Compact emission, verification and v2 envelope encoding. Artifact preparation
decodes and independently verifies those bytes. Lua source-to-chunk compiles the source;
its separate module-init stage creates the script functions. These stages provide
startup cost context, rather than identical compiler responsibilities. Engine
initialization for the first workload also includes Kagari's cold fixed foundation
caches; later workloads in the same process can reuse them. These diagnostic
startup rows are not a controlled cold-start comparison.

The `kagari_jit` route links through the SDK with a required Compact JIT entry.
An unsupported entry produces a `native_unsupported_probe` row and a diagnostic,
not a JIT timing. For each timed JIT batch, the benchmark checksums the result
and logs the actor's observed JIT frame entries to stderr outside the timer.
The count must be at least the batch size; it does not count interpreted frames
or establish that all callees ran natively. `--interpreter-only` skips JIT setup
and execution.

### RE00 baseline and shared generic migration

Run these commands from the candidate root in Git Bash. The detached copy gets
only the benchmark harness and fixtures. It builds the runtime, compiler, lockfile
and bundled images from `d8962fdd1`, without editing an existing worktree or
moving a branch. Use a fresh scratch path for each freeze.

```sh
git clone --shared --no-checkout . target/re00-baseline-copy
git -C target/re00-baseline-copy switch --detach d8962fdd1
cp benchmarks/lua-comparison/src/{main,forms}.rs target/re00-baseline-copy/benchmarks/lua-comparison/src/
cp benchmarks/lua-comparison/workloads/source_forms{,_numeric,_shared_generic_legacy,_shared_generic_fixed}.kgr target/re00-baseline-copy/benchmarks/lua-comparison/workloads/
cp scripts/{benchmark_lua,benchmark_results}.py target/re00-baseline-copy/scripts/
(
  cd target/re00-baseline-copy
  uv run python scripts/benchmark_lua.py --source-forms --freeze-baseline target/perf/re00-forms-before.exe
  uv run python scripts/benchmark_lua.py --shared-generic-migration legacy --runs 7
)
uv run python scripts/benchmark_lua.py --source-forms --baseline-executable target/re00-baseline-copy/target/perf/re00-forms-before.exe
uv run python scripts/benchmark_lua.py --shared-generic-migration fixed --runs 7
```

The strict pair uses byte-identical `source_forms.kgr` and
`source_forms_numeric.kgr` on both revisions. The common fixture imports `String`
explicitly and uses a fixed array for `byte_state`: the old `Vec` provider is
unavailable at the baseline, but the 256 slots, recurrence and checksum are
unchanged. Do not compare that row's timing to historical `Vec` timings.

The migration runs compile only the selected `shared_generic` fixture. The legacy
uses a method-generic dynamic `Forward`; the candidate uses a fixed-signature
`Forward<i32>` interface. Both execute the same 5,000-step recurrence, call the
identity method once per step and check `569840` against the Rust and Lua routes.
Report their process medians as a **migration delta**, not a strict paired ratio
or a regression gate: the changed source and dispatch are part of the delta.
For a correctness smoke run on either tree, use `--check --runs 1` with a suite
selector and omit the freeze and pairing options. Smoke reports are not
acceptance evidence.

## Semantic limits

This is a throughput comparison of the current embedding APIs on these inputs.
It does not claim equivalent runtime safety or identical machine instructions.
Kagari performs checked i32 arithmetic and retains bounds, generation, root,
linking and cooperative cancellation checks. Standard Lua uses dynamic values;
its integer overflow semantics differ. Every benchmark intermediate fits i32,
and the fixtures avoid floating point, division, overflow and invalid accesses.
See the [Lua 5.4 manual](https://www.lua.org/manual/5.4/manual.html#3.4.1).

Kagari arrays use `Vec<i32>`; Lua uses a table's dense 1-based sequence.
Lua adds one to the logical index where Kagari uses zero-based indexing. Sparse
integer keys prevent the map workload from merely reusing Lua's dense sequence
case. Kagari map lookup returns `Option`, while Lua returns a value or nil; both
scripts explicitly handle absence. The containers and their checks remain each
language's normal implementation. Default GC stays enabled in both runtimes;
their policies are not identical.

Lua is PUC Lua, not LuaJIT. This initial suite does not cover host callbacks,
strings, object graphs, hot reload, memory consumption or concurrent throughput.
The tiny entry case is not representative of numeric or collection throughput,
and its JIT compilation may fold constants. Do not extrapolate one overall
language speed ratio from these seven microbenchmarks.

## Interpreter baseline after GO06, 2026-10-06

The current interpreter does **not** meet Lua parity. Across the six nontrivial
paired workloads, its median elapsed time is **308.28–764.12 times** PUC Lua's.
This is a fresh baseline, not a measured regression against the Windows results
below: machine, OS, compiler and runtime implementation differ. No production
optimization was made in this measurement checkpoint.

Reproduce execution and independent diagnostic sampling, in that order:

```text
uv run python scripts/benchmark_lua.py --interpreter-only
uv run python scripts/profile_lua_macos.py arithmetic branches calls fibonacci arrays maps
```

The new `--interpreter-only` flag skips both native preparation and native
execution. The binary still has SDK `source,native` features enabled; artifact
preparation still verifies its normal contracts outside the execution timer.
It never calls `execute_prepared` on this route. This measures pure interpretation,
not JIT fallback. The original combined-route command remains available.

### Environment and scope

Production revision: `97804fe71f0e82a460eeef24b11e1a9ef8bb2aa7`, with only
benchmark tooling changes. Apple M1 Max, 10 logical CPUs, 32 GiB RAM, macOS 26.6.2
(25G83), aarch64-apple-darwin. Rust 1.98.1 (`48a229cea`, LLVM 22.1.8), Cargo 1.98.1
(`797e8a9bc`). Workspace release defaults (optimization level 3), default target
directory and Cargo parallelism; no RUSTFLAGS/CC/CFLAGS/jobs/target override.
Lua 5.4.8 is vendored by lua-src 550.0.0 through mlua 0.11.6.

Two sequential processes, three warmups per route and eleven samples per process;
second process reverses the workload order and initial engine order. The table
pools 22 samples, normalized by batch size. All 308 timed batches and all warmup
results matched independent checksums. Every setup phase has six separate samples.
Build cache was reused where available; the release build rebuilt affected crates
and took 66.356 seconds, excluded from execution. No agent-started build/test/profile
ran concurrently with timing. Desktop applications remained active; CPU placement,
frequency, temperature and background activity were not controlled. Sample ranges
and per-process ratios are retained rather than removing outliers.

Sources use matching algorithms and explicit while loops, not identical opcodes.
Kagari uses checked i32 operations; Lua uses its dynamic integer operations. These
fixtures stay within i32 range. Default GC, runtime checks and host entry/result
conversion are included. Compilation, verification, linking and initialization are
excluded. Arrays compare Vec operations with dense Lua tables; maps compare sparse
integer keys and explicit missing-value handling. These are useful end-to-end
collection workloads, not identical container or return-value representations.

### Execution results

All times are **microseconds per complete workload**, except entry which is
normalized to one call from a 1,000-call batch. Parentheses show min–max.

| Workload | Kagari VM (us) | Lua 5.4 (us) | VM/Lua |
| --- | ---: | ---: | ---: |
| entry | 3.097 (3.051–3.183) | 0.030 (0.028–0.046) | 104.03 |
| arithmetic | 274,713.312 (271,800.875–285,643.959) | 390.188 (375.750–416.583) | 704.05 |
| branches | 348,287.125 (342,549.458–353,006.541) | 821.312 (789.375–885.167) | 424.06 |
| calls | 94,889.042 (93,781.042–105,275.750) | 227.791 (220.208–255.041) | 416.56 |
| fibonacci | 110,080.500 (108,577.500–111,504.458) | 357.083 (344.750–374.334) | 308.28 |
| arrays | 66,748.750 (65,727.208–85,898.084) | 87.354 (68.959–109.750) | 764.12 |
| maps | 47,415.375 (46,634.000–49,760.958) | 78.083 (68.042–95.875) | 607.24 |

Per-process VM/Lua ratios, in forward/reverse order: entry 104.12/100.94,
arithmetic 692.30/717.73, branches 431.51/409.19, calls 417.07/419.25,
fibonacci 310.43/307.29, arrays 754.83/772.86, maps 570.20/653.45.
The tiny entry workload measures the public host-call protocol, not arithmetic
throughput. Collection timings have more variation; that does not explain the
hundreds-fold gap in both independent processes.

For arithmetic, separate setup medians are: Kagari engine 190.511 ms,
source-to-artifact 589.760 ms, artifact preparation 270.256 ms, runtime creation
107.742 ms and linking 2.429 ms. Lua state creation is 0.065 ms, source-to-chunk
0.015 ms and module initialization 0.002 ms. The setup products do different work;
these numbers are not part of the interpreter throughput ratios.

Raw evidence: `target/lua-comparison/20261005T230702Z/results.json`, with its two
CSV files, build log and metadata/source/binary hashes. Raw samples are disposable;
this report and paired sources preserve the durable result and reproduction.

### Execution diagnosis

`profile_lua_macos.py` builds the same release configuration without a debug/profile
override, then runs each workload in a fresh process. After three warm calls it
samples a ten-second execution window using `/usr/bin/sample PID 5 1` (five seconds,
one-millisecond requested interval). It rejects windows that may overlap the
subsequent instruction-counting pass. No execution observer or Lua hook is enabled
in the sampled window. Instruction counts use separate checked observer/hook calls;
GC counts cover the complete ten-second window, divided by completed calls.

The six reports contain 24,143 main-thread samples and no additional sampled
threads. These are wall-clock stack samples, not exact CPU times. Optimized inline
attribution is incomplete; duplicate linker symbols remain explicitly unattributed.
The table sums the sampler's collapsed leaf symbols reported at least five times,
so small omitted symbols can undercount a family. Families are disjoint; percentages
must not be added to inclusive parent-stack percentages. Sampled execution durations
are never pooled into the throughput results.

| Workload | Samples | SipHash leaf | Frame/session access | Termination/allowed checks | Fetch/clone | Root get/set | Duplicate symbols, unattributed |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| arithmetic | 3,998 | 13.78% | 22.81% | 15.56% | 12.76% | 5.30% | 10.63% |
| branches | 4,028 | 12.56% | 21.65% | 15.44% | 14.35% | 5.76% | 11.47% |
| calls | 4,000 | 13.88% | 22.00% | 14.42% | 11.95% | 5.67% | 10.15% |
| fibonacci | 4,060 | 13.42% | 22.41% | 12.81% | 11.43% | 4.14% | 10.71% |
| arrays | 4,027 | 9.83% | 11.55% | 8.57% | 8.10% | 2.81% | 7.55% |
| maps | 4,030 | 10.35% | 12.70% | 9.53% | 8.41% | 3.28% | 9.85% |

Frame/session includes `ExecutionStack::{current,current_mut,validate_top}` and
`SessionStore::{frames,frames_mut}`. Termination includes
`ResourceState::{termination,ensure_execution_allowed}`. Fetch is
`ExecutionFrame::next_instruction`; roots are `RootSet::{get,set}`. Hash is only
the `Sip13Rounds` leaf, not all hashing. In arithmetic, its parent stacks resolve
to session-frame lookup, even though the script has no map. Collections additionally
show module-key hashing and allocator work; not all their hashing belongs to frames.

| Workload | Kagari instructions/call | Lua instructions/call | GC collections/call | GC object allocations/call |
| --- | ---: | ---: | ---: | ---: |
| arithmetic | 750,014 | 250,007 | 0 | 0 |
| branches | 960,016 | 309,968 | 0 | 0 |
| calls | 240,014 | 110,007 | 0 | 0 |
| fibonacci | 262,691 | 120,400 | 0 | 0 |
| arrays | 96,030 | 42,012 | 2 | 1 |
| maps | 81,030 | 24,012 | 5 | 2,001 |

GC object counts exclude Rust allocator traffic, root records, vectors and leases.
Thus zero script allocations does not mean zero host allocation. Arithmetic spends
only 41/3,998 (1.03%) reported leaf samples in `numeric::binary`; shared arithmetic
helpers are not the primary measured cost. Dynamic instruction counts have different
meanings across VMs and are not themselves a speed ratio.

Current arm64 headers are `Value = 104 bytes` and
`BytecodeInstruction<DefinitionId> = 136 bytes`, excluding owned payloads. Arithmetic
executes 250,003 LoadLocal, 100,002 StoreLocal and 100,003 LoadConst instructions:
450,008/750,014 instructions (60.0%) are those transfers/constant loads. The code
uses registers but still transports most local values through separate local slots.
Instruction-count inflation is about 3x here, while elapsed time is 704x; both the
number of operations and their execution protocol need attention.

Code inspection explains the measured paths:

- `kagari-vm/src/executor.rs` reacquires the current frame several times per
  instruction, polls GC/cancellation and enters the observer lookup even when absent.
- `kagari-runtime/src/session/store.rs` stores frame vectors in
  `HashMap<SessionId, Vec<ExecutionFrame>>`. Repeated frame access rechecks the session
  and hashes its identity. The samples confirm this cost in scalar code.
- `kagari-runtime/src/frame.rs` routes registers and locals through `RootSet`,
  validating execution again for each access. `gc/roots.rs` checks owner/generation
  and lease identity; its entry lookup temporarily creates a Weak through
  `Arc::downgrade`. That exact atomic cost was not isolated by this sampling run.
- Fetch clones the instruction enum. Operations with owned vectors/type records can
  additionally clone payloads; header size alone is not a full traffic measurement.
- Script frames allocate slot vectors/root leases/metadata. Collection samples also
  reach module retention, type normalization and Rust allocation paths. The arrays
  report has only one GC object allocation per call, despite substantial allocator
  samples. Maps allocate an ordinary Option result for each of 2,000 lookups.

Raw diagnostic evidence is under
`target/lua-comparison/20261005T230954Z-macos-profile/{workload}/`:
`sample.txt`, `execution.log`, sampler/error logs and top-level metadata. This evidence
supports priorities below; it does not isolate the speedup of any proposed change.

### Architectural direction

The central runtime ownership and checked host API remain the right boundary.
The problem is that internal instruction execution repeatedly traverses services
intended for externally retained values and reentrant calls. Keep host leases,
generations and validation, but give verified execution its own efficient storage
and access discipline.

Two primary-source references inform the proposal:

- [Lua 5.4 opcodes](https://www.lua.org/source/5.4/lopcodes.h.html) use compact 32-bit
  instructions. [Lua's interpreter](https://www.lua.org/source/5.4/lvm.c.html) keeps
  current code/constants/base locally, gates tracing through a trap flag and
  publishes/restores state around operations that can error, collect or relocate
  the stack. [GC thread traversal](https://www.lua.org/source/5.4/lgc.c.html) visits
  the execution stack directly. These public pages currently show 5.4.9; the
  measured dependency is 5.4.8, whose vendored sources contain the same mechanisms.
- [V8's Ignition design](https://v8.dev/blog/ignition-interpreter) describes a compact
  register/accumulator interpreter with fewer unnecessary register transfers.
  The relevant lesson is execution-oriented representation and lowering, not adding
  a JavaScript-style speculative JIT to this interpreter task.

Apply those ideas to Kagari's static typing and existing checked contracts:

1. **Execution storage and access.** Runtime owns a reusable contiguous value stack
   with frame windows. The VM acquires a validated execution cursor instead of
   resolving session identity for every operand. GC traces active and suspended
   frame windows directly; persistent host roots remain in the checked lease table.
   Publish PC/roots and release transient borrows before allocation, observation,
   native calls and reentry; reacquire and validate on return. No references may
   survive stack growth, GC or nested execution. Preserve current cancellation and
   observer program points initially, making disabled paths cheap. Changing their
   frequency requires a separate explicit semantic decision.
2. **Compact executable code and slots.** Lower verified facts into small typed
   operations and indexed constant/type/call tables. Dispatch does not clone owned
   semantic records. Use checked i32 operations for statically known i32 registers;
   generic values retain tags and validated boundaries. Choose compact slot layout
   together with tracing/stack maps and exact integer/float/handle requirements;
   do not mandate NaN boxing or truncate generations. Keep wire validation and
   debug origins; do not add a second semantic implementation.
3. **Register allocation and script calls.** Keep ordinary locals in their assigned
   register window; eliminate redundant copies/constant traffic through a general
   lowering pass. Calls use stack windows plus return destinations rather than
   per-call root tables and metadata vectors. Preserve aliased/captured cells,
   left-to-right evaluation, checked-arithmetic traps and generation-pinned callees.
   Verify debug-variable locations and observable points after coalescing.
4. **Prepared native and collection boundaries.** Reuse linked call descriptors,
   instantiated type evidence and pinned dependency scopes through the execution
   scope. Typed native ergonomics stay intact; temporary in-call views should not
   manufacture durable host roots repeatedly. Only escaping values need persistent
   leases. Profile again before selecting ordinary enum/Option representation work;
   preserve allocation failure, identity and mutation commit semantics. Do not
   introduce a HashMap-specific shortcut in generic VM dispatch.

The [roadmap](../../docs/implementation-roadmap.md#interpreter-performance-follow-up)
owns these proposed implementation checkpoints. This benchmark task does not claim
that one stage, a GC replacement, a different hash function or inlining alone will
close a hundreds-fold gap. Collector algorithm replacement, JIT expansion and source
compilation optimization are outside this measured interpreter work.

Acceptance target: interpreter/Lua median time <= 1.0 on each nontrivial paired
workload in repeatable same-machine release runs, with setup reported separately
and no hidden native execution. Near parity, expand samples/processes and quantify
uncertainty before declaring success; do not hide a regression in a geometric mean.
Track host-entry latency separately and retain its own improvement target. Extend
coverage to strings, objects, closures, traits and real host callbacks before making
any whole-language parity claim. Required correctness includes traps/side effects,
roots under forced collection, cancellation, observer PCs, synchronous reentry,
call depth, old-generation calls and source-free verification.

## Measured baseline: 2026-10-03

Base revision: `45aa927d` plus this benchmark checkpoint; language/runtime code
is unchanged. Intel Core i9-12900K, 24 logical CPUs, 63.7 GiB visible RAM,
Windows 11 Pro 10.0.26300, x86_64-pc-windows-msvc. Rust/Cargo 1.99.0
(`b940084d7` / `5f94df478`), LLVM 23.1.1; workspace default release profile
(`opt-level=3`), Cargo default build parallelism. PUC Lua 5.4.8 is statically
compiled by `lua-src 550.0.0` through `mlua 0.11.6`; this is not a debug C build.
Cranelift 0.132.0 uses the unchanged `CraneliftBackend::for_host()` defaults.
Kagari enables source/native; Lua enables lua54/vendored. No custom RUSTFLAGS,
CFLAGS, CC, build jobs or target directory override was set.

The benchmark is single threaded, with two sequential fresh processes and warm
execution as described above. No other agent-started build or test was running
during measurement. CPU affinity, frequency and background Windows activity
were not controlled; the observed sample ranges below remain part of the result.
All 330 measured batches pass their checksums. Nothing was discarded as an
outlier. Times are per complete workload in microseconds, lower is better.

| Workload | Kagari VM median | Lua median | VM / Lua | Kagari VM min–max | Lua min–max |
| --- | ---: | ---: | ---: | ---: | ---: |
| entry | 1.175 | 0.035 | 33.32 | 1.055–1.866 | 0.032–0.058 |
| arithmetic | 88,043.150 | 399.400 | 220.44 | 76,093.0–116,175.8 | 351.1–631.3 |
| branches | 106,745.300 | 692.500 | 154.14 | 98,787.6–120,912.7 | 659.9–861.4 |
| calls | 35,110.550 | 203.450 | 172.58 | 28,237.2–40,947.8 | 194.1–439.2 |
| fibonacci | 39,424.350 | 282.700 | 139.46 | 37,306.3–45,540.0 | 274.5–548.7 |
| arrays | 12,864.000 | 122.850 | 104.71 | 10,488.7–16,382.9 | 74.1–171.4 |
| maps | 13,128.000 | 87.400 | 150.21 | 11,298.0–15,708.9 | 71.4–149.4 |

The entry workload's actual JIT median is 1.845 microseconds, with a
1.627–3.153 microsecond range. This includes the SDK/native entry protocol and
the per-call native-status assertion, and does not establish native arithmetic
throughput. JIT results for the other six workloads are unsupported, not zero
time or interpreter fallback measurements.

The two process medians independently show the same large VM gap. For arithmetic,
VM/Lua is 231.63 in the forward process and 212.42 in the reverse process. Arrays
show more noise: 132.77 and 104.27 respectively. The pooled ratios summarize
this run; they are not estimates for all Kagari or Lua applications. BP01 did
not collect a CPU profile. The subsequent BP02 diagnosis below investigates
interpreter costs separately and does not justify removing runtime checks.

Separate setup medians for the arithmetic fixture, six samples each:

| Stage | Kagari milliseconds | Lua milliseconds |
| --- | ---: | ---: |
| Engine/state initialization | 70.790 | 0.085 |
| Source to artifact/chunk | 277.291 | 0.015 |
| Artifact verification/preparation | 109.586 | — |
| Runtime initialization | 69.848 | — |
| Program link / Lua module initialization | 3.135 | 0.001 |

The compiler responsibilities differ as described above. These values are not
included in execution times. The first release build was reported by Cargo as
1 minute 45 seconds; the timed driver invocation reused those products and
recorded a 2.677-second build/rebuild step. Both build observations are excluded
from execution. Whole process durations (17.062 and 15.316 seconds) include setup,
warmups, measurements and output, and are not script-only execution times.

Raw data: `target/lua-comparison/20261003T060227Z/results.json`, accompanying
`run-0.csv`, `run-1.csv`, JIT diagnostics and `build.log`. The earlier
`20261003T055918Z-check` run was a single-sample correctness smoke check and is
not pooled into the performance result. The driver records source and binary
hashes for reproducibility; target data can be regenerated with the command above.

Validation passes: all default-input checksums, the empty/single-element regression
test, strict workspace/all-target Clippy, formatting, the structure checker
(658 Rust files, zero violations/exceptions), diff checks and the eight production
dependency boundaries plus the ABI build graph. Lua remains confined to the
benchmark package. The unchanged language conformance matrix was not rerun.

## Interpreter diagnosis (BP02), 2026-10-03

Reproduce on x64 Windows with 64-bit Python:

```powershell
uv run python scripts/profile_lua_comparison.py arithmetic branches calls fibonacci arrays maps
uv run python scripts/profile_lua_comparison.py --source-forms byte_state
uv run python scripts/profile_lua_comparison.py --source-forms byte_state --executable <saved.exe> --pdb <matching.pdb>
```

By default the driver builds just the benchmark with the workspace
[`profiling` profile](../../Cargo.toml) (inherits Release, `debug = 2`). Pass
`--executable` and `--pdb` together to sample a saved pair without rebuilding.
Each invocation saves the pair, hashes, metadata and per-workload `samples.json`
under `target/lua-comparison/profile/`. Use `--source-forms` or `--micro-ops`
for the other matrices. Keep ordinary Release timing separate: optimized images
with and without debug information need not have the same machine code or RVAs.

Read the three views as **overlapping**, not additive, percentages of all RIP
samples:

- `symbols`: physical functions. DbgHelp must report a covering symbol size or a
  matching x64 unwind range. Unverified nearest symbols remain diagnostic candidates
  only; `unresolved_fraction` includes these samples. Ordinary Release PDBs may
  omit private functions.
- `source_lines`: physical source locations (often the call site of an inline).
  `missing_source_fraction` includes both unresolved functions and missing lines.
- `inline_leaves`: only the innermost inline per sampled address. Inspect
  `addresses[].inline_frames` for the full innermost-first chain, not a runtime
  call stack. Optimized line tables, instruction scheduling and sampling skid
  limit attribution; a line's share is not its independent cost.

The Windows sampler uses [DbgHelp symbol ranges](https://learn.microsoft.com/en-us/windows/win32/api/dbghelp/ns-dbghelp-symbol_info),
[function tables](https://learn.microsoft.com/en-us/windows/win32/api/dbghelp/nf-dbghelp-symfunctiontableaccess64)
and [inline contexts](https://learn.microsoft.com/en-us/windows/win32/api/dbghelp/nf-dbghelp-symqueryinlinetrace).
If [`llvm-symbolizer`](https://llvm.org/docs/CommandGuide/llvm-symbolizer.html) is
on `PATH`, it also checks verified main-image RVAs where DbgHelp returned no
inline chain. The outer name or source location must agree. `llvm_inline_samples`
counts samples enriched this way. Without LLVM, or on a reported symbolizer
failure, DbgHelp alone may miss inlines even when physical coverage is high.

The historical BP02 run below used `CARGO_PROFILE_RELEASE_DEBUG=2` for private
Rust symbols at optimization level 3. Its first symbol build took 106.228 seconds;
the recorded final invocation reused
those products and rebuilt the diagnostic harness in 3.158 seconds. Build and
setup costs are outside every sampling window.

After three checked warm calls, each fresh process repeatedly executes one VM
workload for ten seconds. No observer or Lua hook is enabled during this window.
The sampler selects the target thread with the highest accumulated CPU cycles,
briefly suspends it, reads its instruction pointer and always resumes it before
symbol resolution. Intervals have deterministic 1.5–2.5 ms jitter. Local PDBs
resolve optimized Rust symbols without ETW/system profiling privileges. Windows
CPU recording was unavailable (`wpr -start CPU -filemode`, policy error
`0xc5585011`); no system recording was active or left running.

The machine, Rust/Cargo versions, features, default Cargo parallelism and cache
conditions match BP01. Workload processes run sequentially, with no concurrent
agent-started build/test. CPU affinity/frequency/background activity remain
uncontrolled. The final sample has zero thread-context errors in all six cases.
These are instruction-pointer sample shares, not exact exclusive CPU times or
call stacks. Inlining folds some work into callers, brief suspension perturbs
execution, and C/system libraries without private PDBs can resolve to a nearby
export (for example `_NLG_Return2`); those labels are not evidence of unwinding.
An initial run with minimal release symbols was discarded because private Rust
functions also resolved to misleading adjacent public symbols.

| Workload | Samples | Frame access/checks | Termination state | Instruction fetch/clone | Dispatch/loop/report | Slots/value copies | Allocator exports |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| arithmetic | 4,249 | 23.21% | 10.03% | 12.10% | 22.33% | 13.70% | 0.00% |
| branches | 4,269 | 22.75% | 9.53% | 12.56% | 22.00% | 12.60% | 0.00% |
| calls | 4,250 | 22.19% | 10.54% | 10.66% | 17.81% | 11.13% | 4.45% |
| fibonacci | 4,250 | 17.34% | 7.15% | 12.07% | 16.56% | 10.71% | 8.07% |
| arrays | 4,242 | 18.95% | 8.77% | 11.36% | 19.52% | 13.55% | 4.76% |
| maps | 4,231 | 17.06% | 6.85% | 8.53% | 14.13% | 9.60% | 11.84% |

Buckets are disjoint resolved symbol families; unlisted symbols account for the
remainder. Frame access includes `ExecutionStack::{validate_top,current,current_mut}`;
termination is `ResourceState::termination`; fetch is `ExecutionFrame::next_instruction`;
dispatch includes `Executor::{run,dispatch_instruction,report_operation}` and any
inlined handlers, so it is not all dispatch overhead. Slots include frame local/
register reads/writes, `RootSet::set`, and `Value` clone/drop. Allocator exports
are `RtlAllocateHeap`/`RtlFreeHeap`, without caller attribution. The ordinary
no-observer `Runtime::observe_execution` path additionally accounts for
2.20–3.01% of samples.

Independent counting passes use a Kagari execution observer and a Lua instruction
hook, outside the sampling window. Counts include the entry and script callees;
different opcode semantics prevent treating them as equivalent units of work.
GC counts and allocations come from the uninstrumented window, normalized by
complete calls. The live-object counter is adjusted by reclaimed objects to
recover total GC-heap object allocations; it does not count Rust allocations.

| Workload | Kagari instructions/call | Lua instructions/call | GC collections/call | GC-heap allocations/call |
| --- | ---: | ---: | ---: | ---: |
| arithmetic | 750,014 | 250,007 | 0 | 0 |
| branches | 960,016 | 309,968 | 0 | 0 |
| calls | 240,014 | 110,007 | 0 | 0 |
| fibonacci | 262,691 | 120,400 | 0 | 0 |
| arrays | 96,030 | 42,012 | 2 | 1 |
| maps | 81,030 | 24,012 | 5 | 2,001 |

The shared bottleneck is the per-instruction runtime protocol. The loop in
[`executor.rs`](https://github.com/kagari-lang/kagari/blob/9b3c9e94774fd36e43c66e8c55750a7b06b2f558/crates/kagari-vm/src/executor.rs) accesses the current
frame repeatedly, and operand handlers access it again. Each access validates
execution state, active-session identity and the top frame scope in
[`frame.rs`](https://github.com/kagari-lang/kagari/blob/9b3c9e94774fd36e43c66e8c55750a7b06b2f558/crates/kagari-runtime/src/frame.rs). Register writes also
validate the value's heap ownership through root slots. `next_instruction`
clones a bytecode enum on every dispatch; the measured x64 sizes are 264 bytes
per `BytecodeInstruction` and 104 bytes per `Value`. Even scalar slot operations
use the general value/root representation. Arithmetic alone performs 250,003
`LoadLocal`, 100,002 `StoreLocal` and 100,003 `LoadConst` instructions, in addition
to 200,001 binary operations and loop branches/jumps.

Calls/recursion add frame/root allocation costs. In this historical baseline,
each successful map lookup constructs a heap-backed `Option` result. The fixture
performed 2,000 gets plus one map allocation,
matching the measured 2,001 allocations and five collections per call. The zero
GC collections in scalar/call workloads exclude GC pauses as the cause of their
large gaps. Both container workloads still spend substantial samples in the same
frame/check/fetch paths.

Measured priorities for a subsequent optimization are to consolidate repeated
frame/session access within safe execution boundaries, avoid cloning whole
instructions, and reduce redundant local/constant moves in verified bytecode.
Compact scalar/root storage and heap-backed `Option` results deserve separate
evaluation after that. Preserve cancellation, observer program points, host
reentry, generation checks, roots and trap cleanup. This checkpoint changes
diagnostic tooling only; no speedup is claimed.

Raw files are `target/lua-comparison/profile/{workload}/samples.json` and
`execution.log`, plus `metadata.json`, binary/PDB/source hashes and build logs.
The final six windows contain 25,491 samples and validate every returned checksum.
The diagnostic CLI and ordinary benchmark regression are checked independently.
Strict workspace/all-target Clippy, formatting, structure (659 files, zero
violations/exceptions), empty/single-element regression, all fifteen ordinary
release smoke routes, Python syntax/document links and diff checks pass. No
production source changed, and the full language-contract matrix was not rerun.

## Compact image sharing and reload

Build the ordinary storage probe separately from its allocation-counting image.

```sh
cargo build --release --locked -p kagari-lua-benchmark --example runtime_storage
target/release/examples/runtime_storage --sharing 32 32 shared bytecode
target/release/examples/runtime_storage --sharing 32 32 fresh bytecode
target/release/examples/runtime_storage --reload
target/release/examples/runtime_storage --publication 1024 8
target/release/examples/runtime_storage --publication 4096 16
```

The publication probe runs equally sized groups of persistent actors on worker
threads. All actors share one installation and reuse one typed tick handle. It
checks each actor's static counter and the current helper result on every call.
The steady control times 128 ticks per actor. Successive reloads change only the
helper body, then add one static per publication and read it from the helper.
Each reload row reports the synchronized post-publication tick wave, its call
latency percentiles, and a separate publishing time while workers are idle.
Candidate checks and preparation, actor startup, and percentile sorting are not
timed. Each phase discards two warmups and prints seven samples as CSV. Use
`--check --publication 32 4` to validate the three paths without timing claims.

The sharing arguments select 1–128 actors and 0, 32 or 128 extra functions.
Zero selects the fixed scalar control. The other sizes add public functions to
the fixed struct, trait, static and generic fixture. Each run exports one
stripped Compact artifact and reports its executable fingerprint. In shared
mode the host links it once before recipient sampling and creates actors on
that exact linked image. In fresh mode each recipient gets an independent
provider installation and independently decodes and links the same bytes.
The fresh-only `install` row includes these costs. The `attach` row covers actor
creation and typed binding. Each actor returns 42, and actors in the static
fixture each observe their own counter advance to 1.

Three warmups precede eleven lifecycle samples. With `--features diagnostics`
the same sharing modes report allocation requests and byte deltas. The warmed
lifecycle asserts balanced teardown. Shared code and its warmed page pool live
outside the recipient samples. In fresh mode, each linked program is dropped
within the measured release. MIR retention and raw backing-address observations
belong to the legacy runner.

The reload mode checks and links the original and a fresh candidate, prepares
an update against the original lineage, then measures publication separately.
Its five timed routes use 5,000 helper calls each. A script static retains the
old closure between calls. It checks that the old body keeps +10 across
publication, while its ordinary helper changes from +1 to +2. A freshly created
candidate closure adds +100. The after-release row verifies that clearing the
static removes the callable before measuring current code again. Its timing
covers execution after the host has released the script root. GC and retired-code
reclamation checks live with the Runtime's retained-body tests.

Prefix either mode with `--check` to run the behavioral assertions once without
printing timings. The sharing check also verifies that a typed entry handle from
one fresh installation is rejected by a different installation of the same
artifact. The shared actors use entry handles from their common lineage.

The original default storage, revision and memory fixtures remain under
`examples/runtime_storage` for the documented NC collection deferral. They rely
on the withdrawn concrete `Vec` provider. The original storage runner and MIR
mode are available in the [legacy checkout at be9ad49df](https://github.com/kagari-lang/kagari/tree/be9ad49df/benchmarks/lua-comparison/examples/runtime_storage).
The [previous sharing and reload results](../../docs/performance-baseline.md#shared-program-and-prepared-reload-acceptance-windows-2026-11-09)
used different installation and reclamation boundaries. Freeze new Compact
baselines before measuring regressions.

## Execution architecture diagnostics (HP00)

Allocation and protocol counters are opt-in and separate from timing:

```sh
cargo build --release --locked -p kagari-lua-benchmark --features diagnostics
target/release/kagari-lua-benchmark --diagnostics
target/release/kagari-lua-benchmark --diagnostics --source-forms
```

On the development macOS machine, prefix Cargo commands with
`DEVELOPER_DIR=/Library/Developer/CommandLineTools`. Diagnostic builds reject
throughput mode. Rebuild without `--features diagnostics` before timing; the
ordinary driver does this automatically. Neither allocator nor runtime counters
are compiled into the default build.

Each diagnostic entry reports its first execution (`phase=cold`), checks two more
warmups, then reports a fourth execution (`phase=warm`). Each source-form/protocol
probe now starts with a freshly linked runtime; preparation/linking stay outside
these counters. Host entry/result retention and ordinary GC are included. Counts cover successful system
allocation/reallocation requests, bytes requested and net allocated bytes on the
current thread; net bytes may be negative when GC frees earlier allocations.
They are not peak memory or bytes retained after collection. `live_objects_delta`,
`provider_units_delta` and `root_registrations_delta` are signed retained-occupancy
differences, not cumulative allocations or reclamations. `completed_cycles` is a
completed-cycle difference. Dropped Host leases remain registered until collector
service drains their notices; reading these snapshots performs no cleanup.
Runtime counters report method/shared and scoped interface-call preparation attempts,
environment allocation attempts, closed metadata graph admission attempts and prepared-region exits
to ordinary dispatch. They include same-thread synchronous reentry. Cold counts include first-call descriptor preparation; they do not measure
instruction cost or time saved. The HP00 warm baseline used one shared runtime
for source forms, so differences in GC/live deltas require that context.

`TRANSITION` reports actual successful value/scalar/initialization bank capacity
changes, initialized cell bytes, committed frame parameter assignments and new
Runtime memory-scope Host registrations. Cloning/importing an existing Host lease
does not register it again. Execution-root examinations count directory/bank/
dependency reads, including holes and retries, rather than unique live roots.
`reallocated_capacity_bytes` counts old bank capacity offered to realloc on
successful growth; it does not measure physical copying or force a move.
Borrowed direct Native arguments are not counted as frame copies. Scalar paths
without collection can legitimately report zero root examinations/admissions.

The legacy storage probe used a nonallocating `execution_backing` snapshot for
initialized and reserved execution and control buffers. These historical
snapshots exclude managed payload backing, immutable code, external Rust state
and allocator overhead. The Compact sharing probe reports allocation requests
and net byte deltas at its recipient boundaries. The original storage workload
and its retained-backing measurements remain with the NC deferral.

Source-form diagnostics also run a separate 2,500/5,000-iteration protocol matrix:
fixed versus alternating interface receivers, and fixed versus alternating receiver
and generic argument types. The alternating receiver changes at the same callsite;
i32/i64 arguments use two statically typed callsites and all four receiver/type
combinations. Independent Rust checksums check receiver selection and results.
A separate `T: Ord` comparison probe measures witness preparation that unbounded
identity calls do not exercise. These probes do not replace or modify the frozen
Lua comparison fixtures.
The scoped-layout probes exercise generic aggregate construction and access.
`layout_operand_preparations` counts first-use preparation of a function's exact
layout operands, separately from scope preparation and full compatibility comparisons.
Closed operands prepare at linking, outside execution counts. Compare both iteration
sizes and cold/warm phases to distinguish application preparation from per-access work.
Closure scaling probes also pass a nonempty argument list alongside a captured
managed object, with fixed versus alternating closures at one callsite. They measure
whether argument packing/capture publication scales with invocation count; their
checksums distinguish the selected capture. These diagnostic probes are separate from
the unchanged `capture_cell` Lua parity workload.

On macOS, use the ordinary release binary for stack sampling:

```sh
DEVELOPER_DIR=/Library/Developer/CommandLineTools uv run python scripts/profile_lua_macos.py arrays maps
DEVELOPER_DIR=/Library/Developer/CommandLineTools uv run python scripts/profile_lua_macos.py --source-forms shared_generic interface byte_state string_calls
```

The current `PROFILE_DONE` record reports completed GC cycles and changes in live
objects, root registrations and collector backing bytes, plus provider units
before/after the window. These are retained-state observations, not cumulative
allocation counts or total Runtime memory. `PROFILE_LAYOUT` separates stored-cell,
Host-root carrier and scoped-view sizes; frame payload estimates use the actual
stored-cell type. The historical allocation tables above used the retired
collector's cumulative counters and cannot be regenerated from these net deltas.

The driver records hashes/environment and samples five seconds inside a ten-second
warmed execution window (three Kagari warmups for original workloads, six for
source forms including their paired warmup pass). Observer instruction counts are collected afterward;
Lua hooks run before the window. These are wall-clock stack samples, not exclusive
CPU percentages. Run sampling, counters and throughput serially, without concurrent
builds/tests. Keep generated output under ignored `target/` and durable conclusions
in the active execution plan or performance report.
