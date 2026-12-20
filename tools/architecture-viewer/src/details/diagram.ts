import {
  at,
  graph,
  typeNode,
  symbols,
  type Edge,
  type Graph,
  type Item,
  type Loc,
  type SymbolName,
} from '../model'
import type { Label } from '../language'

export type Detail = {
  title: Label
  parent?: string
  example: Label
  exampleSource?: Loc
  Flow: Graph
  Data: Graph
}
export type Catalog = Record<string, Detail>

export function step(
  key: Loc['key'],
  line: number,
  caption: string,
  title: Label,
  summary: Label,
  types: SymbolName[],
  child?: string,
): Item {
  return {
    id: key.split('/').at(-1) + '-' + line,
    loc: { key, line },
    caption,
    title,
    summary,
    types,
    child,
    role: 'Operation',
    color: child ? 'purple' : 'blue',
    icon: child ? 'Workflow' : 'Code2',
  }
}

type Row = {
  main: Item
  side?: Item
  label?: Label
  join?: boolean
  next?: Label
  loop?: Label
  back?: number
}
export function branch(main: Item, label: Label, side: Item, join = false, next?: Label): Row {
  return {
    main: { ...main, icon: 'GitFork' },
    side: { ...side, color: side.child ? 'purple' : join ? 'teal' : 'orange' },
    label,
    join,
    next,
  }
}
export function repeat(main: Item, loop: Label, back = 0): Row {
  return { main, loop, back }
}
export function flow(hint: Label, ...items: (Item | Row)[]): Graph {
  const rows = items.map((v): Row => ('main' in v ? v : { main: v }))
  const axis = rows.some((r) => r.side) ? -184 : 0
  const nodes = [],
    edges: Edge[] = []
  for (const [i, { main, side, label, join, next, loop, back = 0 }] of rows.entries()) {
    const following = rows[i + 1]?.main
    nodes.push(
      at(following || main.child ? main : { ...main, color: 'teal', icon: 'PackageCheck' }, axis, i),
    )
    if (side) {
      nodes.push(at(side, 184, i))
      edges.push([main.id, side.id, label, 'dash'])
      if (join && following) edges.push([side.id, following.id])
    }
    if (loop) edges.push([main.id, rows[i - back].main.id, loop, back ? 'return' : 'loop'])
    if (following) edges.push([main.id, following.id, next])
  }
  if (rows.length >= 5) for (const node of nodes) node.y *= 0.89
  return graph(hint, nodes, edges)
}

// Relationship captions describe the local use of a type. The field panel
// always points to the declaration in the original snapshot.
export function data(hint: Label, rows: SymbolName[][], edges: Edge[]): Graph {
  const nodes = rows.flatMap((line, y) =>
    line.map((t, i) => {
      const description = symbols[t].caption
      return at(
        typeNode(t, description, 'Box', y === 0 ? 'purple' : i ? 'teal' : 'blue'),
        line.length === 1 ? 0 : i ? 184 : -184,
        y,
      )
    }),
  )
  return graph(hint, nodes, edges)
}
