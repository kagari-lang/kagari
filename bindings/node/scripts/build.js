'use strict'
const { execFileSync } = require('node:child_process')
const { copyFileSync } = require('node:fs')
const { target } = require('../native')
const flags = process.argv.slice(2)
execFileSync('cargo', ['build', '--locked', ...flags], { stdio: 'inherit' })
const lib = { win32: 'kagari_node.dll', darwin: 'libkagari_node.dylib', linux: 'libkagari_node.so' }[process.platform]
const profile = flags.includes('--release') ? 'release' : 'debug'
copyFileSync(`target/${profile}/${lib}`, 'target/kagari.node')
copyFileSync('target/kagari.node', `npm/${target}/kagari.node`)
