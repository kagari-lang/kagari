# Cranelift AOT deployment

AOT compiles independently verified Compact bodies on a build machine and
ships a trusted DLL alongside the exact `.kbc` artifact. It shares the
[projection, Cranelift lowering, frame admission and Runtime helper ABI](codegen-backend.md)
with JIT. No compiler is needed in the serving process.

Offline compilation uses canonical call sites. In-process links between
JIT entries, dynamic closure groups, installation-specific primitive
selection and the initial-image allocation leaf do not become DLL
dependencies. AOT still shares checked field, array and enum operations,
the executing literal table and exact fault and return PCs. Rebuild
unpublished native bundles after changes to the context layout. Keep
the producer, loader, target and layout checks paired.

## Supported deployment

The target is x86_64 Windows MSVC with baseline SSE2, independent of optional
build-host CPU features. A bundle can contain multiple eligible synchronous
bodies, including functions with arguments, closures and managed operations
supported by [JIT](jit.md). Unsupported bodies remain in the bytecode program;
Runtime selects the exact callee and may interpret it. Scheduler-driven work
in AOT installations remains interpreted; J07's synchronous scheduler JIT support
does not change this policy. An entered native body neither suspends nor replays
in another backend. Linux/macOS AOT and cross-compilation are not supported.

The producer emits one COFF object with Cranelift `ObjectModule`. The SDK runs
`lld-link` (or the executable named by `KAGARI_AOT_LINKER`) with `/DLL`,
`/NOENTRY` and `/NODEFAULTLIB`. A definition file supplies the exports without
putting every symbol on the command line. Windows stack probing is inline;
operations such as floating-point remainder use the invocation's helper
context. The object must not require an external code relocation. The DLL does
not link a copy of Kagari Runtime.

## Build, load and publication

