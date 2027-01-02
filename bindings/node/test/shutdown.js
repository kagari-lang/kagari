'use strict'
const { Worker, isMainThread, parentPort, workerData } = require('node:worker_threads')
const { readFileSync } = require('node:fs')
const { join } = require('node:path')
const assert = require('node:assert/strict')
const { artifact, generated, full } = require('./fixtures')
const { EngineBuilder, T } = require('..')

if (!isMainThread && workerData === 'pending') {
  const e = new EngineBuilder().addModule('game', m => {
    m.addAsyncFn('request', { params: [T.i32], ret: T.i32 }, async (_, signal) => {
      parentPort.postMessage('started')
      await new Promise(resolve => signal.addEventListener('abort', resolve, { once: true }))
      return 1
    })
    m.addAsyncFn('translate', { params: [T.string], ret: T.string }, async v => v)
  }).build()
  const p = e.loadBytes(readFileSync(join(generated, 'async.kbc')))
  p.createRuntime().callAsync(p.bindAsync('fetch'), [0])
} else if (!isMainThread) {
  const e = new EngineBuilder().addModule('game', m => {
    m.addFn('decorate', { params: [T.string], ret: T.string }, s => s)
  }).build()
  if (workerData === 'callback') {
    const p = e.loadBytes(artifact('provider.kbc'))
    p.createRuntime().callOffThread(p.bind('greet'))
  } else {
    const p = e.loadBytes(artifact('values.kbc'))
    p.createRuntime().callOffThread(p.bind('spin'), [100000000])
  }
  parentPort.postMessage('started')
  // Keep the owner thread busy while termination races a queued TSFN edge.
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 300)
}

module.exports = async function shutdown() {
  const cases = ['callback', 'pending']
  if (full) cases.push('spin')
  for (const workerData of cases) {
    const worker = new Worker(__filename, { workerData })
    await new Promise((resolve, reject) => {
      worker.once('error', reject)
      worker.once('message', value => { assert.equal(value, 'started'); resolve() })
    })
    await worker.terminate()
  }
}
