'use strict'
const assert = require('node:assert/strict')
const { join } = require('node:path')
const k = require('..')
const { T } = k
const { full, sources, artifact, source, program } = require('./fixtures')

module.exports = async function core() {
  const e = new k.EngineBuilder().build()
  assert.deepEqual([...k.capabilities()].sort(), full ? ['cancellation', 'jit', 'source', 'stdlib'] : [])
  if (full) {
    const jit = new k.EngineBuilder({ jit: 'eager', std: 'all' }).build()
    const p = jit.compileFile(join(sources, 'v1.kgr'))
    assert.equal(p.createRuntime().call(p.bind('version')), 1)
  } else {
    for (const opts of [{ jit: 'tiered' }, { std: 'all' }, { overflowChecks: false }]) {
      assert.throws(() => new k.EngineBuilder(opts).build(), k.Unsupported)
    }
    assert.throws(() => e.compileSource(''), k.Unsupported)
  }
  for (const p of [e.loadBytes(artifact('graph.kapp')), e.loadPackage(artifact('graph-0.kbc'), [1, 2, 3].map(i => artifact(`graph-${i}.kbc`)))]) {
    assert.deepEqual(p.createRuntime().runEntry(), { value: 42, isErr: false })
  }
  assert.throws(() => e.loadBytes(artifact('graph-0.kbc')), k.KagariError)
  assert.throws(() => e.loadBytes(Buffer.of(1)), k.KagariError)
  const cancel = new k.Cancel()
  cancel.cancel()
  assert.throws(() => e.loadBytes(artifact('values.kbc'), { cancel }), k.Cancelled)
  const entry = e.loadBytes(artifact('entry.kbc')).createRuntime()
  assert.deepEqual(entry.runEntry(), { value: 42, isErr: false })
  assert.deepEqual(entry.runEntry(), { value: 'rejected', isErr: true })
  assert.throws(() => entry.runEntry(), err => err instanceof k.Trap && err.kind === 'ScriptTrap' && !!err.code)
  entry[Symbol.dispose]()
  entry.close()
  assert.throws(() => entry.runEntry(), /closed/)

  const p = e.loadBytes(artifact('values.kbc'))
  const a = p.createRuntime(), peer = p.createRuntime({ fixed: true })
  for (const bits of [8, 16, 32, 64]) {
    for (const signed of [true, false]) {
      const name = (signed ? 'i' : 'u') + bits
      const f = p.bind('echo_' + name, { params: [T[name]], ret: T[name] })
      const cast = bits === 64 ? BigInt : Number
      const lo = signed ? -(1n << BigInt(bits - 1)) : 0n
      const hi = (1n << BigInt(bits - Number(signed))) - 1n
      for (const v of [cast(lo), cast(hi), cast(0)]) assert.equal(a.call(f, [v]), v)
      for (const v of [cast(lo - 1n), cast(hi + 1n), true, 1.5, bits === 64 ? 1 : 1n]) assert.throws(() => a.call(f, [v]))
    }
  }
  for (const [name, v, invalid] of [['unit', undefined, null], ['char', '🐈', 'ab'], ['bool', true, 1], ['string', '猫\0🐈', '\ud800'], ['f32', 1.5, 1e300], ['f64', -0.25, '2']]) {
    const f = p.bind('echo_' + name, { params: [T[name]], ret: T[name] })
    assert.equal(a.call(f, [v]), v)
    assert.throws(() => a.call(f, [invalid]))
  }
  const bin = p.bind('echo_string', { params: [T.bytes], ret: T.bytes })
  assert.deepEqual([...a.call(bin, [Buffer.from('a\0b')])], [97, 0, 98])
  assert.throws(() => a.call(bin, [Buffer.of(255)]))
  assert.equal(p.tryBind('absent'), null)
  assert.equal(p.tryBindAsync('absent'), null)
  assert.throws(() => p.tryBindAsync('echo_i32'), k.BindError)
  assert.throws(() => p.tryBind('echo_i32', { params: [T.u32], ret: T.i32 }), k.BindError)
  assert.throws(() => p.bind('player', { params: [], ret: T.structOf('Team') }), k.BindError)
  const player = a.call(p.bind('player', { params: [], ret: T.structOf('Player') }))
  const pair = p.bind('f', { params: [T.struct, T.root], ret: T.i32 })
  assert.equal(a.call(pair, [player, player]), 41)
  a.collect()
  a.setField(player, 'score', T.i32, 50)
  assert.equal(a.getField(player, 'score', T.i32), 50)
  assert.throws(() => peer.call(pair, [player, player]), /StaleHandle/)
  assert.throws(() => a.call(pair, [player, a.call(p.bind('team'))]), /ArgumentTypeMismatch/)
  const profile = a.call(p.bind('profile'))
  assert.equal(a.getField(profile, 'name'), 'Kagari')
  assert.equal(a.getField(a.getField(profile, 'owner'), 'score'), 40)
  assert.equal(a.getField(profile, 'empty'), undefined)
  assert.throws(() => a.getField(profile, 'rank', T.i64), TypeError)
  assert.throws(() => a.getField(profile, 'private_id'), k.BindError)
  assert.throws(() => a.getField(profile, 'history'), k.Unsupported)
  assert.throws(() => a.setField(profile, 'rank', T.i32, 1), k.KagariError)
  assert.equal(await a.callOffThread(pair, [player, player]), 51)
  player[Symbol.dispose]()
  assert.throws(() => a.call(pair, [player, player]), /closed/)
  if (full) {
    const shared = new k.Cancel()
    const work = a.callOffThread(p.bind('spin'), [100000000], { cancel: shared, signal: AbortSignal.timeout(50) })
    assert.throws(() => a.collect(), k.BusyError)
    await assert.rejects(work, k.Cancelled)
    assert.equal(shared.cancelled, true)
    assert.equal(a.call(p.bind('started')), true)
  }
  const arrays = program(e, 'array')
  const r = arrays.createRuntime()
  for (const [prefix, letter, sizes] of [['signed', 'i', [8, 16, 32, 64]], ['unsigned', 'u', [8, 16, 32, 64]], ['float', 'f', [32, 64]]]) {
    for (const bits of sizes) {
      const root = r.call(arrays.bind(prefix + bits))
      const copy = r.arrayCopy(root, T[letter + bits])
      assert.equal(copy.BYTES_PER_ELEMENT, bits / 8)
      assert.deepEqual(Array.from(copy, Number), letter === 'f' ? [1.5, 2.5] : letter === 'i' ? [-1, 2] : [1, 2])
    }
  }
  const root = r.runEntry().value
  const copy = r.arrayCopy(root, T.i32)
  copy[1] = 70
  assert.deepEqual([...r.arrayCopy(root, T.i32)], [-1, 2])
  r.arrayWrite(root, T.i32, new Int32Array([0, ...copy]).subarray(1))
  assert.equal(r.call(arrays.bind('update'), [root, root]), 71)
  assert.equal(copy[1], 70)
  assert.throws(() => r.arrayCopy(root, T.u32), k.Trap)
  assert.throws(() => peer.arrayCopy(root, T.i32), k.Trap)
  assert.throws(() => r.arrayWrite(root, T.i32, new Int32Array(1)), /length/)
  assert.equal(r.arrayCopy(r.call(arrays.bind('empty_array')), T.i32).length, 0)
  for (const reload of full ? [true, false] : [false]) {
    const engine = new k.EngineBuilder({ requirePatchSupport: true }).build()
    const base = reload ? 'reloaded' : 'loaded'
    const prog = reload ? engine.compileSource(source('v1')) : engine.loadBytes(artifact('v2.kbc'))
    const version = prog.bind('version'), saved = prog.bind('saved')
    const actor = prog.createRuntime(), fixed = prog.createRuntime({ fixed: true })
    if (reload) {
      assert.equal(actor.call(saved), 11)
      prog.reloadSource(source('v2'))
    }
    assert.equal(actor.call(version), 2)
    assert.equal(actor.call(saved), reload ? 12 : 22)
    assert.deepEqual(Buffer.from(prog.patchPredecessor), artifact(base + '.predecessor'))
    const patch = artifact(base + '.patch'), owner = new k.ModuleIdentity(artifact('owner').toString())
    const draft = () => prog.preparePatch(patch, [owner])
    assert.throws(() => prog.preparePatch(patch, []), k.KagariError)
    assert.throws(() => prog.preparePatch(patch, [new k.ModuleIdentity(owner.packageId, ['other'])]), k.KagariError)
    assert.throws(() => prog.preparePatch(artifact('v2.kbc'), [owner]), k.KagariError)
    assert.throws(() => engine.loadBytes(artifact('v2.kbc')).publish(draft()), k.UpdateConflict)
    assert.throws(() => prog.publish(draft(), { cancel }), k.Cancelled)
    const next = draft(), stale = draft()
    prog.publish(next)
    assert.throws(() => prog.publish(stale), k.UpdateConflict)
    assert.throws(() => prog.publish(next), /consumed/)
    assert.equal(actor.call(version), 3)
    assert.equal(actor.call(saved), reload ? 13 : 23)
    assert.equal(fixed.call(version), reload ? 1 : 2)
  }
}
