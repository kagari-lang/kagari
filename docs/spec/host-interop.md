# Kagari Host Interop Specification

This document defines the host interop model for Kagari, with a focus on Rust embedding.

The main goal is to let Rust applications expose types and functions to Kagari while preserving Rust-side safety constraints and avoiding unnecessary data copies.

Runtime behavior is defined in [runtime.md](runtime.md).
Execution behavior is defined in [execution.md](execution.md).

Backend abstraction is defined in [codegen-backend.md](codegen-backend.md).
For direct Host fields, see [registration](#host-field-registration),
[reads and writes](#host-field-reads-and-writes), and
[Kagari-side semantics](#kagari-side-semantics).

## Design Goals

- allow Rust functions and types to be registered into Kagari explicitly
- support efficient access to Rust-owned data without copying large objects into script memory
- preserve Rust aliasing rules at the host boundary
- keep borrowed host references scoped to a single call frame
- keep script-visible Host field and method access separate from raw Rust borrowing
- support concrete registration of generic Rust APIs

## Non-Goals

The interop scope excludes:

- transparent automatic binding for arbitrary Rust APIs
- unconstrained registration of open-ended Rust generics
- escaping Rust borrows into GC-managed Kagari objects
- a full mirror of Rust's type system inside Kagari

## Core Split

Host interop separates three concerns:

1. Kagari declarations of types and functions
2. runtime bindings checked against those declarations
3. borrow-boundary management

These concerns are related, but they are not collapsed into one mechanism.

Declarations decide what the script can name and call; runtime bindings supply implementations.
Borrow-boundary management decides how Rust-owned data may be accessed safely during execution.

## Type Registration

For structured Runtime authoring, portable type, function, method and impl facts
belong to `ModuleDecl` and the shared declaration types. `ModuleBuilder` authors
these facts explicitly, `bind` checks the callback signature and access policy, and
`NativeModule` installs the checked records transactionally. A reusable
`NativeInstallation` produces independent runtimes with their own heap, roots,
borrow tables and physical metadata slots. Rust callbacks may share captured state
only when the application chooses to capture shared state. Source analysis instead
uses authored documents and one `PackageEnvironment`.

`TypeBuilder::external` declares an external object identity. Its Kagari spelling
is `host struct Player;`, or a field-bearing declaration if the builder adds
fields. Each `field` adds a `FieldDef` with `HostFieldPolicy` for execution. Authored
`.kgr` fields spell their Kagari type, visibility and `val`/`var`, not that policy.
Neither the text nor the schema contains a Rust pointer to a live player. External
root metadata, inherent methods and explicitly declared
Kagari trait impls use the same native module and callable installation as ordinary
registered APIs. A Rust struct's methods or trait impls are never inferred from a
data schema. Runtime-owned `Opaque<T>` storage and external Host roots
use distinct access checks. Registered methods use ordinary callable contracts.

### Host field registration

The checked Host type schema owns each field's exact identity, type, visibility,
readability and `val`/`var` mutability. A binding exposes one existing, readable
field of a local Host type. It neither defines a second field schema nor grants
access across visibility boundaries.

- **Structured registration:** After defining the external type and its schema,
  call `ModuleBuilder::define_host_field(owner: TypeRef, name: &str)` to obtain
  its `HostFieldRef`, then `ModuleBuilder::bind_host_field(&field, binding)`.
  These APIs check the local owner, declared field and access; a declared binding
  slot must be bound exactly once before finishing the module.
- **Checked-source registration:** Supply `HostRegistrations { types, fields }`.
  `types` contains the matching `TypeDeclaration` schemas, including fieldless
  Host types. `fields` contains `(HostFieldRef, HostFieldBinding)` pairs for
  members of those schemas. The schema must match the checked declaration,
  including field order, types, visibility and mutability. Sealing checks field
  identities and bindings before any pending Native adapter factory runs.

Both routes use `HostFieldBinding::new(getter)` and, exactly for a mutable field,
`.with_setter(prepare)`. A nonreadable field cannot be bound; a missing setter on
`var` or a surplus setter on `val` rejects registration. A schema alone is not a
field binding. A source editor can check and navigate a field even when execution
would reject it for lack of a binding.

Lowering uses the checked field ID and exact type, not a runtime name lookup.
Bytecode records a `HostFieldRef` for each required field, with its checked owner
schema in the external type table. Source-free loading checks all carried schema
and field requirements against the receiving installation without calling the
adapters. See [bytecode](bytecode.md#host-field-instructions) and the
[structured registration tests](../../crates/kagari/src/runtime/tests/embedding/embedding_api/host_fields.rs)
and [checked-source tests](../../crates/kagari/src/runtime/tests/embedding/offline_nominal/host_fields.rs).

### Host field reads and writes

`HostFieldBinding` callbacks take a scoped `HostCallContext` and the direct
`HostRootHandle`. A get validates the live receiver and takes a shared loan, then
calls the getter and validates its protected `ValueView` result against the exact
field type. A set protects the receiver and new value, checks the value type and
live writable receiver, and takes a unique loan before calling write preparation.
Conflicting loans and readonly handles reject a set before preparation. No loan
for the write spans evaluation of the right-hand side.

Preparation receives the checked new `ValueView` and returns
`Result<PreparedHostFieldWrite, HostError>`. It performs fallible validation and
reservation without changing the target. `PreparedHostFieldWrite::new` wraps an
owned `FnOnce()` that only publishes the prepared Host state. The runtime polls
for cancellation and recorded termination after preparation, revalidates the live
receiver, then runs the guarded commit. A discarded action releases its
reservations on drop. Commit does not reenter, collect, or do fallible work; a
broken commit can quarantine the runtime and has no rollback guarantee. See
[modification guarantees](failure-semantics.md#modification-guarantees).

A set does not call the getter, read an old value, or produce an implicit log,
dirty record or hook. An adapter that needs audit, persistence or nested mutation
must implement that behavior explicitly. Temporary views and borrow tokens cannot
escape the scope; receiver, input and result protection uses the ordinary Host
scope and its cleanup rules.

## Fixed-width numeric host boundary

Portable native numeric declarations use Rust `i64`/`u64` for the corresponding
script types; standard lengths, indices and counts use `u64`. Rust `isize`/`usize`
scalar convenience adapters map to script `i64`/`u64` with checked host-range
conversion. They do not register additional script identities or aliases. An
unrepresentable script argument fails before the Rust callback is entered; a
callback needing the full script domain must accept a fixed-width parameter.

Scalar conversion does not authorize slice reinterpretation. Zero-copy native
element views of script 64-bit integer buffers use `&[i64]`/`&[u64]`, never
`&[isize]`/`&[usize]`. Actual Rust allocation and storage positions can still use
`usize`, subject to the operation-owned checks described under
[machine and resource boundaries](runtime.md#machine-and-resource-boundaries).

## Character host boundary

Rust `char` maps exactly to Kagari `char` through the ordinary typed scalar
adapters (`KagariType`, `IntoKagari`, `FromKagari` and `NativeScalar`). Typed call
arguments/results, registered fields and supported generic containers preserve
that type. Rust `u32` and single-scalar String values are not substitutes for a
character; crossing those domains requires the explicit
[character conversions](builtins.md#character-scalar).

With the optional runtime/SDK `serde` feature, `KagariSchema` supports `char` and
`Serde<T>` uses Serde's character serialization/deserialization operations, including
inside supported aggregates. It does not serialize a character into a Kagari String
or admit an integer as a character. Normal schema, value, root and scoped-borrow
checks still apply; no host reference or unchecked scalar payload is exposed.
See [typed native registration](embedding-api.md#typed-native-registration) for the
shared conversion and optional Serde limits.

## Function Registration

A source-enabled `KagariEngine::builder()` has verified core declarations for
registration authors, but no installed Native modules. To add stdlib, [compose
and install it explicitly](embedding-api.md). Application modules use the same
[registration API](standard-declarations.md#explicit-registration); neither a Rust
function signature nor a Rust trait implementation declares a Kagari API.

Declare a function with `FunctionDecl`, including its parameter/result `Type`
handles, then attach its callback with `ModuleBuilder::bind`. Signatures use the
ordinary scoped `Ty` tree. Manual external-ID callbacks explicitly attach a
`HostCallPolicy` for argument passing and effects. Common native entries retain
that checked declaration and its complete dependency closure; there is no second
runtime function registry or inferred signature authority.

Given `host struct Player;`, the declaration `native fn bounce(p: Player) -> Player;`
takes and returns a handle of that same type. Checking the call neither requires
a passing annotation nor infers a Rust loan from the caller’s aliases.
A Native entry exposing an external handle in a parameter or result, including
a nested type, requires a Host policy at registration and executable admission.
It must match the actual binding; absence does not mean `Owned`.
At invocation the runtime validates the actual handle and acquires any required
short loan before callback entry. A conflicting reentrant call fails before its
callback runs; call cleanup releases the acquired loan on success or failure.

Declared Host parameter types provide expression context before
argument checking, including nested containers and empty Array literals. The same
parameter comparison rules apply to script and host calls: an argument that exits
the enclosing function on every path produces no parameter value and does not
invoke the host callback. Arity checks, inner diagnostics and incompatible values
on normally completing paths still reject compilation.

External-ID callbacks are authored with `native::host::callback` and bound through
`ModuleBuilder::bind`. They receive `(&mut HostCallContext<'call>,
&[ValueView<'call>])` and return `Result<ValueView<'call>, HostError>`. The callback
must work for every call lifetime; it cannot keep a call's view in persistent Rust
state. The context exposes the exclusive Runtime and a call-scoped borrow guard;
it cannot be constructed by hosts.

The existing Native/caller source protects callback inputs. HostResourceScope
owns callback locals and borrow leases without copying all parameters into another
root pack. `protect` and `retain_temporaries` explicitly add local protection when
needed; `retain` creates a genuine escaping RootedValue after scope validation.
`convert_value` builds through the ordinary converter and publishes the result
into the Host scope before conversion locals retire. A returned managed value
enters the Native pending result before Host cleanup. Borrowed results reject
before their scope ends, and cancellation/resource termination is checked after
the callback even when it returns a business error or handles a nested error.

`read_string` lends protected UTF-8 to a closed callback. That callback can print
or copy a bounded prefix, but cannot retain the text or reenter Runtime while the
payload is borrowed. CLI, compiler-free AOT and browser output sinks use this
access; browser output also enforces byte and message caps. Host call traces
store bounded detached snapshots, not managed values or roots. Reentrant calls
append to the logical root's trace in invocation order; recording an error stores
its kind without reopening managed data after termination or quarantine.
The public registry/function invoke bypasses are removed; Host invocation goes
through Runtime effect, cancellation, signature and source validation.

`kagari_runtime::execution::reentry::reenter(context, loaded, function, args)` drives the existing explicit
frame executor synchronously. The loaded handle and FunctionRef select a linked
call route; ordinary call selection resolves its current implementation within the
active execution's program. Argument and result representations are checked
against the linked signature, and arguments
must contain valid references owned by this runtime. The return is a RootedValue;
keeping it alive retains the object across subsequent GC and host operations.
Outer frames and borrow guards remain live while nested calls run. Borrow conflicts
are checked across these scopes, and each scope releases only its own resources.
An ordinary nested trap may be handled by the host. Cancellation or resource
termination, including VM-stack, Native-stack and native conversion exhaustion,
remains recorded for the root even if the host ignores the error. The first termination
and origin survive ordinary observer failures; EngineFault/quarantine takes
precedence, as defined by [failure semantics](failure-semantics.md).
Nested calls share the session's frame stack and debugger observer. Breakpoint and
trap snapshots include suspended callers at their actual call instruction, plus
the nested frames. The synchronous callback path currently uses the interpreter.

`SharedBorrow` and `UniqueBorrow` Host parameters reserve the actual root object.
Shared passing narrows a writable handle for the callback without changing the
caller's handle. Conflicting arguments reject before invoking the callback; scope
cleanup releases reservations
already acquired for earlier arguments. A Rust-side borrow token identifies its
borrow table, frame, epoch, object, type and mode. It expires when the frame ends;
it is neither a script value nor a durable root handle.

Runtime::host_scope creates explicit temporary scopes and validate_host_borrow
checks tokens; the old enter_host_call and mutable borrow-table access are removed.
Scopes participating in a root retain its options/version until the last scope
ends. Root and lease cleanup is unconditional after traps, cancellation, stack exhaustion
and quarantine. Direct host operations outside script execution use the same scope
implementation with runtime defaults and do not implicitly create a script root.

Common native callbacks use their canonical qualified declaration name in host
call traces, such as `demo::limit` or `demo::api::limit`. The
[runtime offline example](../../crates/kagari-runtime/examples/offline_host.rs)
encodes shared declarations in KBC before installing an implementation, calls the
linked entry through ordinary rooted native frames, and retains trace inputs,
immutable configuration access and candidate initialization across reload.
Run `cargo run -p kagari-runtime --example offline_host`.

`NativeModule::to_declaration` produces cold, address-free `ModuleDecl` metadata
for executable authoring and validation, not HIR. Its names can be used directly
with other checked declarations, but required owners and contracts must still be
supplied and validated. KBC serializes the common Native, external schema and
exact Host field requirements through codec-owned records.
The standalone host declaration format and its reader are removed.

Loading checks all required common declarations against installed bindings without
calling them, including unused schemas, trait references and carried Host fields. It rejects
missing or conflicting identities, signatures, access policies, passing styles,
effects and storage capabilities. Documentation is outside the semantic contract.
Canonical encoding uses only referenced definitions and their ancestor closure;
independent scopes and unrelated definitions do not change semantic identity.
Binding compares complete contracts; a matching fingerprint alone is insufficient.
[Artifact limits](artifacts.md#logical-layout) apply before encoding and hashing.

`HostFunctionEffects::may_read_immutable_configuration` is part of the binding
contract and function fingerprint. It permits snapshot configuration reads during
candidate initialization, subject to declared effect and borrow contracts. Inputs and results
must be owned value-only shapes (scalars, String, Tuple, Option and Result);
containers and opaque handles are rejected, including nested occurrences. The host
must supply an immutable snapshot, not live mutable service state. Declaring this
bit does not override any other forbidden effect.

Text output is opt-in. Source-enabled SDK hosts can pass `Some(kagari_stdlib::io::bindings(write))`
to `install_standard_library`; source-disabled hosts pass the same bindings to
`kagari_stdlib::portable::installation`. Passing `None` omits `std::io`. The
`std::io::{print, println}` functions take a `String` and call the sink once with
a borrowed `&str` message and a suffix (`""` or `"\n"`). The sink writes both
in order. It may stream or copy within host limits but receives no runtime or
reentry capability. Sink errors are ordinary Host failures. No sink runs during
authoring or compilation.

Source uses ordinary imports or qualified calls. Neither function is an implicit
name. Standalone analysis can check the authored declarations without a sink. An executable artifact that requires
`std::io` still needs a matching installed binding before publication; its own
metadata cannot supply the sink.

The compiler checks authored Native signatures. Source-enabled SDK hosts prepare
matching Rust adapters and callback-free evidence through the
[authored provider API](embedding-api.md#authored-source-providers).
`KagariEngineBuilder::install` and `install_all` retain structured, execution-only
`NativeModule` values; they do not contribute declarations or aliases to HIR.
Compilation and executable admission do not run the Native callbacks.
Source may call demo::echo directly, import demo::echo with an optional alias, use
a nested import group, or import demo as a module alias. Source paths use double
colons; the module identity and its actual declaration IDs select the binding.
The std namespace is reserved. Ambiguous function/module paths and unspellable
declaration paths are rejected. Unknown imports and duplicate import aliases
produce source diagnostics instead of disappearing during lowering.

Authored provider documents and separately checked executable evidence can be
shared across requests, not a prior parse or lowering. Each request lowers and
checks the declarations it needs against current inputs. Snapshots retain their checked declarations,
signatures and documentation keyed by canonical declaration names. A name resolves
only when the queried snapshot contains the matching declaration; it does not carry
source locations or checked facts from another snapshot.
Analyzer's `FileQueries::source_function_at`, opened with `file.queries()` after importing
`kagari_analyzer::AnalyzerQueries`, returns the ordinary callable target at a
free-function callee or import without executing code, including through source
facades. Definition and member queries use the same checked declaration identities.
New analysis uses the current source snapshot and parses its documents afresh, even
if the text is unchanged. Correct neighboring functions remain queryable after import
or call errors. Host calls require installed bindings and are excluded from scalar
constant evaluation.

The source call boundary supports scalar and nested Tuple, Array, Map, Set, Option
and Result signatures. Key/element eligibility follows the declared
[collection protocols](builtins.md#collection-types), not a fixed scalar whitelist:
HashMap keys and HashSet elements require checked `Eq + Hash` (including `char`);
Map/Set interfaces do not impose those bounds themselves.
Composite arguments use `Owned` passing: shared mutable objects retain their
identity, and tuples retain value semantics. This does not provide a Rust borrow
lease or make an unrooted view an owning GC root. Owned arguments reject frame-scoped
host borrows even inside nested tuples; script containers cannot store them.
Arguments stay rooted during the
callback; longer host retention requires an explicit rooted handle. Both argument
and result checks inspect nested members and standard enum tags, reject foreign
or stale heap references, and observe execution termination while traversing.
Argument mismatch prevents callback execution. A result mismatch rejects the
result without rolling back effects already performed by the callback.
External Host types resolve in source annotations and call signatures by declaration
identity. Direct imports, module aliases and source facade re-exports preserve that
identity. A field-bearing `host struct Player` is still a handle, not a
constructible struct or a runtime-owned opaque object. Its [comparison rules](value-semantics.md#identity-requires-statically-known-object-operands)
do not depend on how the declaration reached the checker.
Ordinary definition queries expose the checked declaration identity. A parsed
document supplies its own source location; it does not supply the Host schema.
Erroneous applications retain the base target, and immutable snapshots retain
their original native declaration facts after provider inputs change.
Nominal host references survive public ABI encoding and generic function
instantiation. Lowering collects required type declarations and their transitive
member references in identity order, including dependencies used only in source
signatures. Unused catalog types are omitted. Linking checks these complete
contracts before publication, even if there are no host calls in the program.
`HostHandle` is a separate execution representation; script heap objects cannot
satisfy an opaque host parameter's representation. Runtime nominal identity,
ownership, borrow and escape checks still apply. This does not authorize host
handles or borrows as default script heap payloads. The checked durable-root
exception for interface payloads is defined under [Interaction with Traits](#interaction-with-traits).
Explicit Kagari trait implementations use the ordinary ImplDecl, InterfaceTable
and NativeDeclaration contracts. Their concrete applied signatures require an exact
method roster and matching receiver, parameter and return types after associated-output
substitution. Source checking and portable verification retain these checks; Rust
trait implementations alone supply no Kagari witness. Passing styles, receiver
capabilities and effects remain checked native binding facts.

Host methods are callable through their receiver: `player.read_score()`. The common
function declaration owns the explicit self parameter and member signature once;
ModuleBuilder binds the callback to that declared method. Installation checks the
complete declaration/binding closure, and loading rejects missing or mismatched
native imports even if the external type schema is installed.

Analysis resolves method targets without starting a runtime. HIR retains the receiver
expression and member identity even when arguments have errors. source_function_at
returns the checked callable target; ordinary declaration/documentation queries use
its owning view. Lowering evaluates the receiver first and each explicit argument
once, then emits an ordinary native import. Methods are not free-function exports
through a type namespace. Canonical declaration identities select calls and retain
declared effects and borrow checks.
Receiver borrow leases use the ordinary host call scope, including cleanup after
failure and rejection of conflicting synchronous reentry. Method source calls,
artifacts and existing JIT fallback share this execution path. Opaque receivers
remain managed Native identities or valid scoped borrow tokens, not external Host roots.
Public host function, type and module re-exports retain their offline declaration
identities through source facades. The import graph resolves the final binding once; name resolution,
signature catalogs and navigation consume it. The original source dependency is
retained for linking even when all calls target hosts.
For example, `pub use demo::echo as call; pub use demo as service;` permits clients
to import `call` or `service` from the facade, or call `facade::call(...)` and
`facade::service::echo(...)` through a source module alias. These calls retain
ordinary lexical shadowing and require the original host symbol's identity and
matching runtime binding; re-exporting grants no additional authority.
[Authored Native provider tests](../../crates/kagari/src/engine/tests/authored_providers.rs)
exercise checked Host fields. They decode the same schema and field
requirements from the artifact and execute through the separately supplied Rust
bindings. Analysis of a declaration does not install a provider.

Required bytecode declarations now link mandatorily before module
publication, including artifact reloads. Compiled host calls use registry-owned
slots; labels remain declaration and policy metadata. A wrong runtime cannot
reuse a coincident slot. Loading executes no callbacks. See [bytecode.md](bytecode.md)
and [artifacts.md](artifacts.md) for the executable and encoding contracts.

## Passing Styles

Host parameters distinguish between:

- owned values
- shared borrows
- unique borrows

This is the minimal set needed to model Rust interop safely.

Conceptually:

```text
Owned
SharedBorrow
UniqueBorrow
```

These remain host-boundary concepts even though Kagari itself does not implement Rust-style borrowing internally.

## Ordinary Owned Values

Owned values are appropriate for:

- small copyable Rust scalars
- values intentionally marshaled into Kagari
- script-owned wrappers

Examples:

- `i32`
- `bool`
- `String` when copying is acceptable
- small POD-like structs

Owned passing is simpler but may be too expensive for large host-owned structures.

The registered representation determines conversion and borrowing:

| Script input | Owned Rust `T` | Rust `&T` | Rust `&mut T` |
| --- | --- | --- | --- |
| Ordinary GC DTO | Independent schema-directed conversion | Rejected | Rejected |
| Runtime-owned opaque target | No implicit move | Checked payload loan | Checked payload loan with installed editing capability |
| Registered Host root handle | No implicit snapshot | No generic Rust conversion; use the installed Host adapter | No generic Rust conversion; use the installed writable Host adapter |

DTO schema registration exposes data fields only. Rust methods and Rust trait
implementations supply no script members or Kagari trait evidence. Declare each
host member and bind its callback explicitly. Opaque and external Host declarations
require bindings appropriate to their storage and declared access. A separate DTO
snapshot and opaque representation use distinct explicit binding types. The
[value conversion guide](embedding-api.md#typed-native-registration) describes
the finite derive/Serde subset and directional converters.

## Native payload accounting

Runtime-owned custom payloads implement the standalone collector's unsafe
`GcObject` provider contract, including their own resumable ScanState, complete
edge enumeration, constant-time `ObjectCharge`, mutation and Drop rules.
`NativePayload` selects an automatic schema registration; it no longer supplies a
`trace(Value)` or fallible accounting callback. `NativeData` and `native_data!`
retain the safe fixed-data route. Its payload is stored inline in an edge-free
GC representation; arbitrary traced providers construct through branded
`NativeType::create_with` and their reviewed GC constructors. NativeInit exposes
scoped allocation and storable object admission, not Runtime execution services.

One Native script identity traces its concrete payload and actual executable
dependencies. The GC identity retains a sealed payload descriptor, while the
installation owns its factory closure and captured Host state. Payload metadata
contains immutable type/provenance facts; data does not acquire a module-state
edge merely for being nominal. A fixed-data payload
and its identity are two physical GC objects, each shallow allocation accounted
once. Provider bytes include only exclusively owned indirect backing; referenced
objects, shared metadata and external host resources are separate. Report actual
capacities where available and identify unobservable allocations as excluded.
These contributions measure GC pressure, not process memory or a language quota.

Accounting/scanning callbacks cannot allocate, panic, reenter or inspect managed
peers. Allocation and checked mutation commit the actual owned charge. Sweep
releases that ledger without calling the provider again. Replacements publish the
new concrete payload before changing identity/revision; the old payload becomes
ordinary GC garbage. No RootedValue lease is stored in a managed field to hide a
missing edge. Fixed-data loans keep graph, scan coordinates and backing unchanged.
Completed writes survive a user error or panic; heap loans end before panic is
resumed. This grants no general mutable access to arbitrary traced fields.

These are implemented public provider APIs. Existing application-authored
[source-free managed payload tests](../../crates/kagari-stdlib/src/tests/execution/native_boundary/native_boundary_payload/managed.rs)
exercise private managed callback edges, alias mutation, reentry/GC, rootless
cycles and retained-old/current-new selection. Full collection reconstruction
remains with [NC](../native-collections-plan.md). See [GC accounting](runtime.md#gc-heap)
and the [reservation failure contract](failure-semantics.md#modification-guarantees).

## Registered payload loans

An instance `MethodDecl` may explicitly set `receiver_access` to
`ReferenceAccess::Shared` or `Mutable`. HIR selects the method by its Kagari `self`
and signature, not by a Rust receiver loan. Lowering takes the loan requirement
from the selected member's registration into the executable contract. The common
`bind` adapter and installation validator require agreement with the callback.
Owned/raw callbacks cannot silently claim the borrowed receiver contract.

The borrowed callback takes `&mut LoanContext` and an outer argument tuple whose
first element is `&T` or `&mut T`. It must work for every loan lifetime and return
an owned, static result. Temporary Native receivers use the call's protected
source slots rather than owning Opaque handles. All owned argument converters
finish before Rust references are lent. LoanContext borrows only execution polling
state; `LoanContext::poll` provides cooperative cancellation;
it exposes no script invocation or heap allocation. Captured runtime handles
still encounter the ordinary non-reentry checks during Opaque access.

Opaque adapters validate Rust mappings and installed receiver capabilities before
argument conversion, then validate/root the entire input pack and decode owned
arguments before acquiring the payload loan. Complete-pack roots remain until
result conversion finishes. The existing GC guard releases access before result
allocation and on errors/unwind; completed writes remain visible. Mutable access
requires the installed fixed-data proof, not merely the callback's `&mut T` type.
Traced and managed registrations do not gain arbitrary editing.
External Host field adapters enforce their declaration and binding facts through
the independent Host access boundary described below.

## Protected Native values

Ordinary inferred Native callbacks return scalars through NativeScalar or return
a ValueView with their Native call's lifetime. ValueHandle reads use the same
protected view; root() explicitly requests ownership and rejects non-storable
Host values. Raw payload reads lend a higher-ranked reference to the
actual provider's retained codec, excluding Runtime execution and collection for
that reference's duration. Operation guards keep source coordinates across
reentry and release their active flag on normal return, error and unwind.

Native enum/array allocation and enum payload reads return protected call-lifetime
views. A successful short conversion transfers only its result into the Native
suffix before removing preparation; failure and unwind remove the whole child
suffix. Ordinary scalar results need no source result cell. Enum field access
validates the supplied variant identity and ordinal before exposing the field.
Diagnostic origin forwarding preserves the target's layout/payload and the original
carrier's detached trace. Runtime named-enum construction uses explicit owning
inputs/results at the Host boundary instead of bare unrooted transport values.

## External Host access and scope

Host-owned state stays outside runtime-owned payload storage. A script receives a
direct capability to a registered Host root, not a Rust reference. A
`HostRootHandle` identifies the issuing registry, `HostObjectId`, runtime type,
schema epoch and ABI fingerprint. `retire_host_root` requires the exact live
handle and fails while that object has a shared or unique loan. After retirement
the object is absent from lookup and enumeration, but its ID is reserved for
the rest of that registry's lifetime. The schema epoch describes the schema;
it is not an object generation. Independent runtimes may use the same numeric ID.
`Runtime::register_host_root` issues this registry-local handle; `host_root_value`
wraps it as a managed handle. Readonly capability restricts writes and unique
borrows through that handle, not changes through other authorized aliases.

A Future holding player A's handle does not pin A's registration or snapshot
its fields. A later field read validates the handle, schema and access, and
borrows the root for that operation. If A was retired,
the read fails before the adapter runs; registering player B with the same schema
cannot redirect it. Shared reservations may overlap; a unique reservation conflicts
with any other reservation on that object, including during synchronous reentry.

`Runtime::with_host_scope` and `Runtime::execute_scoped` support these independent
Host calls. Import a rooted Host value into the scope and invoke the checked entry
with an explicit `ExecutionContext`. The scope protects argument and result views
without creating owning roots for temporary transport. A call-lifetime `ValueView`
cannot escape its scope. `scope.retain` validates the value and returns an owning
`RootedValue`; this can protect a live Host handle for Rust. It
neither extends a loan nor makes that value admissible in script storage.

Ordinary script heap fields, array elements and module statics do not accept a
direct Host root, including inside nested tuples. Computations have a different
boundary: a managed Native value or same-registry root may be retained in a
closure, cold Future, capture cell or parked frame. Admission checks reachable
active loans and operation guards, including inside tuples or behind mutable
aliases. It need not prove a retained root is still registered;
retention alone never grants access. See [owned interpreter driving](execution.md#owned-interpreter-driving).
Scope and call cleanup release protected values and active loans on success,
error or supported Rust unwind. Completed writes are not rolled back. See [failure semantics](failure-semantics.md),
[scoped entry](embedding-api.md#scoped-external-host-entry) and the
[manual adapter tests](../../crates/kagari-stdlib/src/tests/execution/native_boundary/native_boundary_conversion/host_adapter.rs).

## Kagari-Side Semantics

Declare a readable field on a `host struct` to expose it with normal member
syntax. `player.hp` invokes the getter; `player.hp = next` invokes the prepared
setter if `hp` is `var` and the handle authorizes the write. `player.hp += 1`
is rejected. `player.hp = player.hp + 1` is a read, checked computation and a
separate write, **not** an atomic read-modify-write. Use an ordinary registered
method such as `player.increment_hp()` when the host must perform the update as
one operation under its own synchronization or transaction rules.

An assignment captures the root and dynamic indexes once before the right-hand
side, then resolves intermediate identity-bearing projections at the current
location when committing. For `player.stats.hp = rhs()`, if `rhs()` replaces the
child that the `stats` getter returns, the write uses the new child of the captured
`player`; rebinding the `player` variable does not retarget the write. No final
write runs if the RHS fails or exits early. See [evaluation and assignment](value-semantics.md#evaluation-and-assignment).

A getter can return an ordinary GC-managed object. Mutating a field on that
object never calls the Host setter or copies it back into Rust state. A fresh
snapshot remains a snapshot; use `val` fields on a DTO when it should not invite
nested writes. To expose independently mutable Rust child state, return its own
registered Host handle or expose methods that act on the parent. For example,
`player.stats.hp = next` reads `stats` and sets `hp` on that child handle; it is
not a nested Host operation. A `val stats` prevents replacing the field, not
using an independently writable child. The getter must return a handle with the
appropriate capability; parent access does not supply a loan or authority to the
child. There are no nested Host path views, tuple copy-back through a Host field,
or atomic compound Host field writes.

## Generic Host registrations

A Rust generic function does not imply an open Kagari API. The module may
expose distinct concrete functions, or explicitly declare Kagari binders, bounds,
parameter/result types and the operations a generic Native implementation needs.
The selected application must satisfy that declaration; a callback cannot add
new implementations during resolution. An ordinary generic native type and its
storage descriptor must agree on the supported nominal applications. An external
Host type itself has no binders, but it can be an argument to a generic function
or type. See
[explicit registration](standard-declarations.md#explicit-registration).

## Binder Traits

The implemented [conversion traits](../../crates/kagari-runtime/src/native/conversion.rs)
are KagariType, IntoKagari and FromKagari. KagariType describes installed Rust
mapping facts; bindings prepare their closed signature once. IntoKagari encodes
through ConversionContext to a protected ValueView; FromKagari returns owned Rust
data or a retaining handle. Input views cannot become borrowed Rust output.

Composite conversions share checked child types, bounded recursion/work and
source-local protection. Fixed mappings are separate from per-value conversion
effects. Neither Host access nor Opaque receiver loans provide blanket conversions
from arbitrary Rust references. Native callbacks decode one prepared argument
pack and stage their result through NativeCall.

## Guarded Call Boundary

Call sequence:

1. host creates a call frame guard
2. arguments are marshaled into frame-scoped values
3. script executes
4. frame guard is dropped
5. all host borrows associated with the frame become invalid

This structure provides a clean lifetime boundary without requiring Rust's borrow checker to be reproduced inside Kagari.

## Interaction with Reflection

Host interop and reflection remain distinct but composable.

Behavior:

- host types may opt into reflection
- host objects may expose metadata for tooling, diagnostics, or reload validation
- reflective reads over host objects are limited to declared reflection metadata and adapters
- reflective writes over host objects are privileged tooling operations, not the ordinary mutation model
- ordinary script mutation of host-owned state uses direct field writes or declared methods

Reflection is defined in [reflection.md](reflection.md).

## Interaction with Traits

Rust traits and Kagari traits have independent declarations. Implementing a Rust
trait on a struct exposes no script member or impl. A callback may use that Rust
implementation after the host explicitly declares or references a Kagari trait,
registers its impl and binds each required member through the ordinary module API.
Registering a DTO schema supplies neither those members nor Rust reference access.

A specialized function or method may use a generic bound to select the installed
Kagari implementation for an interface construction. The
[host interface example](../../examples/host-interfaces.kgr) demonstrates this with
Reader<Item = i32>. The capability retains the selected native table, associated
outputs and supplying generation. It uses ordinary payload admission and scoped
native calls: durable host roots remain checked, borrowed references do not become
storable, and synchronous reentry retains borrow validation and cleanup.


The [trait table example](../../crates/kagari-stdlib/examples/host_trait_table.rs)
registers runtime-owned `Opaque<Counter>` separately from a Kagari `Readable` trait
and its explicit impl. The bound `get` callback takes a checked shared loan and calls
Rust's `RustReadable::read`. The example compiles authored source, decodes KBC,
checks the linked trait table and invokes the Native method with an Opaque root. Run `cargo run -p kagari-stdlib --example host_trait_table`.

To pin a script trait for a native installation, select its defining module from
an independently compiled, verified program with `DeclarationCatalog::with_verified_modules`.
`ModuleBuilder::reference_trait` accepts the public trait's portable declaration
path and returns the `TraitRef` used by `trait_impl`. This records a mandatory
requirement for the importer; it does not define the trait or grant access to a
private declaration. Native adapters, reserved protocols and duplicate pins
cannot be introduced through this API.

When authoring a Runtime-only implementation, the host declares each method's
signature and callback with
`MethodsBuilder::define_method` (or `define_method_with` for method-local
parameters, bounds or requirements). For example, a `Counter` implementation of
`Reader<Item = i32>` declares `read(self: Counter, amount: i32) -> i32`.
`associated_type` binds `Item`; omitting a source default leaves its body with
the trait owner. Binding checks the adapter against the declared method. The
authored impl independently must match the visible trait after substitution.
Changing only the owner's `amount` type does not update the installed contract.

Source resolution uses only authored declarations and importer-package scopes.
An installed pin neither creates a dependency alias nor tells the compiler to
emit a trait reference. The compiler emits references from checked uses and
executable requirements, including checked declaration requirements where no
method is called. Portable verification checks each carried reference against
its reachable defining module. At load or reload, Runtime independently checks
installed requirements in the importing module's reachable executable closure.
An authored installation's independently recorded requirements are checked even
without an emitted reference; an explicit `ModuleBuilder::reference_trait` pin
also requires a matching carried reference. Selecting only the trait owner is
not the same as selecting the importer. An unrelated, unselected importer does
not impose its requirements on the program.

Comparison covers the exact public identity, unused members, associated outputs
and which methods have defaults. An otherwise valid artifact can therefore load
in an unpinned Runtime and fail before publication in a pinned Runtime. Default
body changes with the same ABI still obey the separate executable, installed
body-authentication and [reload contracts](module-activation.md); a trait pin is
not a transitive freeze of ordinary bodies. See the
[portable trait pin fixture](../../crates/kagari/src/engine/tests/package_inputs.rs).

An authored Host `impl` follows the [trait and protocol rules](traits.md#standard-protocol-identities).
Separately, a Runtime-only `ImplBuilder` can record the portable contract for the
trait application, receiver and associated outputs. Rust code can supply callbacks for declared Native members,
but Rust trait membership never creates a Kagari impl. Ordinary DTO schema registration
also creates no methods or trait impls.

Signature analysis and artifact verification check the complete output schema,
input/output bounds, receiver and substituted method signatures against the
owning trait's checked ABI, even without calls.
Linking requires an identical registered table and bound callbacks for mapped
methods. A script implementation of the same applied trait for that host type
is an overlap; associated outputs do not distinguish implementations.

A concrete host receiver satisfies static bounds and may convert to a fully bound
dynamic interface. The ordinary interface table selects a verified native import
through the shared installation, effect, cancellation and borrow checks. Artifact
verification checks the exact implementation identity, method signature and binding.
The interface retains only a checked durable `HostRoot`; temporary borrow tokens
cannot be boxed. It keeps its linked execution version across
reentry and hot reload. Hosts must explicitly root retained interface objects;
this keeps the interface alive, without transferring host object ownership to GC.
Runtime downcast syntax remains future work.

Run `cargo run -p kagari --features stdlib --example host_interfaces` for
[the complete binding example](../../crates/kagari/examples/host_interfaces.rs).
It pins the public `Reader` contract, binds `Item` and declares and binds `read`,
then uses the same installation for static calls and boxed
interface dispatch after KBC decoding. Its runtime-local Counter root remains
host-owned. Compilation uses authored declarations; Runtime matches the installed
contracts without executing callbacks at admission.

Trait-system behavior is defined in [traits.md](traits.md).

### Host conversions

`From` and `TryFrom` may have a Host source or destination. They are Kagari
trait implementations, not Rust storage codecs, casts or requests to manufacture
a handle. The [orphan and overlap rules](traits.md#coherence-guidance), the
substituted signature (including `TryFrom::Error`), and the implementation body
are checked as for other conversions. A reverse `into` or `try_into` call still
requires the [canonical blanket impl](builtins.md#conversion-protocols).

For `impl From<Player> for HealthSnapshot`, a body reading `player.hp` reads the
live object through its checked field adapter. If that handle has been retired,
access fails **before** the adapter reads storage; creating another `Player`
does not redirect the handle. In the other direction, a body returning `Player`
must obtain a genuine handle, for example from a declared lookup. Returning an
`i32` instead is a type error; neither the impl nor generated `.kgr` supplies
storage, a callback or authority to construct a Host object.

## Interaction with Security

Host interop is part of the security boundary.

Behavior:

- host APIs are opt-in exposures
- host reflection is separately gated
- dynamic loading and powerful host services are available only through installed host services

Security behavior is defined in [security.md](security.md).

## Host interop scope

The implemented boundary includes explicit type and function registration, owned
value conversion, runtime-owned Opaque and checked access to direct Host handles. These
contracts do not grant arbitrary open Rust generic registration, automatic
reflection, borrowed returns or unrestricted Host mutation. Scope-bound Host
values cannot escape into script-owned storage or across suspension.

## Native async producers

Native producers, source async functions/closures/blocks, host Task scopes and
structured composition share the owned interpreter. The SDK exposes borrowed driving
Calls and Runtime polling, not a separate native execution loop. The
[async executable contracts](../async-execution-design.md#executable-contracts)
define the checked handoff.

`TaskScope.spawn<T>(fn() -> Future<T>) -> Result<Task<T>, SpawnError>` uses ordinary
registered declaration/binding metadata and checked callable coercions, including
generic `F: Fn() -> Future<T>` forwarding. Admission does not invoke the factory.
`Task<T>.cancel()` requests cooperative cancellation without driving script.
Native `NativeCall` exposes these admission/control operations without exposing
an independent task driver. `SpawnError` is the canonical `core::task` enum with
ScopeClosed, CapacityExceeded and DispatchUnavailable variants; it describes only
failed admission, not later execution or business failures.

Task terminal publication is once-only and precedes notification. Consuming a Host
report releases admission capacity; retained script Task aliases keep the same
cached result and remain independently awaitable. A retained scope capability
keeps closed-state observation, without extending the Host dispatcher's lifetime
after owner drop and cleanup retirement. Async admission validates actual retained
values transitively, including receivers hidden by interface views. Top-level
storability alone does not authorize retention across suspension.

Native Future registration separates cold typed input capture from an owned start
adapter. An operation identity and one result slot are reserved before external
submission. Immediate/deferred completion uses the same checked output type;
conversion into managed values occurs only under the owning driver. Endpoints
retain no runtime references, frame borrows or unrooted Values. Cancellation hooks
are bounded and invoked at most once; duplicate/stale completions are harmless.

### Completion transport foundation

`native::completion::CompletionRegistry` provides bounded operation reservations
with opaque registry/slot/generation identities. Reserve before submitting external
work; pass the typed `Completion<T>` endpoint to the provider and retain the single
`Operation<T>` consumer on the owning driver. Publication stores one owned payload
and then wakes; Accepted, Duplicate and Stale distinguish the outcomes without
executing script. Registering a waker rechecks already published data under the
same lock. Wakes are hints; the payload remains durable until claim or retirement.

The consumer polls Pending/Ready/Retired. Claim disarms the cancellation hook and
releases capacity; cancel/drop discards queued payload and invokes a bounded hook
at most once. Terminal cleanup detaches payload, waker, hook and reservation before
host destruction. Payload/waker destruction, hook invocation and disarmed-hook
capture destruction are independently contained: one unwinding panic cannot skip
the other cleanup or reservation release. Repeated retirement does not retry them.
Host callbacks and destructors run outside transport locks; waker clone and wake
are also contained. A cleanup panic faults the registry, prevents new admission and
is reported as EngineFault. If claim cleanup fails, the undelivered payload is
discarded under containment rather than converted or returned as success.

A live operation retains its first cancellation hook even when registration reports
an existing registry fault: already submitted external work still needs cancellation
on retirement. Duplicate or retired hook registrations are rejected. A poll that
observes an existing fault does not claim the result; the driver must retire that
operation. Cancel/drop remains available after a fault and releases capacity exactly
once. Exhausted generations never wrap or become reusable. The producer endpoint
keeps only weak references to result storage and the registry, so retained late
endpoints cannot keep completed payloads or reservations alive.

Rejected duplicate/stale payloads remain producer-side data; their destruction is
not consumer retirement. Containment applies to unwinding Rust panics, not process
abort or a double panic during unwinding. If destroying a caught panic payload
itself panics, the secondary panic payload is deliberately retained to prevent
recursive cleanup failure.

### Registered cold producers and VM waits

`ModuleBuilder::bind::<Async<A>, R>` binds an explicit `fn(A) -> Future<R>` declaration using the
catalog's unique checked `NativeStorageLayout::Future` role. `NativeStorage::future`
provides sealed runtime payload storage with exactly one invariant output parameter.
The [authored core Future](standard-declarations.md#ownership-and-installation)
uses this Runtime-owned storage without an optional provider. Application
producers use the engine's checked declaration catalog. Typed SDK calls and
scheduling work without source/native features.

Calling a producer captures traced script values without invoking its Rust callback.
The first await removes the cold state, roots the captured values, reserves bounded
operation capacity, converts owned arguments and invokes the callback once. It
receives `A` and `Completion<R>`, returning `NativeStart::Ready(R)` or
`NativeStart::Pending` with optional bounded cancellation. Submission failure
retires its reserved endpoint, including any result published during submission.
Custom result conversion runs only in the exclusive driver. Both the Future's
nominal type and the resumed output are checked against the waiting frame's scope.

`RuntimeConfig::async_limits.max_pending_operations` defaults to 1024 and must be
nonzero. A pending wait belongs to the owned execution session. Cancellation,
owner retirement and runtime destruction release it; provider cleanup panic
quarantines the runtime. Guarded retirement releases all frame windows before
destroying frame owners, contains pending-consumer and owner-control cleanup
independently, and continues releasing roots and sessions after a failure. A drain
that discovers quarantine also retires the remaining inactive owned sessions,
even if their handles are retained. Runtime destruction includes retained standalone
owners in this guarded drain. Late endpoints cannot restart or retain the execution.
MIR lowering, encoded bytecode `Await` and VM Waiting are implemented. Independent
bounded MIR/bytecode flow checks reject uninitialized resume reads and statically visible host capabilities live across an await.
Runtime checks remain mandatory for actual values and active native/host resources.
The SDK admits typed invocations through `call_async` (borrowed driving Call) or
`submit_async` (result-only PendingCall plus `Runtime::poll`). Argument conversion
and rooting precede cold admission; the factory and exactly one returned Future
layer run only when scheduled. Future-valued outputs are not implicitly flattened.
See [typed async calls](embedding-api.md#typed-async-calls-scheduling-and-native-waits)
for bounds, context and cleanup guarantees.

Backend `Runtime::start_future` remains a lower-level primitive: it queues a supplied
script or native Future, which the first drive claims. Cancelling that queued owner
before its first drive releases its root without claiming the cold Future. Backend
owner wakers and retirement draining retain their low-level contracts; they are not
SDK start/drive aliases.

### Shared Task waits

The SDK host creates a managed scope with `Runtime::create_task_scope` and passes
its rooted `scope.handle()` as a typed TaskScope argument. Script spawn admits a
deferred factory; Runtime polling or a driving Call advances it. Awaiting a Task
registers a dependency, never recursively drives its producer. Successful and failed
outcomes are cached in the sealed Task payload. Managed terminal records retire
automatically, independently of retained Task handles and diagnostic event consumption.
Completion detaches registrations before waking waiters; wakes never execute script.

Custom `create_dispatched_task_scope` scopes retain `spawn_task`, explicit `Runtime::drive_task` and host
report consumption as a distinct backend integration. They are not the managed SDK
scope API. Structured `join`/`try_join` branches use the same native-wait lifecycle;
closing a branch detaches its Task wait without cancelling the shared producer.

`RuntimeConfig::async_limits.max_task_waiters` is a nonzero runtime-wide bound,
defaulting to 4096. It counts unresolved Task waits, including independent owned
Future roots. A wait exceeding this limit terminates its execution with resource
exhaustion. Completion, cancellation and execution retirement release registrations.
Self and transitive cycles trap before registering or parking; a queued target is
not driven implicitly to resolve a cycle. Waiter cancellation never cancels a target,
including a target owned by another scope. Target cancellation/failure terminates
dependent waiters with the original error class and originating Task identity.

TaskFailure diagnostics distinguish local cancellation causes from Dependency. The
RuntimeError and EmbeddingError task_origin accessors retain the original Task ID
and its original cancellation cause through any number of waiting executions.
Business Err remains a successful Task output and participates in ordinary `?`.

Managed `TaskEvent::Failed` carries detached task/scope identities, failure and spawn
origin, including failures already observed by script. It is a bounded failure stream,
not successful output delivery or an unhandled-error detector. Backend `TaskReport.origin`
likewise exposes detached factory identity and the script spawn site when available.
RuntimeError/EmbeddingError traces carry bounded logical Spawn/Await boundaries alongside the original failure stack. Module/function/instruction
identity remains usable without source maps; snapshots own no roots or executable
version leases. [Error reporting](error-reporting.md#async-terminal-reporting)
defines the ordering and truncation contract.
