'use strict'
const { execFileSync } = require('node:child_process')
const { mkdirSync, rmSync, writeFileSync } = require('node:fs')
const { resolve } = require('node:path')
const { target } = require('../native')
const root = resolve('target/package-smoke')
rmSync(root, { recursive: true, force: true })
mkdirSync(root, { recursive: true })
const npm = (args, cwd = process.cwd()) => execFileSync(process.execPath, [process.env.npm_execpath, ...args], { cwd, encoding: 'utf8' })
function pack(dir) {
  return resolve(root, npm(['pack', '--silent', '--pack-destination', root], dir).trim())
}
writeFileSync(resolve(root, 'package.json'), '{"private":true}')
npm(['install', '--offline', '--no-audit', '--no-fund', '--ignore-scripts', pack('.'), pack(`npm/${target}`)], root)
const fixture = resolve('../../target/ffi01/entry.kbc')
const code = `const { EngineBuilder } = require('kagari')
const engine = new EngineBuilder().build()
const actor = engine.loadBytes(require('node:fs').readFileSync(${JSON.stringify(fixture)})).createRuntime()
require('node:assert/strict').equal(actor.runEntry().value, 42)
actor[Symbol.dispose]()`
writeFileSync(resolve(root, 'smoke.js'), code)
for (const exe of [process.execPath, 'bun']) {
  execFileSync(exe, ['smoke.js'], { cwd: root, stdio: 'inherit' })
  console.log(`${target} package passed: ${exe}`)
}