The offline producer lowers the verified artifact's
[integer policy](value-semantics.md#explicit-integer-arithmetic) for every
canonical body. The digest binds the exact bytecode to the bundle.
Host optimization flags and loader settings cannot override the policy.

| SDK feature | Capability |
| --- | --- |
| `jit` | Prepare eligible bodies in memory with Cranelift at link/update |
| `aot-build` | Prepare a Compact object and publish a Windows bundle; enables `aot-load` |
| `aot-load` | Load and mount trusted bundles with no compiler, MIR or Cranelift in the dependency graph when defaults are disabled |

`program::aot::AotBuild::prepare(artifact, cancel)` projects the verified artifact
and emits all eligible bodies. It returns `None` if none are eligible. It does
not require or synthesize `main`; use `has_normal_entry()` if the caller
requires an AOT implementation for that entry. `AotBuild::publish` links in a
sibling staging directory and publishes only after all three bundle files are
complete. The destination must not exist. Failure or observed cancellation
cleans up staging without replacing an existing bundle.

`unsafe AotBundle::load` accepts an absolute directory. It verifies the
artifact and the complete manifest before opening the DLL, then resolves every
listed symbol before allowing the bundle to be mounted. Call
`bundle.link(&engine, policy, &cancel)` to check the installed providers and
obtain a `Program`. Provider requirements apply to the complete artifact, not
just to the functions entered by a given invocation.

The producer fixes the installation's update mode. The Cranelift producer
builds Reloadable bundles. A Static installation rejects every script update
before acquiring the candidate, including under `AllowFallback`. Deploy a
different Static image as a new installation. The host independently selects
an entry requirement.

- `AotPolicy::RequireEntry` requires DLL code for the normal entry. Use
  `program.runtime(limits).run_entry(&cancel)` for synchronous execution;
  scheduler entry and bytecode-only successor preparation are rejected.
  Internal callees may still interpret.
- `AotPolicy::AllowFallback` accepts named exports without `main`. A Reloadable
  installation then permits a compatible bytecode-only successor.
  Current calls then select the successor,
  not code from the old DLL. Already admitted frames and retained closures
  keep their exact leases. Their ordinary inner calls still select the current
  implementation under the [reload contract](module-activation.md#live-installations-and-call-selection).

The immutable image and its library owner live with the exact code lease.
Retained executions keep the library alive; the last owner releases it. No
address is persisted in the bundle, and no code is selected merely because a
replacement reuses a body index. The SDK does not compile on load or prepare a
JIT successor for an AOT installation.

## Execution policy and return handoff

AOT shares the [native ABI](jit.md#runtime-abi-and-safepoints), including direct
publication of the actual Return word PC and Runtime validation before reading a
rooted reference result. It also shares the [execution policy](execution.md):
allocation-driven collection and default-off cooperative `cancellation`.
The bytecode is mode neutral; the generated DLL is not.

## Bundle and trust contract

A bundle contains `program.kbc`, `program.dll` and `native.kgm`. The manifest has
format/build and runtime/helper ABI identifiers, the fixed target, BLAKE3
digests, the update mode, a `cancellation: bool` and a strictly ordered sparse
body table. Hash the exact bytecode unchanged. Hash the ASCII mode name
(`static` or `reloadable`), one zero byte and the exact DLL bytes in order.
Changing the mode alone invalidates the image digest. The cancellation
field records the producer's
effective `EXECUTION_CANCELLATION` value. The loader must match it against its own
effective value and reject a mismatch before opening the DLL, even if its hashes
and other metadata are valid. See the [manifest owner](../../crates/kagari-exec/src/native_bundle.rs)
and [pre-load policy check](../../crates/kagari/src/aot/compact.rs).
Each record names a program-wide function slot, owning module, entry word PC,
reported machine stack bound and emitted text size. Export names are derived
from the function slots (`kagari_compact_<function>`). The loader bounds reads
and table sizes, checks both digests and verifies every body record against the
independently verified bytecode, including native eligibility. Compact word
PCs and the artifact's origin table remain authoritative for faults and polls.
Reported stack bounds are also checked against thread headroom at invocation.

**Native code is trusted host code.** Metadata and hashes establish
correspondence, not publisher authenticity, correctness of generated code or the
accuracy of its reported stack bound. The unsafe caller must trust the producer
and dependencies to uphold the update mode, native ABI, exact body semantics and no-unwind
contract, and keep the resolved paths immutable from validation through the
last retained use. OS library initialization and destruction can execute code.
The loader opens the canonical image path with DLL-directory/System32 search
flags; it does not discover DLLs in the current directory. Deploy replacements
at distinct immutable paths.

## Unpublished build compatibility

The SDK loader and producer check the format, ABI and build fingerprint. The
fingerprint hashes normalized sources, Cargo manifests and the workspace
lockfile that define the executable/compiler/runtime/SDK contract. Ordinary
changes invalidate disposable development bundles rather than requiring an ABI
identifier bump. Old Poll-bearing images and native products must be regenerated,
not accepted as legacy inputs. Building the AOT SDK currently needs the workspace
checkout for the fingerprint inputs. Loader-only builds do not compile or link the compiler
crates; deployed binaries need no checkout. Registry publication will require
an explicit packaged fingerprint contract.

## CLI and verification

From the repository on Windows PowerShell:

```powershell
cargo build --locked -p kagari-cli --features aot
$env:KAGARI_AOT_LINKER = 'C:\Program Files\LLVM\bin\lld-link.exe'
# answer.kgr contains: fn main() -> i32 { 6 * 7 }
.\target\debug\kg.exe build --aot answer.kgr -o release-answer
.\target\debug\kg.exe run --aot release-answer
```

Both CLI commands require a native normal entry. `run --aot` is the only CLI
route that loads the trusted bundle; `kg run <BUNDLE_DIR>` returns a usage
error (exit 2) without probing it. `Some(Native): VALUE` describes the entry
route, not the execution mode of every callee.

`uv run --locked python scripts/check_aot.py` builds a separate compiler-free
[host](../../crates/kagari/examples/aot_host.rs), inspects its normal/build
feature graph, produces a bundle in another process and removes the original
script file. The host loads the bundle without build tools on `PATH` and
asserts two actual DLL frames, zero interpreter/JIT frames and a return value
of `42`. The wide-call fixture exercises stack growth and floating remainder;
the overflow fixture checks interpreter/native diagnostic parity. A loader
test corrupts a callee record with both digests intact and checks rejection
before attempting to open the image.
