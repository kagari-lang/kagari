'use strict'
const { readFileSync, writeFileSync, mkdirSync } = require('node:fs')
const { join } = require('node:path')
const { capabilities } = require('..')
const full = capabilities().has('source')
const sources = join(__dirname, '../../../crates/kagari-capi/tests/fixtures')
const generated = join(__dirname, '../target/fixtures')
const artifact = name => readFileSync(join(__dirname, '../../../target/ffi01', name))
const source = name => readFileSync(join(sources, `${name}.kgr`), 'utf8')
function program(engine, name) {
  const path = join(generated, `${name}.kbc`)
  if (full) {
    mkdirSync(generated, { recursive: true })
    writeFileSync(path, engine.exportBytes(source(name)))
  }
  return engine.loadBytes(readFileSync(path))
}
module.exports = { full, sources, generated, artifact, source, program }
