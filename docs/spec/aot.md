# Cranelift AOT deployment

AOT compiles checked Kagari code on a build machine and deploys a native library
alongside its Compact `.kbc` v2 artifact. JIT and AOT use the same verified scalar
projection, Cranelift lowering and runtime invocation services. AOT moves
compilation out of the serving process.

## Supported deployment

The current target is x86_64 Windows MSVC with baseline SSE2, independent of the
build machine's optional CPU features. It supports the same zero-argument,
straight-line Unit/Bool/i32 functions as [baseline JIT](jit.md). Each bundle selects
the normal artifact entry. An unsupported entry fails the AOT build before
publication. Calls, loops, reference-bearing values, other numeric families,
suspension, Linux AOT and cross-compilation remain outside this implementation.

A build machine needs the Rust toolchain for building Kagari and an MSVC-compatible
linker for producing the DLL. CLI linking defaults to `lld-link`;
`KAGARI_AOT_LINKER` selects an explicit executable. Generated DLLs use `/NOENTRY`
and `/NODEFAULTLIB`; no Kagari runtime is linked into each script. The server needs
its Kagari host executable and the bundle, without Cranelift, LLVM, linker tools,
MIR or the source frontend. The first implementation does not produce standalone
script executables or general packages.

## Build and load interfaces

SDK features are independent:

| Feature | Capability |
| --- | --- |
| `native` | JIT preparation of an independently verified Compact entry through a supplied backend |
| `aot-build` | Compact object preparation and bundle publication. Enables `native` and `aot-load`. |
| `aot-load` | Trusted bundle loading and installation without compiler/MIR/source dependencies |

Concrete backends remain host-supplied compilation dependencies. Disable SDK
defaults for a compiler-free host. On the build machine, `SourceSession` checks
source and `engine::source::export` produces a verified Compact artifact. The
backend emits a relocatable object by projecting the normal entry of that same
artifact. `AotBuild::from_object` checks the supplied object descriptor against
the exact entry, owning module and word PCs before publication. This check
establishes metadata correspondence. It relies on a trusted backend and linker
for the emitted code.
`CraneliftBackend::for_aot` selects the baseline target; `for_host` remains the
native-CPU JIT option. AOT builds reject host-tuned configurations; the current
bundle format admits no optional CPU extensions. `NativeObjectProduct` contains
object bytes and symbolic executable metadata, separate from live page-owning
products.

`AotBuild::publish` runs a caller-supplied linker callback in a fresh sibling
staging directory. Only successful linking and complete manifest/bytecode writes
permit directory publication. An existing destination is an error, and failures
clean up the owned staging directory. The CLI owns process execution/diagnostics;
the SDK does not assume a linker executable or compile on load.

`unsafe AotBundle::load` checks the bundle before opening the trusted DLL. The
bundle owns its verified Compact artifact and the exact native entry. The host
calls `bundle.link(&engine, &cancel)` to bind installed providers and obtain a
`Program`, then uses `program.runtime(limits).run_entry(&cancel)`. This installs
the native entry on the verified code generation carried by the bundle. An
unrelated program or replacement body cannot acquire that entry by reusing a
function slot. The runtime retains the library while the code is usable.

Native-linked entries run synchronously through `run_entry`. An explicit AOT
entry either executes its native body or returns an error. Cancellation is
checked at entry and at the verified polling points in that body.

## Bundle and trust contract

The bundle contains `program.kbc`, `program.dll` and `native.kgm`; any linker import
library is a build byproduct, not a runtime requirement. The deployment artifact
retains the complete dependency Program and diagnostic origins without MIR or
source text.

The bounded manifest format includes format/build identifiers, runtime/helper ABI,
backend configuration, target/pointer width/CPU requirements, BLAKE3 digests of
the exact bytecode and image, the selected module and program-global function
slot, the exported symbol, scalar safepoints and overflow sites. The loader
resolves those slots against the independently verified artifact and requires
them to describe the normal entry and its owner. Safepoint and overflow entries
name Compact word PCs in the selected function, including space occupied by
extended instructions. The loader checks the full ordered tables against the
verified body before opening the DLL. It needs neither MIR nor source text.
Manifest, image and bytecode reads have byte limits; collection counts are bounded
before decoding elements. Unknown formats/contracts, malformed metadata, mismatched
digests/entries and unsupported CPU/target requirements are rejected before loading.
The OS loader resolves the DLL; Kagari does not implement object relocation.

