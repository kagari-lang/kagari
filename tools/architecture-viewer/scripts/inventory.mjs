import { execFileSync } from 'node:child_process'
import { writeFileSync } from 'node:fs'
import { parser } from '@lezer/rust'
import { front } from '../src/project/front.ts'
import { engine } from '../src/project/engine.ts'
import { apps } from '../src/project/apps.ts'

const profiles = { ...front, ...engine, ...apps }
export function inventory(revision, bilingual) {
  const locations = {}
  for (const [key, p] of Object.entries(profiles)) {
    locations[key] = p.source
    for (const field of [p.name, p.purpose, p.example, ...p.steps.flat()]) bilingual(field, key)
    for (const [next, label] of p.links) {
      if (!profiles[next] || next === key) throw Error(key + ' → ' + next)
      bilingual(label, key)
    }
  }
  const index = JSON.parse(
    execFileSync('uv', ['run', 'python', 'scripts/inventory.py', revision], {
      input: JSON.stringify(locations),
      encoding: 'utf8',
      maxBuffer: 8 * 1024 * 1024,
    }),
  )
  let count = 0
  for (const entry of Object.values(index)) {
    const modules = []
    for (const [path, src] of Object.entries(entry.roots)) {
      const declarations = []
      parser.parse(src).iterate({
        enter(node) {
          if (node.name === 'ModItem') declarations.push(node.node)
          return node.name === 'SourceFile' || node.name === 'AttributeItem'
        },
      })
      for (const item of declarations) {
        const id = item.getChild('BoundIdentifier')
        if (!id) continue
        const name = src.slice(id.from, id.to)
        const line = src.slice(0, id.from).split('\n').length
        const start = Math.max(1, line - 3)
        modules.push({
          name,
          path,
          line,
          start,
          src: src
            .split('\n')
            .slice(start - 1, line + 3)
            .join('\n'),
        })
      }
    }
    entry.roots = Object.keys(entry.roots)
    entry.modules = modules
    count += modules.length
  }
  writeFileSync(new URL('../src/project/inventory.json', import.meta.url), JSON.stringify(index))
  console.log(Object.keys(index).length, 'workspace members and', count, 'direct module declarations')
}
