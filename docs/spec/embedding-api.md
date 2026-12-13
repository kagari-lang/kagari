# Kagari Embedding API Specification

The SDK exports the Runtime-owned `Engine`, `Program`, `SharedProgram`, `Runtime`
and typed callable handles. A `Program` is the verified executable linked against
independently authorized providers. It creates actors with `runtime(Limits)`.
Actors share code and sealed providers while each owns mutable script state, roots,
Host capabilities and pending work. The [`kagari` examples](../../crates/kagari/examples)
show complete artifact, source, Host loan, Native, DTO, async and AOT routes.

## Source packages

With `source`, `SourceSession::core` selects Core and Alloc. With `stdlib`,
`SourceSession::standard` selects Std documents and the standard package profile
as well. `compile_source` checks a loose document. `compile_package` consumes an
acquired `ProgramInputs` package selection, physical source bytes and aliases.
Each result pins the checked capture and its environment. Runtime linking remains
independent of source acquisition.

## Native operation adapters

`HostPackage::bind_native(&id, operation)` binds an authorized declaration.
Use a Rust function with zero through four sealed scalar arguments and a
scalar, `Option<scalar>` or `Result<scalar, NativeFault>` return. Use
`typed::<N>()` for a `NativeFn` with exact codecs, or `GenericAdapter::plain`
and `GenericAdapter::configured` for explicit scoped schemas. Open schemas
must match the declared binders even when concrete arguments coincide.
Linking separately checks the selected application, storage and callbacks.
Host services and receiver loans retain their own registration methods.
Use `cx.scalar_arg::<T>(index)` for an exact scalar. A managed owner is
bound once with `cx.bind_storage::<Metadata>(&value, lane_count)`. Pass
the resulting `BoundStorage` and a field index to checked lane operations.
The handle keeps no heap loan across allocation or script calls.
For a short operation, `GenericAdapter::borrowed` gives the callback
a `BorrowedLane` over one declared prefix of a unit-metadata receiver.
Parameter zero is the receiver. Subsequent arguments and the result
must be builtins or the exact projected element. The borrow can inspect
length, read exact scalars, look up an element or replace it from an
argument. Only the current invocation can produce its `LaneOutput`.
The callback cannot invoke script, allocate script objects or grow storage.
A provider receives no raw slots or unrestricted
references. A scoped value, callback or variant may be used only in its
invocation and live descendant scopes. See the
[module examples](../native-registration.md#registering-operations-in-a-bundled-module).

## Direct source preparation

`engine::source::prepare(&checked, &lowering)` returns a verified executable
without encoding an artifact. `engine::source::export(&checked, options)` produces
a portable artifact. The source facade shares checked lowering and verification
between the two routes. Code generation consumes a verified product, with no
source session or actor required.

## Authored source providers

Extend a source session with `with_providers(snapshot, evidence, cancel)` using
the selected authored documents and their callback-free executable contracts.
A separate Runtime provider package is authorized through `HostPackage`.
The SDK checks exact provider owners, source capture, package scope and evidence
before admitting a program. The engine verifies exact imports and storage against
its own sealed bindings before returning a linked program. Names and imported
signatures alone confer no Host or Native registration authority.

## Declaration export

`declaration_export::ModuleDecl` describes an authored module document and keeps
its canonical module identity. Declaration export and semantic queries inspect
source before executable preparation. They do not install Native callbacks or
transfer compiler facts to an engine.

## Source snapshots

A session owns source and overlay revisions and query settings. `set_source`,
`load_source`, `bind_module` and `close_overlay` update that session. A captured
snapshot remains valid independently of later changes. Explicit snapshot checking
keeps package selections and physical module identities. Editor overlays take
precedence over supplied base text. `prepare_session_snapshot` applies the
session's convenience default profile to loose recipient packages.

## Installed programs and public paths

`Engine::link` admits a verified executable against the engine's providers and
returns `Program`. `Program::into_shared` enables publication for that
installation. `bind::<Args, Return>(path)` selects a checked exported function and
verifies its carriers before calls. The same typed handle can be used in sibling
actors created from the linked program. A foreign program, wrong carrier or
foreign actor-local root rejects at its corresponding binding or invocation
boundary.

`function_metadata` and `public_type` expose the declared public surface.
`bind_struct`, `bind_struct_field`, `bind_method` and the interface and
Native member binding APIs require their exact type, member and application.
Reflection and DTO APIs only inspect or convert values supported by the checked
contract. Readonly capabilities do not gain write access. The APIs do not expose
raw pointers or add arbitrary types/member metadata to the installation.

### Public object types and binding errors

A binding resolves a declared public path and checks its exact type, member and
carrier contract. A different same-spelled identity or incompatible result
produces a binding error before execution. Reflection stays within the retained
public metadata and access of the selected actor object.

## Compile and load flow

1. Obtain a `VerifiedCompactProgram` from source preparation, the artifact verifier,
   or the trusted build pipeline.
2. Create an engine from `core_engine`, `stdlib` composition or `HostPackage`.
3. Link the complete verified executable and create an actor.
4. Bind typed functions or use `run_entry`/`start_entry` for the checked `main`.
5. Invoke `call` for synchronous functions or submit asynchronous work through the
   actor.

### Entry results

`Runtime::run_entry` and a completed `EntryOutcome::result` both yield an
`EntryValue` on successful execution, even when `main` returns `Err(e)`.
`EntryValue::ty()` identifies the verified return type. On the originating actor,
`Runtime::entry_failure(&value)` returns `Result<Option<EntryFailure>, ExecutionError>`.
It inspects only the outer canonical Core `Result::Err`, without running script
or formatting the payload. `Ok(Err(e))`, `None` and lookalike enums yield
`Ok(None)`.

For `Err(e)`, the host receives `Ok(Some(failure))`. `failure.payload` is an
`EntryValue` of the returned error type `E`, not a preview or trace. A heap-backed
payload has its own actor-local root and survives dropping the enclosing result.
Use `scalar::<T>()` for an exact scalar match or `string_root()` for a `String`;
other references can remain opaque. Presentation is a host decision.

### Scoped external Host entry

Obtain a scoped function with `bind_scoped` and call `Runtime::scope_host` with
the exact Host schema and Rust payload. The borrowed value is available within
the synchronous activation and obeys the same readonly, owner and dynamic loan
checks as durable external Host capabilities. The scope ends when the call
returns, traps, is cancelled or unwinds. See [Host interop](host-interop.md#external-host-access-and-scope).

## Typed Native registration

`HostPackage::install` configures authorized provider records in one transaction.
Use `bind_native`, `bind_native_loan`, `bind_host_native`, and `bind_native_storage`
for their respective checked records. Field and DTO bindings have separate
schema validation. A Rust adapter uses typed scalar/reference carriers or an
explicit borrowed receiver, with fresh scoped checking of ownership and access
at invocation. Installation and invocation errors cannot create a partially
admitted provider or silently select an unverified alternative.

## Execution cancellation and collection policy

Embedders that need cooperative interruption of active scripts enable the SDK's
`cancellation` Cargo feature. It is off by default, additive across dependencies,
and not a per-actor switch or wall-time deadline. Admission, queued/waiting
retirement, and terminal publication can still reject cancelled work in either
mode. `NativeCtx::check_cancel` and `GenericCtx::check_cancel` preserve an observed
nested failure before applying the optional execution check. Explicit use of their
`cancel()` token is independent.

Opaque roots protect values across managed allocation/backing growth. Releasing a
root does not itself collect. Do not rely on Native finalizers for prompt cleanup
during a non-allocating workload. See [execution](execution.md) for both policies.

## Retained objects and prepared calls

Actor-local opaque roots protect their referenced values across collection. They
validate the actor and exact type on import and access. Closures, created Futures
and admitted activations retain their selected executable. Ordinary calls from
any of those bodies still select the current implementation. Typed bound
functions retain a declaration and a binding domain rather than freezing its body.

## Error and diagnostic model

SDK source preparation reports stable diagnostic codes and source revisions.
Verification and linking report structured executable/admission failures.
`ExecutionError` has a `RuntimeErrorKind`, the available origin, and optional
bounded async provenance. Debug or attached source text can augment locations
without changing executable results or authority.

Constructing or propagating a script `Err` does not capture diagnostics. A Native
callback can explicitly call `NativeCtx::capture_backtrace() -> Result<ErrorTrace, NativeFault>`.
The caller owns a snapshot of the current synchronous script stack, independent
of any payload. Capture can fail on allocation; a call without script frames
returns an empty snapshot. This is not a script API.

Capture keeps at most 128 physical script frames. `ErrorTrace::frames()` resolves
them on first inspection from versioned symbols and word PCs, innermost first.
Source locations are optional.
`omitted_frames()` counts additional outer frames, distinct from a frame's
`tail_calls_elided()` flag. The snapshot retains neither script heap roots nor
the executable image.

## Hot reload API

`SharedProgram::prepare_update` validates a replacement for the current linked
installation. `publish` rechecks the expected current base, then publishes
atomically. Preserved statics and capabilities remain actor-local. An older
execution or pending Future retains its body and environment, while ordinary
inner calls select current implementations. See [module activation](module-activation.md).

## Source updates

`SourceSession::check_file_replacement` rechecks a detached captured replacement
without editing the session. `prepare_update` lowers the new checked capture against
the shared program's retained demand envelope before Runtime stages it. A checked
capture from another source profile cannot be substituted for the expected profile.
After publication the host may choose its new source baseline explicitly.

## Exact source inspection

The stripped artifact keeps exact executable origins and source manifest anchors.
When `ArtifactOptions::retain_source` is requested, the optional attachment
contains the matching authored documents. A different valid program cannot accept a
transplanted attachment. The attachment provides inspection and diagnostic text.
Source updating requires the checked, replayable source capture and environment.

## Artifact API

`CompactArtifact::from_bytes` decodes and verifies the complete `.kbc` v2 product.
The source attachment is optional. `into_parts` yields the verified executable and
attachment for whichever consumer uses them. Core/Alloc and optional Std provider
images are separate paired products. Default CLI and artifact-only Web execution
consume the same verified executable and provider contracts.

## JIT control

With the optional `jit` feature, use `engine::with_jit` before linking to enable
[JIT preparation](jit.md). The same typed handles select current bodies after a
successful update; unsupported bodies interpret unless the engine explicitly
requires a JIT entry. In JIT-enabled installations, `drive_ready()` also allows
eligible synchronous calls from interpreted async bodies to use JIT. A
`drive_observed(observer)` remains wholly interpreted, including synchronous
reentry and private branches. Async resume bodies never suspend native code.
Use an engine without JIT for interpreter-only execution.
[AOT](aot.md) uses a separate bundle of the verified artifact, per-body manifest
and trusted platform library. Mount with `AotPolicy::RequireEntry` for a required
native normal entry, or `AotPolicy::AllowFallback` for a library exporting named
functions or a program whose entry may interpret. Its manifest's single
`cancellation: bool` must match the loader's effective Exec policy before DLL
loading. Both native backends write their actual Return word PC directly to the
fixed-layout `ctx.return_pc: usize` (initially `usize::MAX`), not through a
poll/effect call. Only a successful status permits Runtime to validate a mandatory
Return origin and read the still-rooted reference result; failure does not consume
that PC or result. See [JIT return admission](jit.md#runtime-abi-and-safepoints)
and [AOT policy admission](aot.md#bundle-and-trust-contract). J07 scheduler JIT,
observer exclusion and AOT fallback selection are unchanged.

## Debugger API

An actor can observe pre-instruction points with `drive_observed(observer)` and
inspect await-parked frames using debug targets. Observing or matching a `Step`
does not pause a drive. Observations stay bound to the executing body's verified
locations and source availability. A source-free program can provide positions,
stack frames and runtime state from its verified metadata.

## Threading and isolates

Immutable checked executable products and shared program state support multiple
actors. An actor has one mutable owner at a time and its roots and Host values
stay local. Detached producer completion may wake the owning driver. It does
not run script on the producer thread or grant access to actor-local objects.

## Typed async calls, scheduling and native waits

`bind_async` verifies the async output type. An actor can create a cold Future,
submit a task or start an entry, then use `drive_ready()`. It drains the ready FIFO
until all remaining work is waiting or finished; `drive_observed(observer)` uses
the same policy with pre-instruction observation. Calls and loops do not yield
automatically, and awaiting an already-ready result continues inline. There is
no `drive_bounded` API or implicit CPU-fairness guarantee. With `cancellation`
enabled, token cancellation and an armed watchdog provide cooperative interruption,
not scheduling slices or hard deadlines. Default-off active execution has no
interruption guarantee; ingress/lifecycle and queued/waiting retirement still
check cancellation independently. GC is allocation-driven, not a fairness poll.
`pending_scalar` and `pending_string` supply detached producer handles whose
completion wakes the actor's installed waker. Host code observes task outcomes or
drains bounded task failure events. Shared wait cancellation does not cancel its
producer. Task scopes and their parked work clean up at their documented
termination boundaries. See [owned execution](execution.md#owned-interpreter-driving).
