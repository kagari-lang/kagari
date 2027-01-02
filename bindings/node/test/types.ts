import { EngineBuilder, T, type Root } from '..'

const engine = new EngineBuilder({ jit: 'eager', std: 'all' }).addModule('game', m => {
  m.addFn('echo', { params: [T.i64], ret: T.i64 }, v => v + 1n)
  m.addAsyncFn('fetch', { params: [T.i32], ret: T.i32 }, async (id, signal) => signal.aborted ? 0 : id)
  m.addPendingFn('translate', { params: [T.string], ret: T.string }, (done, value) => done.resolve(value))
  const callback = T.callbackOf({ params: [T.i32], ret: T.i32 })
  m.addContextFn('visit', { params: [callback, T.i32], ret: T.i32 }, (ctx, hook, n) => ctx.callCallback(hook, [n]))
  m.addHost('Actor', { hp: { type: T.i32, writable: true, prepare(_, n) { n.toFixed() } } })
  m.addMethod('Actor', 'read', { params: [], ret: T.i32 }, (obj: { hp: number }) => obj.hp)
  // @ts-expect-error bigint return required
  m.addFn('bad', { params: [], ret: T.u64 }, () => 1)
}).build()
async function example(root: Root) {
  const p = engine.loadBytes(new Uint8Array())
  using actor = p.createRuntime({ data: { count: 0 } })
  const tick = p.tryBind('tick', { params: [T.root, T.f64], ret: T.i32 })
  if (tick) actor.data.count += await actor.callOffThread(tick, [root, 0.016], { signal: AbortSignal.timeout(50) })
  const echo = p.bind('echo', { params: [T.i64], ret: T.i64 })
  const out: bigint = actor.call(echo, [12n])
  const reply = p.bindAsync('reply', { params: [T.bytes], ret: T.bytes })
  const bytes: Uint8Array = await actor.callAsync(reply, [new Uint8Array()])
  const copy: BigUint64Array = actor.arrayCopy(root, T.u64)
  const update = p.bind('update', { params: [T.hostObj, T.i32], ret: T.i32 })
  actor.callScoped(update, p.hostType('game::Actor'), { hp: 0 }, [1])
  // @ts-expect-error missing tuple
  actor.call(echo)
  // @ts-expect-error wrong integer representation
  actor.call(echo, [1])
  // @ts-expect-error sync and async are distinct
  actor.submit(echo, [1n])
  // @ts-expect-error wrong typed array
  actor.arrayWrite(root, T.i32, copy)
  return { out, bytes }
}
