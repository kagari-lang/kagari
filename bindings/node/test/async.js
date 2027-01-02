'use strict'
const assert = require('node:assert/strict')
const k = require('..')
const { T } = k
const { program } = require('./fixtures')
const delay = ms => new Promise(resolve => setTimeout(resolve, ms))
const request = { params: [T.i32], ret: T.i32 }
const translate = { params: [T.string], ret: T.string }

module.exports = async function tasks() {
  const pending = []
  const low = new k.EngineBuilder().addModule('game', m => {
    m.addPendingFn('request', request, (done, id) => pending.push([id, done]))
    m.addPendingFn('translate', translate, (done, v) => done.resolve(v + '猫'))
  }).build()
  const p = program(low, 'async'), a = p.createRuntime()
  const fetch = p.tryBindAsync('fetch', request)
  assert.ok(fetch.isAsync)
  assert.throws(() => p.bind('fetch'), k.BindError)
  assert.equal(a.driveReady(), 'Idle')
  const left = a.submit(fetch, [1]), right = a.submit(fetch, [2])
  assert.deepEqual(pending, [])
  assert.equal(a.driveReady(), 'Waiting')
  assert.deepEqual(pending.map(([id]) => id), [1, 2])
  const one = pending.shift()[1], two = pending.shift()[1]
  assert.equal(left.poll(), false)
  assert.throws(() => left.takeResult(), /pending/)
  assert.throws(() => one.resolve(2 ** 33))
  let count = 0
  const first = new Promise(resolve => a.setWaker(() => { count++; resolve() }))
  assert.equal(one.resolve(41), 'Accepted')
  assert.equal(one.cancel(), 'AlreadyCompleted')
  globalThis.gc?.()
  await first
  assert.equal(count, 1)
  assert.equal(a.driveReady(), 'Waiting')
  assert.equal(left.takeResult(), 42)
  assert.throws(() => left.poll(), /consumed/)
  assert.equal(two.reject('no reply'), 'Accepted')
  await new Promise(resolve => a.setWaker(() => { count++; resolve() }))
  assert.equal(count, 2)
  assert.equal(a.driveReady(), 'Idle')
  assert.throws(() => right.takeResult(), /no reply/)
  assert.throws(() => right.takeResult(), /consumed/)
  const reply = a.submit(p.bindAsync('reply', { params: [T.bytes], ret: T.bytes }), [Buffer.from('hello')])
  while (a.driveReady() === 'Runnable') {}
  assert.equal(Buffer.from(reply.takeResult()).toString(), 'hello猫')
  for (const action of ['task', 'completer', 'close', 'resolve-first']) {
    const actor = p.createRuntime(), task = actor.submit(fetch, [4])
    assert.equal(actor.driveReady(), 'Waiting')
    const done = pending.shift()[1]
    if (action === 'close') {
      actor.close()
      assert.equal(done.resolve(2), 'Retired')
      continue
    }
    if (action === 'resolve-first') assert.equal(done.resolve(41), 'Accepted')
    if (action === 'completer') assert.equal(done.cancel(), 'Accepted')
    else task.cancel()
    assert.equal(actor.driveReady(), 'Idle')
    if (action === 'task') {
      assert.ok(done.cancelled)
      assert.equal(done.resolve(1), 'Retired')
    }
    assert.throws(() => task.takeResult(), k.Cancelled)
    assert.equal(done.cancel(), 'AlreadyCompleted')
  }

  let stopped = false
  const service = new k.EngineBuilder().addModule('game', m => {
    m.addAsyncFn('request', request, async (id, signal) => {
      if (id < 0) throw new Error('rpc failed')
      if (!id) setImmediate(() => globalThis.gc?.())
      if (!id) await new Promise(resolve => signal.addEventListener('abort', () => { stopped = true; resolve() }, { once: true }))
      await delay(5)
      return id * 2
    })
    m.addAsyncFn('translate', translate, async value => value.toUpperCase())
  }).build()
  const script = program(service, 'async'), actor = script.createRuntime()
  const get = script.bindAsync('fetch'), upper = script.bindAsync('reply')
  assert.deepEqual(await Promise.all([actor.callAsync(get, [20]), actor.callAsync(upper, ['hello'])]), [41, 'HELLO'])
  await assert.rejects(actor.callAsync(get, [-1]), /rpc failed/)
  await assert.rejects(actor.callAsync(get, [0], { signal: AbortSignal.timeout(50) }), k.Cancelled)
  await delay(20)
  assert.equal(stopped, true)
  assert.equal(actor.driveReady(), 'Idle')
  assert.equal(await actor.callAsync(get, [1]), 3)
  const work = actor.callAsync(get, [1])
  actor.close()
  await assert.rejects(work, /closed/)
  const race = p.createRuntime()
  const results = Array.from({ length: 32 }, (_, i) => race.callAsync(fetch, [i]))
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(pending.length, 32)
  for (const [id, done] of pending.splice(0)) assert.equal(done.resolve(id), 'Accepted')
  assert.deepEqual(await Promise.all(results), Array.from({ length: 32 }, (_, i) => i + 1))
}
