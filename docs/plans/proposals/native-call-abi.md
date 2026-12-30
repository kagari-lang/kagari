# Native call ABI and outstanding performance gates

## Status and links

The production Cranelift JIT uses [private calls](../../spec/jit.md#private-jit-calls)
and [synchronous stops](../../spec/jit.md#synchronous-runtime-stops).
[Runtime ownership](../../architecture/runtime/calls.md#same-image-machine-calls)
and [execution semantics](../../spec/execution.md#optimized-synchronous-calls)
govern all comparisons. The [paired measurements](../../performance/native-call-abi.md)
identify the remaining gaps to the pre-walker control.

## Goal and non-goals

Close the residual per-workload and root-scan gaps without weakening
machine validation, replaying an effect or changing the collector.
Keep [general non-leaf expansion](../native-execution.md#design-required-before-general-non-leaf-expansion)
and authenticated return-address walking separate.

## Key decisions and invariants

### 1. Decisions at each transfer

Compare the final selected routes, including cold misses. A noncollecting
child can still relocate its caller's banks on a nested admission miss.
Keep both moving-root and noncollecting relocation controls.

### 2. Private calls and physical stack admission

Measure machine bytes and peak stack as well as elapsed time. Preserve
the [private handoff](../../spec/jit.md#private-jit-calls), exact call
instructions, frame linkage, checked stack bounds and veneer evidence.

### 3. Runtime transitions and root ownership

Use the [segment walker](../../architecture/runtime/calls.md#stopping-a-jit-segment)
as the baseline. Separate its time from the entire collector root phase.
Require evidence that repeated lookups dominate before considering a
per-walk cache. Never share a lookup across images or stops.

## Remaining steps and acceptance

1. Compare the remaining Bounce, Queens and Richards costs to `e4abdf99b` with
   matched inputs. Isolate the Storage slowdown against S4. Retain List, full JSON and the entire AWFY
   suite as controls. Account for register saves, cold code and per-site
   clearing before changing the emitter.
2. Isolate residual root-phase time and physical table bytes relative to
   both `e4abdf99b` and `16258e196`. Keep explicit empty evidence,
   wide-frame coverage and moving writeback. Charge all owned storage.
3. Repeat the paired controls on x86-64 and Win64. Require local gates,
   production machine checks and platform CI before broadening admission.
