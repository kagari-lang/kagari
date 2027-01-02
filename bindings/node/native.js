'use strict'
const { existsSync } = require('node:fs')
const { platform, arch } = process
const libc = platform === 'linux' && process.report.getReport().header.glibcVersionRuntime ? 'gnu' : 'musl'
const abi = platform === 'win32' ? '-msvc' : platform === 'linux' ? `-${libc}` : ''
const target = `${platform}-${arch}${abi}`
const local = `${__dirname}/target/kagari.node`
module.exports = { target, load: () => require(existsSync(local) ? local : `@kagari/${target}`) }
