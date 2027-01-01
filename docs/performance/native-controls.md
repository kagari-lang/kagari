# Native controls: execution, deployment and scale

Revision-specific controls and negative counterexamples for the
[Native plan](../plans/native-execution.md). For W6 and the current Windows
wrapping AWFY score see [workload evidence](native-workloads.md). Full
historical per-case tables, build hashes and command transcripts are retained
in Git history at commit `3fa074480`. See [compiler optimization controls](compiler-optimization.md)
for Reloadable AOT peak memory and JIT attribution.

## JV00 and JV07

macOS arm64 (M1 Max, Rust 1.100.0, Cranelift 0.137.1, Release, checked).
- **JV00 (`c3f7c69a7`):** varying Cranelift `opt_level` (`none` / `speed` /
  `speed_and_size`) gave 4.675 / 5.287 / 5.333 ns on direct loops (prep ~24–27 ms);
  smaller code sometimes created longer dependent chains—no universal `opt_level`
  assumption follows.
- **JV07 (`c3f7c69a7` → `fa09851ee`):** JIT improved 13.93× across 112 AWFY
  processes while VM elapsed rose +1.72% (DeltaBlue 435 → 459 ms, JSON 620 →
  648 ms). Always track VM regressions alongside JIT wins.

## Java reporting

On Zulu 17.0.7+7, formatting stdout lines inside the timed loop triggered
`AsVarargsCollector` class loading and C2 deoptimization of `buildTreeDepth`
before `BATCH` (Storage 28.15 → 19.62 ms at 30+11 after deferring formatting
in [AwfyRunner.java](../../benchmarks/tools/AwfyRunner.java)). Even with
deferred output, long 30+121 runs showed transient mid-run slowdowns; keep
30+11 as the fixed reference and report sensitivity separately.

## Nine-case Go control

M1 Max (`f7ddc26a2`, checked Kagari JIT vs wrapping Go 1.27.3 on the 9 micro
cases, 4 pairs): paired geomean **1.310×** (largest gaps: Towers 3.358×,
Queens 2.179×, List 1.813×; Kagari faster on NBody 0.651× and Storage 0.713×).
Keep both Go and HotSpot as independent comparators.

## NA00 baseline and attribution

M1 Max (`e6f933387`, checked Release JIT vs Zulu 17.0.7+7 and hand-written
CLIF):
- **Checked AWFY (historical baseline, not a wrapping score):** 2.293× overall
  (2.020× micro, 2.881× macro; worst gaps Storage 8.49×, Havlak 5.40×).
- **Hand CLIF (`jit_reference.py`, 4 rounds):** 17 primary kernels scored
  **1.119×** diagnostic geomean (`arithmetic` 1.004×, `calls` 1.036×,
  `struct_field_rw` 1.016×, `array_i32_rw` 1.084×). Remaining high ratios
  highlighted capture cells (`forms_capture_cell` 1.748×), polymorphic
  interfaces (`interface_poly` 1.685×) and delta history (`delta_call` 1.644×).
