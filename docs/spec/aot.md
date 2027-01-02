# AOT deployment

AOT compiles independently verified Compact bodies on a build machine.
Deployment pairs the exact `.kbc` artifact with a trusted Windows DLL or
a [portable Wasm bundle](#portable-wasm-bundles). It shares the
[projection, frame admission and Runtime helper ABI](codegen-backend.md)
with JIT. No compiler is needed in the serving process.

Offline compilation uses canonical call sites. In-process links between
JIT entries, dynamic closure groups and the initial-image allocation leaf
do not become DLL dependencies. Both producers can emit Core-dependent entries
for known installed operations. Link checks the actual installation before
admitting these entries. Cranelift AOT shares checked field, array and enum operations,
the executing literal table and exact fault and return PCs. Both
producers use the [managed store ABI](codegen-backend.md#managed-reference-stores).
Rebuild unpublished native bundles for the mandatory `remember`
context slot, allocation offsets and header flags. Portable KBC is unchanged. Keep
the producer, loader, target and layout checks paired.

## Supported deployment

Both producers target x86_64 Windows MSVC with baseline SSE2. Only that
target can load the DLL. Each installation includes the interpreter.
Scheduler-driven work remains interpreted. An entered native body neither
suspends nor replays in another backend.

- `AotBackend::Cranelift { jobs }` builds on Windows x64 MSVC and emits a
  Reloadable object with inline stack probing. The nonzero job limit
  includes the caller. After graph optimization and coverage checks,
  workers consume independent functions. One publisher preserves sparse
  entry order and the earliest failing slot. Only a complete object may
  proceed to linking. Coverage includes synchronous functions,
  closures and managed operations supported by [JIT](jit.md).
- `AotBackend::Llvm` builds a Static image using the pinned
  LLVM 23.x tools. Set
  `KAGARI_LLVM_BIN` to the directory containing opt, llc, llvm-remarkutil and
  llvm-mc. The scalar slice includes arithmetic, comparisons, branching,
  loops, selection and acyclic direct calls among local scalar bodies.
  Recursive and other admitted scalar calls use Runtime selection and
  frame checks. A certified self-tail restart reuses the active frame
  after approval and retains cancellation polls. Reference calls and
  returns use Runtime's protected slots. Transfer-free bodies keep
  intermediate references in SSA. Exact struct, tuple and cell fields
  and fixed arrays support direct access. Constructors, array repeats,
  concatenation, literal and static loads and projected local effects
  execute through Runtime at their original word PCs. Mixed and boxed enum fields retry through
  Runtime at the same PC on a failed tag guard. The continuation uses
  refreshed banks and never replays earlier effects. Concrete instances
  across modules use ordinary bodies. Runtime checks closure environments,
  interface receivers, Host calls and allocation. Installed lowering covers
  eligible length, buffer, paired integer, floating abs and sqrt operations.
  Unsupported projections remain interpreted under partial coverage. A 64-bit host can emit Windows
  objects offline.
  Static images export only selected functions. The producer checks machine
  code, constants, unwind data, stack reports and any private probing helper
  against the linked DLL. Incomplete or inconsistent output fails the build.

- `AotBackend::LlvmReloadable { packages }` uses the same tools and
  coverage. With `None`, only Core, Alloc and Std are sealed. With
  `Some(ids)`, only the listed script packages are writable. An empty list
  seals every package. Duplicate, unknown and reserved IDs are rejected.
  In general entries only sealed callees are available for private calls and
  inlining. Mutable calls, including calls from retained closures and sealed
  libraries, use Runtime at the original call PC. The installed directory
  intersects patch authority with the deployment scope for every revision.

The SDK invokes `lld-link` (or `KAGARI_AOT_LINKER`) with `/DLL`, `/NOENTRY`,
`/NODEFAULTLIB`, `/TIMESTAMP:0` and a definition file. The PE timestamp is
fixed so build time cannot change the image digest. LLVM builds require the pinned
linker version. Both producers use the invocation's helper context for
floating-point remainder. The DLL contains no copy of Kagari Runtime.

## Build, load and publication

The offline producer lowers the verified artifact's
[integer policy](value-semantics.md#explicit-integer-arithmetic) for every
canonical body. The digest binds the exact bytecode to the bundle.
Host optimization flags and loader settings cannot override the policy.

| SDK feature | Capability |
| --- | --- |
| `jit` | Prepare eligible bodies in memory with Cranelift at link/update |
| `aot-build` | Prepare and publish a Windows bundle with either backend. Enables `aot-load` |
| `aot-load` | Load and mount trusted bundles with no compiler, MIR or code generator in the dependency graph when defaults are disabled |

`program::aot::AotBuild::prepare(artifact, backend, cancel)` projects the verified artifact
and prepares an object or LLVM IR for the selected bodies. It returns `None`
if none are eligible. Libraries can omit `main`. `has_normal_entry()`
reports emission only. Use `AotPolicy::RequireEntry` at link to require an
admitted compiled entry for this installation. `AotBuild::publish` links in a
sibling staging directory and publishes only after all bundle files are
complete. The destination must not exist. Failure or observed cancellation
cleans up staging without replacing an existing bundle.

`unsafe AotBundle::load` accepts an absolute directory. It verifies the
artifact and the complete manifest before opening the DLL, then resolves every
listed body before allowing the bundle to be mounted. Call
`engine.link_aot(bundle, policy, &cancel)` in the SDK or
`bundle.link(&engine, policy, &cancel)` at the Compact layer to check the
installed providers and obtain the corresponding program. Provider
requirements apply to the complete artifact, including uncalled functions.

The producer fixes the installation's update mode. A Static installation rejects every script update
before acquiring the candidate, including under `AllowFallback`. Deploy a
different Static image as a new installation. The host independently selects
an entry requirement.

- `AotPolicy::RequireEntry` requires DLL code for the normal entry. Use
  `program.actor_with_limits(limits).run_entry_with_cancel(&cancel)` for synchronous execution;
  scheduler entry and bytecode-only successor preparation are rejected.
  Internal callees may still interpret.
- `AotPolicy::AllowFallback` accepts named script functions without `main`. A Reloadable
  installation then permits a compatible bytecode patch.
  Replaced bodies use the new implementation. Unchanged bodies retain
  the mounted execution route. Already admitted frames and retained closures
  keep their exact leases. Their ordinary inner calls still select the current
  implementation under the [reload contract](module-activation.md#live-installations-and-call-selection).

### Native successors

For an installation with reload evidence, capture `program.patch_predecessor()`
and call `program.prepare_aot(expected, bundle, &cancel)` with a separately
loaded, complete Reloadable bundle. Use `publish` or `publish_with_cancel` on
the returned draft. Staging checks the expected digest. Publication checks
the exact installation and revision again. Each full replacement derives
a new predecessor with BLAKE3 context `kagari compact native publication step`
over the old predecessor followed by the canonical bytecode publication
digest, even if the bytecode is unchanged. Competing drafts cannot both
commit. Admission failure, cancellation before commit and stale publication
leave the installed program untouched.

The full-image path supports implementation changes with the same package
scope, arithmetic policy, entry, ordinary function identities, signatures,
visibility and ordered module contracts. Function wires may move. The
deployed declarations, layouts, providers, exports, vtables, lexical grants
and lazy initialization recipes must still match. Sealed bodies keep the
same resolved code and instruction boundaries. Existing static slots retain
their first supplier, including for actors created after publication.
A body-only bytecode patch can precede a full remount. Structural patch
extensions outside the image contract preclude this form of replacement.
`RequireEntry` checks the new normal entry after installed adapter filtering.

Guarded scalar entries may use private mutable callees only for an exact
current image. A retained closure computing `2 * damage(10)` still uses
its saved multiplier when `damage` changes from adding one to adding three.
It returns 22 on a pinned v1 actor and 26 after adoption.

The immutable image and its library owner live with the exact code lease.
Retained executions keep the library alive; the last owner releases it. No
process address is persisted in the bundle. No code is selected merely
because a replacement reuses a body index. The SDK does not compile on load or prepare a
JIT successor for an AOT installation.

## Execution policy and return handoff

AOT shares the [native ABI](jit.md#runtime-abi-and-safepoints), including direct
publication of the actual Return word PC and Runtime validation before reading a
rooted reference result. It also shares the [execution policy](execution.md):
allocation-driven collection and default-off cooperative `cancellation`.
The bytecode is mode neutral; the generated DLL is not.

## Portable Wasm bundles

The offline `kagari-wasm-pack PROGRAM.kbc RUNTIME.wasm OUT` producer
accepts a compiler-free `kagari-wasm-runtime` built for
`wasm32-unknown-unknown` and a Core package. The host supports the
zero-argument entry returning unit or i32 and an optional public
`run(i32) -> i32` function. `--omit WIRE` leaves a selected body to the VM.
Optional `--wasm-opt TOOL` runs before final module validation and hashing.
Deliver the printed BLAKE3 manifest pin independently through a trusted
channel. Run `kagari-wasm-aot OUT TRUSTED_MANIFEST_HASH` for the entry
or append an i32 argument to invoke `run`. A pin computed from an untrusted download cannot identify a
trusted producer. Code semantics and the helper ABI remain producer obligations.

The target in the format-1 `native.kgm` header selects the deployment
record. Both targets bind the build contract, Runtime and helper ABIs,
cancellation, update policy, bytecode digest and ordered sparse body
identities. The Windows byte layout is unchanged. The memory32 record
binds the exact `program.wasm` and `runtime.wasm` digests, Core feature
profile, memory and table minima, context size and fixed slot contract.
Wasm body rows contain only function, module and entry word PC.

[Admission](../../crates/kagari-wasm-aot/src/validate.rs) verifies a fresh
`program.kbc` seal and all listed coordinates. Core 1 with multi-value,
sign extension, saturating float conversion, reference types and bulk
memory suffices. The child imports unshared memory32 (one page minimum)
and a zero-minimum funcref table, both without declared maxima, plus the
four [fixed-frame helpers](codegen-backend.md#core-wasm-fixed-frames).
Only listed entry wrappers may be exported. Child segments, additional
storage and start functions are forbidden. The Runtime must carry exactly
one `kagari.build` section matching the manifest build contract and one
`kagari.abi` section matching the ABI and cancellation policy. The producer
and loader check both before instantiation. The Runtime owns initialization
and imports only driver selection and invocation. No WASI capabilities
are granted.

The [Wasmtime host](../../crates/kagari-wasm-aot/src/host.rs) supports
`UpdateMode::Static` only. It uses one Store per actor. Closing the actor
or encountering an engine trap releases that Store and all instances.
Portable `.wasm` requires Wasmtime compilation on the host and excludes
the Kagari compiler. Engine and CPU specific precompiled `.cwasm` is
outside the format.

## Bundle and trust contract

A bundle contains `program.kbc`, `program.dll` and `native.kgm`. External
project packages accompany the root in identity order as `dependency-0.kbc`,
`dependency-1.kbc` and so on. When present, ASCII `kbcfiles` precedes the
optional package allowlist and body table, followed by a nonzero little-endian
u64 count and the exact 32-byte BLAKE3 digest of each companion. The loader
verifies all packages together before loading machine code. The manifest has
format/build and runtime/helper ABI identifiers, the fixed target, BLAKE3
digests, the update mode, a `cancellation: bool` and a strictly ordered sparse
body table. Hash the exact bytecode unchanged. Hash the ASCII mode name
(`static` or `reloadable`), one zero byte and the exact DLL bytes in order.
For an explicit Reloadable allowlist, insert ASCII `allowlist`, a zero byte,
the little-endian u64 package count and each sorted UTF-8 ID prefixed by
its little-endian u64 byte length before hashing the DLL bytes. Format 1
places the same count and names after ASCII `packages` immediately before
the body count. This marker cannot be a valid body count. Changing the
mode or scope alone invalidates the image digest. The cancellation
field records the producer's
effective `EXECUTION_CANCELLATION` value. The loader must match it against its own
effective value and reject a mismatch before opening the DLL, even if its hashes
and other metadata are valid. See the [manifest owner](../../crates/kagari-exec/src/native_bundle.rs)
and [pre-load policy check](../../crates/kagari/src/aot/compact.rs).
Each record names a program-wide function slot, owning module, entry word PC,
reported machine stack bound and emitted text size.

Reloadable images export a single read-only data symbol
`kagari_entries`. It starts with an aligned little-endian u64 count
followed by that many 16-byte records in manifest order. Each holds the
u32 function slot, a u32 Core requirement (0 or 1) and the entry's
64-bit pointer relocated by the OS. A hole takes no record. Object
symbols stay local to the link. LLVM checks every COFF address relocation,
PE base relocation and linked target against the selected symbol and
its frame evidence. The manifest contains no pointers.
The trusted producer guarantees the data extent, alignment, lifetime
and native entry ABI. Before mounting, the loader rejects a missing
table, mismatched count or slot, invalid requirement or null entry.
The DLL binds the Core requirement to the same body as its code even
when a supplied manifest changes. For example, a lowered Core sqrt
requires the exact bundled Core/Alloc cohort and binding map. At link,
omit dependent entries without that installation before checking
required coverage. All imports still undergo normal authorization.
Retained code uses that installation for its lifetime.

Static LLVM images export `kagari_compact_<function>` or
`kagari_compact_<function>_core` for an installed dependency. The latter
requirement propagates from callee to caller over emitted private calls
before optimization, including calls subsequently inlined. Runtime-selected
calls check the selected body independently. Static images require every selected
symbol. Their machine reconciliation uses the linked exports and remains subject to the PE export count.

The loader bounds reads
and preflights the fixed-width body count against the remaining manifest
bytes before allocating. Body and module indexes use their encoded widths and
must exist in the same independently verified bytecode. The manifest may
name a high-index body even if the DLL contains only that body. Machine code
and linking remain subject to the [PE32+ Windows x64 image
constraints](https://learn.microsoft.com/en-us/windows/win32/debug/pe-format).
The loader checks both digests and verifies native eligibility for each
listed body. A loaded entry with local reference slots retains the shadow
root map derived during admission. A suspended caller uses that map only after
argument transfer. Compact word PCs and the artifact's origin table
remain authoritative for faults and polls.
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

## Build compatibility

The SDK loader and producer check the format, ABI and build fingerprint. A
workspace build hashes normalized sources, the Core binding map, Cargo manifests
and the workspace lockfile that define the executable/compiler/runtime/SDK
contract. Registry packages use a separate fingerprint domain covering the SDK
version, normalized package manifest (including exact internal dependencies),
SDK sources and build script. Published versions are immutable; replacing a
pinned crate locally requires rebuilding both sides from the workspace.

Use the same release for producer and loader. Do not mix workspace and packaged
bundles. Regenerate stale native products rather than accepting legacy inputs.
Loader-only builds do not compile or link the compiler crates. Packaged builds
and deployed binaries need no checkout.

## CLI and verification

From the repository on Windows PowerShell:

```powershell
cargo build --locked -p kagari-cli --features aot
$env:KAGARI_AOT_LINKER = 'C:\Program Files\LLVM\bin\lld-link.exe'
# answer.kgr contains fn main() -> i32 { 6 * 7 }
.\target\debug\kg.exe build --aot answer.kgr -o release-answer
.\target\debug\kg.exe run --aot release-answer
# For the Static producer, point both variables at LLVM 23.x.
$env:KAGARI_LLVM_BIN = Split-Path $env:KAGARI_AOT_LINKER
.\target\debug\kg.exe build --aot=llvm answer.kgr -o static-answer
.\target\debug\kg.exe run --aot static-answer
```

Both CLI commands require a native normal entry. Plain `--aot` builds with
Cranelift. `run --aot` is the only CLI
route that loads the trusted bundle; `kg run <BUNDLE_DIR>` returns a usage
error (exit 2) without probing it. `Some(Native): VALUE` describes the entry
route. The [exit status](packages.md#cli-entry-and-exit-status) follows the
same rule as other `kg run` commands. Both runs above print `Some(Native): 42`
and set PowerShell's `$LASTEXITCODE` to 42. Callees may use other backends.

With the pinned tool paths set, `uv run --locked python scripts/check_aot.py`
builds a separate compiler-free [host](../../crates/kagari/examples/aot_host.rs),
inspects its normal/build graph and removes the original scripts after
publication. With build tools removed from its environment, the host checks
two actual Cranelift frames for the wide call and one LLVM frame for the
Static entry. Both return 42 with zero interpreter or JIT frames. The Static
installation must report no patch predecessor and reject an update
before reading its input. The script
also compares overflow diagnostics from both producers with the interpreter.

The [loader tests](../../crates/kagari/src/aot/compact/tests.rs) check
callee metadata before opening the image, resolution of a missing export
and an interpreted caller entering an LLVM leaf under `AllowFallback`.
