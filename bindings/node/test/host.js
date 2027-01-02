'use strict'
const assert = require('node:assert/strict')
const { readdirSync } = require('node:fs')
const { join } = require('node:path')
const k = require('..')
const { T } = k
const { full, generated, artifact, source, program } = require('./fixtures')

module.exports = async function host() {
  const decorate = { params: [T.string], ret: T.string }
  const engine = new k.EngineBuilder().addModule('game', m => {
    m.addContextFn('decorate', decorate, (ctx, v) => {
      if (!ctx.data) throw new Error('no data')
      return v + ctx.data.suffix
    })
  }).build()
  if (full) {
    const dir = join(generated, 'declarations')
    engine.exportDeclarations(dir)
    assert.ok(readdirSync(dir).length)
  }
  const p = engine.loadBytes(artifact('provider.kbc'))
  engine.close()
  const greet = p.bind('greet')
  const a = p.createRuntime({ fixed: true, data: { suffix: '!' } })
  p.close()
  assert.equal(a.call(greet), 'hello!')
  a.data.suffix = '猫'
  assert.equal(await a.callOffThread(greet), 'hello猫')
  a.data = null
  assert.throws(() => a.call(greet), /no data/)
  await assert.rejects(a.callOffThread(greet), /no data/)
  a.data = { suffix: '?' }
  assert.equal(a.call(greet), 'hello?')

  const cancel = new k.Cancel()
  const reader = { params: [], ret: T.i32 }
  const e = new k.EngineBuilder().addModule('game', m => {
    m.addHost('Actor', { hp: { type: T.i32, writable: true, prepare(_, amount) {
      if (amount < 0) throw new Error('negative hp')
      if (amount === 99) cancel.cancel()
    } } })
    m.addMethod('Actor', 'add', { params: [T.i32], ret: T.unit }, (obj, v) => { obj.hp += v }, { unique: true })
    m.addMethod('Actor', 'read', reader, obj => obj.hp)
    m.addHost('Meter').addMethod('Meter', 'read', reader, () => 101)
  }).build()
  const h = program(e, 'host'), ty = h.hostType('game::Actor')
  const update = h.bind('update', { params: [T.hostType('game::Actor'), T.i32], ret: T.i32 })
  const read = h.bind('read', { params: [T.hostObj], ret: T.i32 })
  assert.throws(() => h.bind('read', { params: [T.hostType('game::Meter')], ret: T.i32 }), k.BindError)
  const b = h.createRuntime(), obj = { hp: 1 }
  const reg = b.registerHost(ty, obj), root = b.rootHost(reg)
  const alias = b.call(h.bind('echo'), [root])
  assert.equal(b.call(update, [root, 10]), 12)
  assert.equal(b.call(read, [alias]), 12)
  assert.throws(() => b.call(update, [alias, -1]), /negative hp/)
  if (full) assert.throws(() => b.call(update, [alias, 99], { cancel }), k.Cancelled)
  assert.equal(obj.hp, 12)
  assert.equal(await b.callOffThread(update, [alias, 8]), 10)
  assert.equal(obj.hp, 10)
  assert.throws(() => h.createRuntime().rootHost(reg), k.Trap)
  assert.throws(() => b.call(h.bind('other'), [root]), k.Trap)
  b.removeHost(reg)
  assert.throws(() => b.call(read, [alias]), k.Trap)
  assert.throws(() => b.removeHost(reg), k.Trap)
  assert.equal(b.callScoped(update, ty, obj, [5]), 7)
  assert.equal(obj.hp, 7)
  assert.throws(() => b.callScoped(h.bind('echo'), ty, obj), k.Trap)
  assert.equal(b.callScoped(h.bind('other'), h.hostType('game::Meter'), {}), 101)
  assert.throws(() => program(e, 'host').createRuntime().registerHost(ty, obj), k.Trap)

  const saved = [], stop = new k.Cancel()
  const cb = T.callbackOf({ params: [T.i32], ret: T.i32 })
  const service = new k.EngineBuilder({ maxStackBytes: 256 * 1024 }).addModule('game', m => {
    m.addContextFn('visit', { params: [cb, T.i32], ret: T.i32 }, (ctx, hook, depth) => {
      saved.push({ ctx, hook })
      assert.throws(() => ctx.data.collect(), k.BusyError)
      try {
        if (depth < 0) { stop.cancel(); ctx.checkCancel() }
        return ctx.callCallback(hook, [depth])
      } catch (e) {
        assert.ok(e instanceof k.Trap)
        return -1
      }
    })
  }).build()
  const script = program(service, 'callback'), run = script.bind('run')
  const actor = script.createRuntime()
  actor.data = actor
  assert.equal(actor.call(run, [3]), 14)
  const { ctx, hook } = saved[0]
  assert.throws(() => ctx.callCallback(hook, [0]), /inactive/)
  assert.throws(() => ctx.data, /inactive/)
  actor.collect()
  assert.equal(actor.callCallback(hook, [2]), 13)
  assert.equal(await actor.callOffThread(run, [2]), 13)
  assert.throws(() => script.createRuntime().callCallback(hook, [2]), k.Trap)
  assert.throws(() => actor.call(run, [100000]), /Stack|Depth|Resource/)
  await assert.rejects(actor.callOffThread(run, [100000]), /Stack|Depth|Resource/)
  if (full) assert.throws(() => actor.call(run, [-1], { cancel: stop }), k.Cancelled)
  actor.close()
  if (full) {
    const live = service.compileSource(source('callback')), rt = live.createRuntime()
    rt.data = rt
    assert.equal(rt.call(live.bind('run'), [0]), 11)
    live.reloadSource(source('callback').replaceAll(/\r/g, '').replace('    1\n', '    2\n').replace('10 + version()', '20 + version()'))
    assert.equal(rt.callCallback(saved.at(-1).hook, [0]), 12)
    assert.equal(rt.call(live.bind('run'), [0]), 22)
  }
}
