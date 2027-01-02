# Kagari for Node.js and Bun

The package uses Node-API 8 and the public Rust SDK. Install `kagari` with
optional dependencies enabled so npm selects the matching `@kagari/<target>`
binary. The SDK and platform package versions must match.

```ts
import { EngineBuilder, T } from 'kagari'

const engine = new EngineBuilder().addModule('game', m => {
  m.addAsyncFn('request', { params: [T.i32], ret: T.i32 }, async (id, signal) => {
    signal.throwIfAborted()
    return id * 2
  })
}).build()
const program = engine.loadBytes(bytes)
const fetch = program.bindAsync('fetch', { params: [T.i32], ret: T.i32 })
using actor = program.createRuntime()
const value = await actor.callAsync(fetch, [20], { signal: AbortSignal.timeout(500) })
```

- `capabilities()` reports `source`, `stdlib`, `jit` and `cancellation` when
  compiled in. Use `callOffThread` for potentially long synchronous calls.
  It reserves one actor, runs on a native thread and routes provider calls
  back to JS. Synchronous `call` and individual `driveReady` turns block the
  event loop. In-flight loop interruption requires `cancellation`; aborting
  is cooperative and cannot interrupt arbitrary JS provider code.
- `T.i64` and `T.u64` require `bigint`. Unit is `undefined`, char is one
  Unicode scalar and `T.bytes` is UTF-8, not arbitrary binary data. Use
  `arrayCopy` and `arrayWrite` for fixed numeric arrays. Neither exposes a
  view into the script heap. `T.structOf` and `T.hostType` check nominal
  signatures; `T.callbackOf` describes a synchronous callback parameter.
- `addContextFn` receives a stack-scoped context before its arguments.
  Retain the callback root, not the context. Invoke it via `ctx.callCallback`
  during reentry or `actor.callCallback` outside that call.
- Host fields must be configurable own data properties on first registration.
  The binding installs persistent cell-backed accessors. A writable field's
  `prepare` validates without mutating the receiver; only the SDK commit
  updates the cell. `removeHost` revokes a durable registration; disposing a
  proxy or the registration token does not revoke it.
- Use `callAsync` for automatic scheduling or `submit` for manual control.
  Drive again on `Runnable`; on `Waiting` install a new one-shot `setWaker`.
  Do not replace the automatic driver's waker. `addPendingFn` receives a
  completer first; `addAsyncFn` receives an `AbortSignal` last. Task and
  completer handles stay on the creating JS thread. `Cancel` covers admission;
  use `Task.cancel()` or the call's `signal` to cancel admitted work.
- Close actors explicitly (`using`, `[Symbol.dispose]()` or `close()`),
  especially when awaiting external work. External handles also have native
  finalizers. Closing a busy actor fails; cancel and await its worker first.

## Building from this directory

Use `npm ci --omit=optional`, then `npm run build`. The script copies the
host build to `target/kagari.node` and `npm/<target>/kagari.node`. For
publication build with `npm run build -- --release` on each target and pack
its platform directory separately. `npm run smoke` packs the local SDK and
host binary and installs both offline in `target/` for Node and Bun.

With fresh repository `target/ffi01/` artifacts, run `node test/suite.js`
and `bun test/suite.js` on the full build first. They compile the remaining
shared fixtures into `target/fixtures/`. Then `npm run build -- --no-default-features`
and rerun the same suites without a compiler. `npm run typecheck` checks the
public declarations and positive and negative TypeScript examples.