- **Cranelift 0.137.1 feasibility (`d68388753`):** stack maps omit last-use
  argument entries and `frame_offset` even with frame pointers; `readonly`
  metadata loads needed `can_move` to hoist. Do not assume Cranelift stack maps
  alone provide a mixed-stack walker ([root handoff](../plans/native-execution.md#root-handoff-before-frame-retirement)).

## Width and call placement

M1 Max (`e6f933387` & `04121faaa`, Release, checked). Cold placements exposed
two distinct cliffs that must be tracked separately:
- **Call placement 128/129 (last hot):** 0.0095 → 1.597 ms (**167.9×**); first
  hot stayed 1.044×.
- **Scalar staging 26/27:** 31.06 → 142.79 ms (**4.60×**); rare 23/24 hit 4.69×.
  Expanding scalar inputs (`04121faaa`) fixed 27-on from 245.1 → 31.2 µs (50k
  iters) while 26/27-off kept 50,003 private calls (1.13–1.14× called CLIF).
- **Surviving calls (`jit_calls.py`):** use `KAGARI_JIT_NO_INLINE=1` with
  `jit-call-controls` (timings) and `jit-dump` (counts) to verify 50,003 actual
  private transfers without hidden Runtime `CallClosure` fallbacks (as seen at
  the 9th closure on `d798e32e9`).

## Windows reload baseline

Windows x64 i9-12900K (`d68388753`, `embedding_jit --reload`, 5,000 iters):
- Subscribed / fixed loop: **1.037×** (1/1 JIT entry); repeated updates:
  **0.985×**; current loop with old state alive: **1.007×**; allocation after
  update: **0.995–1.007×**.
- **Critical cliff found:** invoking an old retained closure took **385.75×**
  (566.3 vs 1.48 µs; **5,002 vs 1** JIT entries) because retained frames denied
  private calls and routed each inner call through Runtime.

## Bounded repair and reload

Checked Route B baseline (`465dd6d58`, M1 Max) and P0-R4 bounded repairs kept
VM DeltaBlue and JIT Permute/List regressions visible; off-mode live/fixed loop
still exceeded the [1.03× subscription target](../plans/native-execution.md#hot-reload-acceptance).

## Cold division counterexample

M1 Max (`92ef4a3c1`, checked, 50,003 iters): a loop-sensitive Cranelift
selector vetoing divisions only inside natural loops improved a scalar loop
with a cold division (`28.59 → 24.09 µs`), but **nearly doubled** an
independent player-HP loop (`37.30 → 67.67 µs`) while 14-case AWFY geomean
barely moved (`1.003×`). **Decision:** reject the filter—aggregates can hide
severe code-layout regressions; test independent loops alongside AWFY.

## NI01 local control

Windows x64 i9-12900K (`ffdd2fec4`, Rust 1.100.1, Release, checked),
[intrinsics example](../../benchmarks/examples/intrinsics/measure.rs) comparing
VM, eager JIT and Reloadable Cranelift AOT on identical stripped KBC across
scalar (`1031`–`131072`), dynamic clamp, ASCII/mixed/emoji text, overlapping
64-byte moves and 1 MiB appends (full 39-kernel tables in Git `3fa074480`).

- **NI06 library audit (`268d36d1a` → `013d336b2`):** audited 493 → 482 Native
  map entries; moved 12 scalar/unit/bool defaults + NUL to Core while keeping
  integer `min`/`max`, `String::is_empty`, `String::default` and Std math on
  installed bindings because moving them to Script regressed VM/AOT.

## Same-machine replay

Corrected Unicode oracle replay (`af74b34df` → `a00516a88`, Windows x64, 65,536
iters, ns/iter, all compiled routes 0 VM fallback):

| Control (ns/iter or GB/s) | VM | JIT | Reloadable AOT |
| --- | ---: | ---: | ---: |
| `imin_lib` / `absval_lib` / `clip_lib` (ns) | 66–68 → 39–40 | 67–68 → 0.8–0.9 | 69 → 1.0–1.2 |
| `ascii_lib` / `empty_lib` (ns) | 74–83 → 46–52 | 68–70 → 1.0–1.5 | 70–72 → 1.1–1.4 |
| `zero` / `nul` Script defaults (ns) | 41–53 → 34–43 | 63–65 → 0.2–0.3 | 64–65 → **160–162** |
| `mixed bytescan` / `large append` (GB/s) | 0.005→0.007 / 0.016→4.62 | 0.006→1.14 / 0.015→4.40 | 0.003→0.004 / 0.015→4.18 |
| NI07 `sinval_lib` / `sinval_fn` (`be6d400a6`, ns) | 82→38 / 111→80 | 85→5.6 / 183→5.6 | 84→66 / 271→245 |

- **Takeaway:** JIT eliminated 65,536 Native/guard bridges on scalar math and
  defaults, whereas Reloadable AOT still paid 65,537 ordinary call entries on
  `zero`/`nul` and 65,536 bridges on offline Std math—tracked under
  [NI09](../plans/native-execution.md#later-intrinsic-work).
- **External demos (`996b42bf`):** all 5 demos (`ray-craft`, `planck-2d`,
  `neon-pinball`, `arena-sim`, `mini-sql`) passed 30 release `--smoke` runs
  with live reload (JIT speedups 1.4×–5.1×; reload 4–17 ms).

## Guarded call review replay

Windows x64 i9-12900K (3 fresh processes, 65,536 iters, median ns/iter):
removing the reference-argument filter on guarded prefix expansion cut the
string-parameter dynamic-bounds loop from **202.6–212.3 ns → 0.87–0.89 ns**,
matching scalar/no-param loops (0.87–1.03 ns). See [codegen review](../review/codegen.md#reproduction-and-handoff).

## Scale and delivery

Historical P2b-S probes (`8196a1c43` / `98c7ad1ce`) verified 100k-function and
1M-line source/KBC/KAPP builds and identified the 1,024→1,025 recursive
specialization boundary and 1M-word graph barrier; current large-project scale
measurements live in [scale.md](scale.md) and [scale/](scale/method.md).
