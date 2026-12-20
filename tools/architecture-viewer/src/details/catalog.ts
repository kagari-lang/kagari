import { mirDetails } from './mir'
import { bytecodeDetails } from './bytecode'
import { runtimeDetails } from './runtime'
import type { Catalog } from './diagram'
import type { Chapter, Id, View } from '../model'
export const details: Record<Id, Catalog> = {
  mir: mirDetails,
  bytecode: bytecodeDetails,
  runtime: runtimeDetails,
}

export function pathFor(id: Id, key: string): string[] {
  const page = details[id][key]
  if (!page) return []
  return [...(page.parent ? pathFor(id, page.parent) : []), key]
}

export function graphAt(c: Chapter, trail: string[], view: View) {
  const key = trail.at(-1)
  if (!key || view === 'Ownership') return c.views[view]
  return details[c.id][key][view]
}

export function inside(c: Chapter, trail: string[], node?: string) {
  const view = 'Flow' as const
  return { id: c.id, trail, view, node: node ?? graphAt(c, trail, view).nodes[0].id }
}
