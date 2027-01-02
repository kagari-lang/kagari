'use strict'
const { full } = require('./fixtures')
const watchdog = setTimeout(() => { throw new Error('suite timed out') }, 60000)
async function main() {
  console.log(process.versions.bun ? `Bun ${process.versions.bun}` : `Node ${process.version}`, full ? 'full' : 'minimal')
  for (const name of ['core', 'host', 'async', 'shutdown']) {
    await require(`./${name}`)()
    console.log(`${name} passed`)
  }
}
main().finally(() => clearTimeout(watchdog)).catch(e => { console.error(e); process.exitCode = 1 })
