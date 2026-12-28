# Transient scripts for targeted actor repair

**Unstarted proposal, TS01–TS05.** The [roadmap](../../implementation-roadmap.md)
owns activation. No overlay format, visibility override, per-call limit
switch, SDK entry or CLI command below is an installed contract. The
[temporary program design](../../architecture.md#temporary-scripts-on-an-actor)
is a different proposal: ordinary independent programs with public game
contracts, separate statics and retained callbacks. Do not combine their
privileges or lifetime assumptions implicitly.

## Operation and lifetime

Suppose a published fix prevents a quest from becoming stuck but one
player still needs repair. The host selects that player's existing actor,
passes its rooted player and a quest ID to a typed repair entry, and
records the result. The entry checks current state, grants the missing
item and calls the game's recalculation method. It uses that actor's game
cells and services. It must not change the installation epoch, extend game
publication demands or run on unrelated actors. Unlike a [REPL](repl.md),
there is no accumulated session. Unlike [reload](../../architecture/runtime/reload.md),
the repair does not replace the game's entry points.

Completed writes survive cancellation, a later trap or script retirement.
Use a game transaction for atomic repair and recheck state after a wait.
Inspection discipline, authorization, audit and transport belong to the host;
no inferred purity policy or general security bypass is proposed.

The overlay model permits local helpers, closures, types and synchronous or
async entries. It would prohibit overlay statics, global impls and escape of
local types, closures or Futures into game storage, results or independent
work. A locally awaited Future may keep the overlay alive while parked. The
host can reuse a linked overlay for a batch, but every call must validate its
own actor and roots. Release invocation owners on return, trap, cancellation
and unwind. Dropping a host handle must never invalidate a live frame.

## Deployment

Use one verified executable route for both inputs:

- **Option A, TS01–04:** compile against matching source in a source-backed
  service or offline operations tool. A production `.kapp` server receives
  only approved bytes. Verify and link independently; never import source
  analysis into Runtime. An offline artifact can be inspected, authenticated
  under [Host-owned protection](bytecode-protection.md) and fanned
  out to multiple servers. Authorization does not replace verification.
- **Option B, TS05:** defer a `.kmeta` input until checked symbols and all
  required generic evidence are available without upstream syntax replay.
  Do not reconstruct a Sema database from a stripped [application](../../spec/artifacts.md):
  concrete layouts and instantiated bodies do not recover generic definitions
  or complete re-export scopes. Change only compiler input, not execution.

## Decisions required before implementation

1. **Access and specialization.** The overlay sketch considered a default-off
   `bypass_visibility` and overlay-local compilation of missing game generic
   instances. Neither follows from Host approval of a file. Reconcile with
   [declared access](../../spec/security.md#language-and-interface-contracts) and
   independent linking, which grants no private access and permits only
   already available concrete game applications. Without explicit authority
   reject private demands and missing applications. Never suppress a source
   diagnostic as a substitute for independent verification. Preserve type,
   mutability, provider, generation and loan checks on every route.
2. **Escape proof.** An entry signature or a bit on a freshly allocated
   closure cannot exclude later escape through cells, collections, interface
   boxes, Native storage, callbacks or captured aliases. Check the reachable
   graph at writes and transfer, including the Future passed to `spawn`.
   There is no special spawn opcode. Account for roots, queued work, retained
   leases and deferred GC before promising retirement. If escape is admitted,
   the exact code, captures and provider contracts must remain live instead.
3. **Artifact identity.** `TransientOverlay`, `KPAT` and `.kpatch` are sketch
   names, not a reservation or a new interpretation of a publication patch.
   Settle framing and collision rules with the [artifact owner](../../spec/artifacts.md)
   and specify independent rejection rules before changing the reader.
4. **Limits.** The sketch proposes tighter per-call stack and managed storage
   limits. Define interaction with existing live charge, nested calls, waits
   and restoration on all exits first. Keep [execution cancellation](../../spec/execution.md#opt-in-execution-cancellation)
   feature-dependent. Never promise that a token alone stops a blocking call.

## Stages and acceptance

### TS01. Source and declarations

Sema checks the entry against the selected game's contract. Keep helper
specializations local. Reject disallowed statics, impls, escaping types and
unauthorized private references. Check synchronous and async examples,
including ordinary Host/DTO inputs and a local helper called by a callback.
Do not create a second evaluator.

### TS02. Portable overlay

Compiler lowering would emit existing [Compact operations](../../spec/bytecode.md),
local layouts, functions, constants, typed entries and optional debug data.
Record the overflow policy and exact external requirements: module and
callable identities with applications and signatures, nominal layouts and
variant ordinals, static type and mutability, interface tables, Native imports
and Host fields. Never serialize live actor indices or pointers.

Bytecode must check framing, arithmetic, allocation and structural restrictions
independently, including bank types, windows, CFG, layouts and access for all
local bodies. Exercise malformed requirements, escaping entries, forged calls
and wrong carriers without source. A trusted compiler is not an admission proof.

### TS03. Runtime linking and retirement

Bind to an explicitly selected installation and committed base. Compare
requirements against its checked providers, slots and layouts. A `TransientLease`
would hold relocated overlay code without publishing it. Recheck the adopted
base on outer entry. Body-only game updates should remain usable. Reject stale
requirements before script effects; test mismatched inputs independently of
changes already rejected by ordinary publication.

Use existing Scratch, [call handoff](../../architecture/runtime/calls.md) and the
[actor driver](../../architecture/runtime.md#owned-task-driving). Interpret overlay
bodies without scheduling their compilation. Eligible game callees can use
native code. Ordinary calls use the adopted image; an existing closure or
Future still uses its exact selection. Force GC and synchronous reentry from
a game callee. Verify parked roots, once-only resumption, blocked escape,
scoped Host cleanup and actor reuse after cancellation or exhaustion. Require
no epoch change and no overlay JIT work.

### TS04. SDK and deployment checks

Proposed operations: compile or prepare against source, inspect external
requirements offline, `SharedProgram::link_transient_bytes`, bind typed,
scoped or async entries, then call on the selected `Runtime`. Reuse existing
conversion and cancellation paths. Compare the same bytes on source-started
and compiler-free servers. Check targeted repair, batch reuse across actors,
foreign roots, stale base rejection, completed effects and final lease release.
The proposed `kg patch build` and inspection flow depend on TS02 naming and
Host authorization decisions.

### TS05. Checked symbol input

Only after the symbol provider can establish the same declarations and
applications, compare source and metadata compilation against identical
requirements, diagnostics and admission. Require the unchanged TS02 reader
and TS03 execution path; missing evidence must fail before delivery.