Native code is trusted host code. Metadata checks and hashes prove correspondence,
not publisher authenticity or machine-code correctness. The unsafe loader caller
must guarantee correct generated code, compatible dependencies, no unwinding
through C boundaries and an immutable trusted deployment directory, including
path resolution, from validation through the last retained use. A directory
must not be writable by actors allowed to replace executable inputs. The OS may
execute library initialization before symbol resolution, so arbitrary uploaded
DLLs must not be passed to this API as if it were a bytecode verifier.

Loading uses an absolute canonical path and Windows DLL-directory/System32 search
flags, excluding current-directory discovery. Each published generation uses a
new immutable path. Installed entries and active invocations retain the library
and exact Program/dependency generations. The backend and preparation objects may
be dropped after installation. Each publication retains its own entry. The final owner
releases the library, potentially on another host thread. There is no global
native image cache or mutable DLL-global runtime binding.

The physical [native ABI](codegen-backend.md#links-and-runtime-abi) passes a
per-invocation context containing an opaque runtime pointer and immutable helper
table. JIT and AOT call through this table; persistent output contains no build
process address. The runtime checks each native poll against the admitted Compact
word PC and uses the same executable origin table as the interpreter for source
locations. A prior poll observes already-pending cancellation. Checked overflow
at a later arithmetic operation traps before that operation's poll and reports
that operation's own word PC and source span.

## Unpublished build compatibility

The loader checks the ABI and format identifiers. The build-contract fingerprint hashes normalized
source contents and Cargo manifests for the physical/executable/runtime/compiler/SDK
closure, the SDK fingerprint build script and the workspace lockfile. Build and load
must use the same fingerprint. Changes to those inputs invalidate development
bundles. Comments and test-source edits in that closure can also
invalidate products; this is deliberately conservative, not a compilation cache.

Fingerprint generation runs only with `aot-load` enabled; ordinary runtime and
contract builds do not read compiler sources. The SDK AOT build script currently
requires the repository checkout when building Rust AOT hosts, including compiler source files as hash inputs; it does not compile or
link those compiler crates into a loader-only host. Deployed binaries need no
checkout. Registry publication or distributing a smaller Rust source SDK requires
an explicit replacement for this unpublished-workspace fingerprint input policy.

## Example and verification

From the repository on Windows PowerShell:

```powershell
cargo build --locked -p kagari-cli --features aot
$env:KAGARI_AOT_LINKER = 'C:\Program Files\LLVM\bin\lld-link.exe'
# answer.kgr contains: fn main() -> i32 { 6 * 7 }
.\target\debug\kg.exe build --aot answer.kgr -o release-answer
.\target\debug\kg.exe run --aot release-answer
```

`build --aot` takes Kagari source and requires an explicit output directory.
`run --aot` is the only CLI route that loads a native bundle; it reports the
execution route and returned value as `Some(Native): VALUE`. Use it only for an authenticated, immutable
deployment directory.
`kg run <BUNDLE_DIR>` without `--aot` is a usage error (exit 2); it never probes
or loads native libraries. The [compiler-free host example](../../crates/kagari/examples/aot_host.rs)
loads the same bundle with SDK defaults disabled and `aot-load` enabled.
It explicitly installs the same `std::io` output contract as the CLI producer.
Native declarations carried by the artifact must match installed bindings before
Program publication, even if the selected entry does not call them.

`uv run python scripts/check_aot.py` builds a standalone loader consumer, verifies
its normal/build dependency graph excludes frontend/compiler/Cranelift crates,
builds the bundle in a separate producer, and removes script source. It verifies
that `kg run` rejects the bundle directory without `--aot`, that `kg run --aot`
executes it natively, and that both routes for the stripped overflow fixture
report the same word PC and source span. It launches the independent consumer
with only System32 in its tool search path and verifies native execution returns 42.
Temporary outputs stay under ignored `target/`; this script is also a Windows CI
acceptance job. Deployment-specific tests live beside the SDK loader; shared
scalar and JIT tests remain at their existing owners. Full workspace, feature and
platform acceptance remains CI work, not an implication of this focused proof.
