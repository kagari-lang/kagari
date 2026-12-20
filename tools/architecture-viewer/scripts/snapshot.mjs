// Resolve every source and definition from one immutable revision, including tests.
import { execFileSync } from 'node:child_process'
import { writeFileSync } from 'node:fs'
import { inventory } from './inventory.mjs'
import { parser } from '@lezer/rust'
import { mir } from './definitions/mir.mjs'
import { bytecode } from './definitions/bytecode.mjs'
import { runtime } from './definitions/runtime.mjs'

const definitions = { mir, bytecode, runtime }

function bilingual(pair, location) {
  if (
    !Array.isArray(pair) ||
    pair.length !== 2 ||
    !pair.every((part) => typeof part === 'string' && part.trim())
  ) {
    throw Error('Expected English and Chinese for ' + location)
  }
  return pair
}

const revision = 'a792f802ec7112f69fb5094aa310cdb361026da5'
inventory(revision, bilingual)
const files = {}
const symbols = {}
// Keep the documentation entry points small enough to open offline.
for (const dir of [
  'editors/tree-sitter-kagari',
  'editors/vscode',
  'editors/zed',
  'scripts/',
  'examples/',
  'docs/',
  'site/',
]) {
  const path =
    dir === 'scripts/'
      ? 'scripts/check_structure.py'
      : dir === 'docs/'
        ? 'docs/architecture.md'
        : dir.replace(/\/$/, '') + '/README.md'
  const src = execFileSync('git', ['show', revision + ':' + path], { encoding: 'utf8' })
  files['support/' + dir] = { path, src: src.split('\n').slice(0, 50).join('\n') }
}
const input = {
  mir: {
    function: 'MirModule MirFunction BasicBlock',
    program: 'VerifiedMirProgram MirChanges',
    analysis: 'FunctionAnalysis BlockAnalysis PointAnalysis SlotSet',
    verify: 'VerifiedMirModule ValidatedMirModule',
    'verify/analysis': '',
    passes: 'PassOptions PassStatistics PassResult OptLevel',
    'passes/cleanup_tests': '',
    'passes/dead': 'RemovalPlan Marker',
    'passes/cse': 'Available',
    'passes/compaction': '',
  },
  bytecode: {
    program: 'CompactProgram CompactFunction',
    verify: 'VerifiedCompactProgram VerifiedCompactParts ParkLiveness Budget',
    'verify/structure': 'VerifiedBody',
    'verify/flow': 'Step Effect Control Cfg VerifiedFlow Flow State Entry Snapshot Block EntryWindow',
    'verify/origins': 'Watches Mask',
    'verify/liveness': 'Analysis Demand Block',
    'verify/tests': '',
    'verify/tests/async_cases': '',
  },
  runtime: {
    code: 'StagedProgram LineageReloadState ProgramImage CodeLease Descriptors Dispatch Storage ActiveSlot PreparedFunc',
    'code/units': 'Unit',
    'code/lease': '',
    'code/slots': 'BindingPages',
    'code/patch': '',
    'code/tests/patch': '',
    'code/aot': '',
    'code/reload': 'Catalog',
    'code/machine': 'Addresses',
    'vm/parking': 'ParkedChain ParkedFrame ParkedRef',
    'vm/publication': 'SharedProgram',
    'vm/statics': 'StaticCells Recipe',
    'vm/call': 'ScriptCall',
    'vm/tests/async_execution': '',
    vm: '',
  },
}

for (const [crate, items] of Object.entries(input)) {
  for (const [file, names] of Object.entries(items)) {
    const key = crate + '/' + file
    const path = 'crates/kagari-' + crate + '/src/' + file + '.rs'
    const src = execFileSync('git', ['show', revision + ':' + path], { encoding: 'utf8' })
    files[key] = { path, src }
    if (!names) continue
    const missing = new Set(names.split(' '))
    const text = (n) => src.slice(n.from, n.to)
    const line = (n) => src.slice(0, n.from).split('\n').length
    parser.parse(src).iterate({
      enter(cursor) {
        const n = cursor.node
        if (!['StructItem', 'EnumItem'].includes(n.name)) return
        const id = n.getChild('TypeIdentifier')
        if (!id || !missing.delete(text(id))) return false
        const kind = n.name === 'EnumItem' ? 'enum' : 'struct'
        const fields = []
        for (const f of n.getChild('FieldDeclarationList')?.getChildren('FieldDeclaration') ?? []) {
          const name = f.getChild('FieldIdentifier')
          fields.push({
            name: text(name),
            type: src
              .slice(name.to, f.to)
              .replace(/^\s*:\s*/, '')
              .replace(/\s+/g, ' '),
            line: line(f),
          })
        }
        for (const v of n.getChild('EnumVariantList')?.getChildren('EnumVariant') ?? []) {
          const name = v.getChild('Identifier')
          fields.push({ name: text(name), type: src.slice(name.to, v.to).trim(), line: line(v) })
        }
        const tuple = n.getChild('OrderedFieldDeclarationList')
        if (tuple) fields.push({ name: '0', type: text(tuple).slice(1, -1), line: line(tuple) })
        const symbol = file === 'verify/liveness' && text(id) === 'Block' ? 'liveness::Block' : text(id)
        if (!fields.length || Object.hasOwn(symbols, symbol)) throw Error(text(id))
        const entry = definitions[crate][symbol]
        if (!entry) throw Error('Missing definition for ' + symbol)
        const caption = bilingual(entry.caption, symbol)
        for (const field of fields) {
          field.meaning = bilingual(entry.fields[field.name], symbol + '.' + field.name)
        }
        const unused = Object.keys(entry.fields).filter((name) => !fields.some((f) => f.name === name))
        if (unused.length) throw Error('Unknown fields on ' + symbol + ': ' + unused)
        symbols[symbol] = { key, kind, line: line(n), fields, caption }
        return false
      },
    })
    if (missing.size) throw Error('Missing in ' + path + ' ' + [...missing])
  }
}
for (const [crate, entries] of Object.entries(definitions)) {
  for (const name of Object.keys(entries)) {
    if (!symbols[name]?.key.startsWith(crate + '/')) throw Error('Unmatched type ' + crate + '::' + name)
  }
}
writeFileSync(
  new URL('../src/snapshot.json', import.meta.url),
  JSON.stringify({ revision, files, symbols }),
)
console.log(
  Object.keys(files).length,
  'source files;',
  Object.keys(symbols).length,
  'definitions at',
  revision,
)
